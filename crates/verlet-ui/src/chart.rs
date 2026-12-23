//! The chart body that every client mounts: value axes, the plot, the hover
//! readout and the time ticks. The caller owns the header and the listeners.
use crate::{
    history::Scalar,
    measure::compact,
    plot::{Axis, Color, Plot, Window},
    style::{grow, line, mono, small},
};
use rxui::{
    Element, PointerInput, TextAlign, TextOverflow, ThemeColor as C, column, custom, row,
    taffy::prelude::{AlignItems, JustifyContent},
};

/// Width of each value axis beside the plot.
const MARGIN: f32 = 68.;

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

/// An exact reading in the color of its trace.
pub fn value(value: Scalar, ink: Color) -> Element {
    mono(compact(value)).color(ink)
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
pub fn body(
    plot: Plot,
    active: [bool; 2],
    endpoints: bool,
    hover: Option<(f64, Element)>,
    graph: impl FnOnce(Element) -> Element,
) -> Element {
    let (left, right) = (plot.left, plot.right);
    let values = endpoints.then(|| endpoint_labels(&plot));
    let graph = graph(grow(custom(plot)).fill_height().clip().focusable(true));
    let mut canvas = grow(row().fill_height().clip()).child(graph);
    if let Some((x, panel)) = hover {
        // Leave the crosshair unobstructed and pass drags/wheel events to the plot.
        let layer = row()
            .absolute()
            .inset(0.)
            .pointer_events(rxui::PointerEvents::None)
            .align_items(AlignItems::FLEX_START);
        let panel = panel.margin(12.);
        canvas = canvas.child(if x < 0.5 {
            layer.child(row().width_percent(x as f32)).child(panel)
        } else {
            layer
                .justify_content(JustifyContent::FLEX_END)
                .child(panel)
                .child(row().width_percent(1. - x as f32))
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

/// Start, middle and end, for a chart that shares its row.
pub fn short_ticks(window: Window) -> Element {
    times(window, 2)
}

fn times(window: Window, spaces: u8) -> Element {
    line()
        .fill_width()
        .justify_content(JustifyContent::SPACE_BETWEEN)
        .children((0..=spaces).map(|i| {
            let us = window.at(f64::from(i) / f64::from(spaces));
            mono(format!("{:.3} s", us as f64 / 1e6)).color(C::TextMuted)
        }))
        .padding_left(MARGIN + 8.)
        .padding_right(MARGIN + 8.)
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

/// Only a single-axis chart has a free right margin. Suppress colliding
/// readings instead of shifting them away from their trace.
fn endpoint_labels(plot: &Plot) -> Element {
    let axis = plot.left;
    let mut column = column().width(MARGIN).fill_height().clip();
    let mut positions: Vec<f32> = Vec::new();
    for (sample, ink) in plot.endpoints() {
        let Some(value) = sample.value.number(axis.base) else {
            continue;
        };
        // Boolean endpoints sit on the frame. Keep the label inside the plot.
        let y = (((axis.high - value) / (axis.high - axis.low)) as f32).clamp(0.06, 0.94);
        if positions.iter().any(|p| (p - y).abs() < 0.1) {
            continue;
        }
        positions.push(y);
        column = column.child(
            rxui::column()
                .absolute()
                .inset(0.)
                .height_percent(y)
                .justify_content(JustifyContent::FLEX_END)
                .child(
                    mono(tick(value))
                        .color(ink)
                        .text_align(TextAlign::Right)
                        .flex_shrink(0.)
                        .height(16.)
                        .margin_y(-8.),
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
            .map(|v| mono(tick(v)).color(C::TextMuted).text_align(align)),
    )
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
