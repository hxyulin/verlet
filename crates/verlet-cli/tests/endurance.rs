//! Long live sampling through a real `verletd` process, with loss and
//! resource accounting. See `docs/endurance.md`.
//!
//! Each run has its own endpoint and a mock target. It opens no hardware.

#![cfg(feature = "mock")]

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value as Json, json};
use verlet_core::{CapabilityId, GapReason, Receive, Value, WatchEvent, WatchOptions};
use verlet_daemon::{
    Access, Attach, Client, Endpoint, PROTOCOL, RecordingJob, RecordingState, Session, SessionId,
    pb, relay,
};
use verlet_recording::{Recording, Request, wire::Body};

#[path = "endurance/resources.rs"]
mod resources;
use resources::Usage;

/// The value is the target time in milliseconds, so each sample proves itself.
const PROFILE: &str = r#"
[target]
id = "endurance"

[[signals]]
id = "ticks"
type = "u64"
source = { counter = { period_ms = 1 } }
"#;

/// Short connections opened together in every cycle.
const BURST: usize = 8;
/// A steady reader without an event for this long has stalled. The same
/// bound applies to noticing a lost daemon.
const STALL: Duration = Duration::from_secs(5);
/// Tokio keeps idle request threads for ten seconds.
const SETTLE: Duration = Duration::from_secs(15);
/// Request threads that may still be idle once the run has settled.
const SPARE_THREADS: u64 = 12;
/// Two seconds between recording checkpoints, and time to write one.
const MAX_TAIL_MS: u64 = 4000;
/// Slots after which an undrained client watch must have dropped events. It
/// holds 1024, and its connection thread keeps the daemon's queue empty.
const LAGGING_SLOTS: u64 = 1536;
/// The same for a connection that reads nothing, with room for the daemon's
/// queue of 32 batches and for socket buffers.
const STALLED_SLOTS: u64 = 40_000;

#[derive(Debug)]
struct Config {
    seconds: u64,
    cycle_seconds: u64,
    rate_hz: u32,
    /// Copies of the signal in the long recording, to fill a file sooner.
    long_streams: u64,
    max_lost: u64,
    max_rss_growth_mib: u64,
}

impl Config {
    fn from_env() -> Self {
        let get = |name: &str, default: u64, range: std::ops::RangeInclusive<u64>| {
            let name = format!("VERLET_ENDURANCE_{name}");
            let value = std::env::var(&name).map_or(default, |text| {
                text.parse()
                    .unwrap_or_else(|_| panic!("{name} must be a whole number, not {text:?}"))
            });
            assert!(range.contains(&value), "{name} must be in {range:?}");
            value
        };
        let rate_hz = get("RATE", 1000, 10..=1000) as u32;
        assert!(
            rate_hz.is_multiple_of(10) && 1_000_000 % (rate_hz / 10) == 0,
            "VERLET_ENDURANCE_RATE and a tenth of it must divide 1,000,000"
        );
        Self {
            seconds: get("SECS", 1800, 10..=86_400),
            cycle_seconds: get("CYCLE_SECS", 10, 2..=600),
            rate_hz,
            long_streams: get("LONG_STREAMS", 1, 1..=64),
            max_lost: get("MAX_LOST", 0, 0..=u64::MAX),
            max_rss_growth_mib: get("MAX_RSS_GROWTH_MIB", 32, 1..=4096),
        }
    }
}

/// Every reason to fail the run, with a stable code.
#[derive(Clone, Default)]
struct Failures(Arc<Mutex<Vec<(&'static str, String)>>>);

impl Failures {
    fn add(&self, code: &'static str, message: impl ToString) {
        self.0.lock().unwrap().push((code, message.to_string()));
    }
    fn check(&self, ok: bool, code: &'static str, message: impl FnOnce() -> String) {
        if !ok {
            self.add(code, message());
        }
    }
}

type Outcome<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Checks one reader's events. Every slot must arrive once, as a sample or
/// inside a gap, on the exact schedule and with the value of its time.
struct Continuity {
    period_us: u64,
    next: u64,
    origin_us: Option<u64>,
    last_us: u64,
    samples: u64,
    lost: BTreeMap<String, u64>,
}

impl Continuity {
    fn new(rate_hz: u32) -> Self {
        let rate = u64::from(rate_hz);
        Self {
            period_us: 1_000_000 / rate,
            next: 0,
            origin_us: None,
            last_us: 0,
            samples: 0,
            lost: BTreeMap::new(),
        }
    }

    fn slot(&mut self, sequence: u64, count: u64) -> Result<(), String> {
        if sequence != self.next || count == 0 {
            return Err(format!(
                "expected sequence {}, got {sequence} with {count} slots",
                self.next
            ));
        }
        self.next += count;
        Ok(())
    }

    fn take(&mut self, event: &WatchEvent) -> Result<(), String> {
        match event {
            WatchEvent::Gap {
                sequence,
                count,
                reason,
                ..
            } => {
                self.slot(*sequence, *count)?;
                self.miss(reason.code(), *count);
            }
            WatchEvent::Sample(s) => {
                self.slot(s.sequence, 1)?;
                let offset = s.sequence * self.period_us;
                let origin = *self
                    .origin_us
                    .get_or_insert(s.time_us.saturating_sub(offset));
                if s.time_us != origin + offset {
                    return Err(format!(
                        "sequence {} is at {} us, not {} us",
                        s.sequence,
                        s.time_us,
                        origin + offset
                    ));
                }
                if s.value != Value::U64(s.time_us / 1000) {
                    return Err(format!("wrong value {:?} at {} us", s.value, s.time_us));
                }
                self.last_us = s.time_us;
                self.samples += 1;
            }
        }
        Ok(())
    }

    fn miss(&mut self, code: &str, count: u64) {
        *self.lost.entry(code.into()).or_default() += count;
    }

    fn missing(&self) -> u64 {
        self.lost.values().sum()
    }
}

/// A reader that must never lose an event, on its own connection and thread.
struct Steady {
    name: &'static str,
    last_us: Arc<AtomicU64>,
    thread: thread::JoinHandle<SteadyEnd>,
}

struct SteadyEnd {
    seen: Continuity,
    span: Duration,
    longest_silence: Duration,
    ended: Instant,
    code: String,
}

impl Steady {
    fn start(
        name: &'static str,
        endpoint: &Endpoint,
        id: SessionId,
        rate_hz: u32,
        failures: &Failures,
    ) -> Outcome<Self> {
        let mut watch = connect(endpoint)?
            .open(id)?
            .watch_with(&ticks(), &[], options(rate_hz))?;
        let last_us = Arc::new(AtomicU64::new(0));
        let progress = Arc::clone(&last_us);
        let failures = failures.clone();
        let thread = thread::spawn(move || {
            let started = Instant::now();
            let mut heard = started;
            let mut end = SteadyEnd {
                seen: Continuity::new(rate_hz),
                span: Duration::ZERO,
                longest_silence: Duration::ZERO,
                ended: started,
                code: String::new(),
            };
            loop {
                match watch.recv_timeout(Duration::from_millis(100)) {
                    Ok(Receive::Event(event)) => {
                        end.longest_silence = end.longest_silence.max(heard.elapsed());
                        heard = Instant::now();
                        if let Err(message) = end.seen.take(&event) {
                            failures.add("inconsistent_stream", format!("{name}: {message}"));
                            end.code = "inconsistent_stream".into();
                            break;
                        }
                        progress.store(end.seen.last_us, Ordering::Relaxed);
                    }
                    Ok(Receive::TimedOut) if heard.elapsed() < STALL => {}
                    Ok(Receive::TimedOut) => {
                        failures.add("reader_stalled", format!("{name}: no event for {STALL:?}"));
                        end.code = "reader_stalled".into();
                        break;
                    }
                    Ok(Receive::Closed) => {
                        end.code = "closed".into();
                        break;
                    }
                    Err(error) => {
                        end.code = error.code().into();
                        break;
                    }
                }
            }
            end.span = heard - started;
            end.ended = Instant::now();
            end
        });
        Ok(Self {
            name,
            last_us,
            thread,
        })
    }
}

/// A connection that watches and then reads nothing. Only the daemon's own
/// bounds keep it from growing.
struct Stalled {
    runtime: tokio::runtime::Runtime,
    _requests: relay::Requests,
    messages: relay::Messages,
}

impl Stalled {
    fn start(endpoint: &Endpoint, id: SessionId, rate_hz: u32) -> Outcome<Self> {
        use pb::{reply, request};
        use prost::Message as _;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (requests, messages) = runtime.block_on(async {
            let (mut requests, mut messages) = relay::connect(endpoint).await?;
            let hello = pb::Hello {
                protocol: PROTOCOL.into(),
                build: "endurance".into(),
            };
            requests.hello(&hello).await?;
            messages.next().await?.ok_or("no welcome")?;
            let open = request::Body::Open(pb::Open {
                session: Some(pb::SessionRef {
                    instance: id.instance.to_string(),
                    number: id.number,
                }),
                token: vec![],
            });
            requests
                .send(&pb::Request {
                    id: 1,
                    body: Some(open),
                })
                .await?;
            let reply = messages.next().await?.ok_or("no reply to open")?;
            let Some(pb::message::Body::Reply(pb::Reply {
                body: Some(reply::Body::Opened(opened)),
                ..
            })) = pb::Message::decode(reply.as_slice())?.body
            else {
                return Err("could not open the session".into());
            };
            let watch = request::Body::Watch(pb::Watch {
                handle: opened.handle,
                capability: "ticks".into(),
                selection: vec![],
                rate_hz,
                binding: None,
                clock: None,
            });
            requests
                .send(&pb::Request {
                    id: 2,
                    body: Some(watch),
                })
                .await?;
            Outcome::Ok((requests, messages))
        })?;
        Ok(Self {
            runtime,
            _requests: requests,
            messages,
        })
    }

    /// Read the first `slots` slots up to their first gap. Returns the gap's
    /// code and size.
    fn first_gap(mut self, slots: u64) -> Outcome<Option<(String, u64)>> {
        use prost::Message as _;
        self.runtime.block_on(async {
            let mut next = 0;
            // A slow run may not overrun the stream. New slots keep arriving,
            // so only the count ends the read then.
            while next < slots {
                let Ok(message) =
                    tokio::time::timeout(Duration::from_secs(1), self.messages.next()).await
                else {
                    break;
                };
                let message = message?.ok_or("the daemon closed a stalled connection")?;
                let Some(pb::message::Body::Events(events)) =
                    pb::Message::decode(message.as_slice())?.body
                else {
                    continue;
                };
                for frame in events.frames {
                    if frame.sequence != next {
                        return Err(format!("expected {next}, got {}", frame.sequence).into());
                    }
                    match frame.body {
                        Some(Body::Gap(gap)) => return Ok(Some((gap.code, gap.count))),
                        _ => next += 1,
                    }
                }
            }
            Ok(None)
        })
    }
}

#[derive(Default)]
struct Recorded {
    files: u64,
    samples: u64,
    missing: u64,
}

struct Harness {
    config: Config,
    endpoint: String,
    daemon: Arc<Mutex<Child>>,
    directory: PathBuf,
    failures: Failures,
    steady: Vec<Steady>,
    segments: Recorded,
    long: Recorded,
    connections: u64,
    lagging_lost: u64,
    usage: Vec<Usage>,
    details: serde_json::Map<String, Json>,
}

fn ticks() -> CapabilityId {
    "ticks".parse().unwrap()
}

fn options(rate_hz: u32) -> WatchOptions {
    WatchOptions::new(rate_hz)
}

fn connect(endpoint: &Endpoint) -> Outcome<Client> {
    Ok(verlet_daemon::connect(endpoint)?.ok_or("no daemon is listening")?)
}

fn verlet(endpoint: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_verlet"));
    command
        .env("VERLET_DAEMON_ENDPOINT", endpoint)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

fn launch(endpoint: &str) -> Outcome<Child> {
    Ok(verlet(endpoint)
        .args(["daemon", "--idle-ms", "300"])
        .spawn()?)
}

fn wait_for_start(endpoint: &Endpoint) -> Outcome<Client> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(client) = verlet_daemon::connect(endpoint)? {
            return Ok(client);
        }
        if Instant::now() > deadline {
            return Err("the daemon did not start in 10 s".into());
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// Wait for a process without blocking past `limit`.
fn exit_within(child: &mut Child, limit: Duration) -> Outcome<std::process::ExitStatus> {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() > deadline {
            child.kill()?;
            child.wait()?;
            return Err(format!("a process was still running after {limit:?}").into());
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// What a file holds, over all of its streams.
struct Replayed {
    samples: u64,
    missing: u64,
    /// The last sample of the stream that ends first.
    last_us: u64,
    /// The first diagnostic at the end of a stream.
    end: Option<String>,
}

/// Replay a whole file through the same checks as a live reader.
fn replay(path: &Path, rate_hz: u32) -> Outcome<Replayed> {
    let recording = Recording::open(path)?;
    let streams = recording.streams();
    let mut seen: Vec<_> = streams.iter().map(|_| Continuity::new(rate_hz)).collect();
    for event in recording.seek(0) {
        seen[event.stream].take(&event.observation)?;
    }
    Ok(Replayed {
        samples: seen.iter().map(|s| s.samples).sum(),
        missing: seen.iter().map(Continuity::missing).sum(),
        last_us: seen.iter().map(|s| s.last_us).min().unwrap_or(0),
        end: streams
            .iter()
            .find_map(|s| s.failure.as_ref())
            .map(|(code, _)| code.clone()),
    })
}

impl Recorded {
    fn add(&mut self, file: &Replayed) {
        self.files += 1;
        self.samples += file.samples;
        self.missing += file.missing;
    }
}

impl Harness {
    fn endpoint(&self) -> Endpoint {
        Endpoint::named(&*self.endpoint)
    }

    fn record(&self, session: &Session, name: &str, streams: u64) -> Outcome<RecordingJob> {
        let requests = (0..streams).map(|_| Request {
            id: ticks(),
            selection: vec![],
            options: options(self.config.rate_hz),
            origin_json: None,
        });
        Ok(session.start_recording(self.directory.join(name), requests, None)?)
    }

    /// The file must hold what its job reported. Delete it once it does, so
    /// the disk use of a run stays bounded.
    fn check_segment(&mut self, job: &RecordingJob) -> Outcome<()> {
        let file = replay(Path::new(&job.file), self.config.rate_hz)?;
        if job.state != RecordingState::Complete
            || file.end.is_some()
            || file.samples == 0
            || (file.samples, file.missing) != (job.stats.samples, job.stats.missing)
        {
            return Err(format!(
                "{} holds {} samples and {} missing with end {:?}, its job reported {job:?}",
                job.file, file.samples, file.missing, file.end
            )
            .into());
        }
        std::fs::remove_file(&job.file)?;
        self.segments.add(&file);
        Ok(())
    }

    /// One recording segment while clients come, lag, die and go.
    fn cycle(&mut self, session: &Session, number: u64) -> Outcome<()> {
        let endpoint = self.endpoint();
        let rate = self.config.rate_hz;
        let started = Instant::now();
        let before = session.read(&ticks())?.reading().time_us;
        let segment = self.record(session, &format!("segment-{number}.mcap"), 1)?;

        let lagging = connect(&endpoint)?;
        let mut unread = lagging
            .open(session.id())?
            .watch_with(&ticks(), &[], options(rate))?;

        // A CLI process that dies in the middle of its stream.
        let mut victim = verlet(&self.endpoint)
            .args(["watch", "ticks", "--jsonl", "--rate"])
            .arg(rate.to_string())
            .args(["--session", &session.id().to_string()])
            .stdout(Stdio::piped())
            .spawn()?;
        let mut lines = BufReader::new(victim.stdout.take().expect("piped")).lines();
        let streamed = (0..20).all(|_| matches!(lines.next(), Some(Ok(_))));
        victim.kill()?;
        victim.wait()?;
        if !streamed {
            return Err("the CLI watch ended early".into());
        }

        // Connections that open together and leave without closing anything.
        let id = session.id();
        let burst: Vec<_> = (0..BURST)
            .map(|_| {
                let endpoint = endpoint.clone();
                thread::spawn(move || -> Outcome<u64> {
                    let client = connect(&endpoint)?;
                    let session = client.open(id)?;
                    let mut watch = session.watch_with(&ticks(), &[], options(rate))?;
                    let mut seen = Continuity::new(rate);
                    while seen.samples < 10 {
                        match watch.recv_timeout(STALL)? {
                            Receive::Event(event) => seen.take(&event)?,
                            other => return Err(format!("no sample: {other:?}").into()),
                        }
                    }
                    client.disconnect();
                    Ok(seen.last_us)
                })
            })
            .collect();
        for reader in burst {
            let time = reader.join().map_err(|_| "a burst reader panicked")??;
            if time < before {
                return Err(
                    format!("a new connection went back from {before} to {time} us").into(),
                );
            }
        }
        self.connections += BURST as u64 + 2;

        thread::sleep(
            Duration::from_secs(self.config.cycle_seconds).saturating_sub(started.elapsed()),
        );

        // Read past the present, because the loss is reported with the first
        // event that fits again.
        let present = session.read(&ticks())?.reading().time_us;
        let mut seen = Continuity::new(rate);
        while seen.last_us <= present {
            match unread.recv_timeout(STALL)? {
                Receive::Event(event) => seen.take(&event)?,
                other => return Err(format!("the lagging reader got {other:?}").into()),
            }
        }
        let lost = seen.lost.get(GapReason::BufferOverrun.code()).copied();
        self.failures.check(
            seen.missing() == lost.unwrap_or(0) && (seen.next < LAGGING_SLOTS || lost.is_some()),
            "lagging_reader",
            || format!("{} slots with losses {:?}", seen.next, seen.lost),
        );
        self.lagging_lost += lost.unwrap_or(0);
        lagging.disconnect();

        let job = session.stop_recording(segment.id)?;
        self.check_segment(&job)
    }

    /// The long recording runs until it fills one file. Then start the next.
    fn continue_long(&mut self, session: &Session, job: RecordingJob) -> Outcome<RecordingJob> {
        let job = session.recording(job.id)?;
        match &job.state {
            RecordingState::Running => Ok(job),
            RecordingState::Failed(error) if error.code() == "recording_limit" => {
                let file = replay(Path::new(&job.file), self.config.rate_hz)?;
                if file.end.as_deref() != Some("recording_limit")
                    || (file.samples, file.missing) != (job.stats.samples, job.stats.missing)
                {
                    return Err(format!("{} ended with {:?}: {job:?}", job.file, file.end).into());
                }
                std::fs::remove_file(&job.file)?;
                self.long.add(&file);
                self.start_long(session)
            }
            state => Err(format!("the long recording is {state:?}").into()),
        }
    }

    fn start_long(&self, session: &Session) -> Outcome<RecordingJob> {
        let name = format!("long-{}.mcap", self.long.files);
        self.record(session, &name, self.config.long_streams)
    }

    fn measure(&mut self, elapsed: Duration) {
        let pid = self.daemon.lock().unwrap().id();
        if let Some(usage) = Usage::of(pid, elapsed) {
            self.usage.push(usage);
        }
    }

    /// Compare the settled daemon with its state before any churn.
    fn check_resources(&mut self, started: Instant) {
        if self.usage.is_empty() {
            self.failures
                .check(!resources::SUPPORTED, "resources_unavailable", || {
                    "could not measure the daemon".into()
                });
            return;
        }
        let first = self.usage[0];
        let within =
            |u: &Usage| u.files <= first.files && u.threads <= first.threads + SPARE_THREADS;
        let deadline = Instant::now() + SETTLE;
        loop {
            self.measure(started.elapsed());
            if within(self.usage.last().unwrap()) || Instant::now() > deadline {
                break;
            }
            thread::sleep(Duration::from_millis(250));
        }
        let last = *self.usage.last().unwrap();
        self.failures.check(within(&last), "resource_leak", || {
            format!("before churn {first:?}, after it settled {last:?}")
        });

        // The first quarter warms up allocators, pools and retained jobs.
        let rss: Vec<u64> = self.usage[1..].iter().map(|u| u.rss_kib).collect();
        let quarter = (rss.len() / 4).max(1);
        let warm = *rss[..quarter].iter().max().unwrap();
        let mut tail = rss[rss.len() - quarter..].to_vec();
        tail.sort_unstable();
        let growth = tail[tail.len() / 2].saturating_sub(warm);
        self.details
            .insert("rss_growth_after_warmup_kib".into(), growth.into());
        let limit = self.config.max_rss_growth_mib * 1024;
        self.failures.check(growth <= limit, "memory_growth", || {
            format!("resident memory grew {growth} KiB after warm-up, the limit is {limit}")
        });
    }

    /// Report the steady readers once their daemon is gone. Returns how long
    /// the last one took to notice.
    fn finish_steady(&mut self, killed: Instant) -> Duration {
        let mut slowest = Duration::ZERO;
        let mut readers = Vec::new();
        for reader in std::mem::take(&mut self.steady) {
            let end = reader.thread.join().expect("a reader panicked");
            slowest = slowest.max(end.ended.saturating_duration_since(killed));
            self.failures
                .check(end.code == "disconnected", "disconnect_code", || {
                    format!("{} ended with {}", reader.name, end.code)
                });
            let lost = end.seen.missing();
            self.failures
                .check(lost <= self.config.max_lost, "steady_reader_loss", || {
                    format!("{} lost {:?}", reader.name, end.seen.lost)
                });
            let origin = end.seen.origin_us.unwrap_or(end.seen.last_us);
            let target = (end.seen.last_us - origin) as f64 / 1e6;
            readers.push(json!({
                "name": reader.name,
                "samples": end.seen.samples,
                "lost": end.seen.lost,
                "longest_silence_ms": end.longest_silence.as_millis() as u64,
                "target_seconds_per_host_second": target / end.span.as_secs_f64().max(1e-9),
            }));
        }
        self.details.insert("steady_readers".into(), readers.into());
        slowest
    }

    /// Kill the daemon under load, then check every client, the files and a
    /// second daemon on the same endpoint.
    fn crash(&mut self, client: &Client, session: &Session, long: &RecordingJob) -> Outcome<()> {
        let old = session.id();
        let rate = self.config.rate_hz;
        let short = self.record(session, "interrupted.mcap", 1)?;
        let mut witness = verlet(&self.endpoint)
            .args(["watch", "ticks", "--jsonl", "--rate"])
            .arg(rate.to_string())
            .args(["--session", &old.to_string()])
            .stderr(Stdio::piped())
            .spawn()?;
        thread::sleep(Duration::from_secs(3));
        self.failures
            .check(witness.try_wait()?.is_none(), "cli_disconnect", || {
                "the CLI watch ended before the crash".into()
            });

        let newest = self.steady[0].last_us.load(Ordering::Relaxed);
        let killed = Instant::now();
        {
            let mut daemon = self.daemon.lock().unwrap();
            daemon.kill()?;
            daemon.wait()?;
        }
        let slowest = self.finish_steady(killed);

        let status = exit_within(&mut witness, STALL)?;
        let mut error = String::new();
        let mut stderr = witness.stderr.take().expect("piped");
        std::io::Read::read_to_string(&mut stderr, &mut error)?;
        let code = serde_json::from_str::<Json>(&error).map(|e| e["code"].clone());
        self.failures.check(
            status.code() == Some(1) && matches!(&code, Ok(c) if c == "disconnected"),
            "cli_disconnect",
            || format!("the CLI watch ended with {status}: {error}"),
        );
        let call = client.sessions().map(drop).map_err(|e| e.code().to_owned());
        self.failures.check(
            call == Err("disconnected".into()),
            "disconnect_code",
            || format!("a call on the lost connection returned {call:?}"),
        );

        let mut tails = Vec::new();
        for job in [&short, long] {
            let recovered = PathBuf::from(&job.file).with_extension("recovered.mcap");
            let status = verlet(&self.endpoint)
                .args(["recover", &job.file, "-o"])
                .arg(&recovered)
                .status()?;
            if !status.success() || Recording::open(&job.file).is_ok() {
                return Err(format!("could not recover {} as interrupted", job.file).into());
            }
            let file = replay(&recovered, rate)?;
            let tail = newest.saturating_sub(file.last_us) / 1000;
            self.failures.check(
                file.end.as_deref() == Some("recording_interrupted") && tail <= MAX_TAIL_MS,
                "recovery",
                || format!("{} ended with {:?}, {tail} ms short", job.file, file.end),
            );
            tails.push(tail);
            if job.id == long.id {
                self.long.add(&file);
            }
        }

        let restarted = Instant::now();
        *self.daemon.lock().unwrap() = launch(&self.endpoint)?;
        let client = wait_for_start(&self.endpoint())?;
        let restart = restarted.elapsed();
        let stale = client.open(old).map(drop).map_err(|e| e.code().to_owned());
        self.failures.check(
            stale == Err("unknown_session".into()),
            "stale_session",
            || format!("the old session ID returned {stale:?}"),
        );
        let id = client
            .attach(Attach::MockProfile(PROFILE.into()), Access::User, true)?
            .id;
        let mut watch = client.open(id)?.watch_with(&ticks(), &[], options(rate))?;
        let mut seen = Continuity::new(rate);
        while seen.samples < 50 {
            match watch.recv_timeout(STALL)? {
                Receive::Event(event) => seen.take(&event)?,
                other => return Err(format!("no sample after the restart: {other:?}").into()),
            }
        }
        drop(watch);
        client.detach(id)?;
        drop(client);
        let deadline = Instant::now() + Duration::from_secs(10);
        let status = loop {
            if let Some(status) = self.daemon.lock().unwrap().try_wait()? {
                break status;
            }
            if Instant::now() > deadline {
                return Err("the idle daemon did not exit in 10 s".into());
            }
            thread::sleep(Duration::from_millis(20));
        };
        self.failures.check(status.success(), "daemon_exit", || {
            format!("the idle daemon ended with {status}")
        });
        self.details.insert(
            "recovery".into(),
            json!({
                "slowest_disconnect_ms": slowest.as_millis() as u64,
                "restart_ms": restart.as_millis() as u64,
                "recording_tail_lost_ms": tails,
            }),
        );
        Ok(())
    }

    fn run(&mut self) -> Outcome<()> {
        let endpoint = self.endpoint();
        let rate = self.config.rate_hz;
        let client = wait_for_start(&endpoint)?;
        let id = client
            .attach(Attach::MockProfile(PROFILE.into()), Access::User, true)?
            .id;
        let session = client.open(id)?;
        self.steady = vec![
            Steady::start("full_rate_1", &endpoint, id, rate, &self.failures)?,
            Steady::start("full_rate_2", &endpoint, id, rate, &self.failures)?,
            Steady::start("tenth_rate", &endpoint, id, rate / 10, &self.failures)?,
        ];
        let stalled = Stalled::start(&endpoint, id, rate)?;
        let mut long = self.start_long(&session)?;
        thread::sleep(Duration::from_millis(500));

        let started = Instant::now();
        let origin = session.read(&ticks())?.reading().time_us;
        self.measure(started.elapsed());
        let mut cycles = 0;
        while started.elapsed() < Duration::from_secs(self.config.seconds) {
            self.cycle(&session, cycles)?;
            cycles += 1;
            long = self.continue_long(&session, long)?;
            self.measure(started.elapsed());
            if self.steady.iter().any(|reader| reader.thread.is_finished()) {
                return Err("a steady reader ended during the run".into());
            }
        }
        self.details.insert("cycles".into(), cycles.into());
        self.details
            .insert("sampled_seconds".into(), started.elapsed().as_secs().into());

        let slots =
            (session.read(&ticks())?.reading().time_us - origin) * u64::from(rate) / 1_000_000;
        let gap = stalled.first_gap(slots.min(STALLED_SLOTS))?;
        self.failures.check(
            match &gap {
                Some((code, _)) => code == "buffer_overrun",
                None => slots < STALLED_SLOTS,
            },
            "stalled_connection",
            || format!("{gap:?} after {slots} slots"),
        );
        self.details.insert(
            "stalled_connection_first_gap".into(),
            gap.map_or(0, |(_, count)| count).into(),
        );

        self.check_resources(started);
        self.crash(&client, &session, &long)
    }
}

static NEXT: AtomicU64 = AtomicU64::new(0);

fn endurance(config: Config) {
    let limit = Duration::from_secs(config.seconds + config.cycle_seconds + 180);
    let endpoint = format!(
        "endurance-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let directory = tempfile::tempdir().unwrap();
    let daemon = Arc::new(Mutex::new(launch(&endpoint).unwrap()));
    let failures = Failures::default();

    // A client call waits for its reply without a timeout. Killing the daemon
    // releases every reader and call, so even a hung run ends with a report.
    let (finished, running) = mpsc::channel::<()>();
    let watchdog = {
        let (daemon, failures) = (Arc::clone(&daemon), failures.clone());
        thread::spawn(move || {
            if running.recv_timeout(limit) == Err(mpsc::RecvTimeoutError::Timeout) {
                failures.add("watchdog", format!("the run did not end in {limit:?}"));
                let _ = daemon.lock().unwrap().kill();
            }
        })
    };

    let mut harness = Harness {
        endpoint,
        daemon: Arc::clone(&daemon),
        directory: directory.path().to_owned(),
        failures: failures.clone(),
        steady: Vec::new(),
        segments: Recorded::default(),
        long: Recorded::default(),
        connections: 0,
        lagging_lost: 0,
        usage: Vec::new(),
        details: serde_json::Map::new(),
        config,
    };
    if let Err(error) = harness.run() {
        failures.add("run_failed", error);
    }
    drop(finished);
    watchdog.join().unwrap();
    {
        let mut daemon = daemon.lock().unwrap();
        let _ = daemon.kill();
        let _ = daemon.wait();
    }
    // Only a run that failed before the crash still has readers to report.
    if !harness.steady.is_empty() {
        harness.finish_steady(Instant::now());
    }

    let Harness {
        config,
        segments,
        long,
        connections,
        lagging_lost,
        usage,
        mut details,
        ..
    } = harness;
    failures.check(
        segments.missing + long.missing <= config.max_lost,
        "recording_loss",
        || {
            format!(
                "segments missed {}, long {}",
                segments.missing, long.missing
            )
        },
    );
    let failures = failures.0.lock().unwrap().clone();
    let recorded =
        |r: &Recorded| json!({"files": r.files, "samples": r.samples, "missing": r.missing});
    details.extend([
        ("passed".into(), failures.is_empty().into()),
        ("debug_build".into(), cfg!(debug_assertions).into()),
        (
            "config".into(),
            json!({
                "seconds": config.seconds,
                "cycle_seconds": config.cycle_seconds,
                "rate_hz": config.rate_hz,
                "long_streams": config.long_streams,
                "max_lost": config.max_lost,
                "max_rss_growth_mib": config.max_rss_growth_mib,
            }),
        ),
        ("recorded_segments".into(), recorded(&segments)),
        ("long_recording".into(), recorded(&long)),
        ("short_connections".into(), connections.into()),
        ("lagging_reader_lost".into(), lagging_lost.into()),
        (
            "daemon".into(),
            usage.iter().map(Usage::json).collect::<Vec<_>>().into(),
        ),
        (
            "failures".into(),
            failures
                .iter()
                .map(|(code, message)| json!({"code": code, "message": message}))
                .collect::<Vec<_>>()
                .into(),
        ),
    ]);
    let report = serde_json::to_string_pretty(&details).unwrap();
    println!("{report}");
    if let Some(path) = std::env::var_os("VERLET_ENDURANCE_REPORT") {
        std::fs::write(path, &report).unwrap();
    }
    if !failures.is_empty() {
        // Verified files are gone. Keep the one that explains the failure.
        println!("kept {}", directory.keep().display());
        panic!("endurance check failed: {failures:#?}");
    }
}

#[test]
fn smoke_live_readers_recordings_and_a_daemon_crash() {
    endurance(Config {
        seconds: 10,
        cycle_seconds: 5,
        rate_hz: 500,
        long_streams: 1,
        max_lost: 0,
        max_rss_growth_mib: 32,
    });
}

#[test]
#[ignore = "runs for 30 minutes by default, see docs/endurance.md"]
fn long_live_readers_recordings_and_a_daemon_crash() {
    endurance(Config::from_env());
}

#[test]
fn a_silent_skip_a_late_slot_and_a_wrong_value_are_failures() {
    let sample = |sequence, time_us, value| {
        WatchEvent::Sample(verlet_core::Sample {
            sequence,
            time_us,
            value: Value::U64(value),
        })
    };
    let after_one = |event: WatchEvent| {
        let mut seen = Continuity::new(1000);
        seen.take(&sample(0, 5000, 5)).unwrap();
        seen.take(&event).map(|()| seen)
    };
    assert!(after_one(sample(1, 6000, 6)).is_ok());
    assert!(after_one(sample(2, 7000, 7)).is_err());
    assert!(after_one(sample(0, 5000, 5)).is_err());
    assert!(after_one(sample(1, 7000, 7)).is_err());
    assert!(after_one(sample(1, 6000, 5)).is_err());

    let gap = |sequence| WatchEvent::Gap {
        sequence,
        time_us: 6000,
        count: 3,
        reason: GapReason::BufferOverrun,
    };
    assert!(after_one(gap(2)).is_err());
    let mut seen = after_one(gap(1)).unwrap();
    assert_eq!(seen.missing(), 3);
    seen.take(&sample(4, 9000, 9)).unwrap();
}
