use super::{
    Board, C, Chart, ChartId, Desk, Edit, Side, SignalId, Trace, Ui, Viewport, grow, heading, ink,
    line, mono, quiet, small, spacer, trace_ink, unit,
};
use crate::history::{History, Sample};
use crate::{
    measure::{Annotation, Focus, Marker, Metric, Selection, Stats, compact, decimal},
    plot::{Guides, Plot, Window},
};
use rxui::{
    ButtonVariant, Element, IntoElement, KeyInput, KeyboardKey, Overlay, TextChangeEvent,
    TextOverflow, column, modal, text_input,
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

fn marker_button(cx: Ui<'_, '_>, m: Marker, text: String, key: &str, selected: bool) -> Element {
    quiet(text)
        .key(key.to_owned())
        .height(24.)
        .padding_x(5.)
        .variant(if selected {
            ButtonVariant::Default
        } else {
            ButtonVariant::Quiet
        })
        .on_click(cx.listener(move |app, _, _| {
            if let Some(s) = &mut app.charts().selection {
                s.marker = (!selected).then_some(m);
            }
        }))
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

    pub(super) fn guides(
        self,
        c: &'a Chart,
        view: Viewport,
        plot: &Plot,
        cx: Ui<'_, '_>,
    ) -> Option<Guides> {
        let s = self.linked(c, view)?;
        let mut guides = Guides {
            at: s.at,
            active: s.active,
            colors: [ink(0, cx), ink(2, cx)],
            points: vec![],
            levels: vec![],
        };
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
                    let axis = if t.side == Side::Left {
                        plot.left
                    } else {
                        plot.right
                    };
                    if let Some(y) = value.number(axis.base) {
                        guides.levels.push((
                            ((axis.high - y) / (axis.high - axis.low)) as f32,
                            trace_ink(t.color, cx),
                        ));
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
                    let axis = if t.side == Side::Left {
                        plot.left
                    } else {
                        plot.right
                    };
                    if let Some(v) = stats.midrange(axis.base) {
                        guides.levels.push((
                            ((axis.high - v) / (axis.high - axis.low)) as f32,
                            cx.theme().color(C::Text),
                        ));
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

    pub(super) fn pins(self, c: &'a Chart, view: Viewport, cx: Ui<'_, '_>) -> Option<Element> {
        let mut bar = line().scroll_x().height(24.).fill_width().flex_shrink(0.);
        let mut any = false;
        for t in self.traces(c).filter(|t| !t.pins.is_empty()) {
            let stats = self
                .linked(c, view)
                .and_then(|s| s.stats(t.signal))
                .unwrap_or_else(|| {
                    let data = self.history(t.signal, view.window);
                    Stats::calculate(&data, [view.window.start, view.window.at(1.)])
                });
            let name = self.trace_label(t);
            bar = bar.child(small(name).color(trace_ink(t.color, cx)).flex_shrink(0.));
            for &metric in &t.pins {
                let id = c.id;
                let signal = t.signal;
                bar = bar.child(
                    quiet(format!("{} {}", metric.label(), stats.read(metric)))
                        .padding_x(3.)
                        .height(23.)
                        .flex_shrink(0.)
                        .accessibility_label(format!("Unpin {}", metric.label()))
                        .on_click(cx.listener(move |app, _, _| {
                            app.edit_chart(Edit::Pin(id, signal, metric))
                        })),
                );
            }
            if stats.partial {
                bar = bar
                    .child(
                        rxui::icon(rxui::Icon::TRIANGLE_ALERT)
                            .size(14., 14.)
                            .color(C::Warning),
                    )
                    .child(small("Partial").color(C::Warning));
            }
            any = true;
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
                bar = bar.child(
                    quiet(format!("{}  {value}  ×", note.name))
                        .color(trace_ink(t.color, cx))
                        .height(23.)
                        .flex_shrink(0.)
                        .key(format!("note-{}-{index}", c.id.0))
                        .accessibility_label(format!("Remove {}", note.name))
                        .on_click(cx.listener(move |app, _, _| {
                            if let Some(s) = &mut app.charts().selection {
                                s.notes.remove(index);
                            }
                        })),
                );
                any = true;
            }
        }
        any.then_some(bar)
    }

    pub(super) fn title(self, t: &Trace) -> String {
        let name = self.trace_label(t);
        format!("{name}   {}", unit(t))
    }

    pub(super) fn strip(self, s: &Selection, cx: Ui<'_, '_>) -> Element {
        let id = s.focus.signal;
        let t = self
            .charts()
            .list()
            .iter()
            .find(|c| c.id == s.focus.chart)
            .and_then(|c| c.traces.iter().find(|t| t.signal == id))
            .unwrap();
        let stats = s.stats(id).unwrap();
        let [a, b] = s.at;
        let dt = i128::from(b) - i128::from(a);
        let mut controls = line().gap(5.).fill_width().child(grow(
            small(self.title(t))
                .color(trace_ink(t.color, cx))
                .text_overflow(TextOverflow::Ellipsis),
        ));
        for (i, label) in ["A", "B"].into_iter().enumerate() {
            controls = controls
                .child(
                    quiet(label)
                        .key(format!("handle-{label}"))
                        .variant(if s.active == i {
                            ButtonVariant::Default
                        } else {
                            ButtonVariant::Quiet
                        })
                        .color(ink(i * 2, cx))
                        .height(24.)
                        .width(30.)
                        .on_key_down(cx.listener(move |app, e: &KeyInput, _| {
                            if let Some(s) = &mut app.charts().selection
                                && matches!(
                                    e.event.key,
                                    KeyboardKey::ArrowLeft | KeyboardKey::ArrowRight
                                )
                            {
                                s.active = i;
                                s.step(e.event.key == KeyboardKey::ArrowRight);
                                app.charts().pinned = None;
                                e.prevent_default();
                            }
                        }))
                        .on_click(cx.listener(move |app, _, _| {
                            if let Some(s) = &mut app.charts().selection {
                                s.active = i;
                                app.charts().pinned = None;
                            }
                        })),
                )
                .child(mono(format!("{} µs", s.at[i])));
        }
        controls = controls
            .child(spacer())
            .child(
                quiet("Frequency…")
                    .accessibility_label("Frequency and spectrum between A and B")
                    .key("analyze-range")
                    .height(24.)
                    .on_click(cx.listener(|app, _, cx| app.analyze(None, cx))),
            )
            .child(
                quiet("More…")
                    .key("measure-more")
                    .height(24.)
                    .on_click(cx.listener(|app, _, _| {
                        if let Some(s) = &mut app.charts().selection {
                            s.more = true;
                        }
                    })),
            );
        let mut metrics = line()
            .height(27.)
            .gap(7.)
            .fill_width()
            .scroll_x()
            .child(mono(format!("Δt {dt} µs   Δy {}", stats.delta())).flex_shrink(0.));
        for (metric, m, key) in [
            (Metric::Min, Marker::Min, "minimum"),
            (Metric::Max, Marker::Max, "maximum"),
        ] {
            metrics = metrics.child(
                marker_button(
                    cx,
                    m,
                    format!("{} {}", metric.label(), stats.read(metric)),
                    key,
                    s.marker == Some(m),
                )
                .flex_shrink(0.),
            );
        }
        metrics = metrics.child(mono(format!("Mean {}", stats.read(Metric::Mean))).flex_shrink(0.));
        let status = match s.marker {
            Some(Marker::Min) => format!("Min   {}", reading(stats.min.as_ref())),
            Some(Marker::Max) => format!("Max   {}", reading(stats.max.as_ref())),
            Some(Marker::Middle) => format!("Midpoint   {}", reading(stats.middle.as_ref())),
            Some(Marker::Midrange) => format!("Midrange   {}", stats.read(Metric::Midrange)),
            None => format!(
                "A   {}     B   {}",
                reading(stats.ends[0].as_ref()),
                reading(stats.ends[1].as_ref())
            ),
        };
        column()
            .fill_width()
            .padding_x(16.)
            .padding_y(4.)
            .background(C::Surface)
            .flex_shrink(0.)
            .child(controls)
            .child(metrics)
            .child(
                line()
                    .height(20.)
                    .fill_width()
                    .scroll_x()
                    .child(
                        small(stats.coverage())
                            .flex_shrink(0.)
                            .color(if stats.partial {
                                C::Warning
                            } else {
                                C::TextMuted
                            }),
                    )
                    .child(small(status).flex_shrink(0.)),
            )
    }

    pub(super) fn details(self, s: &Selection, cx: Ui<'_, '_>) -> Overlay {
        let [a, b] = s.at;
        let reciprocal = if a == b {
            "—".into()
        } else {
            format!("{} Hz", decimal(1e6 / a.abs_diff(b) as f64))
        };
        let mut content = column().gap(8.).fill_width().padding(10.).child(
            crate::view::dialog_header()
                .child(heading("Measurements").font_size(16.))
                .child(spacer())
                .child(small(format!("Cursor reciprocal   {reciprocal}")))
                .child(quiet("Close").key("close-measures").on_click(
                    cx.listener(|app, _, _| app.charts().selection.as_mut().unwrap().more = false),
                )),
        );
        let stats = s.stats(s.focus.signal).unwrap();
        content = content.child(
            line()
                .fill_width()
                .child(marker_button(
                    cx,
                    Marker::Middle,
                    format!("Midpoint   {}", reading(stats.middle.as_ref())),
                    "midpoint",
                    s.marker == Some(Marker::Middle),
                ))
                .child(marker_button(
                    cx,
                    Marker::Midrange,
                    format!("Midrange   {}", stats.read(Metric::Midrange)),
                    "midrange",
                    s.marker == Some(Marker::Midrange),
                )),
        );
        let mut table = column().gap(6.).fill_width().max_height(320.).scroll_y();
        for (label, at) in [("A", a), ("B", b)] {
            for input in s.focused().matched_inputs(at) {
                table = table.child(
                    mono(format!("{label}  {at} µs   ·   {input}"))
                        .flex_shrink(0.)
                        .selectable(true),
                );
            }
        }
        let group = self.viewport(s.focus.clock);
        for c in self.shown().filter(|c| {
            c.clock == s.focus.clock && self.chart_view(c, group).isolated == s.focus.isolated
        }) {
            for t in self.traces(c) {
                let signal = t.signal;
                let id = c.id;
                let Some(summary) = s.stats(signal) else {
                    continue;
                };
                let mut metrics = line().gap(3.).height(52.).fill_width().scroll_x();
                for metric in Metric::ALL {
                    let pinned = t.pins.contains(&metric);
                    let value = summary.read(metric);
                    let label = metric.label();
                    let cell = rxui::button(
                        column()
                            .fill_width()
                            .gap(3.)
                            .child(small(label).color(if pinned { C::Focus } else { C::TextMuted }))
                            .child(mono(&value).color(C::Text)),
                    )
                    .key(format!("pin-{}-{}-{:?}", id.0, signal, metric))
                    .accessibility_label(format!(
                        "{} {label} {value}",
                        if pinned { "Unpin" } else { "Pin" }
                    ))
                    .variant(ButtonVariant::Quiet)
                    .background(if pinned { C::RowSelected } else { C::Surface })
                    .radius(4.)
                    .padding_x(6.)
                    .padding_y(4.)
                    .height(45.)
                    .min_width(93.)
                    .flex_grow(1.)
                    .flex_shrink(0.)
                    .on_click(
                        cx.listener(move |app, _, _| app.edit_chart(Edit::Pin(id, signal, metric))),
                    );
                    let extreme = match metric {
                        Metric::Min => summary.min,
                        Metric::Max => summary.max,
                        _ => None,
                    };
                    metrics = metrics.child(if let Some(sample) = extreme {
                        rxui::tooltip(
                            cx,
                            cell,
                            format!("{} @ {} µs", sample.value, sample.time_us),
                        )
                    } else {
                        cell
                    });
                }
                table = table.child(
                    column()
                        .fill_width()
                        .flex_shrink(0.)
                        .border_top(1.)
                        .border_color(C::Border)
                        .padding_y(4.)
                        .child(
                            line()
                                .height(22.)
                                .fill_width()
                                .child(
                                    heading(self.title(t))
                                        .color(trace_ink(t.color, cx))
                                        .max_width(360.)
                                        .text_overflow(TextOverflow::Ellipsis),
                                )
                                .child(
                                    small(c.name())
                                        .max_width(200.)
                                        .text_overflow(TextOverflow::Ellipsis),
                                )
                                .child(spacer())
                                .child(small(summary.coverage())),
                        )
                        .child(metrics)
                        .child(
                            mono(format!(
                                "A   {}     B   {}     Δy   {}",
                                reading(summary.ends[0].as_ref()),
                                reading(summary.ends[1].as_ref()),
                                summary.delta()
                            ))
                            .color(C::TextMuted)
                            .selectable(true),
                        ),
                );
            }
        }
        let point = stats.ends[s.active];
        let level = s.reference();
        let annotations = line()
            .fill_width()
            .child(grow(
                text_input(s.name.clone())
                    .accessibility_label("Marker name")
                    .key("marker-name")
                    .placeholder("Marker name")
                    .on_change(cx.listener(|app, e: &TextChangeEvent, _| {
                        if let Some(s) = &mut app.charts().selection {
                            s.name = e.value.clone();
                        }
                    }))
                    .into_element(),
            ))
            .child(
                quiet(if s.active == 0 { "Mark A" } else { "Mark B" })
                    .key("mark-point")
                    .disabled(point.is_none() || s.notes.len() >= 8)
                    .on_click(cx.listener(move |app, _, _| {
                        if let (Some(s), Some(p)) = (&mut app.charts().selection, &point) {
                            s.annotate(Annotation::Point(*p));
                        }
                    })),
            )
            .child(grow(
                text_input(s.level.clone())
                    .accessibility_label("Reference value")
                    .key("reference-value")
                    .placeholder("Reference value")
                    .on_change(cx.listener(|app, e: &TextChangeEvent, _| {
                        if let Some(s) = &mut app.charts().selection {
                            s.level = e.value.clone();
                        }
                    }))
                    .into_element(),
            ))
            .child(
                quiet("Add line")
                    .key("add-reference")
                    .disabled(level.is_none() || s.notes.len() >= 8)
                    .on_click(cx.listener(move |app, _, _| {
                        if let (Some(s), Some(v)) = (&mut app.charts().selection, &level) {
                            s.annotate(Annotation::Reference(*v));
                        }
                    })),
            );
        modal(
            content
                .child(table)
                .child(small("Select a metric to pin it below its chart."))
                .child(annotations),
        )
        .width(840.)
        .accessibility_label("Measurements")
        .key("measurements")
        .on_dismiss(cx.listener(|app, _, _| {
            if let Some(s) = &mut app.charts().selection {
                s.more = false;
            }
        }))
    }
}
