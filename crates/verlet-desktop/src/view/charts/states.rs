use super::*;
use crate::{
    measure::decimal,
    media::Search,
    model::MAX_ROWS,
    plot::{Ribbon, Window},
    states::{Input, Kind, Reading, Timeline, is_state},
};
use rxui::{Cx, ScrollHandle};
use std::sync::Arc;
use verlet_core::{ClockSource, Descriptor};
use verlet_ui::history::Scalar;
use web_time::Instant;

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
    fn step_change(&mut self, raw: usize, forward: bool, cx: &mut Cx<'_, Self>) {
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
    fn show_pinned(&mut self, raw: usize, _cx: &mut Cx<'_, Self>) {
        let board = self.chart_board();
        let timeline = board.timeline(raw);
        let pinned = board.pinned(board.state_clock(raw));
        let Some(index) = timeline.marks().rev().position(|s| Some(s.at) == pinned) else {
            return;
        };
        // The list is absent until the first frame of this page.
        self.changes
            .set_offset([0., index.saturating_sub(2) as f64 * 24.]);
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

const ROW: f32 = 24.;
impl Desk {
    pub(crate) fn page_states(&self, ui: &mut Ui<'_, Desk>) {
        if self.board().is_none() {
            return;
        }
        let b = self.chart_board();
        let (signals, total) = b.state_signals();
        let states = &b.charts().states;
        states.keep(&signals);
        if let Board::Live(w) = b {
            if !signals.is_empty() {
                quiet(
                    ui,
                    if states.adding {
                        "Back to timeline"
                    } else {
                        "+ State"
                    },
                )
                .key("add-state")
                .on_click(on(|b| b.states.adding = !b.states.adding));
            }
            if states.adding || signals.is_empty() {
                Board::state_picker(w, ui);
                return;
            }
        }
        let Some(&first) = signals.first() else {
            if matches!(b,Board::Replay(p,_) if !p.search.is_empty()) {
                heading(ui, "No states match the search");
                quiet(ui, "Clear search")
                    .key("states-clear")
                    .on_click(|app, cx| {
                        app.playback().search.clear();
                        cx.notify();
                    });
            } else {
                heading(ui, "This recording has no state signals");
            }
            return;
        };
        let focus = states
            .focus
            .and_then(SignalId::raw)
            .filter(|raw| signals.contains(raw))
            .unwrap_or(first);
        let pointer = ui.keep("state-hover", chart::Pointer::default);
        let groups = [ClockSource::Target, ClockSource::Host]
            .into_iter()
            .filter(|clock| signals.iter().any(|&raw| b.state_clock(raw) == *clock))
            .count();
        let height = groups as f32 * (26. + chart::LINE)
            + signals.len() as f32 * (ROW + 4.)
            + if total > signals.len() { ROW } else { 0. };
        ui.scroll()
            .key("state-rows")
            .min_height(96.)
            .max_height(height.max(96.))
            .fill()
            .show(|ui| {
                ui.column().fill_width().padding_x(12.).show(|ui| {
                    for clock in [ClockSource::Target, ClockSource::Host] {
                        let mut group = signals
                            .iter()
                            .copied()
                            .filter(|&raw| b.state_clock(raw) == clock)
                            .peekable();
                        if group.peek().is_none() {
                            continue;
                        }
                        line(ui).height(26.).fill_width().show(|ui| {
                            small(ui, format!("{clock} clock"));
                            let p = pointer.clone();
                            ui.part(move |app, ui| {
                                p.get();
                                if app.board().is_some() {
                                    mono(ui, instant(app.display_board().selected_time(clock)))
                                        .key(format!("selected-{clock}"));
                                }
                            });
                            if b.pinned(clock).is_some() {
                                quiet(ui, "Unpin")
                                    .key(format!("unpin-{clock}"))
                                    .on_click(on(|b| b.pinned = None));
                            }
                        });
                        for raw in group {
                            let pointer = pointer.clone();
                            ui.part(move |app, ui| {
                                if app.board().is_some() {
                                    let b = app.display_board();
                                    b.state_row(
                                        ui,
                                        raw,
                                        clock,
                                        b.viewport(clock),
                                        raw == focus,
                                        &pointer,
                                    );
                                }
                            })
                            .fill_width()
                            .height(ROW + 4.);
                        }
                        ui.row().fill_width().padding_left(246.).show(|ui| {
                            ui.part(move |app, ui| {
                                if app.board().is_some() {
                                    chart::ticks(ui, app.display_board().viewport(clock).window);
                                }
                            })
                            .fill_width();
                        });
                    }
                    if total > signals.len() {
                        small(
                            ui,
                            format!(
                                "{} of {total} states. Search to narrow the list.",
                                signals.len()
                            ),
                        );
                    }
                });
            });
        ui.part(move |app, ui| {
            if app.board().is_some() {
                app.display_board().state_detail(ui, focus, &app.changes);
            }
        })
        .fill()
        .min_height(140.);
    }
}
impl Board<'_> {
    fn state_picker(w: &Workspace, ui: &mut Ui<'_, Desk>) {
        const PAGE: usize = 5;
        let states = &w.charts.states;
        let query = states.query.trim().to_lowercase();
        let matches = w.subscriptions(&query, states.offset, PAGE + 1, None, is_state);
        let more = matches.len() > PAGE;
        ui.scroll().fill().show(|ui| {
            ui.column()
                .fill_width()
                .max_width(440.)
                .gap(8.)
                .padding(12.)
                .show(|ui| {
                    heading(ui, "Watch a state change over time");
                    small(
                        ui,
                        "Each row shows when a value changed and how long it stayed there.",
                    );
                    small(
                        ui,
                        "Choose a boolean or a unitless integer, such as a mode or fault code.",
                    );
                    if more || states.offset > 0 || !states.query.is_empty() {
                        input(
                            ui,
                            "find-state",
                            "Find a state",
                            "Find a state",
                            &states.query,
                            |b, text| {
                                b.states.query = text;
                                b.states.offset = 0;
                            },
                        );
                    }
                    if matches.is_empty() {
                        small(
                            ui,
                            if query.is_empty() && states.offset == 0 {
                                "This session has no watchable state signals yet."
                            } else {
                                "No matching states."
                            },
                        );
                    }
                    for (i, at) in matches.into_iter().take(PAGE).enumerate() {
                        let Some(name) = w.tree_index().path(&at) else {
                            continue;
                        };
                        let watched = w.signal_slot(&at).and_then(|s| w.row(s)).is_some();
                        let label = if watched { "Watching" } else { "Watch" };
                        line(ui).fill_width().show(|ui| {
                            mono(ui, name.clone())
                                .key(format!("state-name-{i}"))
                                .accessibility_label(name.clone())
                                .fill_width();
                            style::compact_button(ui, label)
                                .key(format!("watch-state-{i}"))
                                .accessibility_label(format!("{label} {name}"))
                                .disabled(watched)
                                .on_click(move |app, cx| {
                                    cx.notify();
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
                                });
                        });
                    }
                    if more || states.offset > 0 {
                        line(ui).show(|ui| {
                            quiet(ui, "Previous")
                                .key("states-previous")
                                .disabled(states.offset == 0)
                                .on_click(on(|b| {
                                    b.states.offset = b.states.offset.saturating_sub(PAGE)
                                }));
                            quiet(ui, "Next")
                                .key("states-next")
                                .disabled(!more)
                                .on_click(on(|b| b.states.offset += PAGE));
                        });
                    }
                    if let Some(board) = &w.board {
                        style::compact_button(
                            ui,
                            if board.image.is_some() {
                                "Watch a variable from the ELF…"
                            } else {
                                "Open an ELF or enter an address…"
                            },
                        )
                        .key("states-symbols")
                        .tooltip(
                            "Select a boolean or unitless integer in Symbols, then choose Watch.",
                        )
                        .on_click(|app, cx| {
                            app.charts().states.adding = false;
                            app.browse_symbols();
                            cx.notify();
                        });
                    }
                });
        });
    }
    fn state_row(
        self,
        ui: &mut Ui<'_, Desk>,
        raw: usize,
        clock: ClockSource,
        view: Viewport,
        focused: bool,
        pointer: &chart::Pointer,
    ) {
        let id = SignalId::Raw(raw);
        let timeline = self.timeline(raw);
        line(ui).fill_width().height(ROW + 4.).show(|ui| {
            let button = style::name_button(ui, self.label(id).to_owned())
                .key(format!("state-name-{raw}"))
                .width(144.)
                .height(ROW)
                .padding_x(5.)
                .color(C::TEXT)
                .tooltip(format!("{} · {} Hz", self.detail(id), self.state_rate(raw)))
                .on_click(on(move |b| {
                    b.states.focus = Some(id);
                    b.states.note = None;
                }));
            if focused {
                button.background(C::ROW_SELECTED_INACTIVE);
            }
            let p = pointer.clone();
            let data = timeline.clone();
            ui.part(move |app, ui| {
                p.get();
                if app.board().is_some() {
                    let b = app.display_board();
                    let selected = b.selected_time(clock);
                    b.state_value(ui, raw, selected, &data);
                }
            })
            .width(90.);
            self.ribbon(ui, raw, clock, view, timeline, pointer);
        });
    }
    fn state_value(
        self,
        ui: &mut Ui<'_, Desk>,
        raw: usize,
        selected: Option<u64>,
        timeline: &Timeline,
    ) {
        let id = SignalId::Raw(raw);
        let display = |v| state_text(self.descriptor(id), v);
        let (text, color, detail) = match selected.and_then(|us| self.state_at(raw, timeline, us)) {
            Some(Reading::Held(v)) => (
                display(v),
                C::TEXT,
                v.variant(self.descriptor(id)).unwrap_or_default(),
            ),
            Some(Reading::Between(a, b)) => (
                format!("{} → {}", display(a), display(b)),
                C::TEXT_MUTED,
                "Changed between these samples".into(),
            ),
            Some(Reading::Gap) => ("Gap".into(), C::WARNING, "No sample here".into()),
            Some(Reading::Last(v, us)) => {
                (display(v), C::TEXT_MUTED, format!("Last sample at {us} µs"))
            }
            None => ("—".into(), C::TEXT_MUTED, String::new()),
        };

        let cell = mono(ui, text)
            .key(format!("state-value-{raw}"))
            .width(90.)
            .color(color);
        if !detail.is_empty() {
            cell.tooltip(detail);
        }
    }
    fn ribbon(
        self,
        ui: &mut Ui<'_, Desk>,
        raw: usize,
        clock: ClockSource,
        view: Viewport,
        timeline: Arc<Timeline>,
        pointer: &chart::Pointer,
    ) {
        let window = view.window;
        let theme = ui.theme();
        let mut marks = vec![];
        if let Some(s) = &self.charts().selection
            && s.focus.clock == clock
        {
            marks.extend([
                (s.at[0], style::ink(0, &theme)),
                (s.at[1], style::ink(2, &theme)),
            ]);
        }
        let fallback = self
            .pinned(clock)
            .or_else(|| view.playhead.filter(|_| marks.is_empty()));
        let labels = labels(&timeline, window, self.descriptor(SignalId::Raw(raw)));
        let ribbon = Ribbon {
            timeline,
            window,
            inks: std::array::from_fn(|i| style::ink(i, &theme)),
            warning: C::WARNING,
            marks,
        };
        let hover = pointer.clone();
        let moving = pointer.clone();
        let leaving = pointer.clone();
        ui.canvas_layers()
            .fill()
            .focusable(true)
            .key(format!("state-ribbon-{raw}"))
            .accessibility_label(format!("{} over time", self.label(SignalId::Raw(raw))))
            .layer(move |_, c| {
                ribbon.paint(c);
                let [w, h] = c.size();
                for (left, width, label) in &labels {
                    if *width * w as f64 > label.chars().count() as f64 * 7. + 6. {
                        c.text(
                            [*left as f32 * w + 3., (h - 14.) / 2.],
                            label,
                            rxui::TextStyle::new(12., C::TEXT),
                        );
                    }
                }
            })
            .layer(move |_, c| {
                if let Some(us) = hover
                    .get()
                    .filter(|(domain, _)| *domain == clock)
                    .map(|(_, x)| window.at(x))
                    .or(fallback)
                    .filter(|&us| window.contains(us))
                {
                    let [w, h] = c.size();
                    let x = window.x(us) * w;
                    c.line([x, 0.], [x, h], rxui::Stroke::new(1., C::TEXT));
                }
            })
            .on_key(move |app, e, cx| {
                match e.key {
                    Key::Left | Key::Right => app.step_change(raw, e.key == Key::Right, cx),
                    Key::Escape if app.charts().pinned.is_some() => app.charts().pinned = None,
                    Key::Char(' ') if !e.is_repeat => {
                        if app.media.selected.is_some() {
                            app.playback().toggle(Instant::now());
                        } else {
                            app.toggle_freeze();
                        }
                    }
                    _ => return,
                }
                cx.prevent_default();
                cx.notify();
            })
            .on_pointer_down(move |app, e, cx| {
                if e.button != Some(PointerButton::Primary) {
                    return;
                }
                cx.capture_pointer();
                let x = chart::fraction(e, cx);
                if let Some(s) = app
                    .charts()
                    .selection
                    .as_mut()
                    .filter(|s| s.focus.clock == clock && s.focus.isolated.is_none())
                {
                    s.press(
                        window.at(x),
                        (window.span as f64 * 8.
                            / f64::from(cx.element_rect().unwrap_or_default()[2].max(1.)))
                            as u64,
                    );
                    app.charts().pinned = None;
                    cx.notify();
                } else if app.media.selected.is_none() {
                    let w = &mut app.active().work;
                    w.dragging = Some(w.offset(clock));
                }
            })
            .on_pointer_move(move |app, e, cx| {
                let x = chart::fraction(e, cx);
                app.charts().cursor = Some((clock, x, None));
                moving.set(Some((clock, x)));
                if let Some(delta) = e.drag {
                    if let Some(s) = app
                        .charts()
                        .selection
                        .as_mut()
                        .filter(|s| s.focus.clock == clock && s.focus.isolated.is_none())
                    {
                        s.drag_to(window.at(x));
                        cx.notify();
                    }
                    if app.media.selected.is_none() {
                        let w = &mut app.active().work;
                        if let Some(origin) = w.dragging
                            && delta[0].abs() > 2.
                        {
                            w.freeze();
                            let shift = (delta[0]
                                / cx.element_rect().unwrap_or_default()[2].max(1.)
                                * w.span as f32) as i64;
                            w.pan(clock, view.end, origin.saturating_add_signed(shift));
                            cx.notify();
                        }
                    }
                }
            })
            .on_hover(move |app, over, _| {
                if !over {
                    app.charts().cursor = None;
                    leaving.set(None);
                }
            })
            .on_wheel(move |app, e, cx| {
                if e.delta[1] == 0. {
                    return;
                }
                let factor = (f64::from(e.delta[1]) * 0.005).exp();
                if app.media.selected.is_some() {
                    let p = app.playback();
                    p.charts.invalidate();
                    p.span = (p.span as f64 * factor).clamp(10000., 9999000.) as u64;
                } else {
                    let w = &mut app.active().work;
                    let x = w
                        .charts
                        .cursor
                        .filter(|(c, _, _)| *c == clock)
                        .map_or(0.5, |(_, x, _)| x);
                    w.zoom(
                        clock,
                        view.end,
                        x,
                        (w.span as f64 * factor).clamp(100000., WINDOW_US as f64) as u64,
                    );
                }
                cx.prevent_default();
                cx.notify();
            })
            .on_pointer_up(move |app, e, cx| {
                app.end_drag();
                if !e.drag.is_some_and(|d| d[0].abs() > 2.)
                    && !app
                        .charts()
                        .selection
                        .as_ref()
                        .is_some_and(|s| s.focus.clock == clock)
                {
                    app.pin(raw, clock, window.at(chart::fraction(e, cx)), false);
                }
                cx.notify();
            });
    }
    fn state_detail(self, ui: &mut Ui<'_, Desk>, raw: usize, changes: &ScrollHandle) {
        let timeline = self.timeline(raw);
        let clock = self.state_clock(raw);
        ui.column()
            .fill()
            .min_height(140.)
            .border_top(1.)
            .border_color(C::DIVIDER)
            .show(|ui| {
                line(ui).fill_width().padding_x(12.).show(|ui| {
                    heading(ui, self.label(SignalId::Raw(raw)).to_owned()).max_width(150.);
                    if let Some(c) = timeline.cadence {
                        small(ui, format!("Interval {}", duration(c.median)))
                            .key("state-interval")
                            .tooltip(format!(
                                "Median of adjacent samples. Shortest {}",
                                duration(c.shortest)
                            ));
                        if c.longest > c.shortest {
                            quiet(ui, format!("Longest {}", duration(c.longest)))
                                .key("longest-interval")
                                .on_click(move |app, cx| {
                                    app.pin(raw, clock, c.longest_at, true);
                                    cx.notify();
                                });
                        }
                    }
                    if timeline.gaps > 0 {
                        small(
                            ui,
                            format!(
                                "{} missing in {} {}",
                                timeline.missing,
                                timeline.gaps,
                                if timeline.gaps == 1 { "gap" } else { "gaps" }
                            ),
                        )
                        .key("state-gaps")
                        .color(C::WARNING);
                    }
                    ui.spacer();
                    if let Some(note) = &self.charts().states.note {
                        small(ui, note.clone());
                    }
                    for (icon, key, name, forward) in [
                        (
                            Icon::CHEVRON_LEFT,
                            "previous-change",
                            "Previous change",
                            false,
                        ),
                        (Icon::CHEVRON_RIGHT, "next-change", "Next change", true),
                    ] {
                        ui.icon_button(icon, name).key(key).tooltip(name).on_click(
                            move |app, cx| {
                                app.step_change(raw, forward, cx);
                                cx.notify();
                            },
                        );
                    }
                });
                line(ui).fill_width().height(ROW).padding_x(12.).show(|ui| {
                    for label in ["Change", "Last before", "First after"] {
                        small(ui, label).width(150.);
                    }
                    small(ui, "Held for");
                });
                let pinned = self.pinned(clock);
                let count = timeline.marks().len();
                if count == 0 {
                    small(ui, "No changes or gaps").padding(12.);
                }
                let start = (changes.offset()[1] as usize / ROW as usize)
                    .saturating_sub(2)
                    .min(count);
                let end = (start + 6 + (changes.area_size()[1] / ROW) as usize).min(count);
                ui.scroll().scroll_handle(changes).fill().show(|ui| {
                    ui.column().fill_width().show(|ui| {
                        ui.row().height(ROW * start as f32);
                        for i in start..end {
                            let mark = count - 1 - i;
                            let span = timeline.marks().nth(mark).expect("listed change");
                            let at = span.at;
                            let [before, after] = timeline.bounds(mark);
                            let (title, tone, held) = match &span.kind {
                                Kind::Gap { count, reason } => {
                                    (format!("Gap ×{count}"), C::WARNING, reason.clone())
                                }
                                Kind::Change { from, to } => (
                                    format!(
                                        "{} → {}",
                                        state_text(self.descriptor(SignalId::Raw(raw)), *from),
                                        state_text(self.descriptor(SignalId::Raw(raw)), *to)
                                    ),
                                    C::TEXT,
                                    match timeline.dwell(mark) {
                                        Some((least, Some(most))) if least == most => {
                                            duration(least)
                                        }
                                        Some((least, Some(most))) => {
                                            format!("{} to {}", duration(least), duration(most))
                                        }
                                        Some((least, None)) => {
                                            format!("at least {}", duration(least))
                                        }
                                        None => String::new(),
                                    },
                                ),
                                Kind::Held(_) => unreachable!("only changes and gaps are marked"),
                            };

                            let item = style::row_button(ui, ROW)
                                .key(format!("mark-{at}"))
                                .fill_width()
                                .padding_x(12.)
                                .on_click(move |app, cx| {
                                    app.pin(raw, clock, at, true);
                                    if app.media.selected.is_some() {
                                        app.show_pinned(raw, cx);
                                    }
                                    cx.notify();
                                });
                            let item = if pinned == Some(at) {
                                item.background(C::ROW_SELECTED_INACTIVE)
                            } else {
                                item
                            };
                            item.show(|ui| {
                                line(ui).fill_width().show(|ui| {
                                    mono(ui, title).width(150.).color(tone);
                                    mono(ui, instant(before)).width(150.);
                                    mono(ui, instant(after)).width(150.);
                                    mono(ui, held).fill_width().color(C::TEXT_MUTED);
                                })
                            });
                        }
                        ui.row().height(ROW * (count - end) as f32);
                    });
                });
            });
    }
}
