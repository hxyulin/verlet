//! The A/B interval on the board: where it starts, its guides on each
//! chart, the strip above the charts and the table with every metric.
use super::{Board, Host, Ui, Viewport, unit};
use crate::{
    Side,
    history::{History, Sample},
    layout::{Chart, ChartId, Edit, SignalId, Trace},
    measure::{Annotation, Focus, Marker, Metric, Selection, Stats, compact, decimal},
    plot::{Guides, Plot, Window, visible},
    style::{cursor_button, grow, heading, ink, line, mono, quiet, row_button, small, spacer},
};
use rxui::{
    ButtonVariant, Element, IntoElement, KeyInput, KeyboardKey, Overlay, TextChangeEvent,
    TextOverflow, Theme, ThemeColor as C, column, modal, text_input,
};
use std::collections::HashMap;

fn reading(sample: Option<&Sample>) -> String {
    sample.map_or_else(
        || "—".into(),
        |s| format!("{} @ {} µs", compact(s.value), s.time_us),
    )
}

fn marker_button<V: Host>(
    cx: &Ui<'_, '_, V>,
    m: Marker,
    text: String,
    key: &str,
    selected: bool,
) -> Element {
    quiet(text)
        .key(key.to_owned())
        .height(24.)
        .padding_x(5.)
        .variant(if selected {
            ButtonVariant::Default
        } else {
            ButtonVariant::Quiet
        })
        .on_click(cx.on(move |board, _| {
            if let Some(s) = &mut board.selection {
                s.marker = (!selected).then_some(m);
            }
        }))
}

impl Board {
    fn traces<'a>(&self, c: &'a Chart) -> impl Iterator<Item = &'a Trace> {
        c.traces.iter().filter(move |t| c.visible(t))
    }

    /// Measure the first trace with finite samples in its window, or the
    /// `target` trace. `press` puts both cursors at one source time and
    /// drags the second. The host pauses first.
    pub fn start_measure(&mut self, target: Option<(ChartId, SignalId)>, press: Option<u64>) {
        self.cursor = None;
        self.menu = None;
        match self.start(target, press) {
            Some(selection) => {
                self.error = None;
                self.selection = Some(selection);
            }
            None => self.error = Some("No finite samples in this window".into()),
        }
    }

    fn start(&self, target: Option<(ChartId, SignalId)>, press: Option<u64>) -> Option<Selection> {
        for c in self.shown() {
            if target.is_some_and(|(id, _)| id != c.id) {
                continue;
            }
            let window = self.viewport(c.clock).window;
            for t in self.traces(c) {
                if target.is_some_and(|(_, signal)| signal != t.signal) {
                    continue;
                }
                if !visible(&self.data(t.signal, window), window)
                    .iter()
                    .any(|e| e.finite().is_some())
                {
                    continue;
                }
                // One observation beyond each edge resolves a cursor there.
                let mut inputs = HashMap::new();
                for other in self.shown().filter(|o| o.clock == c.clock) {
                    for trace in self.traces(other) {
                        inputs.entry(trace.signal).or_insert_with(|| {
                            History::Raw(
                                self.tracks
                                    .measure_history(self.track(trace.signal), window),
                            )
                        });
                    }
                }
                let focus = Focus {
                    chart: c.id,
                    signal: t.signal,
                    clock: c.clock,
                    isolated: None,
                };
                if let Some(s) = Selection::start(focus, inputs, window, press) {
                    return Some(s);
                }
            }
        }
        None
    }

    pub(super) fn end_drag(&mut self) {
        if let Some(s) = &mut self.selection {
            s.release();
        }
    }

    pub(super) fn linked(&self, c: &Chart) -> Option<&Selection> {
        self.selection.as_ref().filter(|s| s.focus.clock == c.clock)
    }

    pub(super) fn guides(&self, c: &Chart, plot: &Plot, theme: &Theme) -> Option<Guides> {
        let s = self.linked(c)?;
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
                        guides.levels.push((level(axis, v), theme.color(C::Text)));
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
    pub(super) fn pins<V: Host>(
        &self,
        c: &Chart,
        view: Viewport,
        cx: &Ui<'_, '_, V>,
    ) -> Option<Element> {
        let theme = cx.theme();
        let window = view.window;
        let mut bar = line().scroll_x().height(24.).fill_width().flex_shrink(0.);
        let mut any = false;
        for t in self.traces(c).filter(|t| !t.pins.is_empty()) {
            let stats = self
                .linked(c)
                .and_then(|s| s.stats(t.signal))
                .unwrap_or_else(|| {
                    Stats::calculate(&self.data(t.signal, window), [window.start, window.at(1.)])
                });
            bar = bar.child(
                small(self.trace_label(t))
                    .color(t.color.ink(&theme))
                    .flex_shrink(0.),
            );
            for &metric in &t.pins {
                bar = bar.child(
                    quiet(format!("{} {}", metric.label(), stats.read(metric)))
                        .key(format!("pinned-{}-{}-{metric:?}", c.id.0, t.signal))
                        .padding_x(3.)
                        .height(23.)
                        .flex_shrink(0.)
                        .accessibility_label(format!("Unpin {}", metric.label()))
                        .on_click(cx.edit(Edit::Pin(c.id, t.signal, metric))),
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
        if let Some(s) = self.linked(c) {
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
                        .color(t.color.ink(&theme))
                        .height(23.)
                        .flex_shrink(0.)
                        .key(format!("note-{}-{index}", c.id.0))
                        .accessibility_label(format!("Remove {}", note.name))
                        .on_click(cx.on(move |board, _| {
                            if let Some(s) = &mut board.selection
                                && index < s.notes.len()
                            {
                                s.notes.remove(index);
                            }
                        })),
                );
                any = true;
            }
        }
        any.then_some(bar)
    }

    fn title(&self, t: &Trace) -> String {
        format!("{}   {}", self.trace_label(t), unit(t))
    }

    fn focused(&self, s: &Selection) -> Option<&Trace> {
        self.layout
            .charts
            .iter()
            .find(|c| c.id == s.focus.chart)?
            .traces
            .iter()
            .find(|t| t.signal == s.focus.signal)
    }

    pub(super) fn strip<V: Host>(&self, s: &Selection, cx: &Ui<'_, '_, V>) -> Element {
        let theme = cx.theme();
        let (Some(t), Some(stats)) = (self.focused(s), s.stats(s.focus.signal)) else {
            return column();
        };
        let [a, b] = s.at;
        let dt = i128::from(b) - i128::from(a);
        let mut controls = line().gap(5.).fill_width().child(grow(
            small(self.title(t))
                .color(t.color.ink(&theme))
                .text_overflow(TextOverflow::Ellipsis),
        ));
        for (i, label) in ["A", "B"].into_iter().enumerate() {
            controls = controls
                .child(
                    cursor_button(label, ink(i * 2, &theme), s.active == i)
                        .on_key_down(cx.on(move |board, e: &KeyInput| {
                            if let Some(s) = &mut board.selection
                                && matches!(
                                    e.event.key,
                                    KeyboardKey::ArrowLeft | KeyboardKey::ArrowRight
                                )
                            {
                                s.active = i;
                                s.step(e.event.key == KeyboardKey::ArrowRight);
                                e.prevent_default();
                            }
                        }))
                        .on_click(cx.on(move |board, _| {
                            if let Some(s) = &mut board.selection {
                                s.active = i;
                            }
                        })),
                )
                .child(mono(format!("{} µs", s.at[i])).flex_shrink(0.));
        }
        controls = controls
            .child(
                quiet("Frequency…")
                    .accessibility_label("Frequency and spectrum between A and B")
                    .key("analyze-range")
                    .height(24.)
                    .flex_shrink(0.)
                    .on_click(cx.on(|board, _| board.analyze(None))),
            )
            .child(
                quiet("More…")
                    .key("measure-more")
                    .height(24.)
                    .flex_shrink(0.)
                    .on_click(cx.on(|board, _| {
                        if let Some(s) = &mut board.selection {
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
            .key("measure-strip")
            .child(controls.scroll_x())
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

    pub(super) fn details<V: Host>(&self, s: &Selection, cx: &Ui<'_, '_, V>) -> Overlay {
        let theme = cx.theme();
        fn close(board: &mut Board) {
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
        let mut content = column().gap(8.).fill_width().padding(10.).child(
            line()
                .fill_width()
                .child(heading("Measurements").font_size(16.))
                .child(spacer())
                .child(small(format!("Cursor reciprocal   {reciprocal}")))
                .child(
                    quiet("Close")
                        .key("close-measures")
                        .on_click(cx.on(|board, _| close(board))),
                ),
        );
        let stats = s.stats(s.focus.signal).unwrap_or_default();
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
        for c in self.shown().filter(|c| c.clock == s.focus.clock) {
            for t in self.traces(c) {
                let (id, signal) = (c.id, t.signal);
                let Some(summary) = s.stats(signal) else {
                    continue;
                };
                let mut metrics = line().gap(3.).height(52.).fill_width().scroll_x();
                for metric in Metric::ALL {
                    let pinned = t.pins.contains(&metric);
                    let value = summary.read(metric);
                    let label = metric.label();
                    let cell = row_button(
                        45.,
                        column()
                            .fill_width()
                            .gap(3.)
                            .child(small(label).color(if pinned { C::Focus } else { C::TextMuted }))
                            .child(mono(&value).color(C::Text)),
                    )
                    .key(format!("pin-{}-{signal}-{metric:?}", id.0))
                    .accessibility_label(format!(
                        "{} {label} {value}",
                        if pinned { "Unpin" } else { "Pin" }
                    ))
                    .background(if pinned { C::RowSelected } else { C::Surface })
                    .radius(4.)
                    .padding_x(6.)
                    .min_width(93.)
                    .flex_grow(1.)
                    .flex_shrink(0.)
                    // Pinning keeps the table open to pin another metric.
                    .on_click(cx.on(move |board, _| {
                        let _ = board.edit(Edit::Pin(id, signal, metric));
                    }));
                    let extreme = match metric {
                        Metric::Min => summary.min,
                        Metric::Max => summary.max,
                        _ => None,
                    };
                    metrics = metrics.child(match extreme {
                        Some(sample) => rxui::tooltip(
                            cx.cx,
                            cell,
                            format!("{} @ {} µs", sample.value, sample.time_us),
                        ),
                        None => cell,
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
                                        .color(t.color.ink(&theme))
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
                    .on_change(cx.on(|board, e: &TextChangeEvent| {
                        if let Some(s) = &mut board.selection {
                            s.name = e.value.clone();
                        }
                    }))
                    .into_element(),
            ))
            .child(
                quiet(if s.active == 0 { "Mark A" } else { "Mark B" })
                    .key("mark-point")
                    .disabled(point.is_none() || s.notes.len() >= 8)
                    .on_click(cx.on(move |board, _| {
                        if let (Some(s), Some(p)) = (&mut board.selection, &point) {
                            s.annotate(Annotation::Point(*p));
                        }
                    })),
            )
            .child(grow(
                text_input(s.level.clone())
                    .accessibility_label("Reference value")
                    .key("reference-value")
                    .placeholder("Reference value")
                    .on_change(cx.on(|board, e: &TextChangeEvent| {
                        if let Some(s) = &mut board.selection {
                            s.level = e.value.clone();
                        }
                    }))
                    .into_element(),
            ))
            .child(
                quiet("Add line")
                    .key("add-reference")
                    .disabled(level.is_none() || s.notes.len() >= 8)
                    .on_click(cx.on(move |board, _| {
                        if let (Some(s), Some(v)) = (&mut board.selection, &level) {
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
        .on_dismiss(cx.on(|board, _| close(board)))
    }

    /// The window of an interval, for the analysis of what it holds.
    pub(super) fn interval(s: &Selection) -> Window {
        let [a, b] = s.at;
        Window {
            start: a.min(b),
            span: a.abs_diff(b),
        }
    }
}
