//! Armed history and the handoff to the existing writer thread.
use super::*;
use crate::trigger::{Detector, GapRule, Hit, Sample, Scalar, Slope};
use verlet_core::{ScalarType, Type};

pub(super) const CAPACITY: usize = 32 * 1024 * 1024;
const MARGIN: Duration = Duration::from_millis(500);

pub(super) struct Window<'a> {
    condition: Trigger<'a>,
    detector: Detector<'a>,
    entries: VecDeque<Entry>,
    bytes: usize,
    limited_at: Option<u64>,
    history: Duration,
    // Number of observations evicted from the trigger stream, including gaps.
    base: u64,
    channel: u16,
    pub deadline: Option<u64>,
}

impl<'a> Window<'a> {
    pub fn new(condition: Trigger<'a>, capture: &Capture) -> Result<Self, Error> {
        let watch = &capture
            .channels
            .get(condition.stream)
            .ok_or(Error::Invalid("unknown trigger stream"))?
            .0;
        let Type::Scalar(ty) = watch.descriptor().select(&condition.selection)?.ty else {
            return Err(Error::Invalid("trigger must select a scalar"));
        };
        if (ty == ScalarType::Bool) != condition.edge.hysteresis.is_none() {
            return Err(Error::Invalid(
                "omit level and hysteresis for bool triggers, supply a level for numeric triggers",
            ));
        }
        if condition.before > Duration::from_secs(30)
            || condition.after > Duration::from_secs(60)
            || (condition.before + condition.after).as_micros() == 0
        {
            return Err(Error::Invalid(
                "trigger requires 0..30000 ms before and 0..60000 ms after, with a positive sum",
            ));
        }
        let span = (condition.before + condition.after + MARGIN * 2).as_nanos();
        let events: u128 = capture
            .channels
            .iter()
            .map(|(w, _)| span * u128::from(w.rate_hz()) / 1_000_000_000 + 1)
            .sum();
        if events + 1 > MAX_EVENTS as u128 {
            return Err(Error::Invalid(
                "trigger window exceeds recording event limit",
            ));
        }
        Ok(Self {
            detector: Detector::new(condition.edge, GapRule::KeepClear),
            condition,
            entries: VecDeque::new(),
            bytes: 0,
            limited_at: None,
            history: Duration::ZERO,
            base: 0,
            channel: 0,
            deadline: None,
        })
    }

    pub fn bind(&mut self, readers: &[(u16, Option<Watch>, u64)]) {
        self.channel = readers[self.condition.stream].0;
    }

    pub fn progress(&self, stats: Stats) -> Progress {
        Progress {
            stats,
            fired: self.deadline.is_some(),
            history: self.history,
            waiting_to_clear: self.deadline.is_none() && self.detector.waiting_to_clear(),
        }
    }

    pub fn observe(&mut self, channel: u16, event: &WatchEvent) -> Option<Hit> {
        if self.channel != channel {
            return None;
        }
        let WatchEvent::Sample(s) = event else {
            self.detector.gap();
            return None;
        };
        let Some(value) = s
            .value
            .select(&self.condition.selection)
            .ok()
            .and_then(Scalar::from_value)
        else {
            self.detector.reset();
            return None;
        };
        self.detector.feed(Sample {
            sequence: s.sequence,
            time_us: s.time_us,
            value,
        })
    }

    // Evict whole entries. Quiet streams must age out even without another sample.
    pub fn trim(&mut self, now: u64, incoming: usize, stats: &mut Stats) {
        let cutoff = now.saturating_sub((self.condition.before + MARGIN).as_nanos() as u64);
        while let Some(entry) = self.entries.front() {
            if entry.log >= cutoff {
                if self.bytes + incoming <= CAPACITY {
                    break;
                }
                self.limited_at = Some(entry.log);
            }
            let entry = self.entries.pop_front().unwrap();
            self.bytes -= entry.cost();
            if let Some(channel) = entry.channel {
                if channel == self.channel {
                    self.base += entry.missing.max(1);
                }
                if entry.missing == 0 {
                    stats.samples -= 1;
                } else {
                    stats.missing -= entry.missing;
                }
            }
        }
        if self.limited_at.is_some_and(|t| t < cutoff) {
            self.limited_at = None;
        }
        let first = self.entries.front().map_or(now, |e| e.log);
        self.history = Duration::from_nanos(now - first);
    }

    pub fn push(&mut self, entry: Entry, stats: &mut Stats) {
        self.trim(entry.log, entry.cost(), stats);
        self.bytes += entry.cost();
        self.entries.push_back(entry);
    }

    pub fn fire(
        &mut self,
        now: u64,
        hit: Option<Hit>,
        jobs: &mpsc::Sender<Job>,
        queued: &AtomicUsize,
        budget: &mut Budget,
        stats: &mut Stats,
    ) -> Result<(), Stop> {
        let mut marker = self.marker(hit);
        if self.bytes + marker.len() + QUEUE_OVERHEAD > CAPACITY {
            // The limited flag may add two bytes when this is the first eviction.
            self.trim(now, marker.len() + QUEUE_OVERHEAD + 2, stats);
            marker = self.marker(hit);
        }
        let log = self.entries.front().map_or(now, |e| e.log);
        // Charge history once, at handoff. No walk over the queue on the reader thread.
        let bytes = self.bytes - self.entries.len() * QUEUE_OVERHEAD;
        if !budget.take(marker.len()) || budget.events < self.entries.len() || budget.bytes < bytes
        {
            return Err(Stop::Limit);
        }
        budget.events -= self.entries.len();
        budget.bytes -= bytes;
        self.deadline = Some(now.saturating_add((self.condition.after + MARGIN).as_nanos() as u64));
        queued.store(
            self.bytes + marker.len() + QUEUE_OVERHEAD,
            Ordering::Release,
        );
        jobs.send(Job::History {
            log,
            marker,
            entries: std::mem::take(&mut self.entries),
        })
        .map_err(|_| Stop::Writer)
    }
    fn marker(&self, hit: Option<Hit>) -> Vec<u8> {
        let c = &self.condition;
        let (level, hysteresis) = match c.edge.text {
            Some((level, hysteresis)) => (level.to_owned(), hysteresis.to_owned()),
            None => (
                c.edge.level.to_string(),
                c.edge
                    .hysteresis
                    .unwrap_or(crate::Bound::Integer(0))
                    .to_string(),
            ),
        };
        let trigger = crate::RecordedTrigger {
            cause: match hit {
                None => "stream_lost",
                Some(h) if h.after_gap => "level_after_gap",
                _ => "level",
            }
            .into(),
            stream: c.stream as u32,
            selection: wire::select(&c.selection),
            slope: match c.edge.slope {
                Slope::Rising => "rising",
                Slope::Falling => "falling",
            }
            .into(),
            level,
            hysteresis,
            sequence: hit.map(|h| h.sample.sequence - self.base),
            time_us: hit.map(|h| h.sample.time_us),
            previous_us: hit.map(|h| h.previous.time_us),
            before_us: c.before.as_micros() as u64,
            after_us: c.after.as_micros() as u64,
            history_us: self.history.as_micros() as u64,
            history_limited: self.limited_at.is_some(),
        };
        wire::Event {
            body: Some(wire::Note::Trigger(Box::new(trigger))),
        }
        .encode_to_vec()
    }
}

// Rebasing runs on the disk thread. Each journal has an independent origin.
#[derive(Default)]
pub(super) struct Origins {
    watches: std::collections::HashMap<u16, u64>,
    writes: Option<u64>,
    diagnostics: Option<u64>,
}

impl Origins {
    pub fn rebase(&mut self, entry: &mut Entry) -> Result<(), Error> {
        let bytes = &mut entry.frame;
        if let Some(id) = entry.channel {
            if self.watches.get(&id) == Some(&0) {
                return Ok(());
            }
            let mut frame = Frame::decode(bytes.as_slice())
                .map_err(|_| Error::Invalid("invalid queued frame"))?;
            if matches!(frame.body, Some(Body::Finish(_))) {
                return Ok(());
            }
            frame.sequence -= *self.watches.entry(id).or_insert(frame.sequence);
            *bytes = frame.encode_to_vec();
        } else {
            use wire::Note;
            let mut event = wire::Event::decode(bytes.as_slice())
                .map_err(|_| Error::Invalid("invalid queued event"))?;
            let (seq, base) = match event.body.as_mut() {
                Some(Note::Write(w)) => (&mut w.sequence, &mut self.writes),
                Some(Note::Missed(w)) => (&mut w.sequence, &mut self.writes),
                Some(Note::Diagnostic(d)) => (&mut d.sequence, &mut self.diagnostics),
                Some(Note::MissedDiagnostics(d)) => (&mut d.sequence, &mut self.diagnostics),
                _ => return Err(Error::Invalid("invalid journal entry")),
            };
            *seq -= *base.get_or_insert(*seq);
            *bytes = event.encode_to_vec();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_eviction_stays_bounded_and_marks_the_trigger() {
        let (_, _, capture, trigger) = super::super::triggered_tests::setup(1);
        let mut w = Window::new(trigger, &capture).unwrap();
        let mut stats = Stats::default();
        for log in 0..10 {
            w.push(
                Entry {
                    channel: None,
                    log,
                    frame: vec![0; MAX_FRAME],
                    missing: 0,
                },
                &mut stats,
            );
            assert!(w.bytes <= CAPACITY);
            assert_eq!(w.bytes, w.entries.iter().map(Entry::cost).sum::<usize>());
        }
        let (tx, rx) = mpsc::channel();
        let queued = AtomicUsize::new(0);
        w.fire(
            10,
            None,
            &tx,
            &queued,
            &mut capture.budget(MAX_EVENTS).unwrap(),
            &mut stats,
        )
        .unwrap();
        let Job::History { marker, .. } = rx.recv().unwrap() else {
            panic!()
        };
        let Some(wire::Note::Trigger(t)) = wire::Event::decode(marker.as_slice()).unwrap().body
        else {
            panic!()
        };
        assert!(t.history_limited);
        assert!(queued.load(Ordering::Acquire) <= CAPACITY);
    }
}
