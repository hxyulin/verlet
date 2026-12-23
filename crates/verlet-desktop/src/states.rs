//! Discrete history reconstructed from retained observations. A change is only
//! known to lie between two samples. A gap never becomes a change.
use crate::{
    charts::SignalId,
    history::{Event, Scalar},
    model::Snapshot,
    plot::Window,
};
use std::{cell::RefCell, collections::HashMap, sync::Arc};
use verlet_core::{Descriptor, ScalarType, Type, WatchEvent};

/// Tab-local view state. Workspace files never contain it.
#[derive(Default)]
pub struct States {
    pub focus: Option<SignalId>,
    pub note: Option<String>,
    pub adding: bool,
    pub query: String,
    pub offset: usize,
    cache: RefCell<HashMap<usize, (Input, Arc<Timeline>)>>,
}

/// Identifies the observations behind a cached timeline.
#[derive(Clone, PartialEq)]
pub enum Input {
    Live(Snapshot),
    Replay(Window),
}

impl States {
    pub fn timeline(
        &self,
        raw: usize,
        input: Input,
        events: impl FnOnce() -> Arc<[WatchEvent]>,
    ) -> Arc<Timeline> {
        if let Some((cached, timeline)) = self.cache.borrow().get(&raw)
            && *cached == input
        {
            return timeline.clone();
        }
        let timeline = Arc::new(Timeline::new(&events()));
        self.cache
            .borrow_mut()
            .insert(raw, (input, timeline.clone()));
        timeline
    }

    /// Release the histories of rows that are no longer listed.
    pub fn keep(&self, shown: &[usize]) {
        self.cache.borrow_mut().retain(|raw, _| shown.contains(raw));
    }
}

/// Explicit variant names identify state codes even when the signal has a unit.
pub fn is_state(descriptor: &Descriptor) -> bool {
    match &descriptor.ty {
        Type::Scalar(ScalarType::Bool) => true,
        Type::Scalar(ScalarType::F32) => false,
        Type::Scalar(_) => descriptor.variants.is_some() || descriptor.unit.is_none(),
        _ => false,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// Every sample from start through end had this value.
    Held(Scalar),
    /// Start is the last sample of the old value, end the first of the new one.
    Change { from: Scalar, to: Scalar },
    /// Lost observations between the neighboring samples.
    Gap { count: u64, reason: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    pub start: u64,
    pub end: u64,
    /// Time of the observation that revealed this span.
    pub at: u64,
    pub kind: Kind,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reading {
    Held(Scalar),
    Between(Scalar, Scalar),
    Gap,
    /// The history ends at this earlier sample.
    Last(Scalar, u64),
}

/// Spacing of adjacent samples. Intervals across a gap do not count.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cadence {
    pub median: u64,
    pub shortest: u64,
    pub longest: u64,
    /// The sample that ended the longest interval.
    pub longest_at: u64,
}

#[derive(Debug, Default)]
pub struct Timeline {
    spans: Vec<Span>,
    marks: Vec<usize>,
    pub cadence: Option<Cadence>,
    pub gaps: usize,
    pub missing: u64,
}

impl Timeline {
    pub fn new(events: &[WatchEvent]) -> Self {
        let mut out = Self::default();
        let mut intervals = Vec::new();
        let mut longest = (0, 0);
        for event in events.iter().map(Event::from) {
            let at = event.time();
            let Some(sample) = event.sample() else {
                let (count, reason) = match event {
                    Event::Gap { count, reason, .. } => (count, reason.to_string()),
                    _ => (1, "Expected a scalar".into()),
                };
                out.gap(at, count, reason);
                continue;
            };
            let value = sample.value;
            let mut start = at;
            match out.spans.last_mut() {
                Some(Span {
                    end,
                    kind: Kind::Held(old),
                    ..
                }) => {
                    let interval = at.saturating_sub(*end);
                    intervals.push(interval);
                    if interval > longest.0 {
                        longest = (interval, at);
                    }
                    if *old == value {
                        *end = at;
                        continue;
                    }
                    let (start, from) = (*end, *old);
                    out.mark(Span {
                        start,
                        end: at,
                        at,
                        kind: Kind::Change { from, to: value },
                    });
                }
                Some(gap) => {
                    gap.end = gap.end.max(at);
                    start = gap.end;
                }
                None => {}
            }
            out.spans.push(Span {
                start,
                end: start,
                at,
                kind: Kind::Held(value),
            });
        }
        if !intervals.is_empty() {
            let shortest = *intervals.iter().min().expect("nonempty intervals");
            let middle = intervals.len() / 2;
            out.cadence = Some(Cadence {
                median: *intervals.select_nth_unstable(middle).1,
                shortest,
                longest: longest.0,
                longest_at: longest.1,
            });
        }
        out
    }

    fn gap(&mut self, at: u64, lost: u64, reason: String) {
        self.missing = self.missing.saturating_add(lost);
        let start = match self.spans.last_mut() {
            Some(Span {
                end,
                kind:
                    Kind::Gap {
                        count,
                        reason: last,
                    },
                ..
            }) => {
                *end = at.max(*end);
                if *last == reason {
                    *count = count.saturating_add(lost);
                    return;
                }
                *end
            }
            Some(span) => span.end,
            None => at,
        };
        self.gaps += 1;
        self.mark(Span {
            start,
            end: at.max(start),
            at,
            kind: Kind::Gap {
                count: lost,
                reason,
            },
        });
    }

    fn mark(&mut self, span: Span) {
        self.marks.push(self.spans.len());
        self.spans.push(span);
    }

    /// Changes and gaps in acquisition order.
    pub fn marks(&self) -> impl DoubleEndedIterator<Item = &Span> + ExactSizeIterator {
        self.marks.iter().map(|&i| &self.spans[i])
    }

    pub fn visible(&self, window: Window) -> &[Span] {
        let last = window.at(1.);
        let first = self.spans.partition_point(|s| s.end < window.start);
        let end = self.spans.partition_point(|s| s.start <= last);
        &self.spans[first..end.max(first)]
    }

    pub fn covers(&self, us: u64) -> bool {
        self.spans.first().is_some_and(|s| s.start <= us)
            && self.spans.last().is_some_and(|s| us <= s.end)
    }

    pub fn at(&self, us: u64) -> Option<Reading> {
        let i = self
            .spans
            .partition_point(|s| s.start <= us)
            .checked_sub(1)?;
        let span = &self.spans[i];
        // The old value was still observed at the start of a change or gap.
        if span.start == us
            && let Some(Span {
                kind: Kind::Held(v),
                ..
            }) = i.checked_sub(1).map(|i| &self.spans[i])
            && !matches!(span.kind, Kind::Held(_))
        {
            return Some(Reading::Held(*v));
        }
        Some(match &span.kind {
            Kind::Held(v) if us > span.end => Reading::Last(*v, span.end),
            Kind::Held(v) => Reading::Held(*v),
            Kind::Change { from, to } => Reading::Between(*from, *to),
            Kind::Gap { .. } => Reading::Gap,
        })
    }

    /// The nearest change on one side of an instant, by its first new sample.
    pub fn change(&self, us: u64, forward: bool) -> Option<u64> {
        let mut changes = self
            .marks()
            .filter(|s| matches!(s.kind, Kind::Change { .. }))
            .map(|s| s.at);
        if forward {
            changes.find(|&at| at > us)
        } else {
            changes.rev().find(|&at| at < us)
        }
    }

    /// Last sample before and first sample after a marked span.
    pub fn bounds(&self, mark: usize) -> [Option<u64>; 2] {
        let i = self.marks[mark];
        let held = |s: &&Span| matches!(s.kind, Kind::Held(_));
        [
            self.spans[..i].iter().rev().find(held).map(|s| s.end),
            self.spans[i + 1..].iter().find(held).map(|s| s.start),
        ]
    }

    /// How long the value after a change was held, as observed and at most.
    /// There is no upper limit when a gap or the history edge ends the state.
    pub fn dwell(&self, mark: usize) -> Option<(u64, Option<u64>)> {
        let i = self.marks[mark];
        let change = &self.spans[i];
        if !matches!(change.kind, Kind::Change { .. }) {
            return None;
        }
        let held = self.spans.get(i + 1)?;
        let most = self
            .spans
            .get(i + 2)
            .filter(|s| matches!(s.kind, Kind::Change { .. }))
            .map(|next| next.end - change.start);
        Some((held.end - held.start, most))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use verlet_core::{GapReason, Sample, Unit, Value};

    fn sample(time_us: u64, value: u8) -> WatchEvent {
        WatchEvent::Sample(Sample {
            sequence: time_us,
            time_us,
            value: Value::U8(value),
        })
    }

    fn gap(time_us: u64, count: u64, reason: &str) -> WatchEvent {
        WatchEvent::Gap {
            sequence: time_us,
            time_us,
            count,
            reason: GapReason::Source(reason.into()),
        }
    }

    fn code(n: i128) -> Scalar {
        Scalar::Integer(n)
    }

    #[test]
    fn a_change_is_bounded_by_its_neighboring_samples() {
        let t = Timeline::new(&[
            sample(0, 1),
            sample(10, 1),
            sample(20, 2),
            sample(35, 2),
            sample(45, 3),
        ]);
        let marks: Vec<_> = t.marks().collect();
        assert_eq!(marks.len(), 2);
        assert_eq!((marks[0].start, marks[0].end, marks[0].at), (10, 20, 20));
        assert_eq!(t.bounds(0), [Some(10), Some(20)]);
        assert_eq!(t.dwell(0), Some((15, Some(35))));
        assert_eq!(t.dwell(1), Some((0, None)));
        for (us, reading) in [
            (0, Reading::Held(code(1))),
            (5, Reading::Held(code(1))),
            (10, Reading::Held(code(1))),
            (15, Reading::Between(code(1), code(2))),
            (20, Reading::Held(code(2))),
            (45, Reading::Held(code(3))),
            (46, Reading::Last(code(3), 45)),
        ] {
            assert_eq!(t.at(us), Some(reading), "{us}");
        }
        assert_eq!(t.change(20, true), Some(45));
        assert_eq!(t.change(45, true), None);
        assert_eq!(t.change(45, false), Some(20));
        assert_eq!(t.change(20, false), None);
        assert_eq!(
            t.cadence,
            Some(Cadence {
                median: 10,
                shortest: 10,
                longest: 15,
                longest_at: 35
            })
        );
    }

    #[test]
    fn gaps_break_continuity_without_becoming_changes() {
        let t = Timeline::new(&[
            sample(0, 1),
            gap(10, 2, "lost"),
            gap(30, 1, "lost"),
            sample(40, 2),
            gap(50, 1, "lost"),
            gap(60, 1, "late"),
        ]);
        assert_eq!((t.gaps, t.missing), (3, 5));
        assert!(t.marks().all(|s| matches!(s.kind, Kind::Gap { .. })));
        assert_eq!(t.change(0, true), None);
        assert_eq!(t.cadence, None);
        assert_eq!(t.bounds(0), [Some(0), Some(40)]);
        assert_eq!(t.bounds(2), [Some(40), None]);
        assert_eq!(t.dwell(0), None);
        assert_eq!(t.at(0), Some(Reading::Held(code(1))));
        for us in [5, 10, 39, 45, 60, 100] {
            assert_eq!(t.at(us), Some(Reading::Gap), "{us}");
        }
        assert_eq!(t.at(40), Some(Reading::Held(code(2))));
    }

    #[test]
    fn history_edges_stay_unknown_and_windows_keep_overlapping_spans() {
        assert_eq!(Timeline::new(&[]).at(0), None);
        let t = Timeline::new(&[gap(5, 1, "lost"), sample(10, 0), sample(20, 1)]);
        assert_eq!(t.at(4), None);
        assert_eq!(t.at(5), Some(Reading::Gap));
        assert_eq!(t.bounds(0), [None, Some(10)]);
        let kinds = |start, span| t.visible(Window { start, span }).len();
        assert_eq!(kinds(12, 5), 1);
        assert_eq!(kinds(0, 30), 4);
        assert_eq!(kinds(21, 5), 0);
    }

    #[test]
    fn bools_and_unitless_integers_are_states() {
        let d = Descriptor::scalar;
        assert!(is_state(&d(ScalarType::Bool)));
        assert!(is_state(&d(ScalarType::I8)));
        assert!(!is_state(&d(ScalarType::F32)));
        assert!(!is_state(&d(ScalarType::U64).with_unit(Unit::Count)));
    }
}
