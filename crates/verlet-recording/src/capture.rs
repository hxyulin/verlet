mod window;
use crate::{
    Control, DESCRIPTOR, EVENT_SCHEMA, EVENT_TOPIC, Error, MAX_BYTES, MAX_EVENTS, MAX_FRAME,
    Progress, SCHEMA, Trigger,
    wire::{self, Body, Finish, Frame},
};
use prost::Message;
use std::{
    collections::VecDeque,
    fs::File,
    io::{BufWriter, Cursor, Seek, Write},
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
use window::Window;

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

struct Entry {
    channel: Option<u16>,
    log: u64,
    frame: Vec<u8>,
    missing: u64,
}

impl Entry {
    fn cost(&self) -> usize {
        self.frame.len() + QUEUE_OVERHEAD
    }
}

/// The history that an armed window hands over when it fires.
struct History {
    log: u64,
    marker: Vec<u8>,
    entries: VecDeque<Entry>,
    /// What the marker and the entries cost in a queue.
    cost: usize,
}

enum Job {
    History(History),
    Write(Entry),
    /// Complete the chunk, so that recovery can read it after a crash.
    Flush,
}

/// Where a reader puts its frames.
trait Sink {
    /// An error means that writing has failed. The writer holds the cause.
    fn send(&mut self, entry: Entry) -> Result<(), Stop>;
    /// Declares the streams and writes the window that led to a trigger.
    fn history(&mut self, history: History) -> Result<(), Stop>;
    /// Completes the chunk, so that recovery can read it after a crash.
    fn flush(&mut self) {}
    fn failed(&self) -> bool;
}

/// The reader's end of the queue to the thread that compresses and writes.
struct Queue<'a, 'scope, T> {
    jobs: mpsc::Sender<Job>,
    queued: &'a AtomicUsize,
    capacity: usize,
    writer: &'a ScopedJoinHandle<'scope, T>,
}

impl<T> Sink for Queue<'_, '_, T> {
    // A full queue leaves the reader behind. The watch reports any loss.
    fn send(&mut self, entry: Entry) -> Result<(), Stop> {
        let cost = entry.cost();
        while !self.writer.is_finished() {
            let queued = self.queued.load(Ordering::Acquire);
            if queued == 0 || queued + cost <= self.capacity {
                self.queued.fetch_add(cost, Ordering::AcqRel);
                return self.jobs.send(Job::Write(entry)).map_err(|_| Stop::Writer);
            }
            thread::sleep(Duration::from_millis(1));
        }
        Err(Stop::Writer)
    }

    fn history(&mut self, history: History) -> Result<(), Stop> {
        self.queued.store(history.cost, Ordering::Release);
        self.jobs
            .send(Job::History(history))
            .map_err(|_| Stop::Writer)
    }

    fn flush(&mut self) {
        let _ = self.jobs.send(Job::Flush);
    }

    fn failed(&self) -> bool {
        self.writer.is_finished()
    }
}

/// Counts what enters the file. An armed window holds entries back until it fires.
struct Intake<'a> {
    window: Option<Window<'a>>,
    budget: Budget,
    stats: Stats,
}

impl<'a> Intake<'a> {
    fn armed(&mut self) -> Option<&mut Window<'a>> {
        self.window.as_mut().filter(|w| w.deadline.is_none())
    }

    fn expired(&self, log: u64) -> bool {
        self.window
            .as_ref()
            .and_then(|w| w.deadline)
            .is_some_and(|end| log > end)
    }

    fn progress(&self) -> Progress {
        self.window.as_ref().map_or(
            Progress {
                stats: self.stats,
                fired: false,
                history: Duration::ZERO,
                waiting_to_clear: false,
            },
            |w| w.progress(self.stats),
        )
    }

    fn submit(&mut self, entry: Entry, sink: &mut impl Sink) -> Result<(), Stop> {
        if entry.frame.len() > MAX_FRAME {
            return Err(Stop::Limit);
        }
        if let Some(w) = self.window.as_mut().filter(|w| w.deadline.is_none()) {
            w.push(entry, &mut self.stats);
            return Ok(());
        }
        if !self.budget.take(entry.frame.len()) {
            return Err(Stop::Limit);
        }
        sink.send(entry)
    }

    fn fire(
        &mut self,
        log: u64,
        hit: Option<crate::trigger::Hit>,
        sink: &mut impl Sink,
    ) -> Result<(), Stop> {
        if let Some(w) = self.window.as_mut().filter(|w| w.deadline.is_none()) {
            w.trim(log, 0, &mut self.stats);
            sink.history(w.fire(log, hit, &mut self.budget, &mut self.stats)?)?;
        }
        Ok(())
    }
}

// The declaration time sets replay zero. Defer it until we know the oldest receipt.
fn declare<W: Write + Seek>(
    writer: &mut mcap::Writer<W>,
    declarations: &[Body],
    log: u64,
) -> Result<(), Error> {
    let schema = writer.add_schema(SCHEMA, "protobuf", DESCRIPTOR)?;
    for (i, body) in declarations.iter().enumerate() {
        let Body::Start(d) = body else {
            unreachable!("capture headers are declarations")
        };
        let id = (i + 1) as u16;
        writer.add_channel_with_id(
            id,
            schema,
            &format!("/verlet/{}/{id}", d.capability),
            "protobuf",
            &[
                ("binding".into(), d.binding.clone()),
                ("clock".into(), d.clock.clone()),
            ]
            .into(),
        )?;
        write(
            writer,
            id,
            log,
            &Frame {
                body: Some(body.clone()),
                ..Default::default()
            },
        )?;
    }
    Ok(())
}

/// The open file. Session events get a channel only once one arrives.
struct Output<W: Write + Seek> {
    writer: mcap::Writer<W>,
    target: String,
    events: Option<u16>,
    /// Held back until a trigger fires.
    declarations: Vec<Body>,
    origins: Option<window::Origins>,
}

impl<W: Write + Seek> Output<W> {
    fn write(&mut self, mut entry: Entry) -> Result<(), Error> {
        if let Some(origins) = &mut self.origins {
            origins.rebase(&mut entry)?;
        }
        let channel = match entry.channel.or(self.events) {
            Some(id) => id,
            None => {
                let schema = self
                    .writer
                    .add_schema(EVENT_SCHEMA, "protobuf", DESCRIPTOR)?;
                *self.events.insert(self.writer.add_channel(
                    schema,
                    EVENT_TOPIC,
                    "protobuf",
                    &[("target".into(), self.target.clone())].into(),
                )?)
            }
        };
        write_bytes(&mut self.writer, channel, entry.log, &entry.frame)
    }

    /// `written` gets the cost of each entry once it is in the file.
    fn history(&mut self, history: History, written: impl Fn(usize)) -> Result<(), Error> {
        declare(&mut self.writer, &self.declarations, history.log)?;
        let marker = Entry {
            channel: None,
            log: history.log,
            frame: history.marker,
            missing: 0,
        };
        let cost = marker.cost();
        self.write(marker)?;
        written(cost);
        self.origins = Some(window::Origins::default());
        for entry in history.entries {
            let cost = entry.cost();
            self.write(entry)?;
            written(cost);
        }
        Ok(self.writer.flush()?)
    }

    fn finish(mut self) -> Result<W, Error> {
        self.writer.finish()?;
        Ok(self.writer.into_inner())
    }
}

/// Runs until the reader drops its end.
fn write_jobs<W: Write + Seek>(
    mut output: Output<W>,
    jobs: &mpsc::Receiver<Job>,
    queued: &AtomicUsize,
) -> Result<Output<W>, Error> {
    let written = |cost| {
        queued.fetch_sub(cost, Ordering::AcqRel);
    };
    for job in jobs {
        match job {
            Job::Flush => output.writer.flush()?,
            Job::Write(entry) => {
                let cost = entry.cost();
                output.write(entry)?;
                written(cost);
            }
            Job::History(history) => output.history(history, written)?,
        }
    }
    Ok(output)
}

/// Why the reader stopped early.
#[derive(Debug)]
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
    fn drain(
        &mut self,
        intake: &mut Intake<'_>,
        sink: &mut impl Sink,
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
            let log = now();
            if intake.expired(log) {
                break;
            }
            let entry = Entry {
                channel: None,
                log,
                frame: event.encode_to_vec(),
                missing: 0,
            };
            intake.submit(entry, sink)?;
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

    /// Reserve a new file and retain a bounded window around the first crossing.
    /// Stopping before a crossing removes the reservation.
    ///
    /// # Errors
    /// Rejects invalid conditions, reports cancellation as [Error::NotTriggered],
    /// and propagates file and stream errors as [Self::write] does.
    pub fn write_triggered(
        self,
        path: impl AsRef<Path>,
        trigger: Trigger<'_>,
        progress: impl FnMut(Progress) -> Control,
    ) -> Result<Stats, Error> {
        let path = path.as_ref();
        let budget = self.budget(MAX_EVENTS)?;
        let window = Window::new(trigger, &self)?;
        let (writer, start) = create(path)?;
        let clock = Instant::now();
        let (mut file, stats, failure) = self.record(
            writer,
            Run {
                start,
                limit: None,
                progress,
                budget,
                capacity: window::CAPACITY,
                window: Some(window),
                now: || start.saturating_add(clock.elapsed().as_nanos() as u64),
            },
        )?;
        if matches!(failure, Some(Error::NotTriggered)) {
            // Discard the buffered MCAP header without touching the reservation.
            drop(file.into_parts());
            std::fs::remove_file(path)?;
        } else {
            file.flush()?;
            file.get_ref().sync_data()?;
        }
        failure.map_or(Ok(stats), Err)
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
        let clock = Instant::now();
        let (mut file, stats, failure) = self.record(
            writer,
            Run {
                start,
                limit,
                progress: |p: Progress| {
                    if stop(p.stats) {
                        Control::Stop
                    } else {
                        Control::Continue
                    }
                },
                budget,
                capacity: QUEUE_BYTES,
                window: None,
                now: || start.saturating_add(clock.elapsed().as_nanos() as u64),
            },
        )?;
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

    /// Declares the streams in a new file, or leaves that to the trigger.
    fn begin<'a, W: Write + Seek, N>(
        self,
        mut writer: mcap::Writer<W>,
        start: u64,
        limit: Option<NonZeroU64>,
        budget: Budget,
        mut window: Option<Window<'a>>,
        now: N,
    ) -> Result<(Reader<'a, N>, Output<W>), Error> {
        let mut declarations = Vec::new();
        let mut streams = Vec::new();
        for (i, (watch, body)) in self.channels.into_iter().enumerate() {
            declarations.push(body);
            streams.push(((i + 1) as u16, Some(watch), 0u64));
        }
        // Flush declarations before reporting that capture has started. A complete
        // chunk is the unit that can be recovered after a process interruption.
        if let Some(w) = &mut window {
            w.bind(&streams);
        } else {
            declare(&mut writer, &declarations, start)?;
            declarations.clear();
            writer.flush()?;
        }
        let reader = Reader {
            remaining: budget.events,
            intake: Intake {
                window,
                budget,
                stats: Stats {
                    streams: streams.len(),
                    ..Stats::default()
                },
            },
            streams,
            changes: Changes {
                journal: self.journal,
                diagnostics: self.diagnostics,
            },
            limit,
            now,
            checkpoint: None,
            failure: None,
            draining: false,
        };
        let output = Output {
            writer,
            target: self.target,
            events: None,
            declarations,
            origins: None,
        };
        Ok((reader, output))
    }

    /// Returns the finished file, and the failure that it already records.
    fn record<W: Write + Seek + Send>(
        self,
        writer: mcap::Writer<W>,
        run: Run<'_, impl FnMut(Progress) -> Control, impl Fn() -> u64>,
    ) -> Result<(W, Stats, Option<Error>), Error> {
        let Run {
            start,
            limit,
            mut progress,
            budget,
            capacity,
            window,
            now,
        } = run;
        let (mut reader, output) = self.begin(writer, start, limit, budget, window, now)?;
        let (jobs, received) = mpsc::channel();
        let queued = AtomicUsize::new(0);
        // The session keeps a short history per watch. Only this thread reads
        // it, so a slow disk delays the file and loses no samples.
        let output = thread::scope(|scope| {
            let writer = thread::Builder::new()
                .name("recording-writer".into())
                .spawn_scoped(scope, || {
                    // Dropped with this thread, so a send after a failure fails.
                    let received = received;
                    write_jobs(output, &received, &queued)
                })?;
            let mut queue = Queue {
                jobs,
                queued: &queued,
                capacity,
                writer: &writer,
            };
            loop {
                match reader.turn(&mut queue, &mut progress) {
                    Turn::Busy => {}
                    Turn::Idle => thread::sleep(Duration::from_millis(1)),
                    Turn::Ended => break,
                }
            }
            drop(queue);
            writer
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        })?;
        let failure = reader.failure.map(|(_, err)| err);
        let file = if matches!(failure, Some(Error::NotTriggered)) {
            output.writer.into_inner()
        } else {
            output.finish()?
        };
        Ok((file, reader.intake.stats, failure))
    }

    /// Records in memory, for a host that has no threads or no files. The
    /// owner calls [`MemoryCapture::turn`] until it ends.
    ///
    /// # Errors
    /// Fails if the stream declarations exceed the recording limits.
    pub fn in_memory(self, limit: Option<NonZeroU64>) -> Result<MemoryCapture, Error> {
        let budget = self.budget(MAX_EVENTS)?;
        let writer = writer_to(Cursor::new(Vec::new()))?;
        let (start, clock) = (unix_ns()?, Instant::now());
        let now: Now = Box::new(move || start.saturating_add(clock.elapsed().as_nanos() as u64));
        let (reader, output) = self.begin(writer, start, limit, budget, None, now)?;
        Ok(MemoryCapture {
            reader,
            sink: Memory {
                output,
                failure: None,
            },
            ended: false,
        })
    }
}

type Now = Box<dyn Fn() -> u64 + Send>;

struct Run<'a, P, N> {
    start: u64,
    limit: Option<NonZeroU64>,
    progress: P,
    budget: Budget,
    capacity: usize,
    window: Option<Window<'a>>,
    now: N,
}

/// A recording that its owner drives and that stays in memory. It ends with
/// [`Error::Limit`] when it is as large as the player allows.
pub struct MemoryCapture {
    reader: Reader<'static, Now>,
    sink: Memory,
    ended: bool,
}

struct Memory {
    output: Output<Cursor<Vec<u8>>>,
    failure: Option<Error>,
}

impl Memory {
    fn hold(&mut self, result: Result<(), Error>) -> Result<(), Stop> {
        result.map_err(|error| {
            self.failure = Some(error);
            Stop::Writer
        })
    }
}

impl Sink for Memory {
    fn send(&mut self, entry: Entry) -> Result<(), Stop> {
        let result = self.output.write(entry);
        self.hold(result)
    }

    fn history(&mut self, history: History) -> Result<(), Stop> {
        let result = self.output.history(history, |_| {});
        self.hold(result)
    }

    fn failed(&self) -> bool {
        self.failure.is_some()
    }
}

impl std::fmt::Debug for MemoryCapture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryCapture")
            .field("stats", &self.reader.intake.stats)
            .finish_non_exhaustive()
    }
}

impl MemoryCapture {
    /// Records what waits now. `stop` records what is already pending and then
    /// ends the capture. Returns false once it has ended.
    pub fn turn(&mut self, stop: bool) -> bool {
        // The watches hold a bounded history, so a turn that stays busy only
        // follows samples that arrive meanwhile.
        let mut control = |_| {
            if stop {
                Control::Stop
            } else {
                Control::Continue
            }
        };
        while !self.ended {
            match self.reader.turn(&mut self.sink, &mut control) {
                Turn::Busy => {}
                Turn::Idle => return true,
                Turn::Ended => self.ended = true,
            }
        }
        false
    }

    /// Counts so far.
    pub fn stats(&self) -> Stats {
        self.reader.intake.stats
    }

    /// The finished file, and the failure that it already records. A capture
    /// that has not ended is stopped first.
    ///
    /// # Errors
    /// Returns an error if the file could not be written.
    pub fn finish(mut self) -> Result<(Vec<u8>, Option<Error>), Error> {
        while self.turn(true) {}
        if let Some(error) = self.sink.failure {
            return Err(error);
        }
        let file = self.sink.output.finish()?.into_inner();
        Ok((file, self.reader.failure.map(|(_, err)| err)))
    }
}

enum Turn {
    Busy,
    /// Nothing waited. More can arrive.
    Idle,
    /// The capture is over, and the file has the end of each stream unless the
    /// writer failed.
    Ended,
}

/// Moves events from the watches to a sink until the capture ends.
struct Reader<'a, N> {
    /// Channel, open watch and event count of each stream.
    streams: Vec<(u16, Option<Watch>, u64)>,
    changes: Changes,
    limit: Option<NonZeroU64>,
    intake: Intake<'a>,
    /// Recorder time in Unix nanoseconds.
    now: N,
    checkpoint: Option<Instant>,
    /// Events that the budget allowed at the last checkpoint.
    remaining: usize,
    /// The first failure and its channel.
    failure: Option<(u16, Error)>,
    draining: bool,
}

impl<N: Fn() -> u64> Reader<'_, N> {
    /// Takes at most one event of each watch, so a hot stream cannot starve a
    /// quiet one. The core reports any overrun while a full sink stalls this.
    fn turn(
        &mut self,
        sink: &mut impl Sink,
        progress: &mut impl FnMut(Progress) -> Control,
    ) -> Turn {
        if sink.failed() {
            return Turn::Ended;
        }
        if !self.draining && self.intake.window.is_some() {
            let log = (self.now)();
            let stats = &mut self.intake.stats;
            if let Some(w) = self.intake.window.as_mut().filter(|w| w.deadline.is_none()) {
                w.trim(log, 0, stats);
            } else if self.intake.expired(log) && self.failure.is_none() {
                return self.end(sink);
            }
        }
        if !self.draining
            && (self.failure.is_some() || progress(self.intake.progress()) == Control::Stop)
        {
            if self.intake.armed().is_some() {
                return self.abandon(Error::NotTriggered);
            }
            // A hot stream must not prolong Stop, or lose its queued tail
            // just because another stream reported an error first.
            for (_, watch, _) in &mut self.streams {
                if let Some(watch) = watch {
                    watch.stop_after_pending();
                }
            }
            self.draining = true;
            match self.changes.drain(&mut self.intake, sink, &self.now) {
                Ok(()) => {}
                Err(Stop::Writer) => return Turn::Ended,
                Err(Stop::Limit) => return self.full(sink),
            }
        }
        if self.streams.iter().all(|(_, watch, _)| watch.is_none()) {
            return self.end(sink);
        }
        let mut idle = true;
        for (id, slot, count) in &mut self.streams {
            let Some(watch) = slot else { continue };
            let received = watch.recv_timeout(Duration::ZERO);
            let log = (self.now)();
            if !self.draining && self.failure.is_none() && self.intake.expired(log) {
                return self.end(sink);
            }
            match received {
                Ok(Receive::TimedOut) => continue,
                Ok(Receive::Closed) => *slot = None,
                Ok(Receive::Event(event)) => {
                    idle = false;
                    let frame = wire::frame(&event, watch.descriptor());
                    let hit = self.intake.armed().and_then(|w| w.observe(*id, &event));
                    let missing = match event {
                        WatchEvent::Sample(_) => 0,
                        WatchEvent::Gap { count, .. } => count,
                    };
                    let entry = Entry {
                        channel: Some(*id),
                        log,
                        frame: frame.encode_to_vec(),
                        missing,
                    };
                    match self.intake.submit(entry, sink) {
                        Ok(()) => {}
                        Err(Stop::Writer) => return Turn::Ended,
                        Err(Stop::Limit) => {
                            self.failure.get_or_insert((*id, Error::Limit));
                            return self.end(sink);
                        }
                    }
                    let stats = &mut self.intake.stats;
                    if missing == 0 {
                        stats.samples += 1;
                    } else {
                        stats.missing = stats.missing.saturating_add(missing);
                    }
                    if hit.is_some() && self.intake.fire(log, hit, sink).is_err() {
                        return self.abandon(Error::Limit);
                    }
                    *count += 1;
                    if self.limit.is_some_and(|n| *count == n.get()) {
                        *slot = None;
                    }
                }
                Err(err) => {
                    *slot = None;
                    self.failure.get_or_insert((*id, Error::Live(err)));
                    if self.intake.fire(log, None, sink).is_err() {
                        return self.abandon(Error::Limit);
                    }
                }
            }
        }
        if !self.draining {
            match self.changes.drain(&mut self.intake, sink, &self.now) {
                Ok(()) => {}
                Err(Stop::Writer) => return Turn::Ended,
                Err(Stop::Limit) => return self.full(sink),
            }
        }
        if self.remaining != self.intake.budget.events
            && self
                .checkpoint
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(2))
        {
            // The writer already checkpoints the initial history.
            if self.checkpoint.is_some() || self.intake.window.is_none() {
                sink.flush();
            }
            self.checkpoint = Some(Instant::now());
            self.remaining = self.intake.budget.events;
        }
        if idle && !self.draining && self.failure.is_none() {
            Turn::Idle
        } else {
            Turn::Busy
        }
    }

    /// Ends without the end records of the streams.
    fn abandon(&mut self, error: Error) -> Turn {
        self.failure = Some((self.streams[0].0, error));
        Turn::Ended
    }

    /// The limit ends the whole capture. The first stream reports it.
    fn full(&mut self, sink: &mut impl Sink) -> Turn {
        self.failure
            .get_or_insert((self.streams[0].0, Error::Limit));
        self.end(sink)
    }

    /// Writes the end of each stream.
    fn end(&mut self, sink: &mut impl Sink) -> Turn {
        // Count-limited captures may have reached the end without an explicit stop.
        if self.intake.window.is_none()
            && !self.draining
            && self.failure.is_none()
            && matches!(
                self.changes.drain(&mut self.intake, sink, &self.now),
                Err(Stop::Limit)
            )
        {
            self.failure = Some((self.streams[0].0, Error::Limit));
        }
        if self.intake.armed().is_some() {
            let error = self.failure.take().map_or(Error::NotTriggered, |(_, e)| e);
            return self.abandon(error);
        }
        for &(id, _, _) in &self.streams {
            let mut end = Finish::default();
            if let Some((failed, err)) = &self.failure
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
            let entry = Entry {
                channel: Some(id),
                log: (self.now)(),
                frame: end.encode_to_vec(),
                missing: 0,
            };
            if sink.send(entry).is_err() {
                break;
            }
        }
        Turn::Ended
    }
}

/// Creates a recording file and returns its writer with the capture start
/// in Unix nanoseconds. An existing file is never replaced.
pub(crate) fn create(path: &Path) -> Result<(mcap::Writer<BufWriter<File>>, u64), Error> {
    let file = File::create_new(path)?;
    Ok((writer_to(BufWriter::new(file))?, unix_ns()?))
}

pub(crate) fn unix_ns() -> Result<u64, Error> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.map_err(|_| Error::Invalid("host clock before epoch"))?;
    Ok(now.as_nanos() as u64)
}

pub(crate) fn writer_to<W: Write + Seek>(file: W) -> Result<mcap::Writer<W>, Error> {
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
    fn a_capture_in_memory_takes_turns_and_ends_with_its_source() {
        let mut target = verlet_core::demo::target().unwrap();
        let session = target.open().unwrap();
        let subscribe = || {
            let speed = Request {
                id: "sim.speed".parse().unwrap(),
                selection: vec![],
                options: WatchOptions::new(100),
                origin_json: None,
            };
            Capture::subscribe(&session, [speed]).unwrap()
        };
        let mut stopped = subscribe().in_memory(None).unwrap();
        let mut counted = subscribe().in_memory(NonZeroU64::new(2)).unwrap();
        let mut lost = subscribe().in_memory(None).unwrap();
        for n in 1..=4 {
            target.sample_due();
            target.advance_us(10_000).unwrap();
            assert!(stopped.turn(false) && lost.turn(false));
            assert_eq!(counted.turn(false), n < 2);
            assert_eq!(stopped.stats().samples, n);
        }
        drop(target);
        for (capture, samples, failed) in [(stopped, 4, true), (counted, 2, false), (lost, 4, true)]
        {
            let (file, failure) = capture.finish().unwrap();
            assert_eq!(failure.is_some(), failed);
            let recording = crate::Recording::from_reader(file.as_slice()).unwrap();
            assert_eq!(recording.seek(0).len(), samples);
            assert_eq!(recording.streams()[0].failure.is_some(), failed);
        }
    }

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
        stall_checkpoint: AtomicBool,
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
            while self.1.stall_checkpoint.load(Ordering::Acquire) {
                self.1.waiting.store(true, Ordering::Release);
                thread::sleep(Duration::from_millis(1));
            }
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
                let progress = |stats: Stats| {
                    seen.store(stats.samples, Ordering::Release);
                    end.load(Ordering::Acquire)
                };
                let (file, stats, failure) = capture.record(
                    writer_to(file)?,
                    Run {
                        start: 0,
                        limit: None,
                        progress: |p: Progress| {
                            if progress(p.stats) {
                                Control::Stop
                            } else {
                                Control::Continue
                            }
                        },
                        budget,
                        capacity,
                        window: None,
                        now: || 0,
                    },
                )?;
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
    fn a_200_ms_checkpoint_stall_reports_all_triggered_losses() {
        let (mut target, _session, capture, trigger) = triggered_tests::setup(1000);
        let disk = Arc::new(Disk::default());
        let seen = AtomicU64::new(0);
        let end = AtomicBool::new(false);
        let window = Window::new(trigger, &capture).unwrap();
        let budget = capture.budget(MAX_EVENTS).unwrap();
        let writer = writer_to(SlowFile(Cursor::new(vec![]), Arc::clone(&disk))).unwrap();
        disk.stall_checkpoint.store(true, Ordering::Release);
        let (file, stats, failure) = thread::scope(|scope| {
            let handle = scope.spawn(|| {
                capture.record(
                    writer,
                    Run {
                        start: 0,
                        limit: None,
                        budget,
                        capacity: 256,
                        window: Some(window),
                        progress: |p: Progress| {
                            seen.store(p.stats.samples, Ordering::Release);
                            if end.load(Ordering::Acquire) {
                                Control::Stop
                            } else {
                                Control::Continue
                            }
                        },
                        now: || 0,
                    },
                )
            });
            let mut tick = || {
                target.sample_due();
                target.advance_us(1000).unwrap();
            };
            tick();
            tick();
            wait_for("history checkpoint", || {
                disk.waiting.load(Ordering::Acquire)
            });
            // The mock clock advances 200 ms while the disk cannot take another chunk.
            for _ in 0..200 {
                tick();
            }
            end.store(true, Ordering::Release);
            disk.stall_checkpoint.store(false, Ordering::Release);
            handle.join().unwrap().unwrap()
        });
        assert!(failure.is_none());
        assert!(seen.load(Ordering::Acquire) >= 2);
        assert!(stats.missing > 0);
        assert_eq!(stats.samples + stats.missing, 202);
        let r = crate::Recording::from_reader(file.0.get_ref().as_slice()).unwrap();
        assert_eq!(r.trigger().unwrap().sequence, Some(1));
        assert_eq!(
            r.seek(0)
                .iter()
                .map(|e| match e.observation {
                    WatchEvent::Sample(_) => 1,
                    WatchEvent::Gap {
                        count,
                        reason: verlet_core::GapReason::BufferOverrun,
                        ..
                    } => count,
                    _ => panic!("unexpected gap"),
                })
                .sum::<u64>(),
            202
        );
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

#[cfg(test)]
mod triggered_tests;
