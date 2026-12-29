//! The chart body that every client mounts: value axes, the plot, the hover
//! readout and the time ticks. The caller owns the header and the listeners.
use crate::{
    history::Scalar,
    measure::compact,
    plot::{Axis, Color, Plot, Window},
    style::{line, mono, small},
};
use rxui::{Align, Justify, PointerEvent, Ui, Value, theme as C};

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

/// One row for the name, notes, scrolling legend and actions.
pub fn header<V: 'static>(
    ui: &mut Ui<'_, V>,
    content: impl FnOnce(&mut Ui<'_, V>),
    actions: impl FnOnce(&mut Ui<'_, V>),
) {
    line(ui).height(42.).gap(2.).show(|ui| {
        line(ui)
            .height(36.)
            .gap(7.)
            .fill_width()
            .clip()
            .show(content);
        line(ui).gap(4.).height(36.).show(actions);
    });
}
/// A `lone` name takes the free width and shortens. Several names scroll.
pub fn legend<V: 'static>(ui: &mut Ui<'_, V>, lone: bool, items: impl FnOnce(&mut Ui<'_, V>)) {
    crate::style::rule(ui);
    if lone {
        line(ui)
            .min_width(LEGEND)
            .fill_width()
            .height(28.)
            .show(items);
        return;
    }
    ui.scroll()
        .axes(rxui::ScrollAxes::Horizontal)
        .min_width(LEGEND)
        .fill_width()
        .height(28.)
        .show(|ui| {
            line(ui).height(28.).show(items);
        });
}
pub fn footer<V: 'static>(
    ui: &mut Ui<'_, V>,
    pins: bool,
    compact: bool,
    time: rxui::Derived<Option<u64>>,
    items: impl FnOnce(&mut Ui<'_, V>),
) {
    if !pins && compact {
        return;
    }
    line(ui)
        .height(FOOTER)
        .border_top(1.)
        .border_color(C::DIVIDER)
        .show(|ui| {
            if pins {
                ui.icon(*crate::style::PIN)
                    .width(14.)
                    .height(14.)
                    .color(C::TEXT_MUTED);
                ui.scroll()
                    .axes(rxui::ScrollAxes::Horizontal)
                    .fill_width()
                    .fill_height()
                    .show(items);
            } else {
                ui.spacer();
            }
            if !compact {
                ui.part(move |_, ui| {
                    if let Some(us) = time.get() {
                        mono(ui, format!("{us} µs"));
                    }
                });
            }
        });
}

/// Draw discrete observations without inventing intermediate states.
pub fn step(descriptor: &verlet_core::Descriptor) -> bool {
    use verlet_core::{ScalarType, Type};
    descriptor.variants.is_some() || matches!(descriptor.ty, Type::Scalar(ScalarType::Bool))
}

pub fn value(value: Scalar, descriptor: &verlet_core::Descriptor) -> String {
    value.variant(descriptor).unwrap_or_else(|| compact(value))
}
#[derive(Clone, PartialEq)]
pub struct Reading {
    pub name: String,
    pub ink: Color,
    pub value: String,
}
#[derive(Clone, PartialEq)]
pub struct Readout {
    pub x: f64,
    pub time: u64,
    pub rows: Vec<Reading>,
}

/// The crosshair and the floating readings follow the same clock.
pub struct Hover {
    pub x: rxui::Derived<Option<f64>>,
    pub panel: rxui::Derived<Option<Readout>>,
}
impl From<Option<Readout>> for Hover {
    fn from(panel: Option<Readout>) -> Self {
        let panel = rxui::derive(move || panel.clone());
        Self {
            x: panel.derive(|p| p.as_ref().map(|r| r.x)),
            panel,
        }
    }
}
pub type Pointer = Value<Option<(verlet_core::ClockSource, f64)>>;
#[derive(Clone)]
pub struct ReadingSource {
    pub name: String,
    pub ink: Color,
    pub descriptor: verlet_core::Descriptor,
    pub data: crate::history::History,
}
impl Hover {
    pub fn linked(
        pointer: &Pointer,
        clock: verlet_core::ClockSource,
        window: Window,
        traces: Vec<ReadingSource>,
        floating: bool,
    ) -> Self {
        let x = pointer.derive(move |p| p.filter(|(c, _)| *c == clock).map(|(_, x)| x));
        let panel = x.derive(move |x| {
            let x = x.filter(|_| floating)?;
            let time = window.at(x);
            let rows = traces
                .iter()
                .filter_map(|t| {
                    let sample = crate::plot::nearest(t.data.events(), time)?.sample()?;
                    Some(Reading {
                        name: t.name.clone(),
                        ink: t.ink,
                        value: value(sample.value, &t.descriptor),
                    })
                })
                .collect();
            Some(Readout { x, time, rows })
        });
        Self { x, panel }
    }
}
impl ReadingSource {
    pub fn note<V: 'static>(
        &self,
        ui: &mut Ui<'_, V>,
        hover: &rxui::Derived<Option<f64>>,
        window: Window,
        floating: bool,
        fallback: Option<u64>,
        playhead: Option<u64>,
    ) {
        let t = self.clone();
        let hover = hover.clone();
        ui.part(move |_, ui| {
            let x = hover.get();
            let event = match x.map(|x| window.at(x)).or(fallback) {
                Some(at) => crate::plot::nearest(t.data.events(), at),
                None => playhead
                    .and_then(|us| crate::plot::held(crate::plot::visible(&t.data, window), us)),
            };
            use crate::history::Event;
            match event {
                Some(Event::Sample(s)) => {
                    if !floating || x.is_none() {
                        mono(ui, value(s.value, &t.descriptor))
                            .color(t.ink)
                            .max_width(140.);
                    }
                }
                Some(Event::Gap { count, .. }) => {
                    small(ui, format!("Gap ×{count}")).color(C::WARNING);
                }
                Some(Event::WarmingUp { .. }) => {
                    small(ui, "Warming up");
                }
                Some(Event::Invalid { .. }) => {
                    small(ui, "Invalid").color(C::WARNING);
                }
                None => {
                    small(ui, "—");
                }
            }
        });
    }
}
fn readout<V: 'static>(ui: &mut Ui<'_, V>, state: rxui::Derived<Option<Readout>>) {
    ui.part(move |_, ui| {
        if let Some(reading) = state.get() {
            let left = reading.x < 0.5;
            ui.row()
                .fill()
                .pointer_events(false)
                .align(Align::Start)
                .justify(if left { Justify::Start } else { Justify::End })
                .show(|ui| {
                    if left {
                        ui.block().width_fraction(reading.x as f32);
                    }
                    ui.column()
                        .margin(12.)
                        .gap(4.)
                        .padding(9.)
                        .radius(7.)
                        .background(C::RAISED)
                        .border(1.)
                        .border_color(C::BORDER)
                        .shadow(C::POPOVER_SHADOW)
                        .show(|ui| {
                            small(ui, format!("{} µs", reading.time));
                            for row in reading.rows {
                                line(ui).show(|ui| {
                                    small(ui, row.name).color(row.ink).max_width(100.);
                                    mono(ui, row.value).color(row.ink).max_width(140.);
                                });
                            }
                        });
                    if !left {
                        ui.block().width_fraction((1. - reading.x) as f32);
                    }
                });
        }
    });
}
pub fn body<V: 'static>(
    ui: &mut Ui<'_, V>,
    chart: usize,
    plot: Plot,
    active: [bool; 2],
    endpoints: bool,
    hover: impl Into<Hover>,
    graph: impl FnOnce(rxui::Element<'_, Ui<'_, V>, rxui::kinds::Block>),
) {
    live_body(
        ui,
        chart,
        Value::new(std::rc::Rc::new(plot)),
        active,
        endpoints,
        hover.into(),
        graph,
    );
}

/// A retained chart. Only publish a plot when the sample window changes.
/// The pointer and playback cursor can move independently of that window.
pub fn live_body<V: 'static>(
    ui: &mut Ui<'_, V>,
    chart: usize,
    plot: Value<std::rc::Rc<Plot>>,
    active: [bool; 2],
    endpoints: bool,
    hover: Hover,
    graph: impl FnOnce(rxui::Element<'_, Ui<'_, V>, rxui::kinds::Block>),
) {
    let left = plot.derive(|p| p.left);
    let right = plot.derive(|p| p.right);
    line(ui).fill().show(|ui| {
        ui.part(move |_, ui| labels(ui, active[0], left.get(), Align::End))
            .width(MARGIN)
            .fill_height();
        ui.stack().key(("plot", chart)).fill().clip().show(|ui| {
            Plot::live(ui, plot.clone(), hover.x);
            graph(ui.block().fill().focusable(true));
            readout(ui, hover.panel);
        });
        if endpoints {
            ui.sized(move |_, [_, height], ui| {
                let plot = plot.get();
                let left = plot.left;
                let mut positions = Vec::new();
                ui.stack().fill().show(|ui| {
                    for (sample, ink) in plot.endpoints() {
                        let Some(value) = sample.value.number(left.base) else {
                            continue;
                        };
                        let f = ((left.high - value) / (left.high - left.low)) as f32;
                        if let Some(y) = endpoint_position(f, height, &positions) {
                            positions.push(y);
                            mono(ui, margin_tick(value))
                                .color(ink)
                                .text_align(Align::End)
                                .fill_width()
                                .height(LABEL_HEIGHT)
                                .offset([0., y * height - LABEL_HEIGHT / 2.]);
                        }
                    }
                });
            })
            .width(MARGIN)
            .fill_height()
            .pointer_events(false);
        } else {
            ui.part(move |_, ui| labels(ui, active[1], right.get(), Align::Start))
                .width(MARGIN)
                .fill_height();
        }
    });
}
/// Five source times under the plot, inset by the axis margins.
pub fn ticks<V: 'static>(ui: &mut Ui<'_, V>, window: Window) {
    times(ui, window, 4)
}

/// As many source times as a chart of this width has room for, at least the
/// first and the last. The width is unknown until the first layout.
pub fn fitted_ticks<V: 'static>(ui: &mut Ui<'_, V>, window: Window, width: Option<f32>) {
    let plot = width.map_or(0., |w| w - 2. * (MARGIN + GUTTER));
    let label = time(window, 1.).len() as f32 * ADVANCE;
    let spaces = [4, 2]
        .into_iter()
        .find(|&n| f32::from(n) * (label + GUTTER) + label <= plot)
        .unwrap_or(1);
    times(ui, window, spaces)
}

fn time(window: Window, fraction: f64) -> String {
    format!("{:.3} s", window.at(fraction) as f64 / 1e6)
}

fn times<V: 'static>(ui: &mut Ui<'_, V>, window: Window, spaces: u8) {
    line(ui)
        .height(LINE)
        .justify(Justify::SpaceBetween)
        .padding_x(MARGIN + GUTTER)
        .show(|ui| {
            for i in 0..=spaces {
                mono(ui, time(window, f64::from(i) / f64::from(spaces))).color(C::TEXT_MUTED);
            }
        });
}
pub fn span_label(us: u64) -> String {
    if us >= 1_000_000 {
        format!("{:.3} s", us as f64 / 1_000_000.)
    } else {
        format!("{} ms", us as f64 / 1000.)
    }
}

/// The pointer's horizontal position as a fraction of the plot.
pub fn fraction<V: 'static>(e: &PointerEvent, cx: &rxui::Cx<'_, V>) -> f64 {
    f64::from((e.local[0] / cx.element_rect().unwrap_or_default()[2].max(1.)).clamp(0., 1.))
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

pub fn labels<V: 'static>(ui: &mut Ui<'_, V>, active: bool, axis: Axis, align: Align) {
    ui.column()
        .width(MARGIN)
        .fill_height()
        .justify(Justify::SpaceBetween)
        .show(|ui| {
            if active {
                for v in [axis.high, (axis.high + axis.low) / 2., axis.low] {
                    mono(ui, margin_tick(v))
                        .color(C::TEXT_MUTED)
                        .text_align(align)
                        .fill_width();
                }
            }
        });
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
