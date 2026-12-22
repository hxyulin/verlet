//! Byte encoding of trace records for a firmware link.
//!
//! A message holds whole records back to back. Each [`Codec`] starts at
//! time zero and executor zero, so a message decodes on its own.
//!
//! | Record | Bytes |
//! | --- | --- |
//! | Event | `tag`, `executor u32` unless [`SAME_EXECUTOR`], time delta as LEB128, `task u32` or `count u32` for the kinds that carry one |
//! | Task | `tag`, `task u32`, `period_us u32` if [`HAS_PERIOD`], `deadline_us u32` if [`HAS_DEADLINE`], `len u8`, name |
//!
//! Integers are little-endian. The low four bits of the tag select the
//! record: 0 to 7 for the [`Kind`] variants in declaration order, 8 for a
//! task. The time delta counts from the previous event of the message and
//! wraps, so a time that goes backward still decodes.

use crate::{Event, Kind, TaskInfo};

/// The event runs on the executor of the previous event in the message.
pub const SAME_EXECUTOR: u8 = 0x80;
/// A task record carries a period.
pub const HAS_PERIOD: u8 = 0x10;
/// A task record carries a deadline.
pub const HAS_DEADLINE: u8 = 0x20;
/// Longest encoded event.
pub const MAX_EVENT: usize = 19;
/// The smallest firmware message holds 66 bytes. Leave 15 for its reply
/// header and sequence, and 14 for the task ID, timing fields and lengths.
/// A longer name is cut at a character boundary.
pub const MAX_NAME: usize = 37;
/// Longest encoded task record.
pub const MAX_TASK: usize = 14 + MAX_NAME;

const TASK: u8 = 8;

/// One record of a trace message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Record<'a> {
    /// A scheduler observation.
    Event(Event),
    /// The label of a task ID.
    Task(TaskInfo<'a>),
}

/// The running state of one message, for its writer or its reader.
#[derive(Debug, Clone, Copy, Default)]
pub struct Codec {
    time_us: u64,
    executor: u32,
}

impl Codec {
    /// The state at the start of a message.
    pub const fn new() -> Self {
        Self {
            time_us: 0,
            executor: 0,
        }
    }

    /// Writes `record` at the front of `out` and returns its length. `None`
    /// if it does not fit. Nothing changes then.
    pub fn encode(&mut self, record: &Record<'_>, out: &mut [u8]) -> Option<usize> {
        let mut buffer = [0; MAX_TASK];
        let mut len = 1;
        let mut put = |bytes: &[u8]| {
            buffer[len..len + bytes.len()].copy_from_slice(bytes);
            len += bytes.len();
        };
        let (tag, next) = match *record {
            Record::Event(event) => {
                let (mut tag, payload) = match event.kind {
                    Kind::PollStart => (0, None),
                    Kind::ExecutorIdle => (1, None),
                    Kind::Spawn(task) => (2, Some(task)),
                    Kind::Ready(task) => (3, Some(task)),
                    Kind::PollBegin(task) => (4, Some(task)),
                    Kind::PollEnd(task) => (5, Some(task)),
                    Kind::End(task) => (6, Some(task)),
                    Kind::Lost(count) => (7, Some(count)),
                };
                if event.executor == self.executor {
                    tag |= SAME_EXECUTOR;
                } else {
                    put(&event.executor.to_le_bytes());
                }
                let mut delta = event.time_us.wrapping_sub(self.time_us);
                while delta >= 0x80 {
                    put(&[delta as u8 | 0x80]);
                    delta >>= 7;
                }
                put(&[delta as u8]);
                if let Some(payload) = payload {
                    put(&payload.to_le_bytes());
                }
                let next = Self {
                    time_us: event.time_us,
                    executor: event.executor,
                };
                (tag, next)
            }
            Record::Task(info) => {
                let mut tag = TASK;
                put(&info.task.to_le_bytes());
                if let Some(period) = info.period_us {
                    tag |= HAS_PERIOD;
                    put(&period.to_le_bytes());
                }
                if let Some(deadline) = info.deadline_us {
                    tag |= HAS_DEADLINE;
                    put(&deadline.to_le_bytes());
                }
                let mut cut = info.name.len().min(MAX_NAME);
                while !info.name.is_char_boundary(cut) {
                    cut -= 1;
                }
                put(&[cut as u8]);
                put(&info.name.as_bytes()[..cut]);
                (tag, *self)
            }
        };
        buffer[0] = tag;
        out.get_mut(..len)?.copy_from_slice(&buffer[..len]);
        *self = next;
        Some(len)
    }

    /// Takes one record from the front of `bytes`. `None` for a record
    /// that is cut short or that this encoding does not define.
    pub fn decode<'a>(&mut self, bytes: &mut &'a [u8]) -> Option<Record<'a>> {
        let mut rest = *bytes;
        let mut take = |count: usize| {
            let (head, tail) = rest.split_at_checked(count)?;
            rest = tail;
            Some(head)
        };
        let word = |take: &mut dyn FnMut(usize) -> Option<&'a [u8]>| {
            Some(u32::from_le_bytes(take(4)?.try_into().ok()?))
        };
        let tag = take(1)?[0];
        let record = if tag & 0x0f == TASK {
            if tag & !(TASK | HAS_PERIOD | HAS_DEADLINE) != 0 {
                return None;
            }
            let task = word(&mut take)?;
            let mut optional = |flag| match tag & flag {
                0 => Some(None),
                _ => word(&mut take).map(Some),
            };
            let period_us = optional(HAS_PERIOD)?;
            let deadline_us = optional(HAS_DEADLINE)?;
            let len = usize::from(take(1)?[0]);
            Record::Task(TaskInfo {
                task,
                name: core::str::from_utf8(take(len)?).ok()?,
                period_us,
                deadline_us,
            })
        } else {
            if tag & !(0x0f | SAME_EXECUTOR) != 0 {
                return None;
            }
            let executor = if tag & SAME_EXECUTOR != 0 {
                self.executor
            } else {
                word(&mut take)?
            };
            let (mut delta, mut shift) = (0u64, 0);
            loop {
                let byte = take(1)?[0];
                // The tenth byte holds the top bit only.
                if shift == 63 && byte > 1 {
                    return None;
                }
                delta |= u64::from(byte & 0x7f) << shift;
                if byte & 0x80 == 0 {
                    break;
                }
                shift += 7;
            }
            let kind = match tag & 0x0f {
                0 => Kind::PollStart,
                1 => Kind::ExecutorIdle,
                2 => Kind::Spawn(word(&mut take)?),
                3 => Kind::Ready(word(&mut take)?),
                4 => Kind::PollBegin(word(&mut take)?),
                5 => Kind::PollEnd(word(&mut take)?),
                6 => Kind::End(word(&mut take)?),
                7 => Kind::Lost(word(&mut take)?),
                _ => return None,
            };
            (self.time_us, self.executor) = (self.time_us.wrapping_add(delta), executor);
            Record::Event(Event {
                time_us: self.time_us,
                executor,
                kind,
            })
        };
        *bytes = rest;
        Some(record)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;

    fn event(time_us: u64, executor: u32, kind: Kind) -> Record<'static> {
        Record::Event(Event {
            time_us,
            executor,
            kind,
        })
    }

    #[test]
    fn a_message_round_trips_and_packs_a_repeated_executor() {
        let long = "123456789012345678901234567890123456é-and-more";
        let records = [
            event(0, 0, Kind::Lost(3)),
            event(u64::MAX, 0x2000_0010, Kind::PollStart),
            // Backward by more than any delta a clock produces.
            event(5, 0x2000_0010, Kind::Spawn(7)),
            Record::Task(TaskInfo {
                task: 7,
                name: long,
                period_us: Some(1_000),
                deadline_us: None,
            }),
            event(130, 0x2000_0010, Kind::Ready(7)),
            event(130, 0x2000_0010, Kind::PollBegin(7)),
            event(1 << 40, 0x2000_0010, Kind::PollEnd(u32::MAX)),
            event(1 << 40, 9, Kind::End(7)),
            event(1 << 40, 9, Kind::ExecutorIdle),
            Record::Task(TaskInfo {
                task: 8,
                name: "",
                period_us: None,
                deadline_us: Some(0),
            }),
        ];
        let mut message = [0; 256];
        let (mut writer, mut len, mut sizes) = (Codec::new(), 0, std::vec::Vec::new());
        for record in &records {
            let used = writer.encode(record, &mut message[len..]).unwrap();
            sizes.push(used);
            len += used;
        }
        // A tag, one delta byte and the task ID.
        assert_eq!(sizes[5], 6);
        assert_eq!(sizes[1], MAX_EVENT - 4);
        assert_eq!(sizes[3], 10 + MAX_NAME - 1);

        let (mut reader, mut rest) = (Codec::new(), &message[..len]);
        for record in &records {
            let decoded = reader.decode(&mut rest).unwrap();
            match (record, decoded) {
                (Record::Task(sent), Record::Task(got)) => {
                    assert!(sent.name.starts_with(got.name));
                    assert_eq!(got.name.len(), sent.name.len().min(MAX_NAME - 1));
                    assert_eq!(TaskInfo { name: "", ..got }, TaskInfo { name: "", ..*sent });
                }
                (sent, got) => assert_eq!(*sent, got),
            }
        }
        assert!(rest.is_empty());
    }

    #[test]
    fn a_record_that_does_not_fit_or_is_cut_changes_nothing() {
        let record = event(77, 4, Kind::PollBegin(1));
        let mut codec = Codec::new();
        let mut out = [0; MAX_EVENT];
        assert_eq!(codec.encode(&record, &mut out[..9]), None);
        let len = codec.encode(&record, &mut out).unwrap();
        assert_eq!(len, 10);

        for cut in 0..len {
            let (mut reader, mut rest) = (Codec::new(), &out[..cut]);
            assert_eq!(reader.decode(&mut rest), None);
            assert_eq!(rest.len(), cut);
        }
        for bad in [[0x10, 0], [0x48, 0], [0x09, 0], [0x8f, 0]] {
            assert_eq!(Codec::new().decode(&mut &bad[..]), None, "{bad:x?}");
        }
        // Eleven delta bytes.
        let long = [
            0x80 | SAME_EXECUTOR,
            0xff,
            0xff,
            0xff,
            0xff,
            0xff,
            0xff,
            0xff,
            0xff,
            0xff,
            2,
        ];
        assert_eq!(Codec::new().decode(&mut &long[..]), None);
    }
}
