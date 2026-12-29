//! Bounded observation history shared by every watch on one source schedule.

use std::collections::VecDeque;
use std::ops::Range;
use std::sync::{Arc, Condvar, OnceLock};

use crate::provider::RouteId;
use crate::session::Entry;
use crate::{Acquisition, Binding, Error, GapReason, Value};

/// Entries retained per subscription. A gap takes one entry however many slots it covers.
pub(crate) const HISTORY_CAPACITY: usize = 64;

const MICROS_PER_SECOND: u128 = 1_000_000;

/// Maps source slots to target time. Deadlines derive from the start, so fractional
/// periods do not accumulate rounding error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Schedule {
    pub start_us: u64,
    pub rate_hz: u32,
}

impl Schedule {
    /// Deadline of a slot, or `None` if target time cannot represent it.
    pub fn deadline(self, slot: u64) -> Option<u64> {
        let offset = u128::from(slot) * MICROS_PER_SECOND / u128::from(self.rate_hz);
        self.start_us.checked_add(u64::try_from(offset).ok()?)
    }

    /// First slot whose deadline is at or after `now`.
    fn first_from(self, now: u64) -> u64 {
        slot((self.elapsed(now) * u128::from(self.rate_hz)).div_ceil(MICROS_PER_SECOND))
    }

    /// Last slot whose deadline is at or before `now`.
    pub fn latest_due(self, now: u64) -> u64 {
        slot(((self.elapsed(now) + 1) * u128::from(self.rate_hz) - 1) / MICROS_PER_SECOND)
    }

    fn elapsed(self, now: u64) -> u128 {
        u128::from(now - self.start_us)
    }
}

fn slot(index: u128) -> u64 {
    u64::try_from(index).expect("rates up to MAX_RATE_HZ have fewer slots than microseconds")
}

/// The time of the next unread slot. A pushed frame stamps its marker on arrival.
/// Slow watches retain just that timestamp after eviction, never the parent value.
#[derive(Debug, Clone)]
pub(crate) enum Timing {
    Poll(Schedule),
    Stream(Arc<OnceLock<u64>>),
}

impl Timing {
    pub fn deadline(&self, slot: u64) -> Option<u64> {
        match self {
            Self::Poll(schedule) => schedule.deadline(slot),
            Self::Stream(_) => None,
        }
    }

    pub fn time_us(&self, slot: u64) -> Option<u64> {
        match self {
            Self::Poll(schedule) => schedule.deadline(slot),
            Self::Stream(time) => time.get().copied(),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) enum Record {
    /// Slots without an observation.
    Gap(GapReason),
    /// A validated parent observation shared across all field selections.
    Observed { time_us: u64, value: Arc<Value> },
}

/// A record and the half-open range of source slots it covers.
#[derive(Debug, Clone)]
pub(crate) struct HistoryEntry {
    pub slots: Range<u64>,
    pub record: Record,
    pub timing: Timing,
}

#[derive(Debug)]
pub(crate) struct Subscription {
    /// Length of the current run of failed probe reads, and its first deadline.
    #[cfg(feature = "probe-rs")]
    failures: Option<(u32, u64)>,
    #[cfg(feature = "probe-rs")]
    first_slot: u64,
    #[cfg(feature = "probe-rs")]
    pub samples: Option<crate::probe::Samples>,
    pub entry: Arc<Entry>,
    pub route: RouteId,
    pub rate_hz: u32,
    pub timing: Timing,
    last_frame_us: Option<u64>,
    /// Attached watches. References held by an acquisition pass do not count.
    pub readers: usize,
    next_slot: u64,
    capacity: usize,
    history: VecDeque<HistoryEntry>,
    terminal: Option<Error>,
    /// All cursors on this subscription wait against the session state mutex.
    pub ready: Arc<Condvar>,
}

impl Subscription {
    pub fn new(
        entry: Arc<Entry>,
        binding: &Binding,
        rate_hz: u32,
        start_us: u64,
        first_slot: u64,
        capacity: usize,
    ) -> Self {
        let spec = binding.subscription.expect("validated subscribe binding");
        Self {
            #[cfg(feature = "probe-rs")]
            failures: None,
            #[cfg(feature = "probe-rs")]
            first_slot,
            #[cfg(feature = "probe-rs")]
            samples: None,
            route: entry.route(binding),
            entry,
            rate_hz,
            timing: match spec.acquisition {
                Acquisition::Poll => Timing::Poll(Schedule { start_us, rate_hz }),
                Acquisition::Stream => Timing::Stream(Arc::default()),
            },
            last_frame_us: None,
            readers: 1,
            next_slot: first_slot,
            capacity,
            history: VecDeque::new(),
            terminal: None,
            ready: Arc::default(),
        }
    }

    pub fn is_open(&self) -> bool {
        self.terminal.is_none()
    }

    /// Only published slots count. The scheduler may still be acquiring next_slot - 1.
    /// A failed subscription already has a finite tail followed by its error.
    pub fn published_end(&self) -> Option<u64> {
        self.is_open()
            .then(|| self.history.back().map_or(0, |entry| entry.slots.end))
    }

    /// Earliest unclaimed deadline. Closed and completed schedules have none.
    pub fn next_due_us(&self) -> Option<u64> {
        self.is_open()
            .then(|| self.timing.deadline(self.next_slot))?
    }

    /// First slot a watch joining at `now` can receive, if the schedule has one left.
    pub fn first_eligible(&self, now: u64) -> Option<u64> {
        if !self.is_open() {
            return None;
        }
        match self.timing {
            Timing::Stream(_) => Some(self.next_slot),
            Timing::Poll(schedule) => {
                let first = self.next_slot.max(schedule.first_from(now));
                schedule.deadline(first).map(|_| first)
            }
        }
    }

    /// Reserves every due slot and returns the newest. Older ones become one gap.
    pub fn claim(&mut self, now: u64) -> Option<u64> {
        let Timing::Poll(schedule) = self.timing else {
            return None;
        };
        if !self.is_open() || schedule.deadline(self.next_slot)? > now {
            return None;
        }
        let latest = schedule.latest_due(now);
        if latest > self.next_slot {
            self.push(self.next_slot..latest, Record::Gap(GapReason::LatePoll));
        }
        self.next_slot = latest + 1;
        Some(latest)
    }

    /// Include unresolved claims (also words awaiting isolation) and every
    /// deadline through the confirmation of the returning firmware.
    #[cfg(feature = "probe-rs")]
    pub fn recovered(&mut self, now: u64) {
        let Timing::Poll(schedule) = self.timing else {
            return;
        };
        if !self.is_open() || self.samples.is_none() {
            return;
        }
        let start = self.history.back().map_or(self.first_slot, |e| e.slots.end);
        let end = schedule.latest_due(now) + 1;
        if start < end {
            self.push(
                start..end,
                Record::Gap(GapReason::Source("probe link lost".into())),
            );
            self.next_slot = end;
        }
    }

    /// Stores the outcome of a claimed slot. An error closes the subscription.
    pub fn publish(&mut self, slot: u64, outcome: Result<Record, Error>) {
        if !self.is_open() {
            return;
        }
        #[cfg(feature = "probe-rs")]
        if self.samples.is_some() {
            // Both must be reached. A count alone would end a fast watch within
            // milliseconds, and a duration alone would end a slow one at once.
            const FAILURE_LIMIT: u32 = 3;
            const FAILURE_SPAN_US: u64 = 1_000_000;
            if let Err(Error::Source(crate::SourceError::Failed(reason))) = &outcome {
                let due = self.timing.deadline(slot).unwrap_or(u64::MAX);
                let (count, first) = self.failures.unwrap_or((0, due));
                let count = count.saturating_add(1);
                self.failures = Some((count, first));
                if count < FAILURE_LIMIT || due - first < FAILURE_SPAN_US {
                    self.push(
                        slot..slot + 1,
                        Record::Gap(GapReason::Source(format!("probe read failed: {reason}"))),
                    );
                    return;
                }
            } else {
                self.failures = None;
            }
        }
        match outcome {
            Ok(record) => self.push(slot..slot + 1, record),
            Err(error) => self.close(error),
        }
    }

    /// A frame or an explicit loss range arrives independently of the polling clock.
    pub fn receive(&mut self, time_us: u64, count: u64, record: Record) -> Result<(), Error> {
        if !self.is_open() {
            return Err(Error::StreamClosed);
        }
        let Timing::Stream(marker) = &self.timing else {
            return Err(Error::InvalidMetadata("stream binding"));
        };
        if count == 0 || self.last_frame_us.is_some_and(|last| time_us < last) {
            return Err(Error::InvalidMetadata("stream count or timestamp"));
        }
        let end = self
            .next_slot
            .checked_add(count)
            .ok_or(Error::TimeOverflow)?;
        marker
            .set(time_us)
            .expect("each incoming marker is stamped once");
        self.push(self.next_slot..end, record);
        self.timing = Timing::Stream(Arc::default());
        self.next_slot = end;
        self.last_frame_us = Some(time_us);
        Ok(())
    }

    /// Ends acquisition, unless every representable slot has already been published.
    pub fn close(&mut self, error: Error) {
        let completed = matches!(self.timing, Timing::Poll(_))
            && self.timing.deadline(self.next_slot).is_none()
            && self
                .history
                .back()
                .is_some_and(|last| last.slots.end == self.next_slot);
        if self.is_open() && !completed {
            self.terminal = Some(error);
            self.ready.notify_all();
        }
    }

    fn push(&mut self, slots: Range<u64>, record: Record) {
        #[cfg(feature = "probe-rs")]
        if let Some(samples) = &mut self.samples {
            samples.publish(slots.end - slots.start, matches!(record, Record::Gap(_)));
        }
        self.history.push_back(HistoryEntry {
            slots,
            record,
            timing: self.timing.clone(),
        });
        while self.history.len() > self.capacity {
            self.history.pop_front();
        }
        self.ready.notify_all();
    }

    /// Next unread entry, clipped to `cursor`. The terminal error follows all history.
    pub fn read(&self, cursor: u64, timing: &mut Timing) -> Result<Option<HistoryEntry>, Error> {
        let index = self
            .history
            .partition_point(|entry| entry.slots.end <= cursor);
        let Some(entry) = self.history.get(index) else {
            return self.terminal.clone().map_or(Ok(None), Err);
        };
        if cursor < entry.slots.start {
            return Ok(Some(HistoryEntry {
                slots: cursor..entry.slots.start,
                record: Record::Gap(GapReason::BufferOverrun),
                timing: std::mem::replace(timing, entry.timing.clone()),
            }));
        }
        *timing = self
            .history
            .get(index + 1)
            .map_or(&self.timing, |next| &next.timing)
            .clone();
        Ok(Some(HistoryEntry {
            slots: cursor..entry.slots.end,
            record: entry.record.clone(),
            timing: entry.timing.clone(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_arithmetic_inverts_every_fractional_deadline() {
        for rate_hz in [1, 3, 7, 999, 1000] {
            for start_us in [0, 17, u64::MAX - 5_000_000] {
                let schedule = Schedule { start_us, rate_hz };
                for n in 0..u64::from(rate_hz) * 3 {
                    let due = schedule.deadline(n).unwrap();
                    let case = format!("slot {n} at {rate_hz} Hz from {start_us}");
                    assert_eq!(schedule.latest_due(due), n, "{case}");
                    assert_eq!(schedule.first_from(due), n, "{case}");
                    assert_eq!(schedule.first_from(due + 1), n + 1, "{case}");
                    if n > 0 {
                        assert_eq!(schedule.latest_due(due - 1), n - 1, "{case}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_whole_clock_range_fits_without_overflow() {
        for rate_hz in [1, 3, 1000] {
            let schedule = Schedule {
                start_us: 0,
                rate_hz,
            };
            let last = schedule.latest_due(u64::MAX);
            assert!(schedule.deadline(last).is_some());
            assert_eq!(schedule.deadline(last + 1), None);
            assert_eq!(schedule.deadline(u64::MAX), None);
            assert!(schedule.first_from(u64::MAX) >= last);
        }
    }
}
