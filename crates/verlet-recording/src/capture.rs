use crate::{
    DESCRIPTOR, EVENT_SCHEMA, EVENT_TOPIC, Error, MAX_BYTES, MAX_EVENTS, MAX_FRAME, SCHEMA,
    wire::{self, Body, Finish, Frame},
};
use prost::Message;
use std::{
    fs::File,
    io::{BufWriter, Seek, Write},
    num::NonZeroU64,
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread::{self, ScopedJoinHandle},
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
    /// Samples read from the session. The file can lag behind them until the
    /// recorder finishes.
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

/// Bytes that may wait for the disk, about ten seconds of 64 watches at 1 kHz.
const QUEUE_BYTES: usize = 64 * 1024 * 1024;
/// What a queued frame costs besides its bytes.
const QUEUE_OVERHEAD: usize = 64;

enum Job {
    /// A frame on its watch's channel, or a session event without one.
    Write {
        channel: Option<u16>,
        log: u64,
        frame: Vec<u8>,
    },
    /// Complete the chunk, so that recovery can read it after a crash.
    Flush,
}

/// The reader's end of the queue to the thread that compresses and writes.
struct Queue<'a, 'scope, T> {
    jobs: mpsc::Sender<Job>,
    queued: &'a AtomicUsize,
    capacity: usize,
    writer: &'a ScopedJoinHandle<'scope, T>,
}

impl<T> Queue<'_, '_, T> {
    /// Waits while the queue is full. The session then reports what the reader
    /// missed. Returns false once the writer has failed.
    fn write(&self, channel: Option<u16>, log: u64, frame: &impl Message) -> bool {
        let frame = frame.encode_to_vec();
        let cost = frame.len() + QUEUE_OVERHEAD;
        // One frame always fits an empty queue.
        while !self.writer.is_finished() {
            let queued = self.queued.load(Ordering::Acquire);
            if queued == 0 || queued + cost <= self.capacity {
                self.queued.fetch_add(cost, Ordering::AcqRel);
                return self
                    .jobs
                    .send(Job::Write {
                        channel,
                        log,
                        frame,
                    })
                    .is_ok();
            }
            thread::sleep(Duration::from_millis(1));
        }
        false
    }

    fn flush(&self) -> bool {
        self.jobs.send(Job::Flush).is_ok()
    }
}

/// Runs until the reader drops its end. Session events get a channel only once
/// one arrives.
fn write_jobs<W: Write + Seek>(
    mut writer: mcap::Writer<W>,
    target: &str,
    jobs: &mpsc::Receiver<Job>,
    queued: &AtomicUsize,
) -> Result<mcap::Writer<W>, Error> {
    let mut events = None;
    for job in jobs {
        let Job::Write {
            channel,
            log,
            frame,
        } = job
        else {
            writer.flush()?;
            continue;
        };
        let channel = match channel.or(events) {
            Some(id) => id,
            None => {
                let schema = writer.add_schema(EVENT_SCHEMA, "protobuf", DESCRIPTOR)?;
                *events.insert(writer.add_channel(
                    schema,
                    EVENT_TOPIC,
                    "protobuf",
                    &[("target".into(), target.into())].into(),
                )?)
            }
        };
        write_bytes(&mut writer, channel, log, &frame)?;
        queued.fetch_sub(frame.len() + QUEUE_OVERHEAD, Ordering::AcqRel);
    }
    Ok(writer)
}

/// Why the reader stopped early.
enum Stop {
    /// A frame did not fit the file's budget.
    Limit,
    /// The writer thread holds the error.
    Writer,
}

/// The session's writes and core captures.
struct Changes {
    journal: WriteJournal,
    diagnostics: DiagnosticJournal,
}

impl Changes {
    /// Queues every waiting entry.
    fn drain<T>(
        &mut self,
        queue: &Queue<'_, '_, T>,
        budget: &mut Budget,
        now: impl Fn() -> u64,
    ) -> Result<(), Stop> {
        let mut events: Vec<_> = self.journal.drain().iter().map(wire::journal).collect();
        // One pass takes a bounded number, so new captures cannot extend it.
        events.extend(
            std::iter::from_fn(|| self.diagnostics.poll())
                .take(DIAGNOSTIC_CAPACITY + 1)
                .map(|event| wire::diagnostic_event(&event)),
        );
        for event in events {
            if !budget.take(event.encoded_len()) {
                return Err(Stop::Limit);
            }
            if !queue.write(None, now(), &event) {
                return Err(Stop::Writer);
            }
        }
        Ok(())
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
    /// Call on a worker thread, which reads the watches while a second thread
    /// compresses and writes. An existing file is never replaced.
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
    /// runs on the thread that reads the watches and should return promptly. A file finalized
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
        let budget = self.budget(event_budget)?;
        let (writer, start) = create(path)?;
        let (mut file, stats, failure) =
            self.record(writer, start, limit, &mut stop, budget, QUEUE_BYTES)?;
        file.flush()?;
        file.get_ref().sync_data()?;
        if let Some(err) = failure {
            // The caller cannot get the final totals from an Err. A daemon
            // job otherwise only reports the counts before the last pass.
            let _ = stop(stats);
            return Err(err);
        }
        Ok(stats)
    }

    /// What remains for events after the stream declarations.
    fn budget(&self, events: usize) -> Result<Budget, Error> {
        let mut budget = Budget {
            bytes: MAX_BYTES,
            events,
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
        Ok(budget)
    }

    /// Returns the finished file, and the failure that it already records.
    fn record<W: Write + Seek + Send>(
        self,
        mut writer: mcap::Writer<W>,
        start: u64,
        limit: Option<NonZeroU64>,
        stop: &mut impl FnMut(Stats) -> bool,
        budget: Budget,
        capacity: usize,
    ) -> Result<(W, Stats, Option<Error>), Error> {
        let schema = writer.add_schema(SCHEMA, "protobuf", DESCRIPTOR)?;
        let clock = Instant::now();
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
        // Flush declarations before reporting that capture has started. A complete
        // chunk is the unit that can be recovered after a process interruption.
        writer.flush()?;
        let changes = Changes {
            journal: self.journal,
            diagnostics: self.diagnostics,
        };
        let now = || start.saturating_add(clock.elapsed().as_nanos() as u64);
        let (jobs, received) = mpsc::channel();
        let queued = AtomicUsize::new(0);
        // The session keeps a short history per watch. Only this thread reads
        // it, so a slow disk delays the file and loses no samples.
        let (writer, stats, failure) = thread::scope(|scope| {
            let writer = thread::Builder::new()
                .name("recording-writer".into())
                .spawn_scoped(scope, || {
                    // Dropped with this thread, so a send after a failure fails.
                    let received = received;
                    write_jobs(writer, &self.target, &received, &queued)
                })?;
            let queue = Queue {
                jobs,
                queued: &queued,
                capacity,
                writer: &writer,
            };
            let (stats, failure) = read(readers, changes, limit, stop, budget, &queue, now);
            drop(queue);
            let writer = writer
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))?;
            Ok::<_, Error>((writer, stats, failure))
        })?;
        let mut writer = writer;
        writer.finish()?;
        Ok((writer.into_inner(), stats, failure))
    }
}

/// Moves events from the watches to the queue until the capture ends, then
/// queues the end of each stream. Stops at once if the writer fails.
fn read<T>(
    mut readers: Vec<(u16, Option<Watch>, u64)>,
    mut changes: Changes,
    limit: Option<NonZeroU64>,
    stop: &mut impl FnMut(Stats) -> bool,
    mut budget: Budget,
    queue: &Queue<'_, '_, T>,
    now: impl Fn() -> u64,
) -> (Stats, Option<Error>) {
    let mut stats = Stats {
        streams: readers.len(),
        ..Stats::default()
    };
    let mut checkpoint = None::<Instant>;
    let mut remaining = budget.events;
    let mut failure = None;
    let mut draining = false;
    // One event per watch per turn avoids starving quieter sources. The core
    // reports any overrun while a full queue stalls this reader.
    'capture: loop {
        if queue.writer.is_finished() {
            return (stats, None);
        }
        if !draining && (failure.is_some() || stop(stats)) {
            // A hot stream must not prolong Stop, or lose its queued tail
            // just because another stream reported an error first.
            for (_, watch, _) in &mut readers {
                if let Some(watch) = watch {
                    watch.stop_after_pending();
                }
            }
            draining = true;
            match changes.drain(queue, &mut budget, &now) {
                Ok(()) => {}
                Err(Stop::Writer) => return (stats, None),
                Err(Stop::Limit) => {
                    failure.get_or_insert((readers[0].0, Error::Limit));
                    break;
                }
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
                    if !queue.write(Some(*id), log, &frame) {
                        return (stats, None);
                    }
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
        if !draining {
            match changes.drain(queue, &mut budget, &now) {
                Ok(()) => {}
                Err(Stop::Writer) => return (stats, None),
                Err(Stop::Limit) => {
                    // The limit ends the whole capture. Report it on the first stream.
                    failure.get_or_insert((readers[0].0, Error::Limit));
                    break;
                }
            }
        }
        if remaining != budget.events
            && checkpoint.is_none_or(|t| t.elapsed() >= Duration::from_secs(2))
        {
            queue.flush();
            checkpoint = Some(Instant::now());
            remaining = budget.events;
        }
        if idle && !draining && failure.is_none() {
            thread::sleep(Duration::from_millis(1));
        }
    }
    // Count-limited captures may have reached the end without an explicit stop.
    if !draining
        && failure.is_none()
        && matches!(changes.drain(queue, &mut budget, &now), Err(Stop::Limit))
    {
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
        let end = Frame {
            body: Some(Body::Finish(end)),
            ..Default::default()
        };
        if !queue.write(Some(id), now(), &end) {
            break;
        }
    }
    (stats, failure.map(|(_, err)| err))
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
    writer_to(BufWriter::new(file))
}

fn writer_to<W: Write + Seek>(file: W) -> Result<mcap::Writer<W>, Error> {
    Ok(mcap::WriteOptions::new()
        .profile("verlet.v1")
        .compression(Some(mcap::Compression::Zstd))
        .compression_threads(0)
        .chunk_size(Some(512 * 1024))
        .create(file)?)
}

pub(crate) fn write<W: Write + Seek>(
    writer: &mut mcap::Writer<W>,
    channel_id: u16,
    log_time: u64,
    frame: &impl Message,
) -> Result<(), Error> {
    write_bytes(writer, channel_id, log_time, &frame.encode_to_vec())
}

fn write_bytes<W: Write + Seek>(
    writer: &mut mcap::Writer<W>,
    channel_id: u16,
    log_time: u64,
    frame: &[u8],
) -> Result<(), Error> {
    if frame.len() > MAX_FRAME {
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
        frame,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::Cursor,
        sync::{
            Arc,
            atomic::{AtomicBool, AtomicU64},
        },
    };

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

    /// A disk whose writes wait while `stalled`, or fail once `broken`.
    #[derive(Default)]
    struct Disk {
        stalled: AtomicBool,
        waiting: AtomicBool,
        broken: AtomicBool,
    }

    struct SlowFile(Cursor<Vec<u8>>, Arc<Disk>);

    impl Write for SlowFile {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            while self.1.stalled.load(Ordering::Acquire) {
                self.1.waiting.store(true, Ordering::Release);
                thread::sleep(Duration::from_millis(1));
            }
            if self.1.broken.load(Ordering::Acquire) {
                return Err(std::io::Error::other("disk full"));
            }
            self.0.write(bytes)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Seek for SlowFile {
        fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
            self.0.seek(to)
        }
    }

    /// Records a mock at 100 Hz while `drive` moves its clock. `drive` gets
    /// the samples that the recorder has read and the switch that stops it. It
    /// starts once the declarations are on disk.
    fn record_on(
        disk: &Arc<Disk>,
        capacity: usize,
        drive: impl FnOnce(&mut verlet_core::MockTarget, &AtomicU64, &AtomicBool),
    ) -> Result<(Vec<u8>, Stats), Error> {
        let mut target = verlet_core::demo::target().unwrap();
        let request = Request {
            id: "sim.speed".parse().unwrap(),
            selection: vec![],
            options: WatchOptions::new(100),
            origin_json: None,
        };
        let capture = Capture::subscribe(&target.open().unwrap(), [request]).unwrap();
        let (seen, end) = (AtomicU64::new(u64::MAX), AtomicBool::new(false));
        thread::scope(|scope| {
            let recorder = scope.spawn(|| {
                let file = SlowFile(Cursor::new(vec![]), Arc::clone(disk));
                let budget = capture.budget(MAX_EVENTS)?;
                let mut progress = |stats: Stats| {
                    seen.store(stats.samples, Ordering::Release);
                    end.load(Ordering::Acquire)
                };
                let (file, stats, failure) =
                    capture.record(writer_to(file)?, 0, None, &mut progress, budget, capacity)?;
                assert!(failure.is_none());
                Ok((file.0.into_inner(), stats))
            });
            wait_for("the start", || seen.load(Ordering::Acquire) == 0);
            drive(&mut target, &seen, &end);
            recorder.join().unwrap()
        })
    }

    fn sample(target: &mut verlet_core::MockTarget) {
        target.sample_due();
        target.advance_us(10_000).unwrap();
    }

    fn wait_for(what: &str, ready: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !ready() {
            assert!(Instant::now() < deadline, "timed out: {what}");
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// The first sample completes a chunk. Its write then never returns.
    fn stall(disk: &Disk, target: &mut verlet_core::MockTarget) {
        disk.stalled.store(true, Ordering::Release);
        sample(target);
        wait_for("the writer", || disk.waiting.load(Ordering::Acquire));
    }

    #[test]
    fn a_stalled_disk_loses_no_samples() {
        let disk = Arc::new(Disk::default());
        let (bytes, stats) = record_on(&disk, QUEUE_BYTES, |target, seen, end| {
            stall(&disk, target);
            // Many times the history that the session keeps for one watch.
            for n in 1..1000 {
                sample(target);
                if n % 32 == 0 {
                    wait_for("a stalled reader", || seen.load(Ordering::Acquire) > n);
                }
            }
            wait_for("the last samples", || seen.load(Ordering::Acquire) == 1000);
            disk.stalled.store(false, Ordering::Release);
            end.store(true, Ordering::Release);
        })
        .unwrap();
        assert_eq!((stats.samples, stats.missing), (1000, 0));
        let recording = crate::Recording::from_reader(bytes.as_slice()).unwrap();
        assert_eq!(recording.seek(0).len(), 1000);
    }

    #[test]
    fn a_full_queue_reports_every_lost_sample() {
        let disk = Arc::new(Disk::default());
        let (bytes, stats) = record_on(&disk, 1024, |target, _, end| {
            stall(&disk, target);
            for _ in 1..1000 {
                sample(target);
            }
            disk.stalled.store(false, Ordering::Release);
            end.store(true, Ordering::Release);
        })
        .unwrap();
        assert!(stats.missing > 0);
        assert_eq!(stats.samples + stats.missing, 1000);
        assert!(crate::Recording::from_reader(bytes.as_slice()).is_ok());
    }

    #[test]
    fn a_write_error_ends_the_capture_without_more_samples() {
        let disk = Arc::new(Disk::default());
        let error = record_on(&disk, QUEUE_BYTES, |target, _, _| {
            disk.broken.store(true, Ordering::Release);
            sample(target);
        });
        assert!(error.is_err());
    }
}
