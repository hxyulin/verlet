//! A firmware's view of a CAN controller. Unlike adapter captures these
//! pages may include truncated frames, unknown ESI and independent reader loss.
use crate::{
    DESCRIPTOR, Error, MAX_BYTES, MAX_EVENTS,
    capture::{unix_ns, write, writer_to},
};
use prost::Message;
use std::{
    fs::File,
    io::{BufWriter, Seek, Write},
    path::Path,
};
use verlet_core::can::{Batch, MAX_BATCH_EVENTS, Observer, Observers};
use verlet_wire::{
    can,
    pb::{Finish, ObserverDeclaration, ObserverRecord, observer_record::Body},
};
use web_time::Instant;

const TOPIC: &str = "/verlet/observer/can";
const SCHEMA: &str = "verlet.v1.ObserverRecord";
const BAD: Error = Error::Invalid("invalid CAN observer recording");

/// One observer, in receipt order. Time is relative to the recording start.
#[derive(Debug)]
pub struct ObserverLog {
    /// Stable firmware identifier.
    pub id: verlet_core::CapabilityId,
    /// Elapsed host microseconds and each unfiltered page.
    pages: Vec<(u64, Batch)>,
    // Skip runs of idle polls when seeking a long recording.
    entries: Vec<usize>,
    /// A live error that ended capture, if any.
    pub failure: Option<String>,
    /// Peripheral name when declared.
    pub instance: Option<String>,
    /// Slots retained by the firmware.
    pub capacity: u32,
    /// Payload budget per frame.
    pub payload: u32,
}

impl ObserverLog {
    /// Elapsed host microseconds and unfiltered pages, in receipt order.
    pub fn pages(&self) -> &[(u64, Batch)] {
        &self.pages
    }

    /// Latest counters and the nonempty pages through this time, newest first.
    /// Stops at the playhead even if later pages carry earlier target timestamps.
    pub fn recent(
        &self,
        time: u64,
    ) -> (
        Option<verlet_core::can::Stats>,
        impl Iterator<Item = &Batch>,
    ) {
        let end = self.pages.partition_point(|(t, _)| *t <= time);
        let stats = self.pages[..end].last().map(|(_, p)| p.stats);
        let n = self.entries.partition_point(|i| *i < end);
        (
            stats,
            self.entries[..n].iter().rev().map(|i| &self.pages[*i].1),
        )
    }
}

fn checked(o: Observer) -> Result<Observer, Error> {
    Observers::new(None, vec![o], vec![])
        .observers()
        .first()
        .cloned()
        .ok_or(BAD)
}

/// Append one observer's pages to a new MCAP, without storing its address.
pub struct ObserverWriter<W: Write + Seek = BufWriter<File>> {
    writer: mcap::Writer<W>,
    channel: u16,
    start: u64,
    clock: Instant,
    observer: Observer,
    next: Option<u64>,
    bytes: usize,
    events: usize,
}
impl ObserverWriter {
    /// Open a new file. Existing files are left untouched.
    ///
    /// # Errors
    /// Invalid declarations or output errors.
    pub fn create(path: impl AsRef<Path>, observer: &Observer) -> Result<Self, Error> {
        Self::new(BufWriter::new(File::create_new(path)?), observer)
    }
}
impl<W: Write + Seek> ObserverWriter<W> {
    /// Start a file in an empty output.
    ///
    /// # Errors
    /// Invalid declarations or output errors.
    pub fn new(output: W, observer: &Observer) -> Result<Self, Error> {
        let observer = checked(observer.clone())?;
        let record = ObserverRecord {
            body: Some(Body::Start(ObserverDeclaration {
                id: observer.id.to_string(),
                instance: observer.instance.clone(),
                capacity: observer.capacity,
                payload: observer.payload,
            })),
        };
        let (mut writer, start) = (writer_to(output)?, unix_ns()?);
        let schema = writer.add_schema(SCHEMA, "protobuf", DESCRIPTOR)?;
        let channel = writer.add_channel(schema, TOPIC, "protobuf", &Default::default())?;
        write(&mut writer, channel, start, &record)?;
        Ok(Self {
            writer,
            channel,
            start,
            clock: Instant::now(),
            observer,
            next: None,
            bytes: record.encoded_len(),
            events: 0,
        })
    }
    fn append(&mut self, record: &ObserverRecord) -> Result<(), Error> {
        let time = self
            .start
            .saturating_add(self.clock.elapsed().as_nanos() as u64);
        write(&mut self.writer, self.channel, time, record)
    }
    /// Append an unfiltered page. A first page may start at a retained cursor.
    ///
    /// # Errors
    /// Rejects a discontinuous history or oversized capture. Call finish even on failure.
    pub fn push(&mut self, page: &Batch) -> Result<(), Error> {
        let b = can::batch(page);
        let cursor = self.next.or(b.position.checked_sub(b.missed));
        can::parse_batch(b.clone(), &self.observer, cursor, MAX_BATCH_EVENTS)?;
        let record = ObserverRecord {
            body: Some(Body::Batch(b)),
        };
        let cost = page.events.len().max(1);
        if self.events + cost > MAX_EVENTS || self.bytes + record.encoded_len() > MAX_BYTES - 1024 {
            return Err(Error::Limit);
        }
        self.append(&record)?;
        self.events += cost;
        self.bytes += record.encoded_len();
        self.next = Some(page.next());
        Ok(())
    }
    /// Seal the file, preserving the reason capture stopped. Returns the output.
    ///
    /// # Errors
    /// Returns finalization or flush errors.
    pub fn finish(mut self, failure: Option<&str>) -> Result<W, Error> {
        self.append(&ObserverRecord {
            body: Some(Body::Finish(Finish {
                code: if failure.is_some() {
                    "capture_error".into()
                } else {
                    String::new()
                },
                message: failure.unwrap_or_default().chars().take(240).collect(),
            })),
        })?;
        self.writer.finish()?;
        let mut output = self.writer.into_inner();
        output.flush()?;
        Ok(output)
    }
}

pub(crate) fn claims(m: &mcap::Message<'_>) -> bool {
    m.channel.topic == TOPIC || m.channel.schema.as_ref().is_some_and(|s| s.name == SCHEMA)
}
#[derive(Default)]
pub(crate) struct Reader {
    open: Option<(u16, Observer)>,
    log: Option<ObserverLog>,
    pub events: usize,
}
impl Reader {
    pub fn read(&mut self, m: &mcap::Message<'_>, elapsed: u64, room: usize) -> Result<(), Error> {
        let c = &m.channel;
        if c.topic != TOPIC
            || c.message_encoding != "protobuf"
            || !c
                .schema
                .as_ref()
                .is_some_and(|s| s.name == SCHEMA && s.encoding == "protobuf")
            || m.data.len() > 64 * 1024
        {
            return Err(BAD);
        }
        match ObserverRecord::decode(m.data.as_ref())
            .map_err(|_| BAD)?
            .body
            .ok_or(BAD)?
        {
            Body::Start(o) if self.log.is_none() => {
                let observer = checked(Observer {
                    id: o.id.parse().map_err(|_| BAD)?,
                    instance: o.instance,
                    capacity: o.capacity,
                    payload: o.payload,
                    address: 0,
                })?;
                self.log = Some(ObserverLog {
                    id: observer.id.clone(),
                    instance: observer.instance.clone(),
                    capacity: o.capacity,
                    payload: o.payload,
                    pages: vec![],
                    entries: vec![],
                    failure: None,
                });
                self.open = Some((c.id, observer));
            }
            Body::Batch(b) => {
                let (_, o) = self
                    .open
                    .as_ref()
                    .filter(|(id, _)| *id == c.id)
                    .ok_or(BAD)?;
                let log = self.log.as_mut().ok_or(BAD)?;
                let cursor = log
                    .pages
                    .last()
                    .map(|(_, p)| p.next())
                    .or(b.position.checked_sub(b.missed));
                let n = b.events.len().max(1);
                if n > room {
                    return Err(Error::Limit);
                }
                if b.missed > 0 || !b.events.is_empty() {
                    log.entries.push(log.pages.len());
                }
                log.pages
                    .push((elapsed, can::parse_batch(b, o, cursor, MAX_BATCH_EVENTS)?));
                self.events += n;
            }
            Body::Finish(end) if self.open.take().is_some_and(|(id, _)| id == c.id) => {
                if !end.code.is_empty() {
                    self.log.as_mut().ok_or(BAD)?.failure = Some(end.message);
                }
            }
            _ => return Err(BAD),
        }
        Ok(())
    }
    pub fn finish(self) -> Result<Option<ObserverLog>, Error> {
        if self.open.is_some() {
            return Err(BAD);
        }
        Ok(self.log)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use verlet_core::can::{CapturedFrame, Event, LossCause, Stats};

    #[test]
    fn observer_pages_survive_loss_restart_idle_and_a_failed_capture() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.mcap");
        let o = Observer {
            id: "chassis.can".parse().unwrap(),
            capacity: 8,
            payload: 8,
            address: 0x24000000,
            instance: Some("FDCAN1".into()),
        };
        let mut writer = ObserverWriter::create(&path, &o).unwrap();
        assert!(ObserverWriter::create(&path, &o).is_err());
        let stats = Stats {
            time_us: 17,
            coherent: false,
            frames: 1,
            bytes: 12,
            errors: 0,
            fifo_losses: 2,
            queue_drops: 3,
            overwrites: 4,
            last_us: Some(42),
            restarts: 1,
        };
        let frame = CapturedFrame::new(0, 42, 0x201, (1 << 6) | 9, &[7; 8]).unwrap();
        let first = Batch {
            position: 10,
            missed: 2,
            events: vec![
                Event::Lost {
                    first: 14,
                    count: 7,
                    cause: LossCause::Overwritten,
                },
                Event::Restarted,
                Event::Frame(frame),
            ],
            stats,
            more: false,
        };
        writer.push(&first).unwrap();
        assert!(writer.push(&first).is_err());
        let idle = Batch {
            position: 13,
            missed: 0,
            events: vec![],
            stats: Stats {
                time_us: 55,
                ..stats
            },
            more: false,
        };
        writer.push(&idle).unwrap();
        writer.finish(Some("unplugged")).unwrap();
        let file = crate::Recording::any_from_reader(File::open(&path).unwrap()).unwrap();
        let log = file.observer().unwrap();
        assert_eq!(log.pages[0].1, first);
        assert_eq!(log.pages[1].1, idle);
        assert_eq!(log.failure.as_deref(), Some("unplugged"));
        let (last, events) = log.recent(u64::MAX);
        assert_eq!(last, Some(idle.stats));
        assert_eq!(events.collect::<Vec<_>>(), [&first]);
    }
}
