use crate::{
    DESCRIPTOR, EVENT_SCHEMA, EVENT_TOPIC, Error, MAX_BYTES, MAX_EVENTS, MAX_FRAME, SCHEMA,
    wire::{self, Body, Finish, Frame},
};
use prost::Message;
use std::{
    fs::File,
    io::{BufWriter, Write},
    num::NonZeroU64,
    path::Path,
};
use verlet_core::diagnostic::{DIAGNOSTIC_CAPACITY, DiagnosticJournal};
use verlet_core::{
    CapabilityId, Receive, Selector, Session, Watch, WatchEvent, WatchOptions, WriteJournal,
};
use web_time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// One subscription to acquire independently of any plots.
#[derive(Clone, Debug)]
pub struct Request {
    /// Parent capability.
    pub id: CapabilityId,
    /// Empty for the complete parent.
    pub selection: Vec<Selector>,
    /// Rate and optional route constraints.
    pub options: WatchOptions,
    /// Optional firmware or memory provenance from the caller.
    pub origin_json: Option<String>,
}

/// Final counts across all channels.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stats {
    /// Number of subscriptions.
    pub streams: usize,
    /// Delivered samples.
    pub samples: u64,
    /// Missing observations reported by the sources or reader.
    pub missing: u64,
}

/// A set of validated, independent readers for one session.
pub struct Capture {
    channels: Vec<(Watch, Body)>,
    target: String,
    journal: WriteJournal,
    diagnostics: DiagnosticJournal,
}

impl std::fmt::Debug for Capture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Capture")
            .field("target", &self.target)
            .field("channels", &self.channels.len())
            .finish_non_exhaustive()
    }
}

/// What may still be written before the file outgrows the player.
pub(crate) struct Budget {
    pub(crate) bytes: usize,
    pub(crate) events: usize,
}

impl Budget {
    pub(crate) fn take(&mut self, len: usize) -> bool {
        if len > MAX_FRAME || len > self.bytes || self.events == 0 {
            return false;
        }
        self.bytes -= len;
        self.events -= 1;
        true
    }
}

/// The session's writes and core captures, on a channel that exists only once
/// one arrives.
struct Changes {
    journal: WriteJournal,
    diagnostics: DiagnosticJournal,
    target: String,
    channel: Option<u16>,
}

impl Changes {
    /// Writes every waiting entry. Returns false when one did not fit.
    fn drain(
        &mut self,
        writer: &mut mcap::Writer<BufWriter<File>>,
        budget: &mut Budget,
        now: impl Fn() -> u64,
    ) -> Result<bool, Error> {
        let mut events: Vec<_> = self.journal.drain().iter().map(wire::journal).collect();
        // One pass takes a bounded number, so new captures cannot extend it.
        events.extend(
            std::iter::from_fn(|| self.diagnostics.poll())
                .take(DIAGNOSTIC_CAPACITY + 1)
                .map(|event| wire::diagnostic_event(&event)),
        );
        for event in events {
            if !budget.take(event.encoded_len()) {
                return Ok(false);
            }
            let channel = match self.channel {
                Some(id) => id,
                None => {
                    let schema = writer.add_schema(EVENT_SCHEMA, "protobuf", DESCRIPTOR)?;
                    *self.channel.insert(writer.add_channel(
                        schema,
                        EVENT_TOPIC,
                        "protobuf",
                        &[("target".into(), self.target.clone())].into(),
                    )?)
                }
            };
            write(writer, channel, now(), &event)?;
        }
        Ok(true)
    }
}

impl Capture {
    /// Subscribe before creating the file. A failed request releases all earlier readers.
    /// Writes that any handle of this session dispatches from here on are recorded too.
    /// So is every core capture that it publishes. Recording never requests one.
    ///
    /// # Errors
    /// Rejects empty or invalid watch sets.
    pub fn subscribe(
        session: &Session,
        requests: impl IntoIterator<Item = Request>,
    ) -> Result<Self, Error> {
        let mut channels = vec![];
        for r in requests {
            if channels.len() == 1024 {
                return Err(Error::Invalid("too many recording streams"));
            }
            let watch = session.watch_with(&r.id, &r.selection, r.options)?;
            let header = wire::start(&session.target().id, &watch, r.origin_json);
            channels.push((watch, header));
        }
        if channels.is_empty() {
            return Err(Error::Invalid("capture requires 1 to 1024 watches"));
        }
        Ok(Self {
            channels,
            target: session.target().id.to_string(),
            journal: session.write_journal(),
            diagnostics: session.diagnostics(),
        })
    }

    /// Record until stopped or each stream reaches its optional event count.
    /// Call on a worker thread. An existing file is never replaced.
    ///
    /// # Errors
    /// Returns file errors and terminal source failures. On source failure, the
    /// other watches stop too and the recording retains the diagnostic.
    pub fn write(
        self,
        path: impl AsRef<Path>,
        limit: Option<NonZeroU64>,
        stop: impl Fn() -> bool,
    ) -> Result<Stats, Error> {
        self.write_with_progress(path, limit, |_| stop())
    }

    /// Like [Self::write], with a progress and cancellation callback. The first
    /// call follows successful file creation and stream declarations. Return
    /// true to drain pending observations and finalize the file. The callback
    /// runs on the writer thread and should return promptly. A file finalized
    /// with a source or size error reports its final counts once more before
    /// returning the error. That callback's return value is ignored.
    ///
    /// # Errors
    /// Returns the same errors as [Self::write].
    pub fn write_with_progress(
        self,
        path: impl AsRef<Path>,
        limit: Option<NonZeroU64>,
        stop: impl FnMut(Stats) -> bool,
    ) -> Result<Stats, Error> {
        self.write_bounded(path.as_ref(), limit, stop, MAX_EVENTS)
    }

    fn write_bounded(
        self,
        path: &Path,
        limit: Option<NonZeroU64>,
        mut stop: impl FnMut(Stats) -> bool,
        event_budget: usize,
    ) -> Result<Stats, Error> {
        let mut budget = Budget {
            bytes: MAX_BYTES,
            events: event_budget,
        };
        for (_, body) in &self.channels {
            let header = Frame {
                body: Some(body.clone()),
                ..Default::default()
            };
            if header.encoded_len() > MAX_FRAME
                || header.encoded_len() > budget.bytes
                || Frame::decode(header.encode_to_vec().as_slice()).is_err()
            {
                return Err(Error::Invalid(
                    "stream declaration exceeds recording limits",
                ));
            }
            budget.bytes -= header.encoded_len();
        }
        let (mut writer, start) = create(path)?;
        let schema = writer.add_schema(SCHEMA, "protobuf", DESCRIPTOR)?;
        let clock = Instant::now();
        let mut stats = Stats {
            streams: self.channels.len(),
            ..Stats::default()
        };
        let mut readers = Vec::new();
        for (i, (watch, body)) in self.channels.into_iter().enumerate() {
            let topic = format!("/verlet/{}/{}", watch.capability().id, i + 1);
            let id = writer.add_channel(
                schema,
                &topic,
                "protobuf",
                &[
                    ("binding".into(), watch.binding().id.to_string()),
                    ("clock".into(), watch.clock_source().to_string()),
                ]
                .into(),
            )?;
            write(
                &mut writer,
                id,
                start,
                &Frame {
                    body: Some(body),
                    ..Default::default()
                },
            )?;
            readers.push((id, Some(watch), 0u64));
        }
        let mut changes = Changes {
            journal: self.journal,
            diagnostics: self.diagnostics,
            target: self.target,
            channel: None,
        };
        let now = || start.saturating_add(clock.elapsed().as_nanos() as u64);
        // Flush declarations before reporting that capture has started. A complete
        // chunk is the unit that can be recovered after a process interruption.
        writer.flush()?;
        let mut checkpoint = None::<Instant>;
        let mut remaining = budget.events;
        let mut failure = None;
        let mut draining = false;
        // One event per watch per turn avoids starving quieter sources. The core
        // reports any overrun while compression or disk writes stall this reader.
        'capture: loop {
            if !draining && (failure.is_some() || stop(stats)) {
                // A hot stream must not prolong Stop, or lose its queued tail
                // just because another stream reported an error first.
                for (_, watch, _) in &mut readers {
                    if let Some(watch) = watch {
                        watch.stop_after_pending();
                    }
                }
                draining = true;
                if !changes.drain(&mut writer, &mut budget, now)? {
                    failure.get_or_insert((readers[0].0, Error::Limit));
                    break;
                }
            }
            if readers.iter().all(|(_, watch, _)| watch.is_none()) {
                break;
            }
            let mut idle = true;
            for (id, slot, count) in &mut readers {
                let Some(watch) = slot else { continue };
                let received = watch.recv_timeout(Duration::ZERO);
                let log = now();
                match received {
                    Ok(Receive::TimedOut) => continue,
                    Ok(Receive::Closed) => *slot = None,
                    Ok(Receive::Event(event)) => {
                        idle = false;
                        let frame = wire::frame(&event, watch.descriptor());
                        if !budget.take(frame.encoded_len()) {
                            failure.get_or_insert((*id, Error::Limit));
                            break 'capture;
                        }
                        match &event {
                            WatchEvent::Sample(_) => stats.samples += 1,
                            WatchEvent::Gap { count, .. } => {
                                stats.missing = stats.missing.saturating_add(*count)
                            }
                        }
                        write(&mut writer, *id, log, &frame)?;
                        *count += 1;
                        if limit.is_some_and(|n| *count == n.get()) {
                            *slot = None;
                        }
                    }
                    Err(err) => {
                        *slot = None;
                        failure.get_or_insert((*id, Error::Live(err)));
                    }
                }
            }
            if !draining && !changes.drain(&mut writer, &mut budget, now)? {
                // The limit ends the whole capture. Report it on the first stream.
                failure.get_or_insert((readers[0].0, Error::Limit));
                break;
            }
            if remaining != budget.events
                && checkpoint.is_none_or(|t| t.elapsed() >= Duration::from_secs(2))
            {
                writer.flush()?;
                checkpoint = Some(Instant::now());
                remaining = budget.events;
            }
            if idle && !draining && failure.is_none() {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        // Count-limited captures may have reached the end without an explicit stop.
        if !draining && failure.is_none() && !changes.drain(&mut writer, &mut budget, now)? {
            failure = Some((readers[0].0, Error::Limit));
        }
        for (id, _, _) in readers {
            let mut end = Finish::default();
            if let Some((failed, err)) = &failure
                && *failed == id
            {
                end.code = match err {
                    Error::Live(e) => e.code(),
                    _ => "recording_limit",
                }
                .into();
                end.message = err.to_string();
            }
            write(
                &mut writer,
                id,
                now(),
                &Frame {
                    body: Some(Body::Finish(end)),
                    ..Default::default()
                },
            )?;
        }
        writer.finish()?;
        let mut file = writer.into_inner();
        file.flush()?;
        file.get_ref().sync_data()?;
        if let Some((_, err)) = failure {
            // The caller cannot get the final totals from an Err. A daemon
            // job otherwise only reports the counts before the last pass.
            let _ = stop(stats);
            return Err(err);
        }
        Ok(stats)
    }
}

/// Creates a recording file and returns its writer with the capture start
/// in Unix nanoseconds. An existing file is never replaced.
pub(crate) fn create(path: &Path) -> Result<(mcap::Writer<BufWriter<File>>, u64), Error> {
    let file = File::create_new(path)?;
    let writer = writer(file)?;
    let start = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Invalid("host clock before epoch"))?
        .as_nanos() as u64;
    Ok((writer, start))
}

pub(crate) fn writer(file: File) -> Result<mcap::Writer<BufWriter<File>>, Error> {
    Ok(mcap::WriteOptions::new()
        .profile("verlet.v1")
        .compression(Some(mcap::Compression::Zstd))
        .compression_threads(0)
        .chunk_size(Some(512 * 1024))
        .create(BufWriter::new(file))?)
}

pub(crate) fn write(
    writer: &mut mcap::Writer<BufWriter<File>>,
    channel_id: u16,
    log_time: u64,
    frame: &impl Message,
) -> Result<(), Error> {
    if frame.encoded_len() > MAX_FRAME {
        return Err(Error::Invalid("observation exceeds 4 MiB"));
    }
    // Source clocks have no implied mapping to the Unix epoch.
    writer.write_to_known_channel(
        &mcap::records::MessageHeader {
            channel_id,
            sequence: 0,
            log_time,
            publish_time: log_time,
        },
        &frame.encode_to_vec(),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn capture_limit_leaves_a_playable_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("short.mcap");
        let mut target = verlet_core::demo::target().unwrap();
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
        for _ in 0..4 {
            target.sample_due();
            target.advance_us(10_000).unwrap();
        }
        assert!(matches!(
            capture.write_bounded(&path, None, |_| false, 2),
            Err(Error::Limit)
        ));
        let recording = crate::Recording::open(&path).unwrap();
        assert_eq!(recording.seek(0).len(), 2);
        assert_eq!(
            recording.streams()[0].failure.as_ref().unwrap().0,
            "recording_limit"
        );
    }

    #[test]
    fn writes_count_against_the_event_and_frame_limits() {
        use verlet_core::{
            Capability, Descriptor, Length, MockHandlers, MockTarget, Operation, ScalarType,
            Signature, Value,
        };
        let dir = tempfile::tempdir().unwrap();
        let mut target = MockTarget::new("bench".parse().unwrap());
        let level = Descriptor::scalar(ScalarType::U64);
        let blob = Descriptor::array(level.clone(), Length::AtMost(400_000));
        for (id, input) in [("level", level.clone()), ("blob", blob)] {
            target
                .add_capability(
                    Capability::new(id.parse().unwrap(), vec![], vec![Signature::Write(input)]),
                    &[Operation::Write],
                    MockHandlers::default().write(|_| Ok(())),
                )
                .unwrap();
        }
        target
            .add_capability(
                Capability::new(
                    "ticks".parse().unwrap(),
                    vec![],
                    vec![Signature::Subscribe(level)],
                ),
                &[Operation::Subscribe],
                MockHandlers::default().sample(|us| Ok(Value::U64(us))),
            )
            .unwrap();
        let session = target.open().unwrap();
        let subscribe = || {
            let ticks = Request {
                id: "ticks".parse().unwrap(),
                selection: vec![],
                options: WatchOptions::new(100),
                origin_json: None,
            };
            Capture::subscribe(&session, [ticks]).unwrap()
        };
        let limited = |path: &Path| {
            let recording = crate::Recording::open(path).unwrap();
            assert_eq!(
                recording.streams()[0].failure.as_ref().unwrap().0,
                "recording_limit"
            );
            (recording.seek(0).len(), recording.changes().len())
        };

        // One sample and two writes use up three events. The third write ends the capture.
        let path = dir.path().join("events.mcap");
        let capture = subscribe();
        for n in 0..4 {
            session
                .write(&"level".parse().unwrap(), Value::U64(n))
                .unwrap();
        }
        target.sample_due();
        assert!(matches!(
            capture.write_bounded(&path, None, |_| false, 3),
            Err(Error::Limit)
        ));
        assert_eq!(limited(&path), (1, 2));

        // A value that encodes past 4 MiB cannot become a frame.
        let path = dir.path().join("frame.mcap");
        let capture = subscribe();
        let huge = Value::Array(vec![Value::U64(u64::MAX); 400_000]);
        session.write(&"blob".parse().unwrap(), huge).unwrap();
        assert!(matches!(
            capture.write_bounded(&path, None, |_| true, MAX_EVENTS),
            Err(Error::Limit)
        ));
        assert_eq!(limited(&path), (0, 0));
    }
}
