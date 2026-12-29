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

// RXUI03-STUB A page_states
impl crate::Desk {
    pub(crate) fn page_states(&self, ui: &mut rxui::Ui<'_, Self>) {
        ui.label("States · unavailable during migration");
    }
}
