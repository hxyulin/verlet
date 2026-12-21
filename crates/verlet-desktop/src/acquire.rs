//! Bounded copies of the desktop histories around one source-clock instant.
//! The display pump fills them from readers that already exist. Nothing here
//! attaches a watch, changes a rate or reads the target.
use crate::{
    history::Event,
    model::{Index, Snapshot},
    reader::{History, LIMIT, WINDOW_US},
    trigger::{Detector, Edge, Hit},
};
use std::{
    fmt, mem,
    sync::{Arc, Mutex, Weak},
};
use verlet_core::{ClockSource, WatchEvent};
use verlet_desktop::derived::End;

/// A watched row and the history its reader fills. The capture never keeps
/// the history alive, so a stopped or replaced watch releases its reader.
pub type Tap = (Index, Weak<Mutex<History>>);

/// The instant a capture is aligned to. Any caller may choose it. It only has
/// to be a time on the clock that every captured trace shares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Anchor {
    pub clock: ClockSource,
    pub time_us: u64,
}

/// How far a capture reaches before and after its anchor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub pre_us: u64,
    pub post_us: u64,
}

impl Span {
    pub fn new(pre_us: u64, post_us: u64) -> Result<Self, String> {
        match pre_us.checked_add(post_us) {
            Some(1..=WINDOW_US) => Ok(Self { pre_us, post_us }),
            _ => Err(format!(
                "Before plus after must be more than 0 and at most {} ms.",
                WINDOW_US / 1000
            )),
        }
    }

    /// One history holds a fixed number of events, so a fast stream fits a
    /// shorter window.
    pub fn fit(self, rate_hz: u32) -> Result<(), String> {
        let total = u128::from(self.pre_us + self.post_us);
        // Both endpoints count. Exactly LIMIT periods contain LIMIT + 1 samples.
        let maximum = LIMIT as u128 * 1_000_000 - 1;
        if total * u128::from(rate_hz) > maximum {
            let us = maximum / u128::from(rate_hz);
            return Err(format!(
                "At {rate_hz} Hz, before plus after can be at most {} ms.",
                us as f64 / 1000.
            ));
        }
        Ok(())
    }

    /// Inclusive bounds. They stop at either end of the clock.
    pub fn around(self, at: u64) -> [u64; 2] {
        [
            at.saturating_sub(self.pre_us),
            at.saturating_add(self.post_us),
        ]
    }
}

/// Why a trace stopped collecting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tail {
    /// A later observation on this trace proved the window closed.
    Complete,
    /// The window held more events than one history may keep.
    Limit,
    /// The history evicted events before the capture read them.
    Overrun,
    /// The operator stopped the capture first.
    Stopped,
    /// The watch was stopped, removed or replaced.
    Replaced,
    /// The stream finished, with its terminal error if it had one.
    Ended(Option<String>),
}

impl fmt::Display for Tail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Complete => f.write_str("complete"),
            Self::Limit => write!(f, "cut at {LIMIT} events"),
            Self::Overrun => f.write_str("history overrun"),
            Self::Stopped => f.write_str("stopped early"),
            Self::Replaced => f.write_str("watch stopped"),
            Self::Ended(None) => f.write_str("stream ended"),
            Self::Ended(Some(error)) => write!(f, "stream failed · {error}"),
        }
    }
}

struct Collector {
    node: Index,
    buffer: Weak<Mutex<History>>,
    /// How many of this reader's events were examined. Empty before the
    /// first pass, which starts from the retained history.
    seen: Option<u64>,
    events: Vec<WatchEvent>,
    before_us: Option<u64>,
    covered: bool,
    tail: Option<Tail>,
}

impl Collector {
    /// Completion depends on this trace's own timestamps. The order and
    /// delay of delivery between traces cannot change what is kept.
    fn advance(&mut self, [start, end]: [u64; 2]) {
        if self.tail.is_some() {
            return;
        }
        let Some(buffer) = self.buffer.upgrade() else {
            self.tail = Some(Tail::Replaced);
            return;
        };
        let history = buffer.lock().expect("desktop history poisoned");
        let first = history.total - history.events.len() as u64;
        let from = match self.seen {
            Some(seen) if seen < first => {
                self.tail = Some(Tail::Overrun);
                return;
            }
            Some(seen) => (seen - first) as usize,
            None => {
                let from = history.events.partition_point(|e| e.time_us() < start);
                self.before_us = from
                    .checked_sub(1)
                    .map(|i| history.events[i].time_us())
                    .or(history.before_us);
                // The history must reach back to the start, and nothing
                // inside the window may have been evicted.
                self.covered = match self.before_us {
                    Some(us) => us < start,
                    None => history.events.front().is_some_and(|e| e.time_us() == start),
                };
                from
            }
        };
        for event in history.events.range(from..) {
            let at = event.time_us();
            if at > end {
                self.tail = Some(Tail::Complete);
                break;
            }
            if at < start {
                // Only a reader that was still behind the window gets here.
                self.before_us = Some(at);
                self.covered = true;
                continue;
            }
            if self.events.is_empty() && self.before_us.is_none() && at == start {
                self.covered = true;
            }
            if self.events.len() == LIMIT {
                self.tail = Some(Tail::Limit);
                break;
            }
            self.events.push(event.clone());
        }
        self.seen = Some(history.total);
        if self.tail.is_none()
            && let Some(end) = &history.end
        {
            self.tail = Some(Tail::Ended(end.as_ref().err().map(ToString::to_string)));
        }
    }
}

/// Immutable events of one row inside the capture bounds.
pub struct Trace {
    pub node: Index,
    /// A new generation, so chart caches never mix it with the live reader.
    pub snapshot: Snapshot,
    /// The history reached back to the start of the window.
    pub covered: bool,
    pub tail: Tail,
}

impl Trace {
    /// What is missing from this trace, if anything.
    pub fn problem(&self) -> Option<String> {
        match (self.covered, &self.tail) {
            (true, Tail::Complete) => None,
            (true, tail) => Some(tail.to_string()),
            (false, Tail::Complete) => Some("history starts late".into()),
            (false, tail) => Some(format!("history starts late, {tail}")),
        }
    }
}

pub struct Acquisition {
    pub anchor: Anchor,
    pub start_us: u64,
    pub end_us: u64,
    pub traces: Vec<Trace>,
}

/// Collects the same inclusive window from several histories on one clock.
pub struct Capture {
    anchor: Anchor,
    bounds: [u64; 2],
    traces: Vec<Collector>,
}

impl Capture {
    pub fn new(anchor: Anchor, span: Span, taps: impl IntoIterator<Item = Tap>) -> Self {
        Self {
            anchor,
            bounds: span.around(anchor.time_us),
            traces: taps
                .into_iter()
                .map(|(node, buffer)| Collector {
                    node,
                    buffer,
                    seen: None,
                    events: Vec::new(),
                    before_us: None,
                    covered: false,
                    tail: None,
                })
                .collect(),
        }
    }

    /// Read what the histories received since the last pass. True once
    /// every trace has settled.
    pub fn advance(&mut self) -> bool {
        for trace in &mut self.traces {
            trace.advance(self.bounds);
        }
        self.waiting().next().is_none()
    }

    /// Rows that have not yet delivered an observation past the window.
    pub fn waiting(&self) -> impl Iterator<Item = Index> + '_ {
        self.traces
            .iter()
            .filter(|t| t.tail.is_none())
            .map(|t| t.node)
    }

    /// Settle with what has arrived. A silent stream would otherwise hold
    /// the capture open for good.
    pub fn stop(&mut self) {
        for trace in &mut self.traces {
            trace.tail.get_or_insert(Tail::Stopped);
        }
    }

    pub fn finish(self) -> Acquisition {
        let [start_us, end_us] = self.bounds;
        Acquisition {
            anchor: self.anchor,
            start_us,
            end_us,
            traces: self
                .traces
                .into_iter()
                .map(|t| {
                    let tail = t.tail.unwrap_or(Tail::Stopped);
                    Trace {
                        node: t.node,
                        covered: t.covered,
                        snapshot: Snapshot {
                            total: t.events.len() as u64,
                            events: t.events.into(),
                            before_us: t.before_us,
                            end: match &tail {
                                Tail::Ended(None) => End::Drained,
                                Tail::Ended(Some(error)) => End::Failed(error.as_str().into()),
                                _ => End::Frozen,
                            },
                            generation: Arc::new(()),
                        },
                        tail,
                    }
                })
                .collect(),
        }
    }
}

pub enum Outcome {
    Captured(Hit, Acquisition),
    Stopped(&'static str),
}

pub enum Status {
    Armed,
    /// The rows that have not delivered an observation past the window.
    /// Empty once the capture waits for its tab to collect it.
    Collecting(Vec<Index>),
}

enum State {
    Armed {
        detector: Detector,
        span: Span,
        clock: ClockSource,
        source: Tap,
        others: Vec<Tap>,
        /// Events of the source reader already examined.
        seen: u64,
    },
    Collecting(Hit, Capture),
    Finished,
}

/// A single-shot trigger and the capture it starts. The display pump
/// advances it. The tab reads the outcome.
pub struct Job {
    state: State,
    outcome: Option<Outcome>,
}

/// Feed unread events to the detector. What the history already held when
/// the trigger was armed is pre-trigger history and cannot fire it.
fn detect(
    detector: &mut Detector,
    buffer: &Weak<Mutex<History>>,
    seen: &mut u64,
) -> Result<Option<Hit>, &'static str> {
    let Some(buffer) = buffer.upgrade() else {
        return Err("The trigger watch stopped.");
    };
    let history = buffer.lock().expect("desktop history poisoned");
    let first = history.total - history.events.len() as u64;
    let from = match mem::replace(seen, history.total) {
        // Evicted events are lost to the detector like any other gap.
        seen if seen < first => {
            detector.reset();
            0
        }
        seen => (seen - first) as usize,
    };
    for event in history.events.range(from..) {
        if let Some(hit) = detector.feed(Event::from(event)) {
            return Ok(Some(hit));
        }
    }
    if history.end.is_some() {
        return Err("The stream ended before the trigger.");
    }
    Ok(None)
}

impl Job {
    /// The source and the other taps must share `clock`.
    pub fn armed(
        edge: Edge,
        span: Span,
        clock: ClockSource,
        source: Tap,
        others: Vec<Tap>,
    ) -> Self {
        // The pump may drain a complete crossing before its first pass over this job.
        let seen = source.1.upgrade().map_or(0, |buffer| {
            buffer.lock().expect("desktop history poisoned").total
        });
        Self {
            state: State::Armed {
                detector: Detector::new(edge),
                span,
                clock,
                source,
                others,
                seen,
            },
            outcome: None,
        }
    }

    pub fn status(&self) -> Status {
        match &self.state {
            State::Armed { .. } => Status::Armed,
            State::Collecting(_, capture) => Status::Collecting(capture.waiting().collect()),
            State::Finished => Status::Collecting(Vec::new()),
        }
    }

    pub fn finished(&self) -> bool {
        matches!(self.state, State::Finished)
    }

    pub fn take(&mut self) -> Option<Outcome> {
        self.outcome.take()
    }

    /// One bounded pass over the events that arrived since the last one.
    /// The result depends only on each reader's event order, so the pump's
    /// timing and batch sizes cannot change it. True if the state changed.
    pub fn advance(&mut self) -> bool {
        match &mut self.state {
            State::Finished => false,
            State::Collecting(_, capture) => {
                let settled = capture.advance();
                if settled {
                    self.finish();
                }
                settled
            }
            State::Armed {
                detector,
                source,
                seen,
                ..
            } => {
                let hit = match detect(detector, &source.1, seen) {
                    Ok(None) => return false,
                    Ok(Some(hit)) => hit,
                    Err(reason) => {
                        self.state = State::Finished;
                        self.outcome = Some(Outcome::Stopped(reason));
                        return true;
                    }
                };
                let State::Armed {
                    span,
                    clock,
                    source,
                    others,
                    ..
                } = mem::replace(&mut self.state, State::Finished)
                else {
                    unreachable!("armed above")
                };
                let anchor = Anchor {
                    clock,
                    time_us: hit.sample.time_us,
                };
                let mut capture = Capture::new(anchor, span, std::iter::once(source).chain(others));
                let settled = capture.advance();
                self.state = State::Collecting(hit, capture);
                if settled {
                    self.finish();
                }
                true
            }
        }
    }

    /// Disarm, or settle a running capture with what has arrived.
    pub fn stop(&mut self) {
        match &mut self.state {
            State::Finished => {}
            State::Armed { .. } => {
                self.state = State::Finished;
                self.outcome = Some(Outcome::Stopped("Stopped before the trigger."));
            }
            State::Collecting(_, capture) => {
                capture.advance();
                capture.stop();
                self.finish();
            }
        }
    }

    fn finish(&mut self) {
        if let State::Collecting(hit, capture) = mem::replace(&mut self.state, State::Finished) {
            self.outcome = Some(Outcome::Captured(hit, capture.finish()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        reader::Buffer,
        trigger::{Bound, Slope},
    };
    use verlet_core::{Error, GapReason, Sample, Value};

    const CLOCK: ClockSource = ClockSource::Target;

    fn sample(sequence: u64, time_us: u64, value: u64) -> WatchEvent {
        WatchEvent::Sample(Sample {
            sequence,
            time_us,
            value: Value::U64(value),
        })
    }

    fn push(buffer: &Buffer, events: impl IntoIterator<Item = WatchEvent>) {
        let mut history = buffer.lock().unwrap();
        for event in events {
            history.push(event);
        }
    }

    fn tap(node: Index, buffer: &Buffer) -> Tap {
        (node, Arc::downgrade(buffer))
    }

    fn window(at: u64, pre: u64, post: u64, buffers: &[&Buffer]) -> Capture {
        Capture::new(
            Anchor {
                clock: CLOCK,
                time_us: at,
            },
            Span::new(pre, post).unwrap(),
            buffers.iter().enumerate().map(|(i, b)| tap(i, b)),
        )
    }

    fn times(trace: &Trace) -> Vec<u64> {
        trace
            .snapshot
            .events
            .iter()
            .map(WatchEvent::time_us)
            .collect()
    }

    fn rising(level: i128, hysteresis: i128) -> Edge {
        Edge::new(
            Slope::Rising,
            Bound::Integer(level),
            Bound::Integer(hysteresis),
        )
        .unwrap()
    }

    #[test]
    fn window_keeps_endpoint_ties_and_closes_on_a_later_observation() {
        let buffer = Buffer::default();
        let stamps = [0, 100, 100, 200, 300, 300];
        push(
            &buffer,
            stamps
                .iter()
                .enumerate()
                .map(|(i, &us)| sample(i as u64, us, 0)),
        );
        let mut capture = window(200, 100, 100, &[&buffer]);
        // The last tie could still be followed by another one.
        assert!(!capture.advance());
        assert_eq!(capture.waiting().collect::<Vec<_>>(), [0]);
        push(&buffer, [sample(6, 300, 0)]);
        assert!(!capture.advance());
        push(&buffer, [sample(7, 301, 0), sample(8, 302, 0)]);
        assert!(capture.advance());
        let result = capture.finish();
        assert_eq!((result.start_us, result.end_us), (100, 300));
        let trace = &result.traces[0];
        assert_eq!(times(trace), [100, 100, 200, 300, 300, 300]);
        assert_eq!(trace.snapshot.before_us, Some(0));
        assert_eq!(trace.snapshot.total, 6);
        assert_eq!(trace.snapshot.end, End::Frozen);
        assert_eq!((trace.covered, &trace.tail), (true, &Tail::Complete));
        assert_eq!(trace.problem(), None);
    }

    #[test]
    fn bounds_stop_at_both_ends_of_the_clock() {
        let span = Span::new(100, 100).unwrap();
        assert_eq!(span.around(30), [0, 130]);
        assert_eq!(span.around(u64::MAX - 30), [u64::MAX - 130, u64::MAX]);
        assert!(Span::new(0, 0).is_err());
        assert!(Span::new(u64::MAX, 1).is_err());
        assert!(Span::new(WINDOW_US, 1).is_err());
        assert!(Span::new(WINDOW_US, 0).is_ok());
        let second = Span::new(500_000, 500_000).unwrap();
        assert!(second.fit(9_999).is_ok());
        assert!(second.fit(10_000).is_err());
        assert_eq!(
            second.fit(20_000).unwrap_err(),
            "At 20000 Hz, before plus after can be at most 499.999 ms."
        );
        assert!(Span::new(WINDOW_US, 0).unwrap().fit(u32::MAX).is_err());

        // No observation can pass the end of the clock, so the stream's own
        // end settles the trace.
        let buffer = Buffer::default();
        push(
            &buffer,
            [sample(0, u64::MAX - 200, 0), sample(1, u64::MAX, 0)],
        );
        let mut capture = window(u64::MAX - 30, 100, 100, &[&buffer]);
        assert!(!capture.advance());
        buffer.lock().unwrap().end = Some(Ok(()));
        assert!(capture.advance());
        let result = capture.finish();
        assert_eq!(times(&result.traces[0]), [u64::MAX]);
        assert_eq!(result.traces[0].tail, Tail::Ended(None));
        assert_eq!(result.traces[0].snapshot.end, End::Drained);
    }

    #[test]
    fn incomplete_history_before_the_anchor_is_reported() {
        let late = Buffer::default();
        push(&late, [sample(0, 150, 0), sample(1, 400, 0)]);
        let exact = Buffer::default();
        push(&exact, [sample(0, 100, 0), sample(1, 400, 0)]);
        let empty = Buffer::default();
        let mut capture = window(200, 100, 100, &[&late, &exact, &empty]);
        assert!(!capture.advance());
        // This reader starts after the window opened.
        push(&empty, [sample(0, 250, 0), sample(1, 400, 0)]);
        assert!(capture.advance());
        let result = capture.finish();
        let [late, exact, empty] = &result.traces[..] else {
            panic!()
        };
        assert_eq!((late.covered, times(late)), (false, vec![150]));
        assert_eq!(late.problem().as_deref(), Some("history starts late"));
        assert_eq!((exact.covered, times(exact)), (true, vec![100]));
        assert_eq!((empty.covered, times(empty)), (false, vec![250]));

        // Evicting an event inside the window loses coverage. An evicted
        // event before the window proves the history reached back.
        for (evicted, covered) in [(120, false), (40, true)] {
            let buffer = Buffer::default();
            push(&buffer, [sample(1, 150, 0), sample(2, 400, 0)]);
            buffer.lock().unwrap().before_us = Some(evicted);
            let mut capture = window(200, 100, 100, &[&buffer]);
            assert!(capture.advance());
            let result = capture.finish();
            let trace = &result.traces[0];
            assert_eq!(trace.covered, covered);
            assert_eq!(trace.snapshot.before_us, Some(evicted));
        }
    }

    #[test]
    fn ended_replaced_and_stopped_traces_settle_as_partial() {
        let failed = Buffer::default();
        push(&failed, [sample(0, 0, 0), sample(1, 200, 0)]);
        failed.lock().unwrap().end = Some(Err(Error::InvalidMetadata("lost link")));
        let replaced = Buffer::default();
        push(&replaced, [sample(0, 0, 0), sample(1, 200, 0)]);
        let silent = Buffer::default();
        push(&silent, [sample(0, 0, 0), sample(1, 250, 0)]);
        let done = Buffer::default();
        push(&done, [sample(0, 0, 0), sample(1, 900, 0)]);
        let mut capture = window(200, 100, 100, &[&failed, &replaced, &silent, &done]);
        assert!(!capture.advance());
        assert_eq!(capture.waiting().collect::<Vec<_>>(), [1, 2]);
        drop(replaced);
        assert!(!capture.advance());
        assert_eq!(capture.waiting().collect::<Vec<_>>(), [2]);
        capture.stop();
        let result = capture.finish();
        let [failed, replaced, silent, done] = &result.traces[..] else {
            panic!()
        };
        assert!(matches!(&failed.tail, Tail::Ended(Some(_))));
        assert!(matches!(failed.snapshot.end, End::Failed(_)));
        assert!(failed.problem().unwrap().starts_with("stream failed"));
        assert_eq!(
            (&replaced.tail, times(replaced)),
            (&Tail::Replaced, vec![200])
        );
        assert_eq!((&silent.tail, times(silent)), (&Tail::Stopped, vec![250]));
        assert_eq!(silent.problem().as_deref(), Some("stopped early"));
        assert_eq!((&done.tail, times(done).len()), (&Tail::Complete, 0));
    }

    #[test]
    fn bursts_stay_within_the_history_limit() {
        // More events than one history holds arrive between two passes.
        let buffer = Buffer::default();
        push(&buffer, [sample(0, 0, 0)]);
        let mut overrun = window(200, 100, 100, &[&buffer]);
        assert!(!overrun.advance());
        push(&buffer, (1..=LIMIT as u64 + 2).map(|i| sample(i, 150, 0)));
        assert!(overrun.advance());
        let result = overrun.finish();
        let trace = &result.traces[0];
        assert_eq!(
            (&trace.tail, trace.snapshot.events.len()),
            (&Tail::Overrun, 0)
        );

        // A window with more events than the limit keeps the first ones.
        let buffer = Buffer::default();
        push(&buffer, [sample(0, 0, 0)]);
        let mut full = window(200, 100, 100, &[&buffer]);
        for chunk in 0..3 {
            assert!(!full.advance());
            let base = 1 + chunk * 4000;
            push(&buffer, (base..base + 4000).map(|i| sample(i, 150, i)));
        }
        assert!(full.advance());
        let result = full.finish();
        let trace = &result.traces[0];
        assert_eq!(trace.tail, Tail::Limit);
        assert_eq!(trace.snapshot.events.len(), LIMIT);
        assert_eq!(
            trace.snapshot.events[LIMIT - 1],
            sample(LIMIT as u64, 150, LIMIT as u64)
        );
        assert_eq!(trace.problem().unwrap(), format!("cut at {LIMIT} events"));
    }

    #[test]
    fn delivery_order_between_traces_does_not_change_the_capture() {
        let events: Vec<_> = (0..40).map(|i| sample(i, i * 25, i)).collect();
        let expected: Vec<_> = events[4..=12].to_vec();
        // The other trace is far ahead, far behind or arrives in pieces.
        for chunks in [vec![40], vec![2, 38], vec![3; 14], vec![1; 40]] {
            let source = Buffer::default();
            let other = Buffer::default();
            push(&source, events.iter().cloned());
            let mut pending = events.iter().cloned();
            let mut capture = None;
            for size in chunks {
                push(&other, pending.by_ref().take(size));
                let capture = capture.get_or_insert_with(|| capture_at(&source, &other));
                capture.advance();
            }
            let mut capture = capture.unwrap();
            assert!(capture.advance());
            let result = capture.finish();
            for trace in &result.traces {
                assert_eq!(trace.snapshot.events[..], expected[..]);
                assert_eq!((trace.covered, &trace.tail), (true, &Tail::Complete));
            }
        }
    }

    fn capture_at(source: &Buffer, other: &Buffer) -> Capture {
        window(200, 100, 100, &[source, other])
    }

    /// A sawtooth from 0 through 9. One frame of the third ramp is lost
    /// between the hysteresis limit and the level.
    fn sawtooth() -> Vec<WatchEvent> {
        (0..60)
            .map(|i| {
                if i == 24 {
                    WatchEvent::Gap {
                        sequence: i,
                        time_us: i * 1000,
                        count: 1,
                        reason: GapReason::LatePoll,
                    }
                } else {
                    sample(i, i * 1000, i % 10)
                }
            })
            .collect()
    }

    fn run(chunk: usize) -> (Hit, Acquisition) {
        let source = Buffer::default();
        let other = Buffer::default();
        let mut job = Job::armed(
            rising(5, 2),
            Span::new(3000, 4000).unwrap(),
            CLOCK,
            tap(0, &source),
            vec![tap(1, &other)],
        );
        // Include the first batch after arming, even if it contains the entire edge.
        for events in sawtooth().chunks(chunk) {
            push(&source, events.iter().cloned());
            push(&other, events.iter().cloned());
            job.advance();
        }
        assert!(job.finished());
        let Some(Outcome::Captured(hit, result)) = job.take() else {
            panic!("expected a capture")
        };
        (hit, result)
    }

    #[test]
    fn batch_size_does_not_change_the_hit_or_the_window() {
        let (hit, first) = run(1);
        assert_eq!((hit.previous.time_us, hit.sample.time_us), (4000, 5000));
        assert_eq!(first.anchor.time_us, 5000);
        assert_eq!((first.start_us, first.end_us), (2000, 9000));
        assert_eq!(
            times(&first.traces[0]),
            (2..=9).map(|i| i * 1000).collect::<Vec<_>>()
        );
        for chunk in [7, 64] {
            let (again, result) = run(chunk);
            assert_eq!(again, hit);
            for (a, b) in first.traces.iter().zip(&result.traces) {
                assert_eq!(a.snapshot.events, b.snapshot.events);
                assert_eq!((a.covered, &a.tail), (b.covered, &b.tail));
            }
        }
    }

    #[test]
    fn retained_history_cannot_fire_and_a_gap_breaks_the_approach() {
        let source = Buffer::default();
        let all = sawtooth();
        // The ramp is already past the hysteresis limit when the trigger arms.
        push(&source, all[..14].iter().cloned());
        let mut job = Job::armed(
            rising(5, 2),
            Span::new(30_000, 1000).unwrap(),
            CLOCK,
            tap(0, &source),
            vec![],
        );
        assert!(!job.advance());
        // The first crossing has no approach since arming. The second lost
        // a frame on the way up. The third has every sample.
        push(&source, all[14..35].iter().cloned());
        assert!(!job.advance());
        assert!(matches!(job.status(), Status::Armed));
        push(&source, all[35..36].iter().cloned());
        assert!(job.advance());
        assert!(matches!(job.status(), Status::Collecting(_)));
        push(&source, all[36..].iter().cloned());
        assert!(job.advance());
        let Some(Outcome::Captured(hit, result)) = job.take() else {
            panic!("expected a capture")
        };
        assert_eq!(hit.sample.time_us, 35_000);
        // The window reaches back into events from before arming, and keeps
        // the gap where it happened.
        let trace = &result.traces[0];
        assert_eq!(times(trace).first(), Some(&5000));
        assert!(matches!(
            trace.snapshot.events[19],
            WatchEvent::Gap {
                time_us: 24_000,
                ..
            }
        ));
        assert_eq!((trace.covered, &trace.tail), (true, &Tail::Complete));
    }

    #[test]
    fn a_trigger_stops_when_its_stream_ends_or_its_watch_goes_away() {
        let stopped = |job: &mut Job| match job.take() {
            Some(Outcome::Stopped(reason)) => reason,
            _ => panic!("expected a stop"),
        };
        let arm = |buffer: &Buffer| {
            Job::armed(
                rising(5, 2),
                Span::new(1000, 1000).unwrap(),
                CLOCK,
                tap(0, buffer),
                vec![],
            )
        };
        let source = Buffer::default();
        let mut job = arm(&source);
        assert!(!job.advance());
        push(&source, [sample(0, 0, 0)]);
        source.lock().unwrap().end = Some(Ok(()));
        assert!(job.advance());
        assert_eq!(stopped(&mut job), "The stream ended before the trigger.");
        assert!(job.finished() && !job.advance());

        let source = Buffer::default();
        let mut job = arm(&source);
        drop(source);
        assert!(job.advance());
        assert_eq!(stopped(&mut job), "The trigger watch stopped.");

        let source = Buffer::default();
        let mut job = arm(&source);
        job.stop();
        assert_eq!(stopped(&mut job), "Stopped before the trigger.");

        // A burst that evicts unread events resets the approach. The
        // crossing inside the lost part cannot fire.
        let source = Buffer::default();
        let mut job = arm(&source);
        assert!(!job.advance());
        push(&source, [sample(0, 0, 0)]);
        assert!(!job.advance());
        push(&source, (1..=LIMIT as u64 + 1).map(|i| sample(i, i, 9)));
        assert!(!job.advance());
        push(&source, [sample(LIMIT as u64 + 2, LIMIT as u64 + 2, 0)]);
        push(&source, [sample(LIMIT as u64 + 3, LIMIT as u64 + 3, 9)]);
        assert!(job.advance());
    }

    #[test]
    fn the_pump_hands_over_the_last_events_of_a_failed_stream() {
        use crate::reader::Pump;
        use std::time::{Duration, Instant};
        use verlet_core::{
            Capability, Descriptor, MockHandlers, MockTarget, Operation, ScalarType, Signature,
            SourceError,
        };
        let mut board = MockTarget::new("test".parse().unwrap());
        let id: verlet_core::CapabilityId = "signal".parse().unwrap();
        board
            .add_capability(
                Capability::new(
                    id.clone(),
                    vec![],
                    vec![Signature::Subscribe(Descriptor::scalar(ScalarType::U64))],
                ),
                &[Operation::Subscribe],
                MockHandlers::default().sample(|us| match us {
                    200_000 => Err(SourceError::Failed("link lost".into())),
                    _ => Ok(Value::U64(us / 10_000 % 10)),
                }),
            )
            .unwrap();
        let session = board.open().unwrap();
        let pump = Pump::new(|| true).unwrap();
        let buffer = pump.subscribe(session.watch(&id, 100).unwrap()).unwrap();
        let job = Job::armed(
            rising(5, 2),
            Span::new(30_000, 500_000).unwrap(),
            ClockSource::Host,
            tap(0, &buffer),
            vec![],
        );
        let job = Arc::new(Mutex::new(job));
        pump.capture(&job).unwrap();
        let start = Instant::now();
        while !job.lock().unwrap().finished() {
            board.sample_due();
            board.advance_us(10_000).unwrap();
            assert!(start.elapsed() < Duration::from_secs(2));
            std::thread::sleep(Duration::from_millis(1));
        }
        let Some(Outcome::Captured(hit, result)) = job.lock().unwrap().take() else {
            panic!("expected a partial capture")
        };
        // Whichever ramp the pump saw first, the window runs into the failure.
        assert_eq!(hit.sample.time_us % 100_000, 50_000);
        assert_eq!(hit.sample.value, crate::history::Scalar::Integer(5));
        let trace = &result.traces[0];
        assert!(matches!(&trace.tail, Tail::Ended(Some(error)) if error.contains("link lost")));
        assert!(matches!(trace.snapshot.end, End::Failed(_)));
        assert_eq!(
            times(trace),
            (hit.sample.time_us - 30_000..200_000)
                .step_by(10_000)
                .collect::<Vec<_>>()
        );
        assert!(trace.covered);
        // The reader is gone. Nothing keeps the history alive but the test.
        drop(pump);
        assert_eq!(Arc::strong_count(&buffer), 1);
    }

    #[test]
    fn stopping_a_capture_keeps_what_a_silent_trace_delivered() {
        let source = Buffer::default();
        let silent = Buffer::default();
        push(&silent, [sample(0, 0, 1), sample(1, 1500, 1)]);
        let mut job = Job::armed(
            rising(5, 2),
            Span::new(1000, 1000).unwrap(),
            CLOCK,
            tap(0, &source),
            vec![tap(1, &silent)],
        );
        assert!(!job.advance());
        push(&source, (0..8).map(|i| sample(i, i * 500, i * 2)));
        assert!(job.advance());
        // The source passed the end of its window. The other trace did not.
        let Status::Collecting(waiting) = job.status() else {
            panic!("expected a running capture")
        };
        assert_eq!(waiting, [1]);
        assert!(!job.advance());
        push(&silent, [sample(2, 2000, 1)]);
        job.stop();
        let Some(Outcome::Captured(hit, result)) = job.take() else {
            panic!("expected a partial capture")
        };
        assert_eq!(hit.sample.time_us, 1500);
        assert_eq!((result.start_us, result.end_us), (500, 2500));
        assert_eq!(result.traces[0].tail, Tail::Complete);
        assert_eq!(times(&result.traces[0]), [500, 1000, 1500, 2000, 2500]);
        assert_eq!(result.traces[1].tail, Tail::Stopped);
        assert_eq!(times(&result.traces[1]), [1500, 2000]);
    }
}
