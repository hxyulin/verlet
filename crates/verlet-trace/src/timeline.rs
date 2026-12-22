//! Rebuilds task lanes from scheduler [events](crate::Event).
//!
//! Feed a [`Reducer`] every event in observation order and take the
//! [`Timeline`] at the end. A lane is one lifetime of one task ID on one
//! executor. A task can queue its next poll while still running. Its two
//! kinds of span can therefore overlap:
//!
//! - a wait, from the moment the task was queued until its poll began
//! - a poll, from poll begin to poll end. This is elapsed time. It includes
//!   any interrupt or higher-priority executor that ran in between.
//!
//! The reducer accepts any event order. It never panics and never drops an
//! event without a trace: an observation that contradicts the lane's known
//! state adds to [`Timeline::malformed`]. A span whose start or end was not
//! observed is kept with `complete` unset and stays out of the [`Stats`].
use crate::{Event, Kind, TaskInfo};
use alloc::{collections::BTreeMap, string::String, vec::Vec};

/// What a [`Span`] measures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpanKind {
    /// A queued task waits for its executor.
    Wait,
    /// The executor polls the task. Elapsed time, including preemption.
    Poll,
    /// An executor works through its ready queue.
    Batch,
}

/// A closed interval of target time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    /// What the interval measures.
    pub kind: SpanKind,
    /// Start in microseconds.
    pub start_us: u64,
    /// End in microseconds. Equals the start when both events tie.
    pub end_us: u64,
    /// Both ends were observed. Otherwise the span ends where a loss, a
    /// contradicting event or the end of the trace cut it, and the true
    /// end is unknown.
    pub complete: bool,
}

impl Span {
    /// Length in microseconds.
    pub fn duration_us(&self) -> u64 {
        self.end_us - self.start_us
    }
}

/// One lifetime of a task ID on one executor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lane {
    /// Executor ID.
    pub executor: u32,
    /// Raw task ID. Later lifetimes can reuse it.
    pub task: u32,
    /// Counts the lifetimes of this ID on this executor, from zero.
    pub generation: u32,
    /// Label from a [`TaskInfo`], if one arrived for this lifetime.
    pub name: Option<String>,
    /// Intended activation interval from a [`TaskInfo`].
    pub period_us: Option<u32>,
    /// Relative deadline from a [`TaskInfo`].
    pub deadline_us: Option<u32>,
    /// Time of the spawn, or of the first observation when `spawned` is unset.
    pub start_us: u64,
    /// A spawn event started the lane. Unset when the trace attached late
    /// or lost the spawn. The task then started at an unknown earlier time.
    pub spawned: bool,
    /// Time of the end event. When `ended` is unset, the last time the
    /// lifetime is known to have existed.
    pub end_us: u64,
    /// An end event closed the lane.
    pub ended: bool,
    /// Waits and polls in the order they ended. A wait can begin during
    /// the previous poll if the task wakes before it returns. The
    /// final poll can end after `end_us`, because a task ends inside it.
    pub spans: Vec<Span>,
}

/// Totals over the complete spans of one lane.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    /// Complete polls.
    pub polls: u64,
    /// Elapsed time of all complete polls.
    pub poll_us: u64,
    /// Longest complete poll.
    pub poll_max_us: u64,
    /// Complete waits.
    pub waits: u64,
    /// Time of all complete waits.
    pub wait_us: u64,
    /// Longest complete wait.
    pub wait_max_us: u64,
    /// Longest response: a complete wait plus the poll that followed it.
    pub response_max_us: u64,
    /// Responses longer than the lane's deadline. Zero without a deadline.
    pub deadline_misses: u64,
    /// Spans left out because one end was not observed.
    pub incomplete: u64,
}

impl Lane {
    /// Totals over the complete spans. Each poll counts as one activation,
    /// so a job that awaits in the middle yields several short responses.
    pub fn stats(&self) -> Stats {
        let mut stats = Stats::default();
        // The complete wait that ended where the next poll begins.
        let mut wait = None;
        for span in &self.spans {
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
                        let response = span.end_us - queued;
                        stats.response_max_us = stats.response_max_us.max(response);
                        if self.deadline_us.is_some_and(|d| response > u64::from(d)) {
                            stats.deadline_misses += 1;
                        }
                    }
                }
                SpanKind::Batch => {}
            }
        }
        stats
    }
}

/// One executor and the batches in which it worked through its queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Executor {
    /// Executor ID.
    pub id: u32,
    /// [`SpanKind::Batch`] spans in time order.
    pub batches: Vec<Span>,
}

/// A stretch of time in which the producer dropped observations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Loss {
    /// Time of the last event before the loss report.
    pub start_us: u64,
    /// Time of the loss report.
    pub end_us: u64,
    /// Dropped observations, as reported.
    pub count: u32,
}

/// Everything a [`Reducer`] rebuilt.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Timeline {
    /// Time of the first event.
    pub start_us: u64,
    /// Time of the last event.
    pub end_us: u64,
    /// Every executor that reported an event, by ID.
    pub executors: Vec<Executor>,
    /// Every lifetime, in the order it was first observed.
    pub lanes: Vec<Lane>,
    /// Losses in time order. No lane is reliable inside one.
    pub losses: Vec<Loss>,
    /// Events that contradicted the known state, plus events whose time
    /// moved backwards. A clean trace has zero.
    pub malformed: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// No lifetime is open.
    Closed,
    /// A lifetime is open and a late attach or a loss hides what it does.
    Unknown,
    Idle,
    /// Queued since this time.
    Ready(u64),
    /// Polled since `since`. Keep the first wake for the next activation.
    Polling {
        since: u64,
        queued_at: Option<u64>,
    },
}

#[derive(Debug, Clone)]
struct Slot {
    /// Index of the current or most recent lane.
    lane: usize,
    generations: u32,
    state: State,
    /// A lane that ended or was reused and can still get its last poll end, with the
    /// start of that poll when it was observed. A new lifetime of the same
    /// ID can begin before that poll end arrives.
    tail: Option<(usize, Option<u64>)>,
    /// A loss fell inside the open lifetime and may hide its end.
    lossy: bool,
}

#[derive(Debug, Clone, Default)]
struct Busy {
    since: Option<u64>,
    batches: Vec<Span>,
}

#[derive(Debug, Clone)]
struct Label {
    name: String,
    period_us: Option<u32>,
    deadline_us: Option<u32>,
}

/// Rebuilds a [`Timeline`] from events in observation order.
#[derive(Debug, Clone, Default)]
pub struct Reducer {
    lanes: Vec<Lane>,
    tasks: BTreeMap<(u32, u32), Slot>,
    executors: BTreeMap<u32, Busy>,
    /// Labels that arrived while their task had no open lifetime.
    pending: BTreeMap<u32, Label>,
    losses: Vec<Loss>,
    malformed: u64,
    /// Times of the first and the latest event.
    range: Option<(u64, u64)>,
}

fn span(kind: SpanKind, start_us: u64, end_us: u64, complete: bool) -> Span {
    Span {
        kind,
        start_us,
        // A cut can lie before a start that tied with a later event.
        end_us: end_us.max(start_us),
        complete,
    }
}

impl Reducer {
    /// An empty reducer.
    pub fn new() -> Self {
        Self::default()
    }

    /// Labels the open lifetime of a task ID, on whichever executor runs
    /// it. Without one, the label waits for the next lifetime of that ID.
    pub fn info(&mut self, info: TaskInfo<'_>) {
        let label = Label {
            name: info.name.into(),
            period_us: info.period_us,
            deadline_us: info.deadline_us,
        };
        let mut open = false;
        for ((_, task), slot) in &self.tasks {
            if *task == info.task && slot.state != State::Closed {
                apply(&mut self.lanes[slot.lane], label.clone());
                open = true;
            }
        }
        if !open {
            self.pending.insert(info.task, label);
        }
    }

    /// Takes the next event. A time earlier than the previous event counts
    /// as malformed and is moved up to it.
    pub fn push(&mut self, event: Event) {
        let (first, last) = *self.range.get_or_insert((event.time_us, event.time_us));
        let now = event.time_us.max(last);
        if event.time_us < last {
            self.malformed += 1;
        }
        self.range = Some((first, now));
        let task = match event.kind {
            Kind::Lost(count) => {
                // The drops happened after the last event that got through.
                self.cut(last);
                self.losses.push(Loss {
                    start_us: last,
                    end_us: now,
                    count,
                });
                return;
            }
            Kind::PollStart => {
                let busy = self.executors.entry(event.executor).or_default();
                if let Some(since) = busy.since.replace(now) {
                    self.malformed += 1;
                    busy.batches.push(span(SpanKind::Batch, since, now, false));
                }
                return;
            }
            Kind::ExecutorIdle => {
                let busy = self.executors.entry(event.executor).or_default();
                // An idle with no start follows a late attach or a loss.
                if let Some(since) = busy.since.take() {
                    busy.batches.push(span(SpanKind::Batch, since, now, true));
                }
                return;
            }
            Kind::Spawn(task)
            | Kind::Ready(task)
            | Kind::PollBegin(task)
            | Kind::PollEnd(task)
            | Kind::End(task) => task,
        };
        self.executors.entry(event.executor).or_default();
        let lanes = &mut self.lanes;
        let slot = self.tasks.entry((event.executor, task)).or_insert(Slot {
            lane: 0,
            generations: 0,
            state: State::Closed,
            tail: None,
            lossy: false,
        });

        // The poll in which a task ended can return after the next lifetime
        // of its ID began. That poll end belongs to the ended lane.
        match (event.kind, slot.tail) {
            (Kind::End(_), Some((lane, _))) if !lanes[lane].ended => {
                // Embassy releases the storage before reporting the end.
                // A spawn observed between the two belongs to the next lane.
                lanes[lane].ended = true;
                lanes[lane].end_us = now;
                return;
            }
            (Kind::PollEnd(_), Some((lane, since))) => {
                slot.tail = None;
                if let Some(since) = since {
                    lanes[lane]
                        .spans
                        .push(span(SpanKind::Poll, since, now, true));
                }
                return;
            }
            (Kind::PollBegin(_), Some((lane, since))) => {
                slot.tail = None;
                if let Some(since) = since {
                    self.malformed += 1;
                    lanes[lane]
                        .spans
                        .push(span(SpanKind::Poll, since, now, false));
                }
            }
            _ => {}
        }

        let spawn = matches!(event.kind, Kind::Spawn(_));
        if spawn || slot.state == State::Closed {
            if let State::Polling { since, .. } = slot.state {
                slot.tail = Some((slot.lane, Some(since)));
                lanes[slot.lane].end_us = now;
            } else if slot.state != State::Closed {
                // A spawn over an open lifetime: its end was never observed.
                if slot.state != State::Unknown && !slot.lossy {
                    self.malformed += 1;
                }
                let lane = &mut lanes[slot.lane];
                close(lane, slot.state, now);
                lane.end_us = now;
            }
            slot.lane = lanes.len();
            slot.state = if spawn { State::Idle } else { State::Unknown };
            slot.lossy = false;
            let mut lane = Lane {
                executor: event.executor,
                task,
                generation: slot.generations,
                name: None,
                period_us: None,
                deadline_us: None,
                start_us: now,
                spawned: spawn,
                end_us: now,
                ended: false,
                spans: Vec::new(),
            };
            slot.generations += 1;
            if let Some(label) = self.pending.remove(&task) {
                apply(&mut lane, label);
            }
            lanes.push(lane);
            if spawn {
                return;
            }
        }

        let lane = &mut lanes[slot.lane];
        lane.end_us = now;
        slot.state = match (event.kind, slot.state) {
            (Kind::Ready(_), State::Ready(since)) => State::Ready(since),
            (Kind::Ready(_), State::Polling { since, queued_at }) => State::Polling {
                since,
                queued_at: queued_at.or(Some(now)),
            },
            (Kind::Ready(_), _) => State::Ready(now),
            (Kind::PollBegin(_), state) => {
                match state {
                    State::Ready(since) => lane.spans.push(span(SpanKind::Wait, since, now, true)),
                    // The previous poll never ended, or nothing queued this one.
                    State::Polling { .. } | State::Idle => {
                        self.malformed += 1;
                        close(lane, state, now);
                    }
                    _ => {}
                }
                State::Polling {
                    since: now,
                    queued_at: None,
                }
            }
            (Kind::PollEnd(_), State::Polling { since, queued_at }) => {
                lane.spans.push(span(SpanKind::Poll, since, now, true));
                queued_at.map_or(State::Idle, State::Ready)
            }
            (Kind::PollEnd(_), State::Unknown) => State::Idle,
            (Kind::PollEnd(_), state) => {
                self.malformed += 1;
                state
            }
            (_, state) => {
                // An end. Its poll may return later, or have returned already.
                lane.ended = true;
                match state {
                    State::Polling { since, .. } => slot.tail = Some((slot.lane, Some(since))),
                    State::Unknown => slot.tail = Some((slot.lane, None)),
                    _ => close(lane, state, now),
                }
                State::Closed
            }
        };
    }

    /// Ends every open span at `at` as incomplete. Open lifetimes stay
    /// open, with nothing known about what they do.
    fn cut(&mut self, at: u64) {
        for slot in self.tasks.values_mut() {
            if let Some((lane, Some(since))) = slot.tail.take() {
                self.lanes[lane]
                    .spans
                    .push(span(SpanKind::Poll, since, at, false));
            }
            if slot.state != State::Closed {
                close(&mut self.lanes[slot.lane], slot.state, at);
                slot.state = State::Unknown;
                slot.lossy = true;
            }
        }
        for busy in self.executors.values_mut() {
            if let Some(since) = busy.since.take() {
                busy.batches.push(span(SpanKind::Batch, since, at, false));
            }
        }
    }

    /// The timeline of all events so far. Spans still open end at the last
    /// event as incomplete. Clone the reducer first to keep feeding it.
    pub fn finish(mut self) -> Timeline {
        let (start_us, end_us) = self.range.unwrap_or_default();
        self.cut(end_us);
        for slot in self.tasks.values() {
            if slot.state != State::Closed {
                self.lanes[slot.lane].end_us = end_us;
            }
        }
        Timeline {
            start_us,
            end_us,
            executors: self
                .executors
                .into_iter()
                .map(|(id, busy)| Executor {
                    id,
                    batches: busy.batches,
                })
                .collect(),
            lanes: self.lanes,
            losses: self.losses,
            malformed: self.malformed,
        }
    }
}

fn apply(lane: &mut Lane, label: Label) {
    lane.name = Some(label.name);
    lane.period_us = label.period_us;
    lane.deadline_us = label.deadline_us;
}

/// Mark all open intervals as incomplete.
fn close(lane: &mut Lane, state: State, at: u64) {
    let queued_at = match state {
        State::Ready(since) => Some(since),
        State::Polling { since, queued_at } => {
            lane.spans.push(span(SpanKind::Poll, since, at, false));
            queued_at
        }
        _ => None,
    };
    if let Some(since) = queued_at {
        lane.spans.push(span(SpanKind::Wait, since, at, false));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn reduce(events: &[(u64, u32, Kind)]) -> Timeline {
        let mut reducer = Reducer::new();
        for &(time_us, executor, kind) in events {
            reducer.push(Event {
                time_us,
                executor,
                kind,
            });
        }
        reducer.finish()
    }

    fn wait(start_us: u64, end_us: u64) -> Span {
        span(SpanKind::Wait, start_us, end_us, true)
    }
    fn poll(start_us: u64, end_us: u64) -> Span {
        span(SpanKind::Poll, start_us, end_us, true)
    }
    fn cut(mut span: Span) -> Span {
        span.complete = false;
        span
    }

    use Kind::*;

    #[test]
    fn a_lifetime_splits_into_waits_and_polls() {
        let mut reducer = Reducer::new();
        // The label precedes the spawn and applies to it.
        reducer.info(TaskInfo {
            task: 7,
            name: "control",
            period_us: Some(1000),
            deadline_us: Some(50),
        });
        let events = [
            (0, PollStart),
            (0, Spawn(7)),
            (0, Ready(7)),
            (10, PollBegin(7)),
            (40, PollEnd(7)),
            (45, ExecutorIdle),
            (1000, Ready(7)),
            (1000, PollStart),
            (1030, PollBegin(7)),
            // The task ends inside its poll.
            (1090, End(7)),
            (1100, PollEnd(7)),
            (1100, ExecutorIdle),
        ];
        for (time_us, kind) in events {
            reducer.push(Event {
                time_us,
                executor: 1,
                kind,
            });
        }
        let timeline = reducer.finish();
        assert_eq!((timeline.start_us, timeline.end_us), (0, 1100));
        assert_eq!(timeline.malformed, 0);
        assert_eq!(
            timeline.executors,
            [Executor {
                id: 1,
                batches: vec![
                    span(SpanKind::Batch, 0, 45, true),
                    span(SpanKind::Batch, 1000, 1100, true)
                ],
            }]
        );
        let [lane] = &timeline.lanes[..] else {
            panic!("one lane")
        };
        assert_eq!((lane.executor, lane.task, lane.generation), (1, 7, 0));
        assert_eq!(lane.name.as_deref(), Some("control"));
        assert_eq!((lane.start_us, lane.end_us), (0, 1090));
        assert!(lane.spawned && lane.ended);
        assert_eq!(
            lane.spans,
            [
                wait(0, 10),
                poll(10, 40),
                wait(1000, 1030),
                poll(1030, 1100)
            ]
        );
        assert_eq!(
            lane.stats(),
            Stats {
                polls: 2,
                poll_us: 100,
                poll_max_us: 70,
                waits: 2,
                wait_us: 40,
                wait_max_us: 30,
                response_max_us: 100,
                // 40 µs meets the 50 µs deadline and 100 µs misses it.
                deadline_misses: 1,
                incomplete: 0,
            }
        );
    }

    #[test]
    fn an_end_after_its_poll_end_closes_the_lane_too() {
        let timeline = reduce(&[
            (0, 0, Spawn(1)),
            (0, 0, Ready(1)),
            (5, 0, PollBegin(1)),
            (9, 0, PollEnd(1)),
            (9, 0, End(1)),
        ]);
        let lane = &timeline.lanes[0];
        assert!(lane.ended);
        assert_eq!(lane.end_us, 9);
        assert_eq!(lane.spans, [wait(0, 5), poll(5, 9)]);
        assert_eq!(timeline.malformed, 0);
    }

    #[test]
    fn a_spawn_can_precede_the_previous_end_hook() {
        let timeline = reduce(&[
            (0, 0, Spawn(1)),
            (0, 0, Ready(1)),
            (5, 0, PollBegin(1)),
            (8, 0, Spawn(1)),
            (8, 0, Ready(1)),
            (9, 0, End(1)),
            (10, 0, PollEnd(1)),
            (12, 0, PollBegin(1)),
            (20, 0, PollEnd(1)),
        ]);
        assert_eq!(timeline.malformed, 0);
        assert_eq!(timeline.lanes.len(), 2);
        let old = &timeline.lanes[0];
        assert!(old.ended);
        assert_eq!(old.end_us, 9);
        assert_eq!(old.spans, [wait(0, 5), poll(5, 10)]);
        let new = &timeline.lanes[1];
        assert!(!new.ended);
        assert_eq!(new.spans, [wait(8, 12), poll(12, 20)]);
    }

    #[test]
    fn a_reused_id_starts_a_new_generation() {
        let timeline = reduce(&[
            (0, 0, Spawn(1)),
            (0, 0, Ready(1)),
            (5, 0, PollBegin(1)),
            (8, 0, End(1)),
            // An interrupt respawns the task before its last poll returns.
            (9, 0, Spawn(1)),
            (9, 0, Ready(1)),
            (10, 0, PollEnd(1)),
            (12, 0, PollBegin(1)),
            (20, 0, PollEnd(1)),
            // The same ID on another executor is a separate lane.
            (20, 3, Spawn(1)),
        ]);
        assert_eq!(timeline.malformed, 0);
        let lanes = &timeline.lanes;
        let keys: Vec<_> = lanes
            .iter()
            .map(|l| (l.executor, l.generation, l.ended))
            .collect();
        assert_eq!(keys, [(0, 0, true), (0, 1, false), (3, 0, false)]);
        assert_eq!(lanes[0].spans, [wait(0, 5), poll(5, 10)]);
        assert_eq!(lanes[0].end_us, 8);
        assert_eq!(lanes[1].spans, [wait(9, 12), poll(12, 20)]);
        assert_eq!(lanes[1].start_us, 9);
    }

    #[test]
    fn a_label_stays_with_its_lifetime() {
        let mut reducer = Reducer::new();
        let push = |reducer: &mut Reducer, time_us, kind| {
            reducer.push(Event {
                time_us,
                executor: 0,
                kind,
            })
        };
        let label = |name| TaskInfo {
            task: 1,
            name,
            period_us: None,
            deadline_us: None,
        };
        push(&mut reducer, 0, Spawn(1));
        reducer.info(label("first"));
        push(&mut reducer, 1, End(1));
        push(&mut reducer, 2, Spawn(1));
        push(&mut reducer, 3, End(1));
        // No lifetime is open, so this one waits for the next.
        reducer.info(label("third"));
        push(&mut reducer, 4, Spawn(1));
        let names: Vec<_> = reducer
            .finish()
            .lanes
            .into_iter()
            .map(|lane| lane.name)
            .collect();
        assert_eq!(names, [Some("first".into()), None, Some("third".into())]);
    }

    #[test]
    fn a_ready_during_a_poll_counts_from_the_first_wake() {
        let timeline = reduce(&[
            (0, 0, Spawn(1)),
            (0, 0, Ready(1)),
            (0, 0, PollBegin(1)),
            (3, 0, Ready(1)),
            (4, 0, Ready(1)),
            (10, 0, PollEnd(1)),
            (25, 0, PollBegin(1)),
            (30, 0, PollEnd(1)),
        ]);
        assert_eq!(timeline.malformed, 0);
        assert_eq!(
            timeline.lanes[0].spans,
            // Every event of the first wait ties at zero.
            [wait(0, 0), poll(0, 10), wait(3, 25), poll(25, 30)]
        );
        assert_eq!(timeline.lanes[0].stats().response_max_us, 27);
    }

    #[test]
    fn a_late_attach_infers_only_what_it_saw() {
        let timeline = reduce(&[
            // Each task is already in the middle of something.
            (100, 0, PollEnd(1)),
            (100, 0, ExecutorIdle),
            (110, 0, PollBegin(2)),
            (120, 0, PollEnd(2)),
            (130, 0, Ready(1)),
            (140, 0, PollBegin(1)),
            (150, 0, End(3)),
            (151, 0, PollEnd(3)),
        ]);
        assert_eq!(timeline.malformed, 0);
        assert!(timeline.executors[0].batches.is_empty());
        let [one, two, three] = &timeline.lanes[..] else {
            panic!("three lanes")
        };
        assert!(!one.spawned && !two.spawned && !three.spawned);
        assert_eq!(one.start_us, 100);
        // The trace ends inside the poll.
        assert_eq!(one.spans, [wait(130, 140), cut(poll(140, 151))]);
        assert_eq!(one.end_us, 151);
        assert_eq!(two.spans, [poll(110, 120)]);
        // An end with nothing before it leaves an empty, ended lane.
        assert!(three.ended && three.spans.is_empty());
        assert_eq!(one.stats().incomplete, 1);
        assert_eq!(one.stats().polls, 0);
    }

    #[test]
    fn a_loss_cuts_every_open_span() {
        let timeline = reduce(&[
            (0, 0, PollStart),
            (0, 0, Spawn(1)),
            (0, 0, Ready(1)),
            (0, 0, Spawn(2)),
            (0, 0, Ready(2)),
            (5, 0, PollBegin(1)),
            // The executor value of a loss means nothing.
            (90, 99, Lost(12)),
            // The poll of task 1 ended inside the loss. Task 2 ended and
            // was respawned.
            (95, 0, Ready(1)),
            (96, 0, PollEnd(2)),
            (96, 0, Spawn(2)),
            (97, 0, ExecutorIdle),
            (98, 0, PollBegin(1)),
            (99, 0, PollEnd(1)),
        ]);
        assert_eq!(timeline.malformed, 0);
        assert_eq!(
            timeline.losses,
            [Loss {
                start_us: 5,
                end_us: 90,
                count: 12
            }]
        );
        assert_eq!(
            timeline.executors,
            [Executor {
                id: 0,
                batches: vec![cut(span(SpanKind::Batch, 0, 5, true))],
            }]
        );
        let [one, two, again] = &timeline.lanes[..] else {
            panic!("three lanes")
        };
        // One lane continues across the loss.
        assert_eq!(
            one.spans,
            [wait(0, 5), cut(poll(5, 5)), wait(95, 98), poll(98, 99)]
        );
        assert_eq!(two.spans, [cut(wait(0, 5))]);
        assert!(!two.ended);
        assert_eq!(two.end_us, 96);
        assert_eq!((again.generation, again.start_us), (1, 96));
    }

    #[test]
    fn contradictions_are_counted_and_survived() {
        let timeline = reduce(&[
            (10, 0, Spawn(1)),
            // A poll that nothing queued.
            (11, 0, PollBegin(1)),
            // A second poll before the first ended.
            (12, 0, PollBegin(1)),
            (13, 0, PollEnd(1)),
            // A poll end with no poll.
            (14, 0, PollEnd(1)),
            // Time moves backwards and is held at 14.
            (2, 0, Ready(1)),
            // A spawn over a lifetime that never ended.
            (15, 0, Spawn(1)),
            (16, 0, PollStart),
            (17, 0, PollStart),
        ]);
        assert_eq!(timeline.malformed, 6);
        let [first, second] = &timeline.lanes[..] else {
            panic!("two lanes")
        };
        assert_eq!(
            first.spans,
            [cut(poll(11, 12)), poll(12, 13), cut(wait(14, 15))]
        );
        assert_eq!(first.end_us, 15);
        assert!(!first.ended);
        assert!(second.spawned);
        assert_eq!(
            timeline.executors[0].batches,
            [
                cut(span(SpanKind::Batch, 16, 17, true)),
                cut(span(SpanKind::Batch, 17, 17, true))
            ]
        );
        assert_eq!(reduce(&[]), Timeline::default());
    }
}
