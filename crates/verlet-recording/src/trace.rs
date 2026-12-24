//! Task traces: the scheduler events of one target on their own channel.
use crate::{
    DESCRIPTOR, Error, MAX_BYTES, MAX_EVENTS, MAX_FRAME,
    can::part,
    capture::{Budget, create, write},
    wire::Finish,
};
use prost::Message;
use std::{fs::File, io::BufWriter, path::Path};
use verlet_trace::{Event, Kind, TaskInfo, timeline::Reducer, timeline::Timeline};
use verlet_wire::pb::{
    TraceBatch, TraceDeclaration, TraceEvent, TraceKind, TraceRecords, TraceTask as TaskRecord,
    trace_batch, trace_record,
};
use web_time::Instant;

const SCHEMA: &str = "verlet.v1.TraceBatch";
const TOPIC: &str = "/verlet/trace";
// A reader decodes one batch before it can count the records. These two
// bound that step. The writer stays well inside both.
const MAX_BATCH_BYTES: usize = 256 * 1024;
const MAX_BATCH_RECORDS: usize = 4096;
const WRITE_BATCH_RECORDS: usize = 512;
// More than the bytes that wrap a batch of records in its message.
const BATCH_OVERHEAD: usize = 8;
/// The longest task name, in bytes.
const MAX_NAME: usize = 256;
// Field number of the records of a `TraceBatch`.
const RECORDS: u8 = 2;

/// A label for one lifetime of a task ID, as stored in a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TraceTask {
    /// Raw task ID.
    pub task: u32,
    /// Display name. Several tasks can share one.
    pub name: String,
    /// Intended interval between activations, in microseconds.
    pub period_us: Option<u32>,
    /// Declared relative deadline, in microseconds.
    pub deadline_us: Option<u32>,
}

impl TraceTask {
    /// The borrowed form that a [`Reducer`] takes.
    pub fn info(&self) -> TaskInfo<'_> {
        TaskInfo {
            task: self.task,
            name: &self.name,
            period_us: self.period_us,
            deadline_us: self.deadline_us,
        }
    }
}

/// One entry of a trace channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TraceRecord {
    /// A scheduler observation, exactly as the target reported it.
    Event(Event),
    /// A label for the lifetime of its task ID that is open at this point,
    /// or else for the next one.
    Task(TraceTask),
}

/// Final counts of one trace capture.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct TraceStats {
    /// Events written, of every kind.
    pub events: u64,
    /// Task labels written.
    pub tasks: u64,
    /// Observations that the target reported as dropped.
    pub lost: u64,
}

/// Writes one target's task trace to a new file, record by record.
pub struct TraceWriter {
    writer: mcap::Writer<BufWriter<File>>,
    channel: u16,
    start: u64,
    clock: Instant,
    budget: Budget,
    batch: Vec<verlet_wire::pb::TraceRecord>,
    stats: TraceStats,
    limited: bool,
}

impl std::fmt::Debug for TraceWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TraceWriter")
            .field("stats", &self.stats)
            .finish_non_exhaustive()
    }
}

impl TraceWriter {
    /// Creates the file and declares the channel. An existing file is
    /// never replaced. `target` names the device that produced the trace.
    ///
    /// # Errors
    /// Returns file errors and rejects a target name beyond the frame limit.
    pub fn create(path: impl AsRef<Path>, target: &str) -> Result<Self, Error> {
        let budget = Budget {
            bytes: MAX_BYTES,
            events: MAX_EVENTS,
        };
        Self::create_bounded(path.as_ref(), target, budget)
    }

    fn create_bounded(path: &Path, target: &str, mut budget: Budget) -> Result<Self, Error> {
        const LIMIT: Error = Error::Invalid("trace declaration exceeds recording limits");
        let declaration = TraceBatch {
            body: Some(trace_batch::Body::Start(TraceDeclaration {
                target: target.into(),
            })),
        };
        if declaration.encoded_len() > MAX_FRAME {
            return Err(LIMIT);
        }
        // The declaration counts against the bytes and is no event.
        budget.bytes = budget
            .bytes
            .checked_sub(declaration.encoded_len())
            .ok_or(LIMIT)?;
        let (mut writer, start) = create(path)?;
        let schema = writer.add_schema(SCHEMA, "protobuf", DESCRIPTOR)?;
        let channel = writer.add_channel(
            schema,
            TOPIC,
            "protobuf",
            &[("target".into(), target.into())].into(),
        )?;
        write(&mut writer, channel, start, &declaration)?;
        Ok(Self {
            writer,
            channel,
            start,
            clock: Instant::now(),
            budget,
            batch: vec![],
            stats: TraceStats::default(),
            limited: false,
        })
    }

    /// Counts so far, including records not yet flushed.
    pub fn stats(&self) -> TraceStats {
        self.stats
    }

    /// Appends one event. Pass every event in the order the target observed it.
    ///
    /// # Errors
    /// Returns file errors. Returns [`Error::Limit`] for the first record
    /// that does not fit and for every record after it. Call
    /// [`finish`](Self::finish) to keep the playable prefix.
    pub fn event(&mut self, event: Event) -> Result<(), Error> {
        self.push(event_body(event))?;
        self.stats.events += 1;
        if let Kind::Lost(count) = event.kind {
            self.stats.lost += u64::from(count);
        }
        Ok(())
    }

    /// Appends a task label at the point where the target reported it.
    ///
    /// # Errors
    /// Rejects a name longer than 256 bytes. Otherwise fails like
    /// [`event`](Self::event).
    pub fn task(&mut self, info: TaskInfo<'_>) -> Result<(), Error> {
        if info.name.len() > MAX_NAME {
            return Err(Error::Invalid("task name exceeds 256 bytes"));
        }
        self.push(task_body(info))?;
        self.stats.tasks += 1;
        Ok(())
    }

    fn push(&mut self, body: trace_record::Body) -> Result<(), Error> {
        let record = verlet_wire::pb::TraceRecord { body: Some(body) };
        // The record's bytes inside the batch, plus the batch itself once.
        let len = record.encoded_len();
        let mut cost = len + 1 + prost::length_delimiter_len(len);
        if self.batch.is_empty() {
            cost += BATCH_OVERHEAD;
        }
        if self.limited || !self.budget.take(cost) {
            self.limited = true;
            return Err(Error::Limit);
        }
        self.batch.push(record);
        if self.batch.len() == WRITE_BATCH_RECORDS {
            self.flush()?;
        }
        Ok(())
    }

    /// Writes the records taken so far as one batch, stamped with the
    /// current host time. A full batch is written on its own. Call this
    /// after each read from the target, so that the batch times follow
    /// the capture.
    ///
    /// # Errors
    /// Returns file errors.
    pub fn flush(&mut self) -> Result<(), Error> {
        if self.batch.is_empty() {
            return Ok(());
        }
        let batch = TraceBatch {
            body: Some(trace_batch::Body::Records(TraceRecords {
                records: std::mem::take(&mut self.batch),
            })),
        };
        let now = self.now();
        write(&mut self.writer, self.channel, now, &batch)
    }

    fn now(&self) -> u64 {
        self.start
            .saturating_add(self.clock.elapsed().as_nanos() as u64)
    }

    /// Completes the file. A file without this step cannot be opened.
    ///
    /// # Errors
    /// Returns file errors. Returns [`Error::Limit`] if a record did not
    /// fit. The file is then complete and playable, and its trace carries
    /// the `recording_limit` diagnostic.
    pub fn finish(self) -> Result<TraceStats, Error> {
        self.complete(Finish::default())
    }

    /// Keep a playable prefix and the diagnostic that interrupted capture.
    /// If the code is missing or the diagnostic exceeds the frame limit,
    /// record a generic failure so the captured events remain playable.
    ///
    /// # Errors
    /// Returns the same errors as [`Self::finish`].
    pub fn finish_with_failure(self, code: &str, message: &str) -> Result<TraceStats, Error> {
        // Reserve a tag and a length for each string and the enclosing
        // message. A length up to MAX_FRAME fits in four varint bytes.
        if code.is_empty() || code.len().saturating_add(message.len()) > MAX_FRAME - 15 {
            return self.complete(Finish {
                code: "trace_interrupted".into(),
                message: "capture stopped without a usable diagnostic".into(),
            });
        }
        self.complete(Finish {
            code: code.into(),
            message: message.into(),
        })
    }

    fn complete(mut self, mut end: Finish) -> Result<TraceStats, Error> {
        self.flush()?;
        if self.limited {
            end.code = "recording_limit".into();
            end.message = Error::Limit.to_string();
        }
        let end = TraceBatch {
            body: Some(trace_batch::Body::Finish(end)),
        };
        let now = self.now();
        write(&mut self.writer, self.channel, now, &end)?;
        self.writer.finish()?;
        std::io::Write::flush(&mut self.writer.into_inner())?;
        if self.limited {
            return Err(Error::Limit);
        }
        Ok(self.stats)
    }
}

/// One recorded task trace: its target and every record, in target order.
#[derive(Clone, Debug)]
pub struct Trace {
    target: String,
    records: Vec<TraceRecord>,
    /// Recorder offset of each batch and the index of its first record.
    batches: Vec<(u64, usize)>,
    failure: Option<(String, String)>,
}

impl Trace {
    /// The device that produced the trace.
    pub fn target(&self) -> &str {
        &self.target
    }
    /// Every record, exactly as captured. Event times are on the target's
    /// clock and are not checked.
    pub fn records(&self) -> &[TraceRecord] {
        &self.records
    }
    /// Records from the first batch the recorder wrote at or after a host
    /// offset in microseconds. A batch shares one recorder time.
    pub fn seek(&self, elapsed_us: u64) -> &[TraceRecord] {
        let batch = self.batches.partition_point(|(at, _)| *at < elapsed_us);
        let first = self.batches.get(batch).map_or(self.records.len(), |b| b.1);
        &self.records[first..]
    }

    /// Batches at or after a recorder offset, with their host receipt times
    /// in microseconds. Events keep their individual target timestamps.
    pub fn batches_from(&self, elapsed_us: u64) -> impl Iterator<Item = (u64, &[TraceRecord])> {
        let first = self.batches.partition_point(|(at, _)| *at < elapsed_us);
        (first..self.batches.len()).map(|index| {
            let (at, start) = self.batches[index];
            let end = self
                .batches
                .get(index + 1)
                .map_or(self.records.len(), |b| b.1);
            (at, &self.records[start..end])
        })
    }
    /// The code and message of a capture that ended on a diagnostic.
    pub fn failure(&self) -> Option<(&str, &str)> {
        let (code, message) = self.failure.as_ref()?;
        Some((code, message))
    }
    /// Rebuilds the task lanes of the whole trace.
    pub fn timeline(&self) -> Timeline {
        let mut reducer = Reducer::new();
        for record in &self.records {
            match record {
                TraceRecord::Event(event) => reducer.push(*event),
                TraceRecord::Task(task) => reducer.info(task.info()),
            }
        }
        reducer.finish()
    }
}

// The daemon and MCAP share one encoding for task labels and events.
fn event_body(event: Event) -> trace_record::Body {
    let (kind, value) = match event.kind {
        Kind::PollStart => (TraceKind::PollStart, 0),
        Kind::ExecutorIdle => (TraceKind::ExecutorIdle, 0),
        Kind::Spawn(task) => (TraceKind::Spawn, task),
        Kind::Ready(task) => (TraceKind::Ready, task),
        Kind::PollBegin(task) => (TraceKind::PollBegin, task),
        Kind::PollEnd(task) => (TraceKind::PollEnd, task),
        Kind::End(task) => (TraceKind::End, task),
        Kind::Lost(count) => (TraceKind::Lost, count),
    };
    trace_record::Body::Event(TraceEvent {
        time_us: event.time_us,
        executor: event.executor,
        kind: kind.into(),
        value,
    })
}

fn task_body(info: TaskInfo<'_>) -> trace_record::Body {
    trace_record::Body::Task(TaskRecord {
        task: info.task,
        name: info.name.into(),
        period_us: info.period_us,
        deadline_us: info.deadline_us,
    })
}

impl From<TraceRecord> for verlet_wire::pb::TraceRecord {
    fn from(record: TraceRecord) -> Self {
        let body = match record {
            TraceRecord::Event(event) => event_body(event),
            TraceRecord::Task(task) => task_body(task.info()),
        };
        Self { body: Some(body) }
    }
}

impl TryFrom<verlet_wire::pb::TraceRecord> for TraceRecord {
    type Error = Error;

    fn try_from(record: verlet_wire::pb::TraceRecord) -> Result<Self, Error> {
        const BAD: Error = Error::Invalid("invalid trace record");
        Ok(match record.body.ok_or(BAD)? {
            trace_record::Body::Event(event) => {
                let value = event.value;
                let kind = match TraceKind::try_from(event.kind).map_err(|_| BAD)? {
                    TraceKind::Unspecified => return Err(BAD),
                    TraceKind::PollStart => Kind::PollStart,
                    TraceKind::ExecutorIdle => Kind::ExecutorIdle,
                    TraceKind::Spawn => Kind::Spawn(value),
                    TraceKind::Ready => Kind::Ready(value),
                    TraceKind::PollBegin => Kind::PollBegin(value),
                    TraceKind::PollEnd => Kind::PollEnd(value),
                    TraceKind::End => Kind::End(value),
                    TraceKind::Lost => Kind::Lost(value),
                };
                TraceRecord::Event(Event {
                    time_us: event.time_us,
                    executor: event.executor,
                    kind,
                })
            }
            trace_record::Body::Task(task) => {
                if task.name.len() > MAX_NAME {
                    return Err(BAD);
                }
                TraceRecord::Task(TraceTask {
                    task: task.task,
                    name: task.name,
                    period_us: task.period_us,
                    deadline_us: task.deadline_us,
                })
            }
        })
    }
}

/// Whether a message belongs to the trace channel. The topic and the
/// schema only go together, which [`Reader::read`] checks.
pub(crate) fn claims(message: &mcap::Message<'_>) -> bool {
    let channel = &message.channel;
    channel.topic == TOPIC || channel.schema.as_ref().is_some_and(|s| s.name == SCHEMA)
}

/// The trace channel of a file while it is read.
#[derive(Default)]
pub(crate) struct Reader {
    trace: Option<Trace>,
    /// The channel, while it is open.
    open: Option<u16>,
}

impl Reader {
    /// Records decoded so far.
    pub(crate) fn records(&self) -> usize {
        self.trace.as_ref().map_or(0, |trace| trace.records.len())
    }

    /// Checks one message of the trace channel and keeps its records.
    /// `room` is the number of events the playback budget still allows.
    /// Returns the bytes the message counts against that budget.
    pub(crate) fn read(
        &mut self,
        message: &mcap::Message<'_>,
        elapsed_us: u64,
        room: usize,
    ) -> Result<usize, Error> {
        const BAD: Error = Error::Invalid("invalid Verlet protobuf");
        const CLOSED: Error = Error::Invalid("record outside an open trace");
        let channel = &message.channel;
        if channel.topic != TOPIC
            || channel.message_encoding != "protobuf"
            || !channel
                .schema
                .as_ref()
                .is_some_and(|s| s.name == SCHEMA && s.encoding == "protobuf")
        {
            return Err(Error::Invalid("unsupported MCAP schema"));
        }
        // Find the message's part before decoding it. A batch of records
        // must be small, so that decoding one cannot outgrow the budget.
        if part(&message.data).ok_or(BAD)? == RECORDS && message.data.len() > MAX_BATCH_BYTES {
            return Err(Error::Invalid("capture exceeds playback budget"));
        }
        let batch = TraceBatch::decode(message.data.as_ref()).map_err(|_| BAD)?;
        match batch.body.ok_or(BAD)? {
            trace_batch::Body::Start(declaration) => {
                if self.trace.is_some() {
                    return Err(Error::Invalid("invalid trace declaration"));
                }
                self.open = Some(channel.id);
                self.trace = Some(Trace {
                    target: declaration.target,
                    records: vec![],
                    batches: vec![],
                    failure: None,
                });
                Ok(message.data.len())
            }
            trace_batch::Body::Finish(end) => {
                let trace = self.open(channel.id).ok_or(CLOSED)?;
                if !end.code.is_empty() {
                    trace.failure = Some((end.code, end.message));
                }
                self.open = None;
                Ok(0)
            }
            trace_batch::Body::Records(batch) => {
                let count = batch.records.len();
                if count == 0 || count > MAX_BATCH_RECORDS {
                    return Err(Error::Invalid("invalid trace batch"));
                }
                if count > room {
                    return Err(Error::Invalid("capture exceeds playback budget"));
                }
                let trace = self.open(channel.id).ok_or(CLOSED)?;
                trace.batches.push((elapsed_us, trace.records.len()));
                for record in batch.records {
                    trace.records.push(record.try_into()?);
                }
                Ok(message.data.len())
            }
        }
    }

    fn open(&mut self, channel: u16) -> Option<&mut Trace> {
        self.trace.as_mut().filter(|_| self.open == Some(channel))
    }

    /// The trace of a complete file.
    pub(crate) fn finish(self) -> Result<Option<Trace>, Error> {
        if self.open.is_some() {
            return Err(Error::Invalid("unfinished recording"));
        }
        Ok(self.trace)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Recording;
    use std::{borrow::Cow, sync::Arc};

    fn event(time_us: u64, kind: Kind) -> Event {
        Event {
            time_us,
            executor: 1,
            kind,
        }
    }

    fn message(body: trace_batch::Body) -> Vec<u8> {
        TraceBatch { body: Some(body) }.encode_to_vec()
    }

    fn read(reader: &mut Reader, topic: &str, schema: &str, data: Vec<u8>) -> Result<usize, Error> {
        let message = mcap::Message {
            channel: Arc::new(mcap::Channel {
                id: 1,
                topic: topic.into(),
                schema: Some(Arc::new(mcap::Schema {
                    id: 1,
                    name: schema.into(),
                    encoding: "protobuf".into(),
                    data: Cow::Borrowed(&[]),
                })),
                message_encoding: "protobuf".into(),
                metadata: Default::default(),
            }),
            sequence: 0,
            log_time: 0,
            publish_time: 0,
            data: Cow::Owned(data),
        };
        assert!(claims(&message));
        reader.read(&message, 0, MAX_EVENTS)
    }

    fn start() -> Vec<u8> {
        message(trace_batch::Body::Start(TraceDeclaration {
            target: "bench".into(),
        }))
    }

    fn records(records: Vec<trace_record::Body>) -> Vec<u8> {
        let records = records
            .into_iter()
            .map(|body| verlet_wire::pb::TraceRecord { body: Some(body) })
            .collect();
        message(trace_batch::Body::Records(TraceRecords { records }))
    }

    fn wire_event(kind: i32) -> trace_record::Body {
        trace_record::Body::Event(TraceEvent {
            time_us: 1,
            executor: 0,
            kind,
            value: 3,
        })
    }

    #[test]
    fn a_broken_channel_is_rejected() {
        let finish = || message(trace_batch::Body::Finish(Finish::default()));
        let good = || records(vec![wire_event(TraceKind::Ready.into())]);
        let invalid = |result: Result<usize, Error>| matches!(result, Err(Error::Invalid(_)));

        // The topic and the schema only go together.
        for (topic, schema) in [(TOPIC, crate::SCHEMA), ("/verlet/other", SCHEMA)] {
            assert!(invalid(read(
                &mut Reader::default(),
                topic,
                schema,
                start()
            )));
        }
        // Records need an open channel, and a file holds one trace.
        assert!(invalid(read(&mut Reader::default(), TOPIC, SCHEMA, good())));
        let mut reader = Reader::default();
        read(&mut reader, TOPIC, SCHEMA, start()).unwrap();
        assert!(invalid(read(&mut reader, TOPIC, SCHEMA, start())));
        read(&mut reader, TOPIC, SCHEMA, good()).unwrap();
        assert!(matches!(
            Reader::finish(std::mem::take(&mut reader)),
            Err(Error::Invalid("unfinished recording"))
        ));
        let mut reader = Reader::default();
        read(&mut reader, TOPIC, SCHEMA, start()).unwrap();
        read(&mut reader, TOPIC, SCHEMA, finish()).unwrap();
        assert!(invalid(read(&mut reader, TOPIC, SCHEMA, good())));
        assert!(reader.finish().unwrap().unwrap().records().is_empty());

        // Unknown kinds, empty records, long names and odd batches.
        let long = trace_record::Body::Task(TaskRecord {
            name: "n".repeat(MAX_NAME + 1),
            ..Default::default()
        });
        let many = vec![wire_event(TraceKind::Ready.into()); MAX_BATCH_RECORDS + 1];
        let mut empty = records(vec![wire_event(1)]);
        empty.truncate(4);
        empty[1] = 2;
        for bad in [
            records(vec![wire_event(0)]),
            records(vec![wire_event(99)]),
            records(vec![long]),
            records(vec![]),
            records(many),
            empty,
            vec![],
        ] {
            let mut reader = Reader::default();
            read(&mut reader, TOPIC, SCHEMA, start()).unwrap();
            assert!(invalid(read(&mut reader, TOPIC, SCHEMA, bad)));
        }
    }

    fn capture(writer: &mut TraceWriter, count: u64) -> Result<(), Error> {
        for n in 0..count {
            writer.event(event(n, Kind::Ready(1)))?;
        }
        Ok(())
    }

    #[test]
    fn a_recording_limit_leaves_a_playable_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.mcap");
        let budget = Budget {
            bytes: MAX_BYTES,
            events: 3,
        };
        let mut writer = TraceWriter::create_bounded(&path, "bench", budget).unwrap();
        assert!(matches!(capture(&mut writer, 5), Err(Error::Limit)));
        assert!(matches!(
            writer.event(event(9, Kind::PollStart)),
            Err(Error::Limit)
        ));
        assert_eq!(writer.stats().events, 3);
        assert!(matches!(writer.finish(), Err(Error::Limit)));
        let recording = Recording::open_trace(&path).unwrap();
        let trace = recording.trace().unwrap();
        assert_eq!(trace.failure().unwrap().0, "recording_limit");
        assert_eq!(trace.records().len(), 3);

        // A declaration that does not fit creates no file.
        let path = dir.path().join("none.mcap");
        let none = Budget {
            bytes: 1,
            events: MAX_EVENTS,
        };
        assert!(TraceWriter::create_bounded(&path, "bench", none).is_err());
        assert!(!path.exists());

        // A writer that is dropped leaves a file the reader rejects.
        let path = dir.path().join("dropped.mcap");
        let mut writer = TraceWriter::create(&path, "bench").unwrap();
        capture(&mut writer, 1).unwrap();
        drop(writer);
        assert!(Recording::open_trace(&path).is_err());
    }
}
