use crate::{
    Change, DiagnosticRecord, EVENT_SCHEMA, EVENT_TOPIC, Error, MAX_BYTES, MAX_EVENTS, MAX_FRAME,
    RecordedDiagnostic, SCHEMA, Stream,
    can::{self, Bus, Buses},
    trace::{self, Trace},
    wire::{self, Body, Frame, Note},
};
use prost::Message;
use std::{collections::HashMap, fs::File, io::BufReader, path::Path};
use verlet_core::WatchEvent;

/// One recorded event, in host receipt order.
#[derive(Clone, Debug)]
pub struct Event {
    /// Index into the file's stream declarations.
    pub stream: usize,
    /// Recorder time relative to capture start, in microseconds.
    pub elapsed_us: u64,
    /// Original source clock, sequence and typed payload.
    pub observation: WatchEvent,
}

/// Immutable, seekable recording. No session or target is opened during playback.
#[derive(Debug)]
pub struct Recording {
    streams: Vec<Stream>,
    events: Vec<Event>,
    changes: Vec<Change>,
    diagnostics: Vec<RecordedDiagnostic>,
    buses: Vec<Bus>,
    trace: Option<Trace>,
    observer: Option<crate::ObserverLog>,
    trigger: Option<crate::RecordedTrigger>,
    unrecognized: u64,
    start_ns: u64,
    duration_us: u64,
}

/// The part that a file must hold.
#[derive(Clone, Copy)]
enum Need {
    Streams,
    Buses,
    Trace,
    /// Watch streams or a task trace.
    Any,
}

#[derive(Default)]
struct Channel {
    stream: usize,
    next: u64,
    time: u64,
    closed: bool,
}

/// Checks one journal's sequence and moves past the entry.
fn advance(next: &mut u64, sequence: u64, span: u64) -> Result<(), Error> {
    if *next != sequence {
        return Err(Error::Invalid("inconsistent event sequence"));
    }
    *next = sequence
        .checked_add(span)
        .ok_or(Error::Invalid("sequence overflow"))?;
    Ok(())
}

impl Recording {
    /// Decode a completed Verlet MCAP and build a time index in memory.
    /// The file needs at least one watch stream. Its [buses](Self::buses)
    /// are read too. For a file with buses only, use [`Self::open_buses`].
    ///
    /// # Errors
    /// Rejects corrupt or incomplete files, unsupported channels and captures
    /// exceeding the in-memory playback budget.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
        Self::from_reader(BufReader::new(File::open(path)?))
    }

    /// Decode a completed Verlet MCAP from a stream or in-memory byte slice.
    ///
    /// # Errors
    /// Applies the same validation and playback limits as [`Self::open`].
    pub fn from_reader(source: impl std::io::Read) -> Result<Self, Error> {
        Self::read(source, Need::Streams)
    }

    /// Decode a completed bus capture. Unlike [`Self::open`], this accepts
    /// a file without watch streams and requires at least one
    /// [bus](Self::buses).
    ///
    /// # Errors
    /// Applies the same validation and playback limits as [`Self::open`].
    pub fn open_buses(path: impl AsRef<Path>) -> Result<Self, Error> {
        Self::buses_from_reader(BufReader::new(File::open(path)?))
    }

    /// Decode a completed bus capture from a stream or in-memory byte slice.
    ///
    /// # Errors
    /// Applies the same validation and playback limits as [`Self::open_buses`].
    pub fn buses_from_reader(source: impl std::io::Read) -> Result<Self, Error> {
        Self::read(source, Need::Buses)
    }

    /// Decode a completed task trace. Unlike [`Self::open`], this accepts
    /// a file without watch streams and requires a [trace](Self::trace).
    ///
    /// # Errors
    /// Applies the same validation and playback limits as [`Self::open`].
    pub fn open_trace(path: impl AsRef<Path>) -> Result<Self, Error> {
        Self::trace_from_reader(BufReader::new(File::open(path)?))
    }

    /// Decode a completed task trace from a stream or in-memory byte slice.
    ///
    /// # Errors
    /// Applies the same validation and playback limits as [`Self::open_trace`].
    pub fn trace_from_reader(source: impl std::io::Read) -> Result<Self, Error> {
        Self::read(source, Need::Trace)
    }

    /// Decode a completed file that holds watch streams, a [trace](Self::trace)
    /// or an observer history, from a stream or in-memory byte slice. A viewer that shows
    /// both uses this instead of trying [`Self::from_reader`] and then
    /// [`Self::trace_from_reader`].
    ///
    /// # Errors
    /// Applies the same validation and playback limits as [`Self::open`].
    pub fn any_from_reader(source: impl std::io::Read) -> Result<Self, Error> {
        Self::read(source, Need::Any)
    }

    fn read(source: impl std::io::Read, need: Need) -> Result<Self, Error> {
        Self::decode(source, need, None)
    }

    pub(crate) fn summarize(
        source: impl std::io::Read,
        stats: &mut Vec<crate::summary::Stats>,
    ) -> Result<Vec<Stream>, Error> {
        Ok(Self::decode(source, Need::Streams, Some(stats))?.streams)
    }

    fn decode(
        source: impl std::io::Read,
        need: Need,
        mut summary: Option<&mut Vec<crate::summary::Stats>>,
    ) -> Result<Self, Error> {
        let mut event_count = 0;
        let mut summary_budget = MAX_BYTES;
        let opts = mcap::sans_io::LinearReaderOptions::default()
            .with_record_length_limit(8 * 1024 * 1024)
            .with_validate_chunk_crcs(true)
            .with_validate_data_section_crc(true)
            .with_validate_summary_section_crc(true);
        let reader = mcap::io::MessageReader::new_with_options(source, opts);
        let mut channels = HashMap::new();
        let mut streams = Vec::new();
        let mut events = Vec::new();
        let mut changes = Vec::new();
        let mut diagnostics = Vec::new();
        let mut trigger = None;
        let mut unrecognized = 0u64;
        // Entries of every kind on the events channel.
        let mut notes = 0usize;
        // The one events channel, and the sequences that its next write and
        // its next core capture must carry.
        let mut journal = None;
        let (mut next_change, mut next_diagnostic) = (0u64, 0u64);
        let mut buses = Buses::default();
        let mut observer = crate::observer::Reader::default();
        let mut tasks = trace::Reader::default();
        let mut start = None;
        let mut last = 0;
        let mut bytes = 0;
        for message in reader {
            let m = message?;
            if m.log_time < last {
                return Err(Error::Invalid("recording time moved backwards"));
            }
            let elapsed_us = (m.log_time - *start.get_or_insert(m.log_time)) / 1000;
            last = m.log_time;
            if m.data.len() > MAX_FRAME {
                return Err(Error::Invalid("capture exceeds playback budget"));
            }
            if crate::observer::claims(&m) {
                let used = event_count + notes + buses.events() + tasks.records() + observer.events;
                bytes += m.data.len();
                if bytes > MAX_BYTES {
                    return Err(Error::Limit);
                }
                observer.read(&m, elapsed_us, MAX_EVENTS.saturating_sub(used))?;
                continue;
            }
            if can::claims(&m) {
                // Every bus event counts against the shared event limit.
                let used = event_count + notes + buses.events() + tasks.records() + observer.events;
                bytes += buses.read(&m, elapsed_us, MAX_EVENTS.saturating_sub(used))?;
                if bytes > MAX_BYTES {
                    return Err(Error::Invalid("capture exceeds playback budget"));
                }
                continue;
            }
            if trace::claims(&m) {
                // Every trace record counts against the shared event limit.
                let used = event_count + notes + buses.events() + tasks.records() + observer.events;
                bytes += tasks.read(&m, elapsed_us, MAX_EVENTS.saturating_sub(used))?;
                if bytes > MAX_BYTES {
                    return Err(Error::Invalid("capture exceeds playback budget"));
                }
                continue;
            }
            let schema = m.channel.schema.as_ref();
            if m.channel.topic == EVENT_TOPIC || schema.is_some_and(|s| s.name == EVENT_SCHEMA) {
                let channel = journal.get_or_insert(m.channel.id);
                if m.channel.topic != EVENT_TOPIC
                    || m.channel.message_encoding != "protobuf"
                    || !schema.is_some_and(|s| s.name == EVENT_SCHEMA && s.encoding == "protobuf")
                    || *channel != m.channel.id
                {
                    return Err(Error::Invalid("unsupported MCAP schema"));
                }
                bytes += m.data.len();
                if bytes > MAX_BYTES
                    || event_count + notes + buses.events() + tasks.records() + observer.events
                        >= MAX_EVENTS
                {
                    return Err(Error::Invalid("capture exceeds playback budget"));
                }
                if m.data.is_empty() {
                    return Err(Error::Invalid("empty Verlet event"));
                }
                let event = wire::Event::decode(m.data.as_ref())
                    .map_err(|_| Error::Invalid("invalid Verlet protobuf"))?;
                notes += 1;
                // Only this channel may carry a body from a later version.
                let Some(body) = event.body else {
                    unrecognized += 1;
                    continue;
                };
                let position = event_count;
                match body {
                    Note::Trigger(t) => {
                        if notes != 1 || position != 0 || t.stream as usize >= streams.len() {
                            return Err(Error::Invalid("invalid trigger placement"));
                        }
                        let stream: &Stream = &streams[t.stream as usize];
                        let selection = wire::selection(t.selection.clone())?;
                        let crossing =
                            match (t.cause.as_str(), t.sequence, t.time_us, t.previous_us) {
                                ("stream_lost", None, None, None) => true,
                                ("level" | "level_after_gap", Some(_), Some(time), Some(prev)) => {
                                    prev <= time
                                }
                                _ => false,
                            };
                        let slope = match t.slope.as_str() {
                            "rising" => crate::Slope::Rising,
                            "falling" => crate::Slope::Falling,
                            _ => return Err(Error::Invalid("invalid trigger slope")),
                        };
                        if !crossing
                            || !matches!(
                                stream.descriptor.select(&selection).map(|d| &d.ty),
                                Ok(verlet_core::Type::Scalar(_))
                            )
                            || crate::Edge::parse(slope, &t.level, &t.hysteresis).is_err()
                        {
                            return Err(Error::Invalid("invalid trigger condition"));
                        }
                        trigger = Some(*t);
                    }
                    Note::Diagnostic(entry) => {
                        let sequence = entry.sequence;
                        advance(&mut next_diagnostic, sequence, 1)?;
                        let capture = entry
                            .diagnostic
                            .ok_or(Error::Invalid("empty core capture"))?;
                        // A kind from a later version keeps its sequence.
                        if capture.kind.is_none() {
                            unrecognized += 1;
                            continue;
                        }
                        diagnostics.push(RecordedDiagnostic {
                            elapsed_us,
                            position,
                            sequence,
                            kind: DiagnosticRecord::Capture(Box::new(wire::parse_diagnostic(
                                capture,
                            )?)),
                        });
                    }
                    Note::MissedDiagnostics(m) => {
                        if m.count == 0 {
                            return Err(Error::Invalid("empty loss report"));
                        }
                        advance(&mut next_diagnostic, m.sequence, m.count)?;
                        diagnostics.push(RecordedDiagnostic {
                            elapsed_us,
                            position,
                            sequence: m.sequence,
                            kind: DiagnosticRecord::Missed { count: m.count },
                        });
                    }
                    body => {
                        let (sequence, span, kind) = wire::change(body)?;
                        advance(&mut next_change, sequence, span)?;
                        changes.push(Change {
                            elapsed_us,
                            position,
                            sequence,
                            kind,
                        });
                    }
                }
                continue;
            }
            let frame = Frame::decode(m.data.as_ref())
                .map_err(|_| Error::Invalid("invalid Verlet protobuf"))?;
            let body = frame.body.ok_or(Error::Invalid("empty Verlet frame"))?;
            if !matches!(body, Body::Finish(_)) {
                bytes += m.data.len();
                if bytes > MAX_BYTES
                    || (event_count + notes + buses.events() + tasks.records() + observer.events
                        >= MAX_EVENTS
                        && !matches!(body, Body::Start(_)))
                {
                    return Err(Error::Invalid("capture exceeds playback budget"));
                }
            }
            let id = m.channel.id;
            if let Body::Start(d) = body {
                if m.channel.message_encoding != "protobuf"
                    || !m
                        .channel
                        .schema
                        .as_ref()
                        .is_some_and(|s| s.name == SCHEMA && s.encoding == "protobuf")
                {
                    return Err(Error::Invalid("unsupported MCAP schema"));
                }
                if streams.len() >= 1024
                    || channels
                        .insert(
                            id,
                            Channel {
                                stream: streams.len(),
                                ..Default::default()
                            },
                        )
                        .is_some()
                {
                    return Err(Error::Invalid("invalid channel declaration"));
                }
                let stream = wire::stream(*d)?;
                if let Some(stats) = summary.as_deref_mut() {
                    stats.push(crate::summary::Stats::new(
                        &stream.descriptor,
                        &mut summary_budget,
                    )?);
                }
                streams.push(stream);
                continue;
            }
            let ch = channels
                .get_mut(&id)
                .filter(|c| !c.closed)
                .ok_or(Error::Invalid("event outside an open stream"))?;
            let stream = &mut streams[ch.stream];
            if let Body::Finish(end) = body {
                ch.closed = true;
                if !end.code.is_empty() {
                    stream.failure = Some((end.code, end.message));
                }
                continue;
            }
            if ch.next != frame.sequence || frame.source_time_us < ch.time {
                return Err(Error::Invalid("inconsistent sequence or source clock"));
            }
            ch.time = frame.source_time_us;
            let observation = wire::event(body, &stream.descriptor, frame.sequence, ch.time)?;
            let count = match &observation {
                WatchEvent::Gap { count, .. } => *count,
                _ => 1,
            };
            ch.next = ch
                .next
                .checked_add(count)
                .ok_or(Error::Invalid("sequence overflow"))?;
            event_count += 1;
            if let Some(stats) = summary.as_deref_mut() {
                stats[ch.stream].observe(&stream.descriptor, &observation, &mut summary_budget)?;
                continue;
            }
            events.push(Event {
                stream: ch.stream,
                elapsed_us,
                observation,
            });
        }
        if channels.values().any(|c| !c.closed) {
            return Err(Error::Invalid("unfinished recording"));
        }
        let buses = buses.finish()?;
        let trace = tasks.finish()?;
        let observer = observer.finish()?;
        let start_ns = match (need, start) {
            (Need::Streams, Some(start)) if !streams.is_empty() => start,
            (Need::Streams, _) => return Err(Error::Invalid("no Verlet streams")),
            (Need::Buses, Some(start)) if !buses.is_empty() => start,
            (Need::Buses, _) => return Err(Error::Invalid("no bus capture")),
            (Need::Trace, Some(start)) if trace.is_some() => start,
            (Need::Trace, _) => return Err(Error::Invalid("no task trace")),
            (Need::Any, Some(start))
                if !streams.is_empty() || trace.is_some() || observer.is_some() =>
            {
                start
            }
            (Need::Any, _) => {
                return Err(Error::Invalid(
                    "no Verlet streams, task trace or CAN observer",
                ));
            }
        };
        Ok(Self {
            streams,
            events,
            changes,
            diagnostics,
            buses,
            observer,
            trace,
            trigger,
            unrecognized,
            start_ns,
            duration_us: (last - start_ns) / 1000,
        })
    }

    /// Firmware CAN history, including counter snapshots and partial frames.
    pub fn observer(&self) -> Option<&crate::ObserverLog> {
        self.observer.as_ref()
    }

    /// The condition and crossing that saved this window.
    pub fn trigger(&self) -> Option<&crate::RecordedTrigger> {
        self.trigger.as_ref()
    }

    /// All captured declarations, in stream index order.
    pub fn streams(&self) -> &[Stream] {
        &self.streams
    }
    /// Absolute host start time in Unix nanoseconds.
    pub fn start_ns(&self) -> u64 {
        self.start_ns
    }
    /// Host duration, including time before the first sample.
    pub fn duration_us(&self) -> u64 {
        self.duration_us
    }
    /// Observations from the first event at or after a host offset.
    pub fn seek(&self, elapsed_us: u64) -> &[Event] {
        &self.events[self.events.partition_point(|e| e.elapsed_us < elapsed_us)..]
    }
    /// Recorded writes and loss reports, in recorder receipt order. They are
    /// data only. Nothing in this crate can send one to a target.
    pub fn changes(&self) -> &[Change] {
        &self.changes
    }
    /// Core captures that a user requested during the recording, and loss
    /// reports, in recorder receipt order. They hold no raw stack contents.
    pub fn diagnostics(&self) -> &[RecordedDiagnostic] {
        &self.diagnostics
    }
    /// Recorded CAN buses, each with its declaration and raw events. They
    /// are data only. Nothing in this crate can send a frame.
    pub fn buses(&self) -> &[Bus] {
        &self.buses
    }
    /// The recorded task trace, if the file holds one. Its event times are
    /// on the target's clock. [`Trace::timeline`] rebuilds the task lanes.
    pub fn trace(&self) -> Option<&Trace> {
        self.trace.as_ref()
    }
    /// Entries on the events channel that this version does not know.
    pub fn unrecognized(&self) -> u64 {
        self.unrecognized
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Capture, ChangeKind, Request};
    use std::{borrow::Cow, io::BufWriter, sync::Arc};
    use verlet_core::{
        Capability, CapabilityId, CheckedWrite, Descriptor, MockHandlers, MockTarget, Operation,
        ScalarType, Signature, Value, WatchOptions,
    };

    /// One sample, a checked write of 1 that the target rejects, then an ordinary write of 2.
    fn recorded(path: &Path) {
        let mut target = MockTarget::new("bench".parse().unwrap());
        let level = Descriptor::scalar(ScalarType::U64);
        let id: CapabilityId = "level".parse().unwrap();
        let accept = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let gate = accept.clone();
        target
            .add_capability(
                Capability::new(
                    id.clone(),
                    vec![],
                    vec![
                        Signature::Read(level.clone()),
                        Signature::Write(level.clone()),
                        Signature::Subscribe(level),
                    ],
                ),
                &[Operation::Read, Operation::Write, Operation::Subscribe],
                MockHandlers::default()
                    .sample(|_| Ok(Value::U64(0)))
                    .write(move |_| {
                        if gate.load(std::sync::atomic::Ordering::SeqCst) {
                            Ok(())
                        } else {
                            Err(verlet_core::CallError::Rejected("locked".into()))
                        }
                    }),
            )
            .unwrap();
        let session = target.open().unwrap();
        let request = Request {
            id: id.clone(),
            selection: vec![],
            options: WatchOptions::new(100),
            origin_json: None,
        };
        let capture = Capture::subscribe(&session, [request]).unwrap();
        assert!(
            session
                .write_checked(&id, &Value::U64(0), Value::U64(1))
                .is_err()
        );
        accept.store(true, std::sync::atomic::Ordering::SeqCst);
        session.write(&id, Value::U64(2)).unwrap();
        assert_eq!(
            session.write_checked(&id, &Value::U64(0), Value::U64(3)),
            Ok(CheckedWrite::Applied {
                readback: Ok(Value::U64(0))
            })
        );
        target.sample_due();
        capture
            .write(path, std::num::NonZeroU64::new(1), || false)
            .unwrap();
    }

    /// Copies a recording. `edit` replaces each message of the events channel
    /// with any number of payloads and may move it to another channel.
    fn rewrite(
        source: &Path,
        edit: impl Fn(usize, &mut mcap::Message<'static>) -> Vec<Vec<u8>>,
    ) -> Result<Recording, Error> {
        let path = source.with_extension("edited.mcap");
        let _ = std::fs::remove_file(&path);
        let mut writer = mcap::WriteOptions::new()
            .profile("verlet.v1")
            .create(BufWriter::new(File::create_new(&path).unwrap()))
            .unwrap();
        let mut index = 0;
        for message in mcap::io::MessageReader::new(BufReader::new(File::open(source).unwrap())) {
            let mut message = message.unwrap();
            if message.channel.topic != EVENT_TOPIC {
                writer.write(&message).unwrap();
                continue;
            }
            for data in edit(index, &mut message) {
                message.data = Cow::Owned(data);
                writer.write(&message).unwrap();
            }
            index += 1;
        }
        writer.finish().unwrap();
        drop(writer);
        Recording::open(&path)
    }

    /// Changes one field of the recorded write at `index`.
    fn with_write(
        source: &Path,
        index: usize,
        change: impl Fn(&mut crate::wire::Event),
    ) -> Result<Recording, Error> {
        rewrite(source, |i, m| {
            let mut event = wire::Event::decode(m.data.as_ref()).unwrap();
            if i == index {
                change(&mut event);
            }
            vec![event.encode_to_vec()]
        })
    }

    fn write(event: &mut wire::Event) -> &mut crate::wire::pb::Write {
        match event.body.as_mut() {
            Some(Note::Write(w)) => w,
            _ => panic!("expected a write"),
        }
    }

    #[test]
    fn a_trigger_is_unique_and_requires_consistent_crossing_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source.mcap");
        let target = verlet_core::demo::target().unwrap();
        let capture = Capture::subscribe(
            &target.open().unwrap(),
            [Request {
                id: "sim.speed".parse().unwrap(),
                selection: vec![],
                options: WatchOptions::new(100),
                origin_json: None,
            }],
        )
        .unwrap();
        target.disconnect();
        let condition = crate::Trigger {
            stream: 0,
            selection: vec![],
            edge: crate::Edge::parse(crate::Slope::Falling, "3", "0").unwrap(),
            before: web_time::Duration::from_secs(1),
            after: web_time::Duration::ZERO,
        };
        assert!(matches!(
            capture.write_triggered(&path, condition, |_| crate::Control::Continue),
            Err(Error::Live(_))
        ));
        let mut trigger = Recording::open(&path).unwrap().trigger().unwrap().clone();
        let insert = |t: &crate::RecordedTrigger, count| {
            rewrite(&path, |_, _| {
                let marker = wire::Event {
                    body: Some(Note::Trigger(Box::new(t.clone()))),
                }
                .encode_to_vec();
                vec![marker; count]
            })
        };
        assert_eq!(insert(&trigger, 1).unwrap().trigger(), Some(&trigger));
        assert!(insert(&trigger, 2).is_err());
        trigger.time_us = Some(1);
        assert!(insert(&trigger, 1).is_err());
        trigger.cause = "level".into();
        assert!(insert(&trigger, 1).is_err());
    }

    #[test]
    fn known_events_stay_strict_and_only_unknown_bodies_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source.mcap");
        recorded(&path);
        let intact = rewrite(&path, |_, m| vec![m.data.to_vec()]).unwrap();
        assert_eq!(intact.changes().len(), 3);
        assert_eq!(intact.unrecognized(), 0);

        // A body from a later version is counted and skipped. Field 15 is unassigned.
        let later = rewrite(&path, |i, m| {
            let mut all = vec![m.data.to_vec()];
            if i == 0 {
                all.push(vec![0x7a, 0x01, 0x00]);
            }
            all
        })
        .unwrap();
        assert_eq!((later.changes().len(), later.unrecognized()), (3, 1));
        assert!(matches!(later.changes()[2].kind, ChangeKind::Write(_)));

        type Edit = fn(&mut wire::Event);
        let invalid: [(usize, Edit); 14] = [
            (1, |e| write(e).outcome = "applied".into()),
            (1, |e| write(e).reason = "why".into()),
            (1, |e| write(e).sequence += 1),
            (1, |e| write(e).capability = "not an id".into()),
            (1, |e| write(e).input = None),
            (2, |e| {
                write(e).input.as_mut().unwrap().unit = Some("rad/s".into())
            }),
            (1, |e| write(e).value = None),
            (1, |e| write(e).received_us = Some(0)),
            (1, |e| write(e).dispatched_us = u64::MAX),
            // A rejected write has no readback. An acknowledged one needs it.
            (0, |e| {
                let checked = write(e).checked.as_mut().unwrap();
                checked.readback = checked.before.clone();
            }),
            (2, |e| write(e).checked.as_mut().unwrap().readback = None),
            (2, |e| {
                let checked = write(e).checked.as_mut().unwrap();
                checked.readback_failure = Some(Default::default());
            }),
            (2, |e| {
                write(e)
                    .checked
                    .as_mut()
                    .unwrap()
                    .before
                    .as_mut()
                    .unwrap()
                    .clock = "tai".into()
            }),
            (2, |e| write(e).checked.as_mut().unwrap().output = None),
        ];
        // Advance the clock so that a zero receipt precedes dispatch.
        for (case, (index, edit)) in invalid.into_iter().enumerate() {
            let result = with_write(&path, index, |e| {
                write(e).dispatched_us += 5;
                if let Some(t) = &mut write(e).received_us {
                    *t += 5;
                }
                edit(e)
            });
            assert!(result.is_err(), "case {case}");
        }
        let empty_loss = with_write(&path, 1, |e| {
            e.body = Some(Note::Missed(Default::default()));
        });
        assert!(empty_loss.is_err());

        // A dropped entry breaks the sequence. Corrupt bytes are not an unknown body.
        assert!(matches!(
            rewrite(&path, |i, m| if i == 1 {
                vec![]
            } else {
                vec![m.data.to_vec()]
            }),
            Err(Error::Invalid("inconsistent event sequence"))
        ));
        assert!(rewrite(&path, |_, _| vec![vec![0xff]]).is_err());
        assert!(rewrite(&path, |_, _| vec![vec![]]).is_err());
        assert!(
            rewrite(&path, |i, m| if i == 0 {
                vec![]
            } else {
                vec![m.data.to_vec()]
            })
            .is_err()
        );

        // The events schema and topic only go together, on one channel.
        let moved = |topic: &'static str, schema: &'static str, id: u16| {
            rewrite(&path, move |i, m| {
                if i == 1 {
                    let mut channel = (*m.channel).clone();
                    let mut kind = (**channel.schema.as_ref().unwrap()).clone();
                    if kind.name != schema {
                        kind.name = schema.into();
                        kind.id += 1;
                    }
                    channel.schema = Some(Arc::new(kind));
                    channel.topic = topic.into();
                    channel.id += id;
                    m.channel = Arc::new(channel);
                }
                vec![m.data.to_vec()]
            })
        };
        for (topic, schema, id) in [
            ("/verlet/other", EVENT_SCHEMA, 1),
            (EVENT_TOPIC, SCHEMA, 1),
            (EVENT_TOPIC, "verlet.v2.Event", 1),
            (EVENT_TOPIC, EVENT_SCHEMA, 1),
            ("/verlet/other", "vendor.Custom", 1),
        ] {
            assert!(moved(topic, schema, id).is_err(), "{topic} {schema}");
        }
        assert!(moved(EVENT_TOPIC, EVENT_SCHEMA, 0).is_ok());
    }
}
