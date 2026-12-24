//! Discrete signals on the same source windows and selected time as the charts.
use super::{
    Board, C, Desk, SignalId, Ui, Viewport, fraction, grow, heading, ink, line, mono, panel, quiet,
    small, spacer, ticks,
};
use crate::{
    measure::decimal,
    media::Search,
    model::MAX_ROWS,
    plot::{Ribbon, Window},
    states::{Input, Kind, Reading, Timeline, is_state},
};
use rxui::{
    Context, Element, Icon, IntoElement, KeyInput, KeyboardKey, PointerInput, ScrollHandle,
    TextAlign, TextOverflow, column, custom, icon_button, row, taffy::prelude::JustifyContent,
    virtual_list,
};
use std::sync::Arc;
use verlet_core::{ClockSource, Descriptor};
use verlet_ui::history::Scalar;
use verlet_ui::style::row_button;
use web_time::Instant;

const ROW: f32 = 24.;

/// Exact to the microsecond.
fn duration(us: u64) -> String {
    match us {
        0..1_000 => format!("{us} µs"),
        1_000..1_000_000 => format!("{} ms", decimal(us as f64 / 1e3)),
        _ => format!("{} s", decimal(us as f64 / 1e6)),
    }
}

fn instant(us: Option<u64>) -> String {
    us.map_or_else(|| "—".into(), |us| format!("{us} µs"))
}

impl Desk {
    /// Hold one instant. Seeking a recording also moves its playhead there.
    fn pin(&mut self, raw: usize, clock: ClockSource, us: u64, seek: bool) {
        if self.media.selected.is_some() {
            let p = self.playback();
            let now = Instant::now();
            if seek {
                p.seek_source(raw, us);
            } else if p.playing(now) {
                p.seek(p.position(now));
            }
        } else {
            self.active().work.reveal(clock, us);
        }
        let charts = self.charts();
        charts.cursor = None;
        charts.pinned = Some((clock, us));
        charts.states.focus = Some(SignalId::Raw(raw));
        charts.states.note = None;
    }

    fn step_change(&mut self, raw: usize, forward: bool, cx: &mut Context<'_, Self>) {
        let board = self.chart_board();
        let clock = board.state_clock(raw);
        let from = board.settled_time(clock).unwrap_or_default();
        let found = match board {
            Board::Live(_) => board
                .timeline(raw)
                .change(from, forward)
                .map_or(Search::End, Search::Found),
            Board::Replay(p, _) => p.find_change(raw, from, forward),
        };
        let note = match found {
            Search::Found(us) => {
                self.pin(raw, clock, us, true);
                None
            }
            Search::Partial(us) => {
                self.pin(raw, clock, us, true);
                Some("No change in 50,000 observations. Step again to continue.")
            }
            Search::End if forward => Some("No later change"),
            Search::End => Some("No earlier change"),
        };
        let states = &mut self.charts().states;
        states.focus = Some(SignalId::Raw(raw));
        states.note = note.map(Into::into);
        self.show_pinned(raw, cx);
    }

    fn show_pinned(&mut self, raw: usize, cx: &mut Context<'_, Self>) {
        let board = self.chart_board();
        let timeline = board.timeline(raw);
        let pinned = board.pinned(board.state_clock(raw));
        let Some(index) = timeline.marks().rev().position(|s| Some(s.at) == pinned) else {
            return;
        };
        // The list is absent until the first frame of this page.
        let _ = self
            .changes
            .scroll_to(cx, [0., index.saturating_sub(2) as f32 * ROW]);
    }
}

impl<'a> Board<'a> {
    fn state_clock(self, raw: usize) -> ClockSource {
        match self {
            Self::Live(w) => w.row(raw).expect("watched state").clock,
            Self::Replay(p, _) => p.source(raw).clock,
        }
    }

    fn state_rate(self, raw: usize) -> u32 {
        match self {
            Self::Live(w) => w.row(raw).expect("watched state").options.rate_hz,
            Self::Replay(p, _) => p.recording.streams()[p.tracks[raw].stream].rate_hz,
        }
    }

    /// Live tabs list their watches. A recording lists up to 32 fields that
    /// match the browser search, and the total that match.
    pub(super) fn state_signals(self) -> (Vec<usize>, usize) {
        let mut signals: Vec<_> = match self {
            Self::Live(w) => w
                .rows
                .iter()
                .map(|r| r.node)
                .filter(|&i| {
                    let signal = w.nodes[i].signal.as_ref();
                    signal.is_some_and(|s| is_state(&s.descriptor))
                })
                .collect(),
            Self::Replay(p, _) => {
                let query = p.search.to_lowercase();
                p.tracks
                    .iter()
                    .enumerate()
                    .filter(|(_, t)| is_state(&t.descriptor) && t.matches(&query))
                    .map(|(i, _)| i)
                    .collect()
            }
        };
        let total = signals.len();
        signals.truncate(MAX_ROWS);
        (signals, total)
    }

    /// Everything retained for a live watch, or the visible window of a
    /// recording with one neighboring observation on each side.
    pub(super) fn timeline(self, raw: usize) -> Arc<Timeline> {
        let states = &self.charts().states;
        match self {
            Self::Live(w) => {
                let data = w.row(raw).expect("watched state").visible();
                states.timeline(raw, Input::Live(data.clone()), || data.events.clone())
            }
            Self::Replay(p, _) => {
                let window = self.viewport(self.state_clock(raw)).window;
                states.timeline(raw, Input::Replay(window), || {
                    p.measure_history(&p.tracks[raw], window).events
                })
            }
        }
    }

    fn state_picker(w: &crate::model::Workspace, cx: Ui<'_, '_>) -> Element {
        const PAGE: usize = 5;
        let states = &w.charts.states;
        let query = states.query.trim().to_lowercase();
        let matches = w.subscriptions(&query, states.offset, PAGE + 1, None, is_state);
        let more = matches.len() > PAGE;
        let mut picker = column()
            .fill_width()
            .max_width(440.)
            .gap(8.)
            .flex_shrink(0.)
            .child(heading("Watch a state change over time"))
            .child(small(
                "Each row shows when a value changed and how long it stayed there.",
            ))
            .child(small(
                "Choose a boolean or a unitless integer, such as a mode or fault code.",
            ));
        if more || states.offset > 0 || !states.query.is_empty() {
            picker = picker.child(
                rxui::text_input(states.query.clone())
                    .fill_width()
                    .key("find-state")
                    .accessibility_label("Find a state")
                    .placeholder("Find a state")
                    .on_change(cx.listener(|app, e: &rxui::TextChangeEvent, _| {
                        let states = &mut app.charts().states;
                        states.query = e.value.clone();
                        states.offset = 0;
                    })),
            );
        }
        if matches.is_empty() {
            picker = picker.child(
                small(if query.is_empty() && states.offset == 0 {
                    "This session has no watchable state signals yet."
                } else {
                    "No matching states."
                })
                .color(C::TextMuted),
            );
        }
        for (i, at) in matches.into_iter().take(PAGE).enumerate() {
            let Some(name) = w.tree_index().path(&at) else {
                continue;
            };
            let watched = w.signal_slot(&at).and_then(|s| w.row(s)).is_some();
            let label = if watched { "Watching" } else { "Watch" };
            picker = picker.child(
                line()
                    .fill_width()
                    .gap(8.)
                    .child(grow(
                        mono(crate::view::breakable(&name))
                            .key(format!("state-name-{i}"))
                            .accessibility_label(name.clone()),
                    ))
                    .child(
                        verlet_ui::style::compact_button(label)
                            .key(format!("watch-state-{i}"))
                            .accessibility_label(format!("{label} {name}"))
                            .disabled(watched)
                            .on_click(cx.listener(move |app, _, _| {
                                let tab = app.active();
                                if !tab.connected {
                                    tab.error = Some("Reconnect to watch a state.".into());
                                    return;
                                }
                                let Some(slot) = tab.work.ensure_signal(&at) else {
                                    tab.error = Some(
                                        "This state is no longer available. Choose another signal."
                                            .into(),
                                    );
                                    return;
                                };
                                tab.select(slot);
                                app.watch(slot, false);
                                if app.active().work.row(slot).is_some() {
                                    let states = &mut app.charts().states;
                                    states.focus = Some(SignalId::Raw(slot));
                                    states.adding = false;
                                    states.query.clear();
                                    states.offset = 0;
                                }
                            })),
                    ),
            );
        }
        if more || states.offset > 0 {
            picker = picker.child(
                line()
                    .fill_width()
                    .child(
                        quiet("Previous")
                            .key("states-previous")
                            .disabled(states.offset == 0)
                            .on_click(cx.listener(|app, _, _| {
                                let states = &mut app.charts().states;
                                states.offset = states.offset.saturating_sub(PAGE);
                            })),
                    )
                    .child(spacer())
                    .child(
                        quiet("Next")
                            .key("states-next")
                            .disabled(!more)
                            .on_click(cx.listener(|app, _, _| app.charts().states.offset += PAGE)),
                    ),
            );
        }
        if let Some(board) = &w.board {
            let label = if board.image.is_some() {
                "Watch a variable from the ELF…"
            } else {
                "Open an ELF or enter an address…"
            };
            picker = picker.child(
                line().child(rxui::tooltip(
                    cx,
                    verlet_ui::style::compact_button(label)
                        .key("states-symbols")
                        .on_click(cx.listener(|app, _, _| {
                            app.charts().states.adding = false;
                            app.browse_symbols();
                        })),
                    "Select a boolean or unitless integer in Symbols, then choose Watch.",
                )),
            );
        }
        grow(
            column()
                .fill_width()
                .padding(16.)
                .scroll_y()
                .align_items(rxui::taffy::prelude::AlignItems::CENTER)
                .child(picker),
        )
    }

    pub(super) fn states(
        self,
        cx: Ui<'_, '_>,
        toolbar: Element,
        changes: &ScrollHandle,
    ) -> Element {
        let (signals, total) = self.state_signals();
        let states = &self.charts().states;
        states.keep(&signals);
        let toolbar = if matches!(self, Self::Live(_)) && !signals.is_empty() {
            toolbar.child(
                quiet(if states.adding {
                    "Back to timeline"
                } else {
                    "+ State"
                })
                .key("add-state")
                .on_click(cx.listener(|app, _, _| {
                    let states = &mut app.charts().states;
                    states.adding = !states.adding;
                })),
            )
        } else {
            toolbar
        };
        let root = panel();
        if let Self::Live(w) = self
            && states.adding
        {
            return self.framed(cx, toolbar, root.child(Self::state_picker(w, cx)));
        }
        let Some(&first) = signals.first() else {
            let mut empty = grow(column().fill_width().gap(8.).padding_x(12.))
                .justify_content(JustifyContent::CENTER)
                .align_items(rxui::taffy::prelude::AlignItems::CENTER);
            match self {
                Self::Live(w) => {
                    return self.framed(cx, toolbar, root.child(Self::state_picker(w, cx)));
                }
                Self::Replay(p, _) if !p.search.is_empty() => {
                    empty = empty.child(heading("No states match the search")).child(
                        quiet("Clear search")
                            .key("states-clear")
                            .on_click(cx.listener(|app, _, _| app.playback().search.clear())),
                    );
                }
                Self::Replay(..) => {
                    empty = empty.child(heading("This recording has no state signals"))
                        .child(small("Watch a boolean or a unitless integer before starting a new recording."));
                }
            }
            return self.framed(cx, toolbar, root.child(empty));
        };
        let focus = states
            .focus
            .and_then(SignalId::raw)
            .filter(|raw| signals.contains(raw))
            .unwrap_or(first);
        let mut rows = column()
            .key("state-rows")
            .fill_width()
            .min_height(96.)
            .flex_shrink(1.)
            .padding_x(12.)
            .gap(3.)
            .scroll_y();
        for clock in [ClockSource::Target, ClockSource::Host] {
            let mut group = signals
                .iter()
                .copied()
                .filter(|&raw| self.state_clock(raw) == clock)
                .peekable();
            if group.peek().is_none() {
                continue;
            }
            let view = self.viewport(clock);
            let selected = self.selected_time(clock);
            let mut title = line()
                .fill_width()
                .height(26.)
                .flex_shrink(0.)
                .child(small(format!("{clock} clock")))
                .child(mono(instant(selected)).key(format!("selected-{clock}")));
            if self.pinned(clock).is_some() {
                title = title.child(
                    quiet("Unpin")
                        .key(format!("unpin-{clock}"))
                        .height(22.)
                        .on_click(cx.listener(|app, _, _| app.charts().pinned = None)),
                );
            }
            rows = rows.child(title);
            for raw in group {
                rows = rows.child(self.state_row(cx, raw, clock, view, selected, raw == focus));
            }
            rows = rows.child(
                ticks(view.window)
                    .padding_left(250.)
                    .height(18.)
                    .flex_shrink(0.),
            );
        }
        if total > signals.len() {
            rows = rows.child(small(format!(
                "{} of {total} states. Search to narrow the list.",
                signals.len()
            )));
        }
        let root = root
            .child(rows)
            .child(self.state_detail(cx, focus, changes));
        self.framed(cx, toolbar, root)
    }

    fn state_at(self, raw: usize, timeline: &Timeline, us: u64) -> Option<Reading> {
        if let Self::Replay(p, _) = self
            && !timeline.covers(us)
        {
            // Pins can survive a zoom and a dense window can hit the event cap.
            // Keep both neighbors so a change is still shown as an interval.
            let data = p.measure_history(&p.tracks[raw], Window { start: us, span: 1 });
            return Timeline::new(&data.events).at(us);
        }
        timeline.at(us)
    }

    fn state_row(
        self,
        cx: Ui<'_, '_>,
        raw: usize,
        clock: ClockSource,
        view: Viewport,
        selected: Option<u64>,
        focused: bool,
    ) -> Element {
        let id = SignalId::Raw(raw);
        let timeline = self.timeline(raw);
        let name = verlet_ui::style::name_button(self.label(id))
            .key(format!("state-name-{raw}"))
            .width(144.)
            .height(ROW)
            .padding_x(5.)
            .color(C::Text)
            .on_click(cx.listener(move |app, _, _| {
                let states = &mut app.charts().states;
                states.focus = Some(id);
                states.note = None;
            }));
        let name = if focused {
            name.background(C::RowSelectedInactive)
        } else {
            name
        };
        let display = |v| state_text(self.descriptor(id), v);
        let (text, color, detail) = match selected.and_then(|us| self.state_at(raw, &timeline, us))
        {
            Some(Reading::Held(v)) => (
                display(v),
                C::Text,
                v.variant(self.descriptor(id)).unwrap_or_default(),
            ),
            Some(Reading::Between(a, b)) => (
                format!("{} → {}", display(a), display(b)),
                C::TextMuted,
                "Changed between these samples".into(),
            ),
            Some(Reading::Gap) => ("Gap".into(), C::Warning, "No sample here".into()),
            Some(Reading::Last(v, us)) => {
                (display(v), C::TextMuted, format!("Last sample at {us} µs"))
            }
            None => ("—".into(), C::TextMuted, String::new()),
        };
        let value = mono(text)
            .key(format!("state-value-{raw}"))
            .width(90.)
            .color(color)
            .text_align(TextAlign::Right)
            .text_overflow(TextOverflow::Ellipsis);
        let value = if detail.is_empty() {
            value
        } else {
            rxui::tooltip(cx, value, detail)
        };
        line()
            .fill_width()
            .height(ROW + 4.)
            .flex_shrink(0.)
            .child(rxui::tooltip(cx, name, self.detail(id)))
            .child(value)
            .child(self.ribbon(cx, raw, clock, view, timeline))
    }

    fn ribbon(
        self,
        cx: Ui<'_, '_>,
        raw: usize,
        clock: ClockSource,
        view: Viewport,
        timeline: Arc<Timeline>,
    ) -> Element {
        let window = view.window;
        let text = cx.theme().color(C::Text);
        let mut marks = vec![];
        if let Some(s) = &self.charts().selection
            && s.focus.clock == clock
        {
            marks.extend([(s.at[0], ink(0, cx)), (s.at[1], ink(2, cx))]);
        }
        let hover = self
            .charts()
            .cursor
            .filter(|(c, _, isolated)| *c == clock && isolated.is_none())
            .map(|(_, x, _)| x);
        marks.extend(
            hover
                .map(|x| window.at(x))
                .or_else(|| self.pinned(clock))
                .or_else(|| view.playhead.filter(|_| marks.is_empty()))
                .map(|us| (us, text)),
        );
        let labels = labels(&timeline, window, self.descriptor(SignalId::Raw(raw)));
        let graph = grow(custom(Ribbon {
            timeline,
            window,
            inks: std::array::from_fn(|i| ink(i, cx)),
            warning: cx.theme().color(C::Warning),
            marks,
        }))
        .fill_height()
        .clip()
        .focusable(true)
        .key(format!("state-ribbon-{raw}"))
        .accessibility_label(format!("{} over time", self.label(SignalId::Raw(raw))));
        // Zoom, pan, hover and A/B drags follow the chart handlers. A click
        // without a drag pins the time, and arrows step between changes.
        let graph = self
            .interact(cx, graph, clock, view, hover, None)
            .on_key_down_capture(cx.listener(move |app, e: &KeyInput, cx| {
                match e.event.key {
                    KeyboardKey::ArrowLeft => app.step_change(raw, false, cx),
                    KeyboardKey::ArrowRight => app.step_change(raw, true, cx),
                    KeyboardKey::Escape if app.charts().pinned.is_some() => {
                        app.charts().pinned = None
                    }
                    _ => return,
                }
                e.prevent_default();
                e.stop_propagation();
            }))
            .on_pointer_up(cx.listener(move |app, e: &PointerInput, _| {
                app.end_drag();
                let moved = e.drag_delta().is_some_and(|d| d[0].abs() > 2.);
                let measuring = app
                    .charts()
                    .selection
                    .as_ref()
                    .is_some_and(|s| s.focus.clock == clock);
                if !moved && !measuring {
                    app.pin(raw, clock, window.at(fraction(e)), false);
                }
            }));
        let overlay = |left: f64| {
            row()
                .absolute()
                .inset(0.)
                .pointer_events(rxui::PointerEvents::None)
                .child(row().width_percent(left as f32).flex_shrink(0.))
        };
        grow(row().fill_height().clip())
            .child(graph)
            .children(labels.into_iter().map(|(left, width, text)| {
                overlay(left).child(
                    line()
                        .width_percent(width as f32)
                        .flex_shrink(0.)
                        .fill_height()
                        .padding_left(5.)
                        .clip()
                        .child(mono(text).font_size(11.)),
                )
            }))
    }

    fn state_detail(self, cx: Ui<'_, '_>, raw: usize, changes: &ScrollHandle) -> Element {
        let timeline = self.timeline(raw);
        let states = &self.charts().states;
        let clock = self.state_clock(raw);
        let mut header = line()
            .fill_width()
            .height(34.)
            .padding_x(12.)
            .flex_shrink(0.)
            .child(
                heading(self.label(SignalId::Raw(raw)))
                    .max_width(150.)
                    .text_overflow(TextOverflow::Ellipsis),
            )
            .child(small(format!("{} Hz requested", self.state_rate(raw))));
        if let Some(c) = timeline.cadence {
            header = header.child(rxui::tooltip(
                cx,
                small(format!("Interval {}", duration(c.median))).key("state-interval"),
                format!(
                    "Median of adjacent samples. Shortest {}",
                    duration(c.shortest)
                ),
            ));
            if c.longest > c.shortest {
                header = header.child(
                    quiet(format!("Longest {}", duration(c.longest)))
                        .key("longest-interval")
                        .height(ROW)
                        .padding_x(4.)
                        .on_click(cx.listener(move |app, _, _| {
                            app.pin(raw, clock, c.longest_at, true);
                        })),
                );
            }
        }
        if timeline.gaps > 0 {
            header = header.child(
                small(format!(
                    "{} missing in {} {}",
                    timeline.missing,
                    timeline.gaps,
                    if timeline.gaps == 1 { "gap" } else { "gaps" }
                ))
                .key("state-gaps")
                .color(C::Warning),
            );
        }
        header = header.child(spacer());
        if let Some(note) = &states.note {
            header = header.child(small(note.clone()).text_overflow(TextOverflow::Ellipsis));
        }
        for (icon, key, label, forward) in [
            (
                Icon::CHEVRON_LEFT,
                "previous-change",
                "Previous change",
                false,
            ),
            (Icon::CHEVRON_RIGHT, "next-change", "Next change", true),
        ] {
            header = header.child(rxui::tooltip(
                cx,
                icon_button(icon)
                    .key(key)
                    .accessibility_label(label)
                    .size(ROW, ROW)
                    .on_click(cx.listener(move |app, _, cx| app.step_change(raw, forward, cx))),
                label,
            ));
        }
        let columns = line()
            .fill_width()
            .height(ROW)
            .flex_shrink(0.)
            .padding_x(12.)
            .child(small("Change").width(150.))
            .child(small("Last before").width(150.))
            .child(small("First after").width(150.))
            .child(small("Held for"));
        let pinned = self.pinned(clock);
        // Newest first keeps the current state in view while live data arrives.
        let count = timeline.marks().len();
        let list = virtual_list(count, ROW, changes, cx, |i| {
            let mark = count - 1 - i;
            let span = timeline.marks().nth(mark).expect("listed change");
            let at = span.at;
            let [before, after] = timeline.bounds(mark);
            let (title, tone, held) = match &span.kind {
                Kind::Gap { count, reason } => {
                    (format!("Gap ×{count}"), C::Warning, reason.clone())
                }
                Kind::Change { from, to } => (
                    format!(
                        "{} → {}",
                        state_text(self.descriptor(SignalId::Raw(raw)), *from),
                        state_text(self.descriptor(SignalId::Raw(raw)), *to)
                    ),
                    C::Text,
                    match timeline.dwell(mark) {
                        Some((least, Some(most))) if least == most => duration(least),
                        Some((least, Some(most))) => {
                            format!("{} to {}", duration(least), duration(most))
                        }
                        Some((least, None)) => format!("at least {}", duration(least)),
                        None => String::new(),
                    },
                ),
                Kind::Held(_) => unreachable!("only changes and gaps are marked"),
            };
            let cell = |text: String| {
                mono(text)
                    .width(150.)
                    .flex_shrink(0.)
                    .text_overflow(TextOverflow::Ellipsis)
            };
            let item = row_button(
                ROW,
                line()
                    .fill_width()
                    .child(cell(title).color(tone))
                    .child(cell(instant(before)))
                    .child(cell(instant(after)))
                    .child(grow(
                        mono(held)
                            .color(C::TextMuted)
                            .text_overflow(TextOverflow::Ellipsis),
                    )),
            )
            .key(format!("mark-{at}"))
            .fill_width()
            .padding_x(12.)
            .on_click(cx.listener(move |app, _, cx| {
                app.pin(raw, clock, at, true);
                if app.media.selected.is_some() {
                    app.show_pinned(raw, cx);
                }
            }));
            if pinned == Some(at) {
                item.background(C::RowSelectedInactive)
            } else {
                item
            }
        });
        let mut detail = grow(column().fill_width())
            .min_height(140.)
            .border_top(1.)
            .border_color(C::Divider)
            .child(header)
            .child(columns);
        if count == 0 {
            detail = detail.child(small("No changes or gaps").padding(12.));
        }
        detail.child(list.into_element())
    }
}

#[cfg(test)]
mod tests;

// Keep the lanes compact. The value tooltip includes the raw tag.
fn state_text(d: &Descriptor, value: Scalar) -> String {
    if let (Some(table), Scalar::Integer(n)) = (&d.variants, value)
        && let Ok(tag) = i64::try_from(n)
    {
        return table
            .name(tag)
            .map_or_else(|| table.display(tag), str::to_owned);
    }
    value.to_string()
}

/// Values wide enough to print, as start and width fractions of the window.
fn labels(timeline: &Timeline, window: Window, descriptor: &Descriptor) -> Vec<(f64, f64, String)> {
    let x = |us: u64| us.saturating_sub(window.start) as f64 / window.span as f64;
    timeline
        .visible(window)
        .iter()
        .filter_map(|span| {
            let Kind::Held(value) = span.kind else {
                return None;
            };
            let (left, right) = (x(span.start), x(span.end).min(1.));
            // Bound the text layout work even for a value that changes often.
            if right - left < 0.04 {
                return None;
            }
            let text = state_text(descriptor, value);
            (right - left > 0.03 + 0.015 * text.len() as f64).then_some((left, right - left, text))
        })
        .collect()
}
