use super::*;
use crate::history::{History, Sample};
use crate::{
    measure::{Annotation, Focus, Marker, Metric, Selection, Stats, compact, decimal},
    plot::{Guides, Plot, Window},
};
use std::collections::HashMap;

impl Desk {
    pub(super) fn start_measure(
        &mut self,
        target: Option<(ChartId, SignalId)>,
        press: Option<u64>,
    ) {
        let board = self.chart_board();
        let Some(selection) = board.start(target, press) else {
            self.charts().error = Some("No finite samples in this window".into());
            return;
        };
        self.install_selection(selection, board.replay_position());
    }
    pub(super) fn install_selection(&mut self, selection: Selection, position: Option<u64>) {
        if let Some(pos) = position {
            self.playback().seek(pos);
        } else {
            self.active().work.freeze();
        }
        let charts = self.charts();
        charts.cursor = None;
        charts.pinned = None;
        charts.error = None;
        charts.menu = None;
        charts.selection = Some(selection);
    }
    pub(super) fn end_drag(&mut self) {
        if let Some(s) = &mut self.charts().selection {
            s.release();
        }
        if self.media.selected.is_none() {
            self.active().work.dragging = None;
        }
    }
}
fn reading(sample: Option<&Sample>) -> String {
    sample.map_or_else(
        || "—".into(),
        |s| format!("{} @ {} µs", compact(s.value), s.time_us),
    )
}
impl<'a> Board<'a> {
    pub(super) fn chart_view(self, c: &Chart, mut view: Viewport) -> Viewport {
        if let Self::Live(w) = self {
            let rows = || {
                c.traces
                    .iter()
                    .filter(|t| c.visible(t))
                    .filter_map(|t| self.charts().driver(t.signal).and_then(|i| w.row(i)))
            };
            if !rows().any(|r| r.running()) {
                view.isolated = Some(c.id);
                view.end = rows()
                    .filter_map(|r| r.visible().latest())
                    .max()
                    .unwrap_or_default();
                view.window = Window::new(view.end, w.span, w.offset(c.clock));
            }
        }
        view
    }
    pub(super) fn shown(self) -> impl Iterator<Item = &'a Chart> {
        let book = self.charts();
        book.list()
            .iter()
            .filter(move |c| book.maximized().is_none_or(|id| id == c.id))
    }
    fn traces(self, c: &'a Chart) -> impl Iterator<Item = &'a Trace> {
        c.traces
            .iter()
            .filter(move |t| c.visible(t) && self.charts().missing(t.signal).is_none())
    }
    pub(super) fn replay_position(self) -> Option<u64> {
        match self {
            Self::Live(_) => None,
            Self::Replay(_, pos) => Some(pos),
        }
    }
    pub(super) fn start(
        self,
        target: Option<(ChartId, SignalId)>,
        press: Option<u64>,
    ) -> Option<Selection> {
        for c in self.shown() {
            if target.is_some_and(|(id, _)| id != c.id) {
                continue;
            }
            let group = self.viewport(c.clock);
            let view = self.chart_view(c, group);
            for t in self.traces(c) {
                if target.is_some_and(|(_, signal)| signal != t.signal) {
                    continue;
                }
                let focus = Focus {
                    chart: c.id,
                    signal: t.signal,
                    clock: c.clock,
                    isolated: view.isolated,
                };
                if !crate::plot::visible(&self.history(t.signal, view.window), view.window)
                    .iter()
                    .any(|e| e.finite().is_some())
                {
                    continue;
                }
                let mut inputs = HashMap::new();
                for other in self.shown().filter(|o| {
                    o.clock == c.clock && self.chart_view(o, group).isolated == view.isolated
                }) {
                    for trace in self.traces(other) {
                        inputs.entry(trace.signal).or_insert_with(|| match self {
                            Self::Live(_) => self.history(trace.signal, view.window),
                            Self::Replay(p, _) => match trace.signal {
                                SignalId::Raw(i) => {
                                    History::Raw(p.measure_history(&p.tracks[i], view.window))
                                }
                                _ => self.history(trace.signal, view.window),
                            },
                        });
                    }
                }
                if let Some(s) = Selection::start(focus, inputs, view.window, press) {
                    return Some(s);
                }
            }
        }
        None
    }
    pub(super) fn linked(self, c: &Chart, view: Viewport) -> Option<&'a Selection> {
        self.charts()
            .selection
            .as_ref()
            .filter(|s| s.focus.clock == c.clock && s.focus.isolated == view.isolated)
    }
    pub(super) fn title(self, t: &Trace) -> String {
        let name = self.trace_label(t);
        format!("{name}   {}", unit(t))
    }
}

use rxui::Theme;
use verlet_ui::style::{compact_button, cursor_button, ink, row_button};
fn marker_button(ui: &mut Ui<'_, Desk>, m: Marker, text: String, key: &str, selected: bool) {
    let b = compact_button(ui, text)
        .key(key)
        .height(24.)
        .padding_x(5.)
        .on_click(on(move |b| {
            if let Some(s) = &mut b.selection {
                s.marker = (!selected).then_some(m);
            }
        }));
    if !selected {
        b.quiet();
    }
}
impl<'a> Board<'a> {
    pub(super) fn guides(
        self,
        c: &'a Chart,
        view: Viewport,
        plot: &Plot,
        theme: &Theme,
    ) -> Option<Guides> {
        let s = self.linked(c, view)?;
        let mut guides = Guides {
            at: s.at,
            active: s.active,
            colors: [ink(0, theme), ink(2, theme)],
            points: vec![],
            levels: vec![],
        };
        let axis = |t: &Trace| {
            if t.side == Side::Left {
                plot.left
            } else {
                plot.right
            }
        };
        let level =
            |axis: crate::plot::Axis, y: f64| ((axis.high - y) / (axis.high - axis.low)) as f32;
        for note in &s.notes {
            let Some((i, t)) = self
                .traces(c)
                .enumerate()
                .find(|(_, t)| t.signal == note.signal)
            else {
                continue;
            };
            match &note.kind {
                Annotation::Point(sample) => guides.points.push((i, sample.time_us)),
                Annotation::Reference(value) => {
                    let axis = axis(t);
                    if let Some(y) = value.number(axis.base) {
                        guides.levels.push((level(axis, y), t.color.ink(theme)));
                    }
                }
            }
        }
        if let Some(marker) = s.marker
            && let Some((i, t)) = self
                .traces(c)
                .enumerate()
                .find(|(_, t)| t.signal == s.focus.signal)
            && let Some(stats) = s.stats(t.signal)
        {
            let point = match marker {
                Marker::Min => stats.min,
                Marker::Max => stats.max,
                Marker::Middle => stats.middle,
                Marker::Midrange => {
                    let axis = axis(t);
                    if let Some(v) = stats.midrange(axis.base) {
                        guides.levels.push((level(axis, v), C::TEXT));
                    }
                    None
                }
            };
            if let Some(p) = point {
                guides.points.push((i, p.time_us));
            }
        }
        Some(guides)
    }

    /// Pinned metrics and marks below a chart. Without a measurement the
    /// metrics cover the visible window.
    pub(super) fn has_pins(self, c: &'a Chart, view: Viewport) -> bool {
        self.traces(c).any(|t| {
            !t.pins.is_empty()
                || self
                    .linked(c, view)
                    .is_some_and(|s| s.notes.iter().any(|n| n.signal == t.signal))
        })
    }
    pub(super) fn pins(self, c: &'a Chart, view: Viewport, ui: &mut Ui<'_, Desk>) {
        let theme = ui.theme();
        let window = view.window;
        line(ui).height(24.).show(|ui| {
            for t in self.traces(c).filter(|t| !t.pins.is_empty()) {
                let stats = self
                    .linked(c, view)
                    .and_then(|s| s.stats(t.signal))
                    .unwrap_or_else(|| {
                        Stats::calculate(
                            &self.history(t.signal, window),
                            [window.start, window.at(1.)],
                        )
                    });

                small(ui, self.trace_label(t).to_owned()).color(t.color.ink(&theme));
                for &metric in &t.pins {
                    quiet(ui, format!("{} {}", metric.label(), stats.read(metric)))
                        .key(format!("pinned-{}-{}-{metric:?}", c.id.0, t.signal))
                        .padding_x(3.)
                        .height(23.)
                        .accessibility_label(format!("Unpin {}", metric.label()))
                        .on_click(edit(Edit::Pin(c.id, t.signal, metric)));
                }
                if stats.partial {
                    ui.icon(rxui::Icon::TRIANGLE_ALERT)
                        .width(14.)
                        .height(14.)
                        .color(C::WARNING);
                    small(ui, "Partial").color(C::WARNING);
                }
            }
            if let Some(s) = self.linked(c, view) {
                for (index, note) in s.notes.iter().enumerate() {
                    let Some(t) = self.traces(c).find(|t| t.signal == note.signal) else {
                        continue;
                    };
                    let value = match &note.kind {
                        Annotation::Point(p) => reading(Some(p)),
                        Annotation::Reference(v) => format!("{v} {}", unit(t)),
                    };

                    quiet(ui, format!("{}  {value}  ×", note.name))
                        .color(t.color.ink(&theme))
                        .height(23.)
                        .key(format!("note-{}-{index}", c.id.0))
                        .accessibility_label(format!("Remove {}", note.name))
                        .on_click(on(move |b| {
                            if let Some(s) = &mut b.selection
                                && index < s.notes.len()
                            {
                                s.notes.remove(index);
                            }
                        }));
                }
            }
        });
    }
    fn focused(&self, s: &Selection) -> Option<&Trace> {
        self.charts()
            .list()
            .iter()
            .find(|c| c.id == s.focus.chart)?
            .traces
            .iter()
            .find(|t| t.signal == s.focus.signal)
    }

    pub(super) fn strip(&self, s: &Selection, ui: &mut Ui<'_, Desk>) {
        let theme = ui.theme();
        let (Some(t), Some(stats)) = (self.focused(s), s.stats(s.focus.signal)) else {
            return;
        };
        let [a, b] = s.at;
        let dt = i128::from(b) - i128::from(a);
        ui.column()
            .padding_x(16.)
            .padding_y(4.)
            .background(C::SURFACE)
            .key("measure-strip")
            .show(|ui| {
                horizontal(ui, 24., |ui| {
                    small(ui, self.title(t))
                        .color(t.color.ink(&theme))
                        .fill_width();
                    for (i, label) in ["A", "B"].into_iter().enumerate() {
                        cursor_button(ui, label, ink(i * 2, &theme), s.active == i)
                            .on_key(move |host, e, cx| {
                                if let Some(s) = host.charts().selection.as_mut()
                                    && matches!(e.key, Key::Left | Key::Right)
                                {
                                    s.active = i;
                                    s.step(e.key == Key::Right);
                                    cx.prevent_default();
                                    cx.notify();
                                }
                            })
                            .on_click(on(move |b| {
                                if let Some(s) = &mut b.selection {
                                    s.active = i;
                                }
                            }));
                        mono(ui, format!("{} µs", s.at[i]));
                    }
                    quiet(ui, "Frequency…")
                        .accessibility_label("Frequency and spectrum between A and B")
                        .key("analyze-range")
                        .height(24.)
                        .on_click(|app, cx| {
                            app.analyze(None, cx);
                            cx.notify();
                        });
                    quiet(ui, "More…")
                        .key("measure-more")
                        .height(24.)
                        .on_click(on(|b| {
                            if let Some(s) = &mut b.selection {
                                s.more = true;
                            }
                        }));
                });
                horizontal(ui, 27., |ui| {
                    mono(ui, format!("Δt {dt} µs   Δy {}", stats.delta()));
                    for (metric, m, key) in [
                        (Metric::Min, Marker::Min, "minimum"),
                        (Metric::Max, Marker::Max, "maximum"),
                    ] {
                        marker_button(
                            ui,
                            m,
                            format!("{} {}", metric.label(), stats.read(metric)),
                            key,
                            s.marker == Some(m),
                        );
                    }
                    mono(ui, format!("Mean {}", stats.read(Metric::Mean)));
                });
                let status = match s.marker {
                    Some(Marker::Min) => format!("Min   {}", reading(stats.min.as_ref())),
                    Some(Marker::Max) => format!("Max   {}", reading(stats.max.as_ref())),
                    Some(Marker::Middle) => {
                        format!("Midpoint   {}", reading(stats.middle.as_ref()))
                    }
                    Some(Marker::Midrange) => {
                        format!("Midrange   {}", stats.read(Metric::Midrange))
                    }
                    None => format!(
                        "A   {}     B   {}",
                        reading(stats.ends[0].as_ref()),
                        reading(stats.ends[1].as_ref())
                    ),
                };

                horizontal(ui, 20., |ui| {
                    small(ui, stats.coverage()).color(if stats.partial {
                        C::WARNING
                    } else {
                        C::TEXT_MUTED
                    });
                    small(ui, status);
                });
            });
    }
    pub(super) fn details(&self, s: &Selection, ui: &mut Ui<'_, Desk>) {
        let theme = ui.theme();
        fn close(board: &mut Charts) {
            if let Some(s) = &mut board.selection {
                s.more = false;
            }
        }
        let [a, b] = s.at;
        let reciprocal = if a == b {
            "—".into()
        } else {
            format!("{} Hz", decimal(1e6 / a.abs_diff(b) as f64))
        };

        ui.column()
            .raised()
            .key("measurements")
            .accessibility_label("Measurements")
            .width(840.)
            .gap(8.)
            .padding(10.)
            .show(|ui| {
                line(ui).show(|ui| {
                    heading(ui, "Measurements").font_size(16.);
                    ui.spacer();
                    small(ui, format!("Cursor reciprocal   {reciprocal}"));
                    quiet(ui, "Close").key("close-measures").on_click(on(close));
                });
                let stats = s.stats(s.focus.signal).unwrap_or_default();
                line(ui).show(|ui| {
                    marker_button(
                        ui,
                        Marker::Middle,
                        format!("Midpoint   {}", reading(stats.middle.as_ref())),
                        "midpoint",
                        s.marker == Some(Marker::Middle),
                    );
                    marker_button(
                        ui,
                        Marker::Midrange,
                        format!("Midrange   {}", stats.read(Metric::Midrange)),
                        "midrange",
                        s.marker == Some(Marker::Midrange),
                    );
                });
                ui.scroll().max_height(320.).show(|ui| {
                    for c in self.shown().filter(|c| c.clock == s.focus.clock) {
                        for t in self.traces(c) {
                            let (id, signal) = (c.id, t.signal);
                            let Some(summary) = s.stats(signal) else {
                                continue;
                            };

                            ui.column()
                                .border_top(1.)
                                .border_color(C::BORDER)
                                .padding_y(4.)
                                .show(|ui| {
                                    line(ui).height(22.).show(|ui| {
                                        heading(ui, self.title(t))
                                            .color(t.color.ink(&theme))
                                            .max_width(360.);
                                        small(ui, c.name()).max_width(200.);
                                        ui.spacer();
                                        small(ui, summary.coverage());
                                    });
                                    horizontal(ui, 52., |ui| {
                                        for metric in Metric::ALL {
                                            let pinned = t.pins.contains(&metric);
                                            let value = summary.read(metric);
                                            let label = metric.label();
                                            let cell = row_button(ui, 45.)
                                                .key(format!("pin-{}-{signal}-{metric:?}", id.0))
                                                .accessibility_label(format!(
                                                    "{} {label} {value}",
                                                    if pinned { "Unpin" } else { "Pin" }
                                                ))
                                                .background(if pinned {
                                                    C::ROW_SELECTED
                                                } else {
                                                    C::SURFACE
                                                })
                                                .radius(4.)
                                                .padding_x(6.)
                                                .min_width(93.)
                                                .on_click(edit(Edit::Pin(id, signal, metric)));
                                            let extreme = match metric {
                                                Metric::Min => summary.min,
                                                Metric::Max => summary.max,
                                                _ => None,
                                            };
                                            let cell = if let Some(p) = extreme {
                                                cell.tooltip(format!(
                                                    "{} @ {} µs",
                                                    p.value, p.time_us
                                                ))
                                            } else {
                                                cell
                                            };
                                            cell.gap(3.).show(|ui| {
                                                small(ui, label).color(if pinned {
                                                    C::FOCUS
                                                } else {
                                                    C::TEXT_MUTED
                                                });
                                                mono(ui, value).color(C::TEXT);
                                            });
                                        }
                                    });
                                    mono(
                                        ui,
                                        format!(
                                            "A   {}     B   {}     Δy   {}",
                                            reading(summary.ends[0].as_ref()),
                                            reading(summary.ends[1].as_ref()),
                                            summary.delta()
                                        ),
                                    )
                                    .color(C::TEXT_MUTED)
                                    .selectable();
                                });
                        }
                    }
                });
                small(ui, "Select a metric to pin it below its chart.");
                let point = stats.ends[s.active];
                let level = s.reference();
                line(ui).show(|ui| {
                    input(
                        ui,
                        "marker-name",
                        "Marker name",
                        "Marker name",
                        &s.name,
                        |b, t| {
                            if let Some(s) = &mut b.selection {
                                s.name = t;
                            }
                        },
                    );
                    quiet(ui, if s.active == 0 { "Mark A" } else { "Mark B" })
                        .key("mark-point")
                        .disabled(point.is_none() || s.notes.len() >= 8)
                        .on_click(on(move |b| {
                            if let (Some(s), Some(p)) = (&mut b.selection, point) {
                                s.annotate(Annotation::Point(p));
                            }
                        }));
                    input(
                        ui,
                        "reference-value",
                        "Reference value",
                        "Reference value",
                        &s.level,
                        |b, t| {
                            if let Some(s) = &mut b.selection {
                                s.level = t;
                            }
                        },
                    );
                    quiet(ui, "Add line")
                        .key("add-reference")
                        .disabled(level.is_none() || s.notes.len() >= 8)
                        .on_click(on(move |b| {
                            if let (Some(s), Some(v)) = (&mut b.selection, level) {
                                s.annotate(Annotation::Reference(v));
                            }
                        }));
                });
            });
    }
}
