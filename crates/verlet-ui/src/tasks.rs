//! Task lanes of a scheduler trace, indexed for drawing. [`Lanes`] is the
//! view model of one [`Timeline`]. [`Panel`] draws it and owns the window,
//! the cursor and the selection. [`Live`] keeps a bounded record buffer for
//! a trace that is still running.
mod live;
mod strip;
mod view;

pub use live::Live;
pub use view::{Get, Panel};

use crate::plot::Window;
use std::collections::HashMap;
use verlet_recording::{
    Trace, TraceRecord,
    verlet_trace::timeline::{Lane, Loss, Span, SpanKind, Stats, Timeline},
};

/// Spans sorted by start, with the latest end among each span and all
/// before it. The second list finds the first visible span even when
/// irregular input makes spans overlap.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Index {
    spans: Vec<Span>,
    reach: Vec<u64>,
}

impl Index {
    fn new(mut spans: Vec<Span>) -> Self {
        // Stable: equal starts keep the order in which the spans ended.
        spans.sort_by_key(|s| s.start_us);
        let mut latest = 0;
        let reach = spans
            .iter()
            .map(|s| {
                latest = latest.max(s.end_us);
                latest
            })
            .collect();
        Self { spans, reach }
    }

    /// Every span, by start.
    pub fn spans(&self) -> &[Span] {
        &self.spans
    }

    /// The spans that can touch `from..=to`. Some of the first can end
    /// before `from`.
    pub fn between(&self, from: u64, to: u64) -> &[Span] {
        let first = self.reach.partition_point(|&end| end < from);
        let end = self.spans.partition_point(|s| s.start_us <= to);
        &self.spans[first.min(end)..end]
    }
}

/// One lifetime of a row's task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Life {
    pub start_us: u64,
    pub end_us: u64,
    /// The spawn was observed. Otherwise the task started earlier.
    pub spawned: bool,
    /// The end was observed.
    pub ended: bool,
}

/// All lifetimes of one task ID with one name on one executor.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub executor: u32,
    pub task: u32,
    pub name: Option<String>,
    pub period_us: Option<u32>,
    pub deadline_us: Option<u32>,
    pub lives: Vec<Life>,
    /// Waits and polls of every lifetime.
    pub spans: Index,
    /// End times of the polls whose response missed the deadline, in order.
    pub misses: Vec<u64>,
    /// [`Lane::stats`] summed over the lifetimes.
    pub stats: Stats,
}

/// Stable identity of a row across rebuilds of a live trace.
pub type RowKey = (u32, u32, Option<String>);

impl Row {
    pub fn key(&self) -> RowKey {
        (self.executor, self.task, self.name.clone())
    }

    /// The task name, or the ID in hex for a task without a label.
    pub fn label(&self) -> String {
        self.name
            .clone()
            .unwrap_or_else(|| format!("{:#010x}", self.task))
    }

    /// The span at `us`, within `slack_us` on either side. A poll wins
    /// over a wait, then the shorter span.
    pub fn at(&self, us: u64, slack_us: u64) -> Option<Span> {
        let (from, to) = (us.saturating_sub(slack_us), us.saturating_add(slack_us));
        self.spans
            .between(from, to)
            .iter()
            .filter(|s| s.end_us >= from)
            .min_by_key(|s| (s.kind != SpanKind::Poll, s.duration_us()))
            .copied()
    }

    /// Totals over the spans that lie inside `from..=to`. A response
    /// counts against the row's deadline.
    pub fn stats_in(&self, from: u64, to: u64) -> Stats {
        let inside = self
            .spans
            .between(from, to)
            .iter()
            .filter(|s| s.start_us >= from && s.end_us <= to);
        tally(inside, self.deadline_us, |_| {})
    }
}

/// The totals of [`Lane::stats`] over any spans in the order they ended.
/// `missed` receives the end of each poll that missed the deadline.
fn tally<'a>(
    spans: impl Iterator<Item = &'a Span>,
    deadline_us: Option<u32>,
    mut missed: impl FnMut(u64),
) -> Stats {
    let mut stats = Stats::default();
    let mut wait = None;
    for span in spans {
        if !span.complete {
            stats.incomplete += 1;
            wait = None;
            continue;
        }
        let duration = span.duration_us();
        match span.kind {
            SpanKind::Wait => {
                stats.waits += 1;
                stats.wait_us = stats.wait_us.saturating_add(duration);
                stats.wait_max_us = stats.wait_max_us.max(duration);
                wait = Some(span.start_us);
            }
            SpanKind::Poll => {
                stats.polls += 1;
                stats.poll_us = stats.poll_us.saturating_add(duration);
                stats.poll_max_us = stats.poll_max_us.max(duration);
                if let Some(queued) = wait.take() {
                    let response = span.end_us.saturating_sub(queued);
                    stats.response_max_us = stats.response_max_us.max(response);
                    if deadline_us.is_some_and(|d| response > u64::from(d)) {
                        stats.deadline_misses += 1;
                        missed(span.end_us);
                    }
                }
            }
            SpanKind::Batch => {}
        }
    }
    stats
}

fn add(total: &mut Stats, part: Stats) {
    total.polls += part.polls;
    total.poll_us = total.poll_us.saturating_add(part.poll_us);
    total.poll_max_us = total.poll_max_us.max(part.poll_max_us);
    total.waits += part.waits;
    total.wait_us = total.wait_us.saturating_add(part.wait_us);
    total.wait_max_us = total.wait_max_us.max(part.wait_max_us);
    total.response_max_us = total.response_max_us.max(part.response_max_us);
    total.deadline_misses += part.deadline_misses;
    total.incomplete += part.incomplete;
}

/// One executor, its batches and its rows in the order first seen.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub executor: u32,
    pub batches: Index,
    /// Indices into [`Lanes::rows`].
    pub rows: Vec<usize>,
}

/// The rows of one timeline.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Lanes {
    /// Time of the first event.
    pub start_us: u64,
    /// Time of the last event.
    pub end_us: u64,
    /// Executors by ID.
    pub groups: Vec<Group>,
    pub rows: Vec<Row>,
    pub losses: Vec<Loss>,
    pub malformed: u64,
    /// Observations the target reported as dropped.
    pub lost: u64,
}

impl Lanes {
    pub fn new(timeline: &Timeline) -> Self {
        let mut groups: Vec<Group> = timeline
            .executors
            .iter()
            .map(|e| Group {
                executor: e.id,
                batches: Index::new(e.batches.clone()),
                rows: Vec::new(),
            })
            .collect();
        let mut rows: Vec<(Row, Vec<Span>)> = Vec::new();
        let mut keys: HashMap<RowKey, usize> = HashMap::new();
        for lane in &timeline.lanes {
            let key = (lane.executor, lane.task, lane.name.clone());
            let index = *keys.entry(key).or_insert_with(|| {
                let group = match groups.iter().position(|g| g.executor == lane.executor) {
                    Some(group) => group,
                    None => {
                        groups.push(Group {
                            executor: lane.executor,
                            batches: Index::default(),
                            rows: Vec::new(),
                        });
                        groups.len() - 1
                    }
                };
                groups[group].rows.push(rows.len());
                rows.push((
                    Row {
                        executor: lane.executor,
                        task: lane.task,
                        name: lane.name.clone(),
                        period_us: None,
                        deadline_us: None,
                        lives: Vec::new(),
                        spans: Index::default(),
                        misses: Vec::new(),
                        stats: Stats::default(),
                    },
                    Vec::new(),
                ));
                rows.len() - 1
            });
            let (row, spans) = &mut rows[index];
            row.period_us = row.period_us.or(lane.period_us);
            row.deadline_us = row.deadline_us.or(lane.deadline_us);
            row.lives.push(life(lane));
            // The reducer's totals, repeated here to find each missed poll.
            add(
                &mut row.stats,
                tally(lane.spans.iter(), lane.deadline_us, |end| {
                    row.misses.push(end)
                }),
            );
            spans.extend_from_slice(&lane.spans);
        }
        groups.sort_by_key(|g| g.executor);
        let rows = rows
            .into_iter()
            .map(|(mut row, spans)| {
                row.spans = Index::new(spans);
                row.misses.sort_unstable();
                row
            })
            .collect();
        Self {
            start_us: timeline.start_us,
            end_us: timeline.end_us,
            groups,
            rows,
            losses: timeline.losses.clone(),
            malformed: timeline.malformed,
            lost: timeline
                .losses
                .iter()
                .fold(0, |n, l| n.saturating_add(u64::from(l.count))),
        }
    }

    /// The lanes of a recorded trace.
    pub fn of(trace: &Trace) -> Self {
        Self::new(&trace.timeline())
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.groups.is_empty()
    }

    /// Time from the first event to the last.
    pub fn duration_us(&self) -> u64 {
        self.end_us - self.start_us
    }

    /// The rows of a group whose label contains `query`, lower case. With
    /// `by_poll` the row with the most poll time comes first.
    pub fn order(&self, group: &Group, query: &str, by_poll: bool) -> Vec<usize> {
        let mut rows: Vec<usize> = group
            .rows
            .iter()
            .copied()
            .filter(|&i| query.is_empty() || self.rows[i].label().to_lowercase().contains(query))
            .collect();
        if by_poll {
            // Stable: equal totals keep the order first seen.
            rows.sort_by_key(|&i| std::cmp::Reverse(self.rows[i].stats.poll_us));
        }
        rows
    }
}

fn life(lane: &Lane) -> Life {
    Life {
        start_us: lane.start_us,
        end_us: lane.end_us,
        spawned: lane.spawned,
        ended: lane.ended,
    }
}

/// The target time of the newest event that the recorder had written by
/// `elapsed_us`. `None` before the first batch.
pub fn playhead(trace: &Trace, elapsed_us: u64) -> Option<u64> {
    let records = trace.records();
    let later = trace.seek(elapsed_us.saturating_add(1)).len();
    records[..records.len() - later]
        .iter()
        .rev()
        .find_map(|record| match record {
            TraceRecord::Event(event) => Some(event.time_us),
            TraceRecord::Task(_) => None,
        })
}

/// A rectangle of one row, in pixels from the left edge of its strip.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bar {
    pub x: f32,
    pub width: f32,
    /// The share of the covered time that the spans fill, at least
    /// [`FAINTEST`].
    pub alpha: f32,
}

/// The opacity of a column whose spans are much shorter than a pixel.
pub const FAINTEST: f32 = 0.3;
/// An incomplete span fades out over this many of its last columns.
const FADE: u32 = 12;

/// The bars of one kind of span across `width` pixels: at most one per
/// pixel column. Spans that share a column merge into one bar. A span that
/// covers whole columns becomes one bar over all of them. `spans` come
/// from [`Index::between`] for the same window.
pub fn bars(spans: &[Span], kind: SpanKind, window: Window, width: f32) -> Vec<Bar> {
    let last = width.ceil().max(1.) as u32 - 1;
    let scale = f64::from(width.max(1.)) / window.span.max(1) as f64;
    let end = window.start.saturating_add(window.span);
    let mut columns = Columns::default();
    for span in spans.iter().filter(|s| s.kind == kind) {
        if span.end_us < window.start || span.start_us > end {
            continue;
        }
        let x0 = (span.start_us.max(window.start) - window.start) as f64 * scale;
        let x1 = (span.end_us.min(end) - window.start) as f64 * scale;
        let c0 = (x0 as u32).min(last).max(columns.next.min(last));
        let c1 = (x1 as u32).min(last).max(c0);
        if c0 == c1 {
            // Half the weight marks a short span whose true end is unknown.
            let weight = if span.complete { 1. } else { 0.5 };
            columns.cover(c0, (x1 - x0).max(0.) * weight);
            continue;
        }
        // A span that fills its first column from the left edge needs no
        // partial column there.
        let first = if x0 <= f64::from(c0) && columns.open.is_none_or(|(open, _)| open != c0) {
            c0
        } else {
            columns.cover(c0, (f64::from(c0 + 1) - x0).max(0.));
            c0 + 1
        };
        let whole = c1 - first;
        if whole > 0 {
            columns.flush();
            let fade = if span.complete { 0 } else { whole.min(FADE) };
            let mut x = first;
            // Full strength, then three steps down to the cut.
            let steps = [(whole - fade, 1.), (fade / 3, 0.7), (fade / 3, 0.45)];
            for (width, alpha) in steps.into_iter().chain([(u32::MAX, 0.2)]) {
                let width = width.min(c1 - x);
                if width > 0 {
                    columns.out.push(Bar {
                        x: x as f32,
                        width: width as f32,
                        alpha,
                    });
                    x += width;
                }
            }
            columns.next = c1;
        }
        let rest = x1 - f64::from(c1);
        if rest > 0. {
            columns.cover(c1, rest * if span.complete { 1. } else { 0.4 });
        }
    }
    columns.flush();
    columns.out
}

#[derive(Default)]
struct Columns {
    out: Vec<Bar>,
    /// The open column and the share of its time that spans fill so far.
    open: Option<(u32, f64)>,
    /// No bar may start left of this column.
    next: u32,
}

impl Columns {
    fn cover(&mut self, column: u32, share: f64) {
        if self.open.is_some_and(|(open, _)| open != column) {
            self.flush();
        }
        self.open.get_or_insert((column, 0.)).1 += share;
    }

    fn flush(&mut self) {
        if let Some((column, share)) = self.open.take() {
            self.out.push(Bar {
                x: column as f32,
                width: 1.,
                alpha: (share as f32).clamp(FAINTEST, 1.),
            });
            self.next = column + 1;
        }
    }
}

/// A duration with the unit that keeps three or four digits.
pub fn duration(us: u64) -> String {
    if us < 1_000 {
        format!("{us} µs")
    } else if us < 1_000_000 {
        format!("{} ms", us as f64 / 1e3)
    } else {
        format!("{:.3} s", us as f64 / 1e6)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use verlet_recording::verlet_trace::{Event, Kind, TaskInfo, timeline::Reducer};

    pub(crate) fn event(time_us: u64, executor: u32, kind: Kind) -> Event {
        Event {
            time_us,
            executor,
            kind,
        }
    }

    /// Two executors over 10 ms.
    ///
    /// Executor 0 runs `control` (task 1, deadline 300 µs) every
    /// millisecond: queued at `n` ms, polled from +100 µs to +300 µs. The
    /// poll at 5 ms runs until +500 µs and misses the deadline. `blink`
    /// (task 2) restarts each cycle of 2 ms: spawn, one 50 µs poll, end.
    /// Executor 1 runs an unlabelled task 7 that the trace attached to
    /// late. A loss of 4 events, reported at 7.6 ms, cuts its open poll at
    /// 7.37 ms, the time of the last event before the report.
    pub(crate) fn events() -> Vec<TraceRecord> {
        let mut out = Vec::new();
        let mut push = |time, executor, kind| {
            out.push((time, TraceRecord::Event(event(time, executor, kind))));
        };
        push(0, 0, Kind::Spawn(1));
        for n in 0..10u64 {
            let t = n * 1_000;
            let end = if n == 5 { 500 } else { 300 };
            push(t, 0, Kind::Ready(1));
            push(t + 100, 0, Kind::PollStart);
            push(t + 100, 0, Kind::PollBegin(1));
            push(t + end, 0, Kind::PollEnd(1));
            if n % 2 == 0 {
                push(t + end, 0, Kind::Spawn(2));
                push(t + end, 0, Kind::Ready(2));
                push(t + end + 10, 0, Kind::PollBegin(2));
                push(t + end + 60, 0, Kind::End(2));
                push(t + end + 60, 0, Kind::PollEnd(2));
            }
            push(t + end + 70, 0, Kind::ExecutorIdle);
        }
        for n in 0..5u64 {
            let t = n * 2_000 + 600;
            push(t, 1, Kind::Ready(7));
            push(t + 150, 1, Kind::PollBegin(7));
            if n != 3 {
                push(t + 550, 1, Kind::PollEnd(7));
            }
        }
        push(7_600, 0, Kind::Lost(4));
        // Stable: events that tie keep the order pushed above.
        out.sort_by_key(|(time, _)| *time);
        let label = |task, name: &str, deadline_us| {
            TraceRecord::Task(verlet_recording::TraceTask {
                task,
                name: name.into(),
                period_us: None,
                deadline_us,
            })
        };
        let mut records = Vec::new();
        for (_, record) in out {
            let spawned = match &record {
                TraceRecord::Event(Event {
                    kind: Kind::Spawn(task),
                    ..
                }) => Some(*task),
                _ => None,
            };
            records.push(record);
            match spawned {
                Some(1) => records.push(label(1, "control", Some(300))),
                Some(2) => records.push(label(2, "blink", None)),
                _ => {}
            }
        }
        records
    }

    pub(crate) fn timeline(records: &[TraceRecord]) -> Timeline {
        let mut reducer = Reducer::new();
        for record in records {
            match record {
                TraceRecord::Event(event) => reducer.push(*event),
                TraceRecord::Task(task) => reducer.info(task.info()),
            }
        }
        reducer.finish()
    }

    pub(crate) fn lanes() -> Lanes {
        Lanes::new(&timeline(&events()))
    }

    #[test]
    fn generations_share_a_row_and_executors_group_their_tasks() {
        let lanes = lanes();
        assert_eq!((lanes.start_us, lanes.end_us), (0, 9_370));
        let executors: Vec<_> = lanes.groups.iter().map(|g| g.executor).collect();
        assert_eq!(executors, [0, 1]);
        let labels =
            |g: &Group| -> Vec<String> { g.rows.iter().map(|&i| lanes.rows[i].label()).collect() };
        assert_eq!(labels(&lanes.groups[0]), ["control", "blink"]);
        assert_eq!(labels(&lanes.groups[1]), ["0x00000007"]);
        assert_eq!(lanes.groups[0].batches.spans().len(), 10);

        let control = &lanes.rows[0];
        assert_eq!(control.lives.len(), 1);
        assert!(control.lives[0].spawned && !control.lives[0].ended);
        assert_eq!((control.stats.polls, control.stats.waits), (10, 10));
        assert_eq!(control.stats.poll_us, 9 * 200 + 400);
        assert_eq!(control.stats.poll_max_us, 400);
        assert_eq!(control.stats.wait_max_us, 100);
        assert_eq!(control.stats.response_max_us, 500);
        assert_eq!(control.stats.deadline_misses, 1);
        assert_eq!(control.misses, [5_500]);

        // Five lifetimes of blink on one row, each spawned and ended.
        let blink = &lanes.rows[1];
        assert_eq!(blink.lives.len(), 5);
        assert!(blink.lives.iter().all(|l| l.spawned && l.ended));
        assert_eq!((blink.stats.polls, blink.stats.poll_us), (5, 250));
        assert_eq!(blink.deadline_us, None);

        // The late attach has no spawn. The loss leaves one poll incomplete.
        let late = &lanes.rows[2];
        assert!(!late.lives[0].spawned);
        assert_eq!((late.stats.polls, late.stats.incomplete), (4, 1));
        assert_eq!(lanes.losses.len(), 1);
        assert_eq!((lanes.lost, lanes.malformed), (4, 0));
        assert_eq!(
            (lanes.losses[0].start_us, lanes.losses[0].end_us),
            (7_370, 7_600)
        );
    }

    #[test]
    fn filter_and_sort_keep_groups_and_first_seen_order() {
        let lanes = lanes();
        let group = &lanes.groups[0];
        assert_eq!(lanes.order(group, "", false), [0, 1]);
        assert_eq!(lanes.order(group, "bli", false), [1]);
        assert_eq!(lanes.order(group, "0x", false), [0usize; 0]);
        assert_eq!(lanes.order(&lanes.groups[1], "0x", false), [2]);
        // Control polled for longer than blink.
        assert_eq!(lanes.order(group, "", true), [0, 1]);
        let mut swapped = lanes.clone();
        swapped.rows[0].stats.poll_us = 1;
        assert_eq!(swapped.order(group, "", true), [1, 0]);
    }

    #[test]
    fn the_cursor_names_the_span_under_it_and_prefers_the_poll() {
        let lanes = lanes();
        let control = &lanes.rows[0];
        let wait = control.at(1_050, 0).unwrap();
        assert_eq!(
            (wait.kind, wait.start_us, wait.end_us, wait.complete),
            (SpanKind::Wait, 1_000, 1_100, true)
        );
        let poll = control.at(1_100, 0).unwrap();
        assert_eq!((poll.kind, poll.duration_us()), (SpanKind::Poll, 200));
        assert_eq!(control.at(1_500, 0), None);
        // Slack reaches the nearest span on either side.
        assert_eq!(control.at(1_320, 20).unwrap().kind, SpanKind::Poll);
        let cut = lanes.rows[2].at(6_900, 0).unwrap();
        assert_eq!(
            (cut.kind, cut.start_us, cut.end_us, cut.complete),
            (SpanKind::Poll, 6_750, 7_370, false)
        );
    }

    #[test]
    fn range_statistics_only_count_spans_inside_the_range() {
        let lanes = lanes();
        let control = &lanes.rows[0];
        let all = control.stats_in(0, u64::MAX);
        assert_eq!(all, control.stats);
        // Two whole activations. The third wait ends outside the range.
        let part = control.stats_in(4_000, 6_050);
        assert_eq!((part.polls, part.waits), (2, 2));
        assert_eq!((part.poll_us, part.poll_max_us), (600, 400));
        assert_eq!((part.response_max_us, part.deadline_misses), (500, 1));
        // A range that starts inside a wait leaves that response out.
        let late = control.stats_in(5_050, 5_600);
        assert_eq!((late.polls, late.waits, late.deadline_misses), (1, 0, 0));
        assert_eq!(control.stats_in(300, 900), Stats::default());
        assert_eq!(lanes.rows[2].stats_in(6_000, 8_000).incomplete, 1);
    }

    fn poll(start_us: u64, end_us: u64) -> Span {
        Span {
            kind: SpanKind::Poll,
            start_us,
            end_us,
            complete: true,
        }
    }

    #[test]
    fn spans_in_one_pixel_column_merge_into_one_bar() {
        // 100 µs per pixel over ten pixels.
        let window = Window {
            start: 0,
            span: 1_000,
        };
        let spans = [poll(10, 20), poll(40, 70), poll(250, 251), poll(900, 900)];
        let bars = bars(&spans, SpanKind::Poll, window, 10.);
        assert_eq!(
            bars,
            [
                // 40 µs of 100: 0.4.
                Bar {
                    x: 0.,
                    width: 1.,
                    alpha: 0.4
                },
                // A short span stays visible.
                Bar {
                    x: 2.,
                    width: 1.,
                    alpha: FAINTEST
                },
                // So does one of zero length.
                Bar {
                    x: 9.,
                    width: 1.,
                    alpha: FAINTEST
                },
            ]
        );
        assert!(super::bars(&spans, SpanKind::Wait, window, 10.).is_empty());
    }

    #[test]
    fn a_long_span_is_one_bar_between_two_partial_columns() {
        let window = Window {
            start: 1_000,
            span: 1_000,
        };
        // Starts before the window and ends in the middle of column 6.
        let spans = [poll(500, 1_650), poll(1_660, 1_690), poll(1_950, 3_000)];
        let bars = bars(&spans, SpanKind::Poll, window, 10.);
        let columns: Vec<_> = bars.iter().map(|b| (b.x, b.width)).collect();
        assert_eq!(columns, [(0., 6.), (6., 1.), (9., 1.)]);
        assert_eq!(bars[0].alpha, 1.);
        // Half of the first span's last column, plus 30 µs of the second.
        assert!((bars[1].alpha - 0.8).abs() < 1e-6);
        assert!((bars[2].alpha - 0.5).abs() < 1e-6);
        // Never more than one bar per column.
        for pair in bars.windows(2) {
            assert!(pair[0].x + pair[0].width <= pair[1].x);
        }
    }

    #[test]
    fn an_incomplete_span_fades_towards_its_cut() {
        let window = Window {
            start: 0,
            span: 4_000,
        };
        let cut = Span {
            complete: false,
            ..poll(0, 3_000)
        };
        let bars = bars(&[cut], SpanKind::Poll, window, 40.);
        let alphas: Vec<_> = bars.iter().map(|b| b.alpha).collect();
        assert_eq!(alphas, [1., 0.7, 0.45, 0.2]);
        let widths: Vec<_> = bars.iter().map(|b| b.width).collect();
        assert_eq!(widths, [18., 4., 4., 4.]);
        // A cut span shorter than a pixel is drawn at half weight.
        let short = Span {
            complete: false,
            ..poll(0, 80)
        };
        assert_eq!(
            super::bars(&[short], SpanKind::Poll, window, 40.)[0].alpha,
            0.4
        );
    }

    #[test]
    fn overlapping_spans_from_irregular_input_never_share_a_column() {
        let window = Window {
            start: 0,
            span: 1_000,
        };
        let index = Index::new(vec![poll(0, 600), poll(100, 150), poll(590, 800)]);
        // The long first span still reaches a window that starts late.
        assert_eq!(index.between(550, 560).len(), 2);
        assert_eq!(index.between(900, 950).len(), 0);
        let bars = bars(index.spans(), SpanKind::Poll, window, 10.);
        for pair in bars.windows(2) {
            assert!(pair[0].x + pair[0].width <= pair[1].x, "{bars:?}");
        }
        assert!(bars.iter().all(|b| b.x + b.width <= 10.));
    }

    #[test]
    fn durations_use_the_unit_that_fits() {
        assert_eq!(duration(0), "0 µs");
        assert_eq!(duration(999), "999 µs");
        assert_eq!(duration(1_500), "1.5 ms");
        assert_eq!(duration(2_500_000), "2.500 s");
    }

    #[test]
    fn labels_arrive_for_the_open_lifetime() {
        // The fixture labels each task right after its spawn.
        let mut reducer = Reducer::new();
        reducer.push(event(0, 0, Kind::Spawn(3)));
        reducer.info(TaskInfo {
            task: 3,
            name: "late",
            period_us: Some(1_000),
            deadline_us: Some(10),
        });
        let lanes = Lanes::new(&reducer.finish());
        assert_eq!(lanes.rows[0].label(), "late");
        assert_eq!(
            (lanes.rows[0].period_us, lanes.rows[0].deadline_us),
            (Some(1_000), Some(10))
        );
    }
}
