//! The chart body that every client mounts: value axes, the plot, the hover
//! readout and the time ticks. The caller owns the header and the listeners.
use crate::{
    history::Scalar,
    measure::compact,
    plot::{Axis, Color, Plot, Window},
    style::{grow, line, mono, rule, small},
};
use rxui::{
    Element, PointerInput, TextAlign, TextOverflow, ThemeColor as C, column, custom, row,
    taffy::prelude::{AlignItems, JustifyContent},
};

/// Width of each value axis beside the plot.
const MARGIN: f32 = 68.;
/// Space between a value axis and the plot.
const GUTTER: f32 = 8.;
/// Advance of one character of a [`mono`] label.
const ADVANCE: f32 = 7.2;
/// Characters of a value that fit in [`MARGIN`].
const DIGITS: usize = 9;
/// Space between the parts of a chart, from its header to its footer.
pub const GAP: f32 = 3.;
/// Height of the time axis and of the note about a value offset.
pub const LINE: f32 = 17.;
pub const FOOTER: f32 = 26.;
/// Least width of a legend. It scrolls when its traces need more.
const LEGEND: f32 = 80.;

/// One line at every width, so that a resize never takes height from the
/// plot. The name gives way first, then the `notes` such as its units, and the
/// legend scrolls.
pub fn header(name: Element, notes: Vec<Element>, legend: Element, actions: Element) -> Element {
    let notes = notes
        .into_iter()
        .map(|note| note.min_width(0.).flex_shrink(1.));
    line()
        .fill_width()
        .height(42.)
        .flex_shrink(0.)
        .gap(2.)
        .child(
            grow(line().height(36.).gap(7.).clip())
                // Flex shrinks all parts at once. This factor leaves the notes whole,
                // to the last fraction of a pixel, until the name is at its least.
                .child(name.min_width(40.).flex_shrink(1e9))
                .children(notes)
                .child(rule().flex_shrink(0.))
                .child(legend.min_width(LEGEND)),
        )
        .child(actions.flex_shrink(0.))
}

/// Pins and large legends reserve a row even when the pointer leaves.
pub fn footer(pins: Option<Element>, compact: bool, time: Option<u64>) -> Option<Element> {
    if pins.is_none() && compact {
        return None;
    }
    let mut footer = line()
        .height(FOOTER)
        .fill_width()
        .border_top(1.)
        .border_color(C::Divider);
    footer = match pins {
        Some(pins) => footer
            .child(
                rxui::icon(crate::style::PIN.clone())
                    .size(14., 14.)
                    .color(C::TextMuted),
            )
            .child(grow(pins)),
        None => footer.child(crate::style::spacer()),
    };
    if !compact && let Some(us) = time {
        footer = footer.child(mono(format!("{us} µs")));
    }
    Some(footer)
}

/// The floating panel that follows the pointer, headed by its source time.
pub fn readout(time_us: u64) -> Element {
    column()
        .gap(4.)
        .padding(8.)
        .radius(7.)
        .background(C::Raised)
        .border(1., C::Border)
        .elevation(rxui::Elevation::Popover)
        .child(small(format!("{time_us} µs")))
}

/// Draw discrete observations without inventing intermediate states.
pub fn step(descriptor: &verlet_core::Descriptor) -> bool {
    use verlet_core::{ScalarType, Type};
    descriptor.variants.is_some() || matches!(descriptor.ty, Type::Scalar(ScalarType::Bool))
}

/// An exact reading in the color of its trace.
pub fn value(value: Scalar, ink: Color, descriptor: &verlet_core::Descriptor) -> Element {
    match value.variant(descriptor) {
        Some(text) => mono(text)
            .color(ink)
            .max_width(140.)
            .text_overflow(TextOverflow::Ellipsis),
        None => mono(compact(value)).color(ink),
    }
}

/// One trace's row in a [`readout`].
pub fn reading(name: &str, ink: Color, value: Element) -> Element {
    line()
        .child(
            small(name)
                .color(ink)
                .max_width(100.)
                .text_overflow(TextOverflow::Ellipsis),
        )
        .child(value)
}

/// Axis labels around the plot. `graph` receives the plot element to add its
/// key, description and listeners. A chart without a right axis prints each
/// trace's last value in that margin instead. `hover` places a [`readout`] at
/// a fraction of the width, on the side away from the crosshair.
pub fn body<V: 'static>(
    cx: &rxui::ViewContext<'_, V>,
    chart: usize,
    plot: Plot,
    active: [bool; 2],
    endpoints: bool,
    hover: Option<(f64, Element)>,
    graph: impl FnOnce(Element) -> Element,
) -> Element {
    let (left, right) = (plot.left, plot.right);
    let values = endpoints.then(|| endpoint_labels(cx, chart, &plot));
    let graph = graph(grow(custom(plot)).fill_height().clip().focusable(true));
    let mut canvas = grow(row().fill_height().clip()).child(graph);
    if let Some((x, panel)) = hover {
        // Leave the crosshair unobstructed and pass drags/wheel events to the plot.
        let layer = row()
            .absolute()
            .inset(0.)
            .pointer_events(rxui::PointerEvents::None)
            .align_items(AlignItems::FLEX_START);
        // A plot too narrow for that keeps the whole panel inside.
        let beside = |part: f64| {
            row()
                .width_percent(part as f32)
                .min_width(0.)
                .flex_shrink(1.)
        };
        let panel = panel.margin(12.).flex_shrink(0.);
        canvas = canvas.child(if x < 0.5 {
            layer.child(beside(x)).child(panel)
        } else {
            layer
                .justify_content(JustifyContent::FLEX_END)
                .child(panel)
                .child(beside(1. - x))
        });
    }
    grow(line().fill_width())
        .child(labels(active[0], left, TextAlign::Right))
        .child(canvas)
        .child(values.unwrap_or_else(|| labels(active[1], right, TextAlign::Left)))
}

/// Five source times under the plot, inset by the axis margins.
pub fn ticks(window: Window) -> Element {
    times(window, 4)
}

/// As many source times as a chart of this width has room for, at least the
/// first and the last. The width is unknown until the first layout.
pub fn fitted_ticks(window: Window, width: Option<f32>) -> Element {
    let plot = width.map_or(0., |w| w - 2. * (MARGIN + GUTTER));
    let label = time(window, 1.).len() as f32 * ADVANCE;
    let spaces = [4, 2]
        .into_iter()
        .find(|&n| f32::from(n) * (label + GUTTER) + label <= plot)
        .unwrap_or(1);
    times(window, spaces)
}

fn time(window: Window, fraction: f64) -> String {
    format!("{:.3} s", window.at(fraction) as f64 / 1e6)
}

fn times(window: Window, spaces: u8) -> Element {
    line()
        .fill_width()
        .height(LINE)
        .flex_shrink(0.)
        .justify_content(JustifyContent::SPACE_BETWEEN)
        .children(
            (0..=spaces)
                .map(|i| mono(time(window, f64::from(i) / f64::from(spaces))).color(C::TextMuted)),
        )
        .padding_left(MARGIN + GUTTER)
        .padding_right(MARGIN + GUTTER)
}

pub fn span_label(us: u64) -> String {
    if us >= 1_000_000 {
        format!("{:.3} s", us as f64 / 1_000_000.)
    } else {
        format!("{} ms", us as f64 / 1000.)
    }
}

/// The pointer's horizontal position as a fraction of the plot.
pub fn fraction(e: &PointerInput) -> f64 {
    f64::from((e.local_position[0] / e.bounds.width.max(1.)).clamp(0., 1.))
}

const LABEL_HEIGHT: f32 = 16.;

/// Keep the label inside the frame. A percentage alone cannot tell us
/// whether two labels overlap after a chart is resized.
fn endpoint_position(fraction: f32, height: f32, used: &[f32]) -> Option<f32> {
    if !fraction.is_finite() || height < LABEL_HEIGHT {
        return None;
    }
    let gap = LABEL_HEIGHT / height;
    let y = fraction.clamp(gap / 2., 1. - gap / 2.);
    used.iter().all(|p| (p - y).abs() >= gap).then_some(y)
}

/// Only a single-axis chart has a free right margin.
fn endpoint_labels<V: 'static>(
    cx: &rxui::ViewContext<'_, V>,
    chart: usize,
    plot: &Plot,
) -> Element {
    let axis = plot.left;
    // Measure this margin through its viewport. Only the labels change on resize.
    let margin = cx
        .use_keyed_state(chart, |_| rxui::ScrollHandle::new())
        .read(cx)
        .clone();
    let height = margin.state(cx).map_or(0., |s| s.viewport[1]);
    let mut column = column()
        .width(MARGIN)
        .fill_height()
        .scroll_y()
        .scroll_handle(margin)
        .pointer_events(rxui::PointerEvents::None);
    let mut positions: Vec<f32> = Vec::new();
    for (sample, ink) in plot.endpoints() {
        let Some(value) = sample.value.number(axis.base) else {
            continue;
        };
        let fraction = ((axis.high - value) / (axis.high - axis.low)) as f32;
        let Some(y) = endpoint_position(fraction, height, &positions) else {
            continue;
        };
        positions.push(y);
        column = column.child(
            rxui::column()
                .absolute()
                .inset(0.)
                .height_percent(y)
                .justify_content(JustifyContent::FLEX_END)
                .child(
                    mono(margin_tick(value))
                        .color(ink)
                        .text_align(TextAlign::Right)
                        .flex_shrink(0.)
                        .height(LABEL_HEIGHT)
                        .margin_y(-LABEL_HEIGHT / 2.),
                ),
        );
    }
    column
}

/// High, middle and low values of one axis, or an empty margin.
pub fn labels(active: bool, axis: Axis, align: TextAlign) -> Element {
    let labels = column()
        .width(MARGIN)
        .fill_height()
        .justify_content(JustifyContent::SPACE_BETWEEN);
    if !active {
        return labels;
    }
    labels.children(
        [axis.high, (axis.high + axis.low) / 2., axis.low]
            .map(|v| mono(margin_tick(v)).color(C::TextMuted).text_align(align)),
    )
}

/// A value beside the plot. One that three decimals would push into the
/// plot keeps two.
fn margin_tick(n: f64) -> String {
    let text = tick(n);
    if text.len() > DIGITS {
        format!("{n:.2}")
    } else {
        text
    }
}

/// An axis value in at most three decimals.
pub fn tick(n: f64) -> String {
    if n.abs() >= 1e5 || (n != 0. && n.abs() < 0.001) {
        format!("{n:.1e}")
    } else {
        format!("{n:.3}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_charts_suppress_overlapping_endpoint_labels() {
        assert_eq!(endpoint_position(0.5, 0., &[]), None);
        let first = endpoint_position(0.75, 56., &[]).unwrap();
        assert_eq!(endpoint_position(0.89, 56., &[first]), None);
        assert_eq!(endpoint_position(0.89, 256., &[first]), Some(0.89));
        assert_eq!(endpoint_position(0., 64., &[]), Some(0.125));
        assert_eq!(endpoint_position(1., 64., &[]), Some(0.875));
    }

    #[test]
    fn margin_values_fit_beside_the_plot() {
        for (value, text) in [
            (-54_321.987, "-54321.99"),
            (12_345.678, "12345.678"),
            (-1_382.779, "-1382.779"),
            (-0.0123, "-0.012"),
            (-123_456.7, "-1.2e5"),
        ] {
            assert_eq!(margin_tick(value), text);
            assert!(text.len() as f32 * ADVANCE <= MARGIN);
        }
    }
}
