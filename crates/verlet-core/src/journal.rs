//! Bounded record of dispatched writes, shared by every handle of one session.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use crate::owner::Shared;
use crate::{BindingId, CallError, CapabilityId, ClockSource, Descriptor, Error, Value};

/// Write references retained per reader that falls behind.
pub(crate) const JOURNAL_CAPACITY: usize = 256;

/// A fresh read made by a checked write.
#[derive(Debug, Clone, PartialEq)]
pub struct Observed {
    /// Clock domain of the read binding.
    pub clock: ClockSource,
    /// Observation time on that clock, in microseconds.
    pub time_us: u64,
    /// Complete value.
    pub value: Value,
}

/// The reads a checked write made around its dispatch. The journal adds none.
#[derive(Debug, Clone, PartialEq)]
pub struct CheckedEvidence {
    /// Read descriptor of both values.
    pub descriptor: Descriptor,
    /// The fresh read that matched the caller's baseline.
    pub before: Observed,
    /// The verification read. `None` without an acknowledgement, when no read followed.
    pub readback: Option<Result<Observed, Error>>,
}

/// One write handed to a target handler.
///
/// Both times mark when the host handed over the value and got the reply. They
/// use the session clock that schedules polls: host time for a probe, simulated
/// time for a mock. A write binding has no target clock, so nothing here says
/// when the target applied the value.
#[derive(Debug, Clone, PartialEq)]
pub struct WriteObservation {
    /// Written capability.
    pub id: CapabilityId,
    /// Write binding that carried the value.
    pub binding: BindingId,
    /// Write descriptor of the value.
    pub descriptor: Descriptor,
    /// The complete replacement that was sent.
    pub value: Value,
    /// Session clock just before the handler ran.
    pub dispatched_us: u64,
    /// Session clock when the reply returned. `None` if the session closed first.
    pub received_us: Option<u64>,
    /// The handler's reply. A failure other than a rejection leaves the outcome unknown.
    pub reply: Result<(), CallError>,
    /// Present for a checked write.
    pub checked: Option<CheckedEvidence>,
}

/// One step of a [`WriteJournal`].
#[derive(Debug, Clone, PartialEq)]
pub enum WriteEvent {
    /// A write dispatched after the reader opened, in order of completion.
    Write {
        /// Position since this reader opened, starting at zero.
        sequence: u64,
        /// Evidence shared by all readers present at dispatch.
        observation: Arc<WriteObservation>,
    },
    /// The session discarded this many writes before the reader took them.
    Missed {
        /// Sequence of the first discarded write.
        sequence: u64,
        /// Number of discarded writes.
        count: u64,
    },
}

#[derive(Default)]
pub(crate) struct Journal {
    next_reader: u64,
    readers: BTreeMap<u64, Pending<WriteObservation>>,
}

impl Journal {
    /// Capture the exclusive upper bound of readers present at dispatch.
    pub fn dispatch(&self) -> Option<u64> {
        (!self.readers.is_empty()).then_some(self.next_reader)
    }

    pub fn publish(&mut self, until: u64, write: WriteObservation) {
        let write = Arc::new(write);
        // Filter before eviction and numbering. An older in-flight write can
        // finish between two newer writes without creating a gap for a new reader.
        for (_, pending) in self.readers.range_mut(..until) {
            pending.push(Arc::clone(&write), JOURNAL_CAPACITY);
        }
    }
}

/// What one reader has yet to take, bounded by evicting the oldest entries.
pub(crate) struct Pending<T> {
    next: u64,
    missed: u64,
    entries: VecDeque<Arc<T>>,
}

impl<T> Default for Pending<T> {
    fn default() -> Self {
        Self {
            next: 0,
            missed: 0,
            entries: VecDeque::new(),
        }
    }
}

impl<T> Pending<T> {
    pub fn push(&mut self, entry: Arc<T>, capacity: usize) {
        if self.entries.len() == capacity {
            self.entries.pop_front();
            self.missed += 1;
        }
        self.entries.push_back(entry);
    }

    /// The next sequence with its entry, or with the number of evicted entries.
    pub fn poll(&mut self) -> Option<(u64, Result<Arc<T>, u64>)> {
        let sequence = self.next;
        if self.missed > 0 {
            let count = std::mem::take(&mut self.missed);
            self.next += count;
            return Some((sequence, Err(count)));
        }
        let entry = self.entries.pop_front()?;
        self.next += 1;
        Some((sequence, Ok(entry)))
    }
}

fn event((sequence, entry): (u64, Result<Arc<WriteObservation>, u64>)) -> WriteEvent {
    match entry {
        Ok(observation) => WriteEvent::Write {
            sequence,
            observation,
        },
        Err(count) => WriteEvent::Missed { sequence, count },
    }
}

/// An independent reader of the writes dispatched through one session.
///
/// Every handle of the session publishes here, including checked and ordinary
/// writes. Each reader retains its newest 256 writes, excluding dispatches
/// before it opened. Readers share the underlying observations.
#[derive(Debug)]
pub struct WriteJournal {
    shared: Shared,
    id: u64,
}

impl WriteJournal {
    pub(crate) fn open(shared: Shared) -> Self {
        let id = shared.journal(|j| {
            let id = j.next_reader;
            j.next_reader += 1;
            j.readers.insert(id, Pending::default());
            id
        });
        Self { shared, id }
    }

    fn with_pending<T>(&self, read: impl FnOnce(&mut Pending<WriteObservation>) -> T) -> T {
        self.shared.journal(|journal| {
            let pending = journal
                .readers
                .get_mut(&self.id)
                .expect("only dropping this handle removes its journal reader");
            read(pending)
        })
    }

    /// Whether the session has closed. Entries already published remain readable.
    pub fn is_closed(&self) -> bool {
        self.shared.check_open().is_err()
    }

    /// Takes the next write or loss report without waiting.
    pub fn poll(&mut self) -> Option<WriteEvent> {
        self.with_pending(Pending::poll).map(event)
    }

    /// Takes only events already waiting, so new writes cannot extend a batch.
    pub fn drain(&mut self) -> Vec<WriteEvent> {
        self.with_pending(|pending| {
            let mut events =
                Vec::with_capacity(pending.entries.len() + usize::from(pending.missed > 0));
            while let Some(next) = pending.poll() {
                events.push(event(next));
            }
            events
        })
    }
}

impl Drop for WriteJournal {
    fn drop(&mut self) {
        self.shared.journal(|j| j.readers.remove(&self.id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Capability, CheckedWrite, MockHandlers, MockTarget, Operation, ScalarType, Session,
        Signature, SourceError,
    };
    use std::sync::{
        Mutex,
        atomic::{AtomicU64, Ordering::SeqCst},
    };

    fn id() -> CapabilityId {
        "gains".parse().unwrap()
    }

    fn target(handlers: MockHandlers) -> MockTarget {
        let mut target = MockTarget::new("test".parse().unwrap());
        let d = Descriptor::scalar(ScalarType::U64);
        target
            .add_capability(
                Capability::new(
                    id(),
                    vec![],
                    vec![Signature::Read(d.clone()), Signature::Write(d)],
                ),
                &[Operation::Read, Operation::Write],
                handlers,
            )
            .unwrap();
        target
    }

    /// A register that stores every accepted write.
    fn register() -> MockTarget {
        let cell = Arc::new(AtomicU64::new(0));
        let read = cell.clone();
        target(
            MockHandlers::default()
                .sample(move |_| Ok(Value::U64(read.load(SeqCst))))
                .write(move |v| {
                    let Value::U64(n) = v else { panic!() };
                    cell.store(n, SeqCst);
                    Ok(())
                }),
        )
    }

    fn write(journal: &mut WriteJournal) -> (u64, Arc<WriteObservation>) {
        match journal.poll() {
            Some(WriteEvent::Write {
                sequence,
                observation,
            }) => (sequence, observation),
            other => panic!("expected a write, got {other:?}"),
        }
    }

    #[test]
    fn all_handles_share_writes_dispatched_after_the_reader_opened() {
        let target = register();
        let other = register();
        let (a, b) = (target.open().unwrap(), target.open().unwrap());
        a.write(&id(), Value::U64(1)).unwrap();
        let mut journal = b.write_journal();
        other.open().unwrap().write(&id(), Value::U64(9)).unwrap();
        assert_eq!(journal.poll(), None);

        target.advance_us(1_000).unwrap();
        a.write(&id(), Value::U64(2)).unwrap();
        target.advance_us(500).unwrap();
        // Attempts that send nothing leave no entry.
        assert_eq!(
            b.write_checked(&id(), &Value::U64(1), Value::U64(3)),
            Ok(CheckedWrite::Conflict(Value::U64(2)))
        );
        assert_eq!(
            b.write_checked(&id(), &Value::U64(2), Value::U64(2)),
            Ok(CheckedWrite::Unchanged)
        );
        assert!(
            b.write_checked_if(&id(), &Value::U64(2), Value::U64(3), || false)
                .is_err()
        );
        assert!(b.write(&id(), Value::Bool(true)).is_err());
        assert_eq!(
            b.write_checked(&id(), &Value::U64(2), Value::U64(3)),
            Ok(CheckedWrite::Applied {
                readback: Ok(Value::U64(3))
            })
        );

        let (sequence, plain) = write(&mut journal);
        assert_eq!(sequence, 0);
        assert_eq!(
            *plain,
            WriteObservation {
                id: id(),
                binding: a.bindings(&id())[1].id.clone(),
                descriptor: Descriptor::scalar(ScalarType::U64),
                value: Value::U64(2),
                dispatched_us: 1_000,
                received_us: Some(1_000),
                reply: Ok(()),
                checked: None,
            }
        );
        let (sequence, checked) = write(&mut journal);
        assert_eq!((sequence, &checked.value), (1, &Value::U64(3)));
        assert_eq!(checked.dispatched_us, 1_500);
        let read = |value| Observed {
            clock: ClockSource::Target,
            time_us: 1_500,
            value: Value::U64(value),
        };
        assert_eq!(
            checked.checked,
            Some(CheckedEvidence {
                descriptor: Descriptor::scalar(ScalarType::U64),
                before: read(2),
                readback: Some(Ok(read(3))),
            })
        );
        assert_eq!(journal.poll(), None);
    }

    #[test]
    fn rejected_unknown_and_unverified_writes_keep_their_evidence() {
        for which in 0..4 {
            let sent = Arc::new(AtomicU64::new(0));
            let (read, count) = (sent.clone(), sent.clone());
            let target = target(
                MockHandlers::default()
                    .sample(move |_| {
                        if which == 3 && read.load(SeqCst) > 0 {
                            return Err(SourceError::Failed("bus fault".into()));
                        }
                        Ok(Value::U64(4))
                    })
                    .write(move |_| {
                        count.fetch_add(1, SeqCst);
                        match which {
                            0 => Err(CallError::Rejected("locked".into())),
                            1 => Err(CallError::Failed("lost reply".into())),
                            2 => Err(CallError::Disconnected),
                            _ => Ok(()),
                        }
                    }),
            );
            let session = target.open().unwrap();
            let mut journal = session.write_journal();
            let result = session.write_checked(&id(), &Value::U64(4), Value::U64(5));
            let (_, w) = write(&mut journal);
            let evidence = w.checked.as_ref().unwrap();
            assert_eq!(evidence.before.value, Value::U64(4));
            match which {
                0 => assert_eq!(w.reply, Err(CallError::Rejected("locked".into()))),
                1 => assert_eq!(w.reply, Err(CallError::Failed("lost reply".into()))),
                2 => {
                    assert_eq!(w.reply, Err(CallError::Disconnected));
                    // The clock is read before the reply closes the session.
                    assert_eq!(w.received_us, Some(0));
                }
                _ => {
                    assert_eq!(w.reply, Ok(()));
                    assert_eq!(
                        evidence.readback,
                        Some(Err(Error::Source(SourceError::Failed("bus fault".into()))))
                    );
                    assert!(matches!(
                        result,
                        Ok(CheckedWrite::Applied { readback: Err(_) })
                    ));
                }
            }
            if which < 3 {
                assert_eq!(evidence.readback, None);
                assert!(result.is_err());
            }
            // One dispatch and no read beyond those the checked write made.
            assert_eq!(sent.load(SeqCst), 1);
            assert_eq!(journal.poll(), None);
        }
    }

    #[test]
    fn a_slow_reader_gets_one_exact_loss_report_then_the_retained_writes() {
        let target = register();
        let session = target.open().unwrap();
        let mut slow = session.write_journal();
        let extra = 10;
        for n in 0..JOURNAL_CAPACITY as u64 + extra {
            session.write(&id(), Value::U64(n)).unwrap();
        }
        let mut late = session.write_journal();
        session.write(&id(), Value::U64(999)).unwrap();
        assert_eq!(
            slow.poll(),
            Some(WriteEvent::Missed {
                sequence: 0,
                count: extra + 1
            })
        );
        for n in extra + 1..JOURNAL_CAPACITY as u64 + extra {
            let (sequence, w) = write(&mut slow);
            assert_eq!((sequence, &w.value), (n, &Value::U64(n)));
        }
        assert_eq!(write(&mut slow).1.value, Value::U64(999));
        assert_eq!(slow.poll(), None);
        assert_eq!(write(&mut late).0, 0);
        assert_eq!(late.poll(), None);

        // Readers drain what they hold after a disconnect. Nothing stays without readers.
        session.write(&id(), Value::U64(7)).unwrap();
        target.disconnect();
        assert_eq!(write(&mut slow).1.value, Value::U64(7));
        let readers = |s: &Session| s.shared.journal(|j| j.readers.len());
        assert_eq!(readers(&session), 2);
        drop((slow, late));
        assert_eq!(readers(&session), 0);
    }

    #[test]
    fn a_write_in_flight_when_a_reader_opens_predates_it() {
        let handle = Arc::new(Mutex::new(None::<Session>));
        let opened = Arc::new(Mutex::new(None::<WriteJournal>));
        let (session, slot) = (handle.clone(), opened.clone());
        let target = target(MockHandlers::default().sample(|_| Ok(Value::U64(0))).write(
            move |_| {
                let session = session.lock().unwrap();
                *slot.lock().unwrap() = Some(session.as_ref().unwrap().write_journal());
                Ok(())
            },
        ));
        let session = target.open().unwrap();
        *handle.lock().unwrap() = Some(session.clone());
        let mut first = session.write_journal();
        session.write(&id(), Value::U64(1)).unwrap();
        let mut second = opened.lock().unwrap().take().unwrap();
        assert_eq!(write(&mut first).0, 0);
        assert_eq!(second.poll(), None);
        session.write(&id(), Value::U64(2)).unwrap();
        assert_eq!(write(&mut first).0, 1);
        assert_eq!(write(&mut second).0, 0);
    }
}
