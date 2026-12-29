//! The daemon side: one runtime, its attachments and the connections that use them.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use prost::Message as _;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc};
use verlet_client::{MAX_HANDLES, MAX_REQUESTS, MAX_RESOURCES, MAX_WATCHES};
use verlet_core::link::serial;
use verlet_core::probe::ProbeSelector;
use verlet_core::{Receive, Runtime, RuntimeError, WatchOptions};
use verlet_inspect::endpoint;
use verlet_wire as wire;

use crate::jobs::{self, Origin, Source};
use crate::pb::{self, reply, request};
use crate::{Access, BUILD, Endpoint, Error, PROTOCOL, SessionId, Token, Uuid, convert, frame};

mod board;
mod operations;

/// Replies waiting for the socket. A client that stops reading stops being read.
const CONTROL_QUEUE: usize = 64;
/// Events of one watch in one message.
const BATCH_EVENTS: usize = 64;
/// Encoded size at which a batch closes early.
const BATCH_BYTES: usize = 256 * 1024;
/// How long the drain thread sleeps when no watch had an event.
const DRAIN_PAUSE: Duration = Duration::from_millis(4);
const HELLO_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a detach waits for the worker to let go of its probe or port.
const RELEASE_TIMEOUT: Duration = Duration::from_secs(2);

/// The one probe that a server with simulated probes lists.
#[cfg(feature = "mock")]
const FAKE_PROBE: &str = "0000:0000:simulated";

/// Bounds of one daemon instance.
#[derive(Debug, Clone)]
pub struct Limits {
    /// Exit after this long with no session, attachment in progress or connection.
    pub idle: Duration,
    /// Event messages queued for one connection. When the queue is full the
    /// daemon stops draining that connection's watches, so only its readers
    /// see a `buffer_overrun` gap.
    pub stream_queue: usize,
    /// Connections served at once. The daemon closes any further one.
    pub connections: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            idle: Duration::from_secs(10),
            stream_queue: 32,
            connections: 64,
        }
    }
}

/// Asks a listening server to shut down. Safe to call from a signal handler thread.
#[derive(Debug, Clone, Default)]
pub struct Stop(Arc<Notify>);

impl Stop {
    /// Request shutdown. A request made before the server listens still counts.
    pub fn request(&self) {
        self.0.notify_one();
    }
}

struct Attachment {
    core: verlet_core::SessionId,
    trace: Arc<Semaphore>,
    target: verlet_core::Target,
    access: Access,
    keep: bool,
    token: [u8; 16],
    /// The connection whose loss detaches the session. `None` once it has gone.
    admin: Option<u64>,
    /// A client is changing the core or flash. No recording starts meanwhile.
    changing: bool,
}

impl Attachment {
    /// Whether a connection may detach the session or change its board.
    /// `granted` says that it attached the session or presented its token.
    fn controlled(&self, granted: bool) -> bool {
        granted || (self.access == Access::User && self.keep)
    }
}

#[derive(Default)]
struct State {
    sessions: BTreeMap<u64, Attachment>,
    jobs: crate::jobs::Jobs,
    next_session: u64,
    next_connection: u64,
    connections: usize,
    attaching: usize,
    stopped: bool,
}

struct Shared {
    runtime: Runtime,
    instance: Uuid,
    limits: Limits,
    state: Mutex<State>,
    log: Mutex<Option<crate::lifecycle::Log>>,
    #[cfg(feature = "mock")]
    fake_probes: Mutex<Option<Vec<(u64, u32)>>>,
}

/// Covers the whole interval from starting a device to publishing its session.
struct Attaching<'a>(&'a Shared);

impl Drop for Attaching<'_> {
    fn drop(&mut self) {
        self.0.lock().attaching -= 1;
    }
}

/// Owns the runtime. Cloning shares it.
#[derive(Clone)]
pub struct Server {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Server")
            .field("instance", &self.shared.instance)
            .field("limits", &self.shared.limits)
            .finish_non_exhaustive()
    }
}

impl Server {
    /// Create an empty daemon instance with a fresh instance ID.
    pub fn new(limits: Limits) -> Self {
        Self {
            shared: Arc::new(Shared {
                runtime: Runtime::new(),
                instance: Uuid::new_v4(),
                limits,
                state: Mutex::default(),
                log: Mutex::default(),
                #[cfg(feature = "mock")]
                fake_probes: Mutex::default(),
            }),
        }
    }

    /// Identity of this start, as session IDs carry it.
    pub fn instance(&self) -> Uuid {
        self.shared.instance
    }

    /// Publish a mock that the server itself owns. It stays until detached
    /// or shut down, whichever connections come and go.
    ///
    /// # Errors
    /// Fails as [`Runtime::attach_mock`] does.
    #[cfg(feature = "mock")]
    pub fn attach_mock(
        &self,
        target: verlet_core::MockTarget,
        access: Access,
    ) -> Result<(SessionId, Token), Error> {
        let core = self.shared.runtime.attach_mock(target)?;
        self.shared.register(core, access, true, None, || true)
    }

    /// Serve SWD attachments from probe-rs's simulated core, and list one
    /// simulated probe. No USB is opened.
    #[cfg(feature = "mock")]
    pub fn use_fake_probes(&self) {
        self.use_fake_probes_with_ram(Vec::new());
    }

    /// Give each simulated probe a fresh copy of these address/word pairs.
    #[cfg(feature = "mock")]
    pub fn use_fake_probes_with_ram(&self, words: Vec<(u64, u32)>) {
        *self.shared.fake_probes.lock().expect("fake probe image") = Some(words);
    }

    /// Serve one connection on the current Tokio runtime until it closes.
    pub fn accept<S>(&self, stream: S)
    where
        S: AsyncRead + AsyncWrite + Send + 'static,
    {
        let id = {
            let mut state = self.shared.lock();
            if state.stopped || state.connections >= self.shared.limits.connections {
                return;
            }
            state.connections += 1;
            state.next_connection += 1;
            state.next_connection
        };
        let conn = Arc::new(Conn {
            id,
            shared: Arc::clone(&self.shared),
            closed: AtomicBool::new(false),
            inner: Mutex::default(),
            watch_slots: Arc::new(Semaphore::new(MAX_WATCHES)),
            wake: Condvar::new(),
        });
        tokio::spawn(connection(Guard(conn), stream));
    }

    /// Listen on the per-user endpoint until [`Stop::request`] or until the
    /// daemon has been idle for [`Limits::idle`]. Shuts the runtime down on return.
    ///
    /// # Errors
    /// Returns `AddrInUse` if another daemon holds the endpoint.
    pub async fn listen(&self, endpoint: &Endpoint, stop: &Stop) -> io::Result<()> {
        let mut listener = endpoint::Endpoint::bind(endpoint.name())?;
        *self.shared.log() = crate::lifecycle::Log::start(endpoint, self.instance());
        let idle = self.shared.limits.idle;
        let mut tick = tokio::time::interval(
            (idle / 4).clamp(Duration::from_millis(10), Duration::from_secs(1)),
        );
        let mut quiet: Option<Instant> = None;
        let reason = loop {
            tokio::select! {
                () = stop.0.notified() => break "requested",
                _ = tick.tick() => {
                    if !self.shared.idle() {
                        quiet = None;
                    } else if quiet.get_or_insert_with(Instant::now).elapsed() >= idle {
                        break "idle";
                    }
                }
                stream = listener.accept() => match stream {
                    Ok(stream) => {
                        quiet = None;
                        self.accept(stream);
                    }
                    // A peer that failed the user check, or a transient failure.
                    Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                },
            }
        };
        if let Some(mut log) = self.shared.log().take() {
            let _ = log.update(reason);
        }
        // Remove the endpoint first, so a new client starts a new daemon.
        drop(listener);
        self.shutdown();
        Ok(())
    }

    /// [`Self::listen`] on a Tokio runtime of its own, blocking this thread.
    ///
    /// # Errors
    /// Returns `AddrInUse` if another daemon holds the endpoint.
    pub fn run(&self, endpoint: &Endpoint, stop: &Stop) -> io::Result<()> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(self.listen(endpoint, stop))
    }

    /// Refuse new work, close every attachment and join the acquisition workers.
    pub fn shutdown(&self) {
        let writers = {
            let mut state = self.shared.lock();
            state.stopped = true;
            state.jobs.stopping(None, jobs::SHUTDOWN)
        };
        for writer in writers {
            let _ = writer.status(true);
        }
        let _ = self.shared.runtime.shutdown();
    }
}

/// Run a daemon on its own Tokio runtime until it stops or goes idle.
///
/// # Errors
/// Returns `AddrInUse` if another daemon holds the endpoint.
pub fn serve(endpoint: &Endpoint, limits: Limits, stop: &Stop) -> io::Result<()> {
    Server::new(limits).run(endpoint, stop)
}

impl Shared {
    fn log(&self) -> std::sync::MutexGuard<'_, Option<crate::lifecycle::Log>> {
        self.log.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().expect("daemon state poisoned")
    }

    fn id(&self, number: u64) -> SessionId {
        SessionId {
            instance: self.instance,
            number,
        }
    }

    /// Forget attachments that the runtime has retired, such as a lost device.
    fn live(&self) -> Result<BTreeMap<verlet_core::SessionId, verlet_core::SessionState>, Error> {
        // Only prune sessions that existed before the runtime snapshot.
        // Another connection may finish registering a device during the query.
        let through = self.lock().next_session;
        let live: BTreeMap<_, _> = self
            .runtime
            .client()
            .sessions()?
            .into_iter()
            .map(|s| (s.id, s.state))
            .collect();
        self.lock()
            .sessions
            .retain(|&number, a| number > through || live.contains_key(&a.core));
        Ok(live)
    }

    fn idle(&self) -> bool {
        if self.live().is_err() {
            return true;
        }
        let state = self.lock();
        state.connections == 0
            && state.sessions.is_empty()
            && state.attaching == 0
            && !state.jobs.active()
    }

    /// Publish an attachment unless its administrator has already gone.
    fn register(
        &self,
        core: verlet_core::SessionId,
        access: Access,
        keep: bool,
        admin: Option<u64>,
        present: impl FnOnce() -> bool,
    ) -> Result<(SessionId, Token), Error> {
        let detach = |error| {
            let _ = self.runtime.detach(core);
            error
        };
        let target = match self.runtime.client().open(core) {
            Ok(session) => session.target().clone(),
            Err(e) => return Err(detach(e.into())),
        };
        let mut token = [0; 16];
        if getrandom::fill(&mut token).is_err() {
            return Err(detach(Error::new(
                "internal_error",
                "no random source for a session token",
            )));
        }
        let mut state = self.lock();
        // The closing connection takes this lock after it marks itself closed.
        if state.stopped || !(keep || present()) {
            drop(state);
            return Err(detach(Error::lost()));
        }
        state.next_session += 1;
        let number = state.next_session;
        state.sessions.insert(
            number,
            Attachment {
                core,
                trace: Arc::new(Semaphore::new(1)),
                target,
                access,
                keep,
                token,
                admin,
                changing: false,
            },
        );
        Ok((self.id(number), Token::from_bytes(token)))
    }

    fn attach(&self, target: pb::attach::Target) -> Result<verlet_core::SessionId, Error> {
        match target {
            pb::attach::Target::Mock(mock) => {
                #[cfg(feature = "mock")]
                if mock.name == "pi-demo" {
                    return Ok(self
                        .runtime
                        .attach_mock(verlet_core::demo::tuning_target()?)?);
                }
                #[cfg(feature = "mock")]
                if mock.name == "demo" {
                    return Ok(self.runtime.attach_mock(verlet_core::demo::target()?)?);
                }
                Err(Error::new(
                    "unsupported_target",
                    format!("this daemon has no mock target named {}", mock.name),
                ))
            }
            #[cfg(feature = "mock")]
            pb::attach::Target::MockProfile(profile) => {
                let target = verlet_core::mock_profile::target(&profile.toml)
                    .map_err(|e| Error::new(e.code(), e.to_string()))?;
                Ok(self.runtime.attach_mock(target)?)
            }
            #[cfg(not(feature = "mock"))]
            pb::attach::Target::MockProfile(_) => Err(Error::new(
                "unsupported_target",
                "this daemon was built without mock targets",
            )),
            pb::attach::Target::Swd(swd) => self.probe(swd, None, false),
            pb::attach::Target::Rtt(rtt) => self.probe(
                rtt.swd.ok_or_else(|| Error::invalid("missing RTT probe"))?,
                Some(rtt.address),
                false,
            ),
            pb::attach::Target::RamEdit(ram) => self.probe(
                ram.swd
                    .ok_or_else(|| Error::invalid("missing probe of a RAM edit"))?,
                ram.rtt,
                true,
            ),
            pb::attach::Target::SerialConsole(serial) => {
                let target = convert::serial(&serial)?;
                Ok(self
                    .runtime
                    .attach_serial_console(target, &serial.path, serial.baud)?)
            }
            pb::attach::Target::Serial(serial) => {
                let target = convert::serial(&serial)?;
                Ok(self
                    .runtime
                    .attach_serial(target, &serial.path, serial.baud)?)
            }
        }
    }

    fn probes(&self) -> pb::ProbeList {
        #[cfg(feature = "mock")]
        if self.fake_probes.lock().expect("fake probe image").is_some() {
            return pb::ProbeList {
                probes: vec![pb::Probe {
                    selector: FAKE_PROBE.into(),
                }],
            };
        }
        let probes = ProbeSelector::list().into_iter().map(|p| pb::Probe {
            selector: p.to_string(),
        });
        pb::ProbeList {
            probes: probes.collect(),
        }
    }

    fn probe(
        &self,
        swd: pb::Swd,
        rtt: Option<u64>,
        edit: bool,
    ) -> Result<verlet_core::SessionId, Error> {
        let p = convert::probe(swd, rtt, edit)?;
        #[cfg(feature = "mock")]
        if let Some(words) = self.fake_probes.lock().expect("fake probe image").clone() {
            return Ok(self.runtime.attach_mock_probe(
                p.layout.with_mock_ram(words),
                p.selector,
                p.speed,
                p.mode,
            )?);
        }
        Ok(self
            .runtime
            .attach_probe(p.layout, p.selector, p.speed, p.mode)?)
    }
}

fn serial_ports() -> Result<pb::SerialPortList, Error> {
    let ports = serial::list().map_err(|e| Error::new(e.code(), e.to_string()))?;
    Ok(pb::SerialPortList {
        ports: ports
            .into_iter()
            .map(|p| pb::SerialPort {
                path: p.path,
                product: p.product,
                serial_number: p.serial_number,
            })
            .collect(),
    })
}

fn unknown(id: SessionId) -> Error {
    Error::new("unknown_session", format!("unknown session {id}"))
}

#[derive(Default)]
struct ConnState {
    resources: BTreeMap<u64, operations::Resource>,
    next_resource: u64,
    handles: BTreeMap<u64, verlet_core::Session>,
    next_handle: u64,
    watches: BTreeMap<u64, ActiveWatch>,
    next_watch: u64,
    /// Sessions this connection attached or presented the token of. It may
    /// see them if they are private, and control them.
    granted: BTreeSet<u64>,
}

// Reserve before calling the provider. A failed start, panic, disconnect
// or normal end returns exactly one slot without locking the connection.
struct ActiveWatch {
    watch: verlet_core::Watch,
    _slot: OwnedSemaphorePermit,
}

struct Conn {
    watch_slots: Arc<Semaphore>,
    id: u64,
    shared: Arc<Shared>,
    closed: AtomicBool,
    inner: Mutex<ConnState>,
    wake: Condvar,
}

/// Releases what the connection held, also when its task is dropped.
struct Guard(Arc<Conn>);

impl Drop for Guard {
    fn drop(&mut self) {
        let conn = &self.0;
        conn.closed.store(true, Ordering::SeqCst);
        let held = std::mem::take(&mut *conn.lock());
        conn.wake.notify_all();
        // Detaching the last reader can run a source's stop callback.
        drop(held);
        let orphans: Vec<_> = {
            let mut state = conn.shared.lock();
            state.connections -= 1;
            state.jobs.disconnected(conn.id);
            let mut orphans = Vec::new();
            state.sessions.retain(|_, a| {
                if a.admin != Some(conn.id) {
                    return true;
                }
                a.admin = None;
                if !a.keep {
                    orphans.push(a.core);
                }
                a.keep
            });
            orphans
        };
        for id in orphans {
            // Never wait for disk I/O on the connection task. The idle check
            // and shutdown both account for writers still flushing an MCAP.
            conn.shared
                .lock()
                .jobs
                .stopping(Some(id), jobs::CLIENT_GONE);
            let _ = conn.shared.runtime.detach(id);
        }
    }
}

async fn connection<S>(guard: Guard, stream: S)
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let conn = Arc::clone(&guard.0);
    let (mut reader, mut writer) = tokio::io::split(stream);
    let hello = tokio::time::timeout(HELLO_TIMEOUT, frame::read::<pb::Hello>(&mut reader, 1024));
    let Ok(Ok(Some(hello))) = hello.await else {
        return;
    };
    let welcome = pb::Welcome {
        protocol: PROTOCOL.into(),
        build: BUILD.into(),
        instance: conn.shared.instance.to_string(),
    };
    // The reply names this daemon even to a client that speaks another version.
    if frame::write(&mut writer, &welcome, frame::MAX_MESSAGE)
        .await
        .is_err()
        || hello.protocol != PROTOCOL
    {
        return;
    }

    let (control, mut replies) = mpsc::channel::<pb::Message>(CONTROL_QUEUE);
    let (events, mut frames) = mpsc::channel::<pb::Message>(conn.shared.limits.stream_queue.max(2));
    let drain = {
        let conn = Arc::clone(&conn);
        thread::Builder::new()
            .name(format!("verletd-drain-{}", conn.id))
            .spawn(move || conn.drain(&events))
    };
    if drain.is_err() {
        return;
    }

    let active = Arc::new(Semaphore::new(MAX_REQUESTS));
    let reads = async {
        while let Ok(Some(request)) =
            frame::read::<pb::Request>(&mut reader, frame::MAX_REQUEST).await
        {
            let id = request.id;
            let failure = match request.body {
                None => Error::new(
                    "unsupported_request",
                    format!("daemon build {BUILD} does not recognize this request"),
                ),
                Some(body) => {
                    if let Some(log) = conn.shared.log().as_mut() {
                        log.received(&body);
                    }
                    let conn = Arc::clone(&conn);
                    let control = control.clone();
                    // A dropped handle has no caller to retry a busy reply.
                    // Finish releases in wire order before accepting more opens.
                    if matches!(
                        body,
                        request::Body::Close(_)
                            | request::Body::Unwatch(_)
                            | request::Body::Release(_)
                    ) {
                        run_request(id, control, move |out| conn.handle(id, body, out, None)).await;
                        continue;
                    }
                    if let Ok(permit) = Arc::clone(&active).try_acquire_owned() {
                        tokio::spawn(async move {
                            run_request(id, control, move |out| {
                                conn.handle(id, body, out, Some(permit));
                            })
                            .await;
                        });
                        continue;
                    }
                    Error::new("busy", "too many requests in progress")
                }
            };
            if control.send(reply(id, Err(failure))).await.is_err() {
                break;
            }
        }
    };
    let writes = async {
        loop {
            // A reply never waits behind queued samples.
            let message = tokio::select! {
                biased;
                Some(message) = replies.recv() => message,
                Some(message) = frames.recv() => message,
                else => break,
            };
            if frame::write(&mut writer, &message, frame::MAX_MESSAGE)
                .await
                .is_err()
            {
                break;
            }
        }
    };
    tokio::select! {
        () = reads => {}
        () = writes => {}
    }
    drop(guard);
}

/// Device calls may block or panic. Keep the request ID on the async side
/// so a failed worker still completes the client's pending call.
async fn run_request(
    id: u64,
    out: mpsc::Sender<pb::Message>,
    handle: impl FnOnce(&mpsc::Sender<pb::Message>) + Send + 'static,
) {
    let worker = out.clone();
    if tokio::task::spawn_blocking(move || handle(&worker))
        .await
        .is_err()
    {
        let failure = Error::new("internal_error", "daemon request worker failed");
        let _ = out.send(reply(id, Err(failure))).await;
    }
}

fn reply(id: u64, result: Result<reply::Body, Error>) -> pb::Message {
    pb::Message {
        body: Some(pb::message::Body::Reply(pb::Reply {
            id,
            body: Some(result.unwrap_or_else(|e| reply::Body::Error(e.into()))),
        })),
    }
}

impl Conn {
    fn lock(&self) -> std::sync::MutexGuard<'_, ConnState> {
        self.inner.lock().expect("connection state poisoned")
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Forward buffered events while the connection's queue has room. One
    /// thread serves all of the connection's watches in turn.
    fn drain(&self, out: &mpsc::Sender<pb::Message>) {
        let mut first = 0;
        loop {
            let mut state = self.lock();
            while state.watches.is_empty() && !self.is_closed() {
                state = self.wake.wait(state).expect("connection state poisoned");
            }
            if self.is_closed() {
                return;
            }
            let mut forwarded = false;
            let mut finished = Vec::new();
            let ids: Vec<u64> = state.watches.keys().copied().collect();
            first = (first + 1) % ids.len();
            for &id in ids[first..].iter().chain(&ids[..first]) {
                // Room for a batch and for the end of the watch.
                if out.capacity() < 2 {
                    break;
                }
                let watch = &mut state
                    .watches
                    .get_mut(&id)
                    .expect("listed under this lock")
                    .watch;
                let mut batch = Vec::new();
                let mut bytes = 0;
                let mut end = None;
                while batch.len() < BATCH_EVENTS && bytes < BATCH_BYTES {
                    match watch.recv_timeout(Duration::ZERO) {
                        Ok(Receive::Event(event)) => {
                            let frame = wire::frame(&event, watch.descriptor());
                            bytes += frame.encoded_len();
                            batch.push(frame);
                        }
                        Ok(Receive::TimedOut) => break,
                        Ok(Receive::Closed) => end = Some(None),
                        Err(error) => end = Some(Some(Error::from(error).into())),
                    }
                    if end.is_some() {
                        break;
                    }
                }
                let send = |body| out.try_send(pb::Message { body: Some(body) }).is_ok();
                if !batch.is_empty() {
                    forwarded = true;
                    let events = pb::Events {
                        watch: id,
                        frames: batch,
                    };
                    if !send(pb::message::Body::Events(events)) {
                        return;
                    }
                }
                if let Some(error) = end {
                    if !send(pb::message::Body::End(pb::End { watch: id, error })) {
                        return;
                    }
                    finished.extend(state.watches.remove(&id));
                }
            }
            if forwarded {
                drop(state);
            } else {
                // Nothing arrived, or the client is not reading. Leave new
                // events in the core history, where a full buffer becomes a gap.
                drop(
                    self.wake
                        .wait_timeout(state, DRAIN_PAUSE)
                        .expect("connection state poisoned"),
                );
            }
            drop(finished);
        }
    }

    /// Answers one request. `active` is its place among [`MAX_REQUESTS`]. A
    /// client may send the next request as soon as it has the reply, so the
    /// place is free by then. It stays taken while the reply queue is full, so
    /// a client that stops reading cannot start more work.
    fn handle(
        &self,
        id: u64,
        body: request::Body,
        out: &mpsc::Sender<pb::Message>,
        active: Option<OwnedSemaphorePermit>,
    ) {
        use request::Body as B;
        let room = || tokio::runtime::Handle::current().block_on(out.reserve());
        let result = match body {
            B::Watch(w) => {
                let started = self.watch(w);
                let (answer, watch) = match started {
                    Ok((number, watch, declaration)) => (
                        Ok(reply::Body::Watching(pb::Watching {
                            watch: number,
                            declaration: Some(declaration),
                        })),
                        Some((number, watch)),
                    ),
                    Err(e) => (Err(e), None),
                };
                // Wait for queue capacity without the lock. Publish the reply
                // and watch under one lock so neither Unwatch nor the drain
                // thread can get ahead of registration.
                let Ok(slot) = room() else {
                    return;
                };
                let mut state = self.lock();
                drop(active);
                slot.send(reply(id, answer));
                if !self.is_closed()
                    && let Some((number, watch)) = watch
                {
                    state.watches.insert(number, watch);
                    self.wake.notify_all();
                }
                return;
            }
            B::Sessions(_) => self.sessions().map(reply::Body::Sessions),
            B::Overview(_) => self.sessions().map(|list| {
                let granted = self.lock().granted.clone();
                let recordings = self
                    .shared
                    .lock()
                    .jobs
                    .overview(self.shared.instance, |number| granted.contains(&number));
                reply::Body::Overview(pb::Overview {
                    sessions: list.sessions,
                    recordings,
                })
            }),
            B::ListProbes(_) => Ok(reply::Body::Probes(self.shared.probes())),
            B::ListSerialPorts(_) => serial_ports().map(reply::Body::SerialPorts),
            B::Attach(a) => self.attach(a).map(reply::Body::Attached),
            B::Detach(d) => self.detach(d).map(|()| reply::Body::Done(pb::Done {})),
            B::Open(o) => self.open(o).map(reply::Body::Opened),
            B::Close(c) => {
                let closed = self.lock().handles.remove(&c.handle);
                drop(closed);
                Ok(reply::Body::Done(pb::Done {}))
            }
            B::StartRecording(r) => self.record_signals(r, None),
            B::LinkedRecording(r) => self.record_signals(r, Some(self.id)),
            B::StartCanRecording(r) => {
                self.record(r.handle, r.file, r.linked.then_some(self.id), || {
                    Ok(Source::Can(r.observer.parse()?))
                })
            }
            B::Status(r) => self.session(r.handle).and_then(|session| {
                let core = session.id().expect("managed session");
                // Reading the permit count reserves nothing.
                let trace_busy = self
                    .shared
                    .lock()
                    .sessions
                    .values()
                    .find(|attachment| attachment.core == core)
                    .is_some_and(|attachment| attachment.trace.available_permits() == 0);
                let status = convert::status(&session, trace_busy);
                if status.firmware.is_none() && self.shared.runtime.client().open(core).is_err() {
                    return Err(Error::new("disconnected", "session closed"));
                }
                Ok(reply::Body::Status(status))
            }),
            B::Recordings(r) => self.session(r.handle).and_then(|session| {
                let core = session.id().expect("managed session");
                let jobs = if let Some(id) = r.job {
                    let job = self.shared.lock().jobs.find(core, &id)?;
                    vec![job.status(false)?]
                } else {
                    self.shared.lock().jobs.list(core)
                };
                Ok(reply::Body::Recordings(pb::RecordingList { jobs }))
            }),
            B::StopRecording(r) => self.session(r.handle).and_then(|session| {
                let core = session.id().expect("managed session");
                let job = self.shared.lock().jobs.find(core, &r.job)?;
                job.status(true).map(reply::Body::Recording)
            }),
            B::ReadSerial(r) => self.session(r.handle).and_then(|session| {
                let chunk = session.read_serial(r.cursor)?;
                Ok(reply::Body::Serial(pb::ConsoleChunk {
                    offset: chunk.offset,
                    data: chunk.bytes,
                }))
            }),
            B::ReadRtt(r) => self.session(r.handle).and_then(|session| {
                let chunk = session.read_rtt(r.channel, r.cursor)?;
                Ok(reply::Body::Rtt(pb::ConsoleChunk {
                    offset: chunk.offset,
                    data: chunk.bytes,
                }))
            }),
            B::ReadCanStats(r) => self.session(r.handle).and_then(|session| {
                let stats = session.read_can_stats(&r.observer.parse()?)?;
                Ok(reply::Body::CanStats(convert::can_stats(&stats)))
            }),
            B::ReadCan(r) => self.session(r.handle).and_then(|session| {
                let id = r.observer.parse()?;
                let batch = session.read_can(&id, r.cursor, r.limit as usize)?;
                Ok(reply::Body::Can(convert::can_batch(&batch)))
            }),
            B::AddProbeSignals(a) => self.session(a.handle).and_then(|session| {
                let id = session
                    .id()
                    .ok_or_else(|| Error::invalid("expected a managed session"))?;
                let entries = convert::entries(a.signals, a.identified, false)?;
                self.shared.runtime.add_probe_entries(id, entries)?;
                Ok(reply::Body::Done(pb::Done {}))
            }),
            B::Diagnostics(c) => self.session(c.handle).and_then(|session| {
                let stats = session
                    .probe_diagnostics()
                    .ok_or_else(|| Error::invalid("diagnostics require a live SWD session"))?;
                Ok(reply::Body::Diagnostics(convert::diagnostics(stats)))
            }),
            B::Catalog(c) => self.session(c.handle).and_then(|session| {
                // A snapshot can span many add-signals requests. Leave room for
                // the envelope, request ID, continuation and length prefixes.
                let mut remaining = frame::MAX_MESSAGE - 64;
                let offset = c.offset.unwrap_or(0) as usize;
                let mut page = pb::Catalog::default();
                // A client that takes one unpaged reply predates these.
                if c.offset == Some(0) {
                    page.chip = session.chip().map(str::to_owned);
                    page.stm32 = session.stm32().and_then(convert::stm32);
                    if c.include_can {
                        page.can = session.can().map(convert::can);
                    }
                    remaining = remaining.checked_sub(page.encoded_len()).ok_or_else(|| {
                        Error::new("catalog_too_large", "catalog metadata exceeds one reply")
                    })?;
                }
                for (cap, bindings) in session.discovery().skip(offset) {
                    let row = convert::capability(cap, bindings);
                    let bytes = prost::encoding::message::encoded_len(1, &row);
                    if bytes > remaining {
                        if page.capabilities.is_empty() || c.offset.is_none() {
                            return Err(Error::new(
                                "catalog_too_large",
                                "catalog does not fit a single reply",
                            ));
                        }
                        page.next = Some((offset + page.capabilities.len()) as u32);
                        break;
                    }
                    remaining -= bytes;
                    page.capabilities.push(row);
                }
                Ok(reply::Body::Catalog(page))
            }),
            B::Read(r) => self.session(r.handle).and_then(|session| {
                let selection = wire::selection(r.selection)
                    .map_err(|_| Error::invalid("invalid selection"))?;
                let reading = session.read_selected(&r.capability.parse()?, &selection)?;
                Ok(reply::Body::Readings(pb::Readings {
                    items: vec![convert::reading(&reading)],
                }))
            }),
            B::ReadMany(r) => self.session(r.handle).and_then(|session| {
                let ids = r
                    .capabilities
                    .iter()
                    .map(|id| id.parse())
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(reply::Body::Readings(pb::Readings {
                    items: session
                        .read_many(&ids)?
                        .iter()
                        .map(convert::reading)
                        .collect(),
                }))
            }),
            B::Write(call) => self.write(call),
            B::Invoke(call) => self.invoke(call),
            B::Replace(edit) => self.replace(edit),
            B::Parameter(read) => self.read_parameter(read),
            B::Permit(_) => self.issue_permit(),
            B::Journal(open) => self.open_journal(open.handle),
            B::PollJournal(resource) => self.poll_journal(resource.id),
            B::OpenTrace(open) => self.open_trace(open.handle),
            B::ReadTrace(resource) => self.read_trace(resource.id),
            B::Board(r) => self.board_info(r.handle),
            B::BoardMemory(r) => self.board_memory(&r),
            B::BoardRegister(r) => self.board_register(&r),
            B::BoardFaults(r) => self.board_faults(r.handle),
            B::CaptureCore(r) => self.capture_core(&r),
            B::FinishCapture(r) => self.finish_capture(r),
            B::ControlBoard(r) => self.control_board(&r),
            B::StageImage(r) => self.stage_image(r),
            B::FlashBoard(r) => self.flash_board(&r),
            B::IdentifyBoard(r) => self.identify_board(r.handle),
            B::FlashIdentified(r) if r.board_id.is_none() => {
                Err(Error::invalid("name the board to flash"))
            }
            B::FlashIdentified(r) => self.flash_board(&r),
            B::Release(resource) => {
                let released = self.lock().resources.remove(&resource.id);
                drop(released);
                Ok(reply::Body::Done(pb::Done {}))
            }
            B::Unwatch(u) => {
                let stopped = self.lock().watches.remove(&u.watch);
                drop(stopped);
                Ok(reply::Body::Done(pb::Done {}))
            }
        };
        if let Ok(slot) = room() {
            drop(active);
            slot.send(reply(id, result));
        }
    }

    fn record_signals(
        &self,
        r: pb::StartRecording,
        owner: Option<u64>,
    ) -> Result<reply::Body, Error> {
        self.record(r.handle, r.file, owner, || {
            Source::signals(r.streams, r.count)
        })
    }

    fn record(
        &self,
        handle: u64,
        file: String,
        owner: Option<u64>,
        source: impl FnOnce() -> Result<Source, Error>,
    ) -> Result<reply::Body, Error> {
        self.session(handle).and_then(|session| {
            let job = {
                let mut state = self.shared.lock();
                let core = session.id().expect("managed session");
                let attachment = state.sessions.iter().find(|(_, a)| a.core == core);
                let Some((&number, attachment)) = attachment.filter(|_| !state.stopped) else {
                    return Err(Error::new("disconnected", "session is closing"));
                };
                if attachment.changing {
                    return Err(Error::new("busy", "a client is changing the board state"));
                }
                if self.is_closed() {
                    return Err(Error::new("disconnected", "connection closed"));
                }
                let origin = Origin {
                    number,
                    shared: attachment.access == Access::User,
                };
                state.jobs.start(session, file, source()?, owner, origin)?
            };
            job.status(false).map(reply::Body::Recording)
        })
    }

    fn session(&self, handle: u64) -> Result<verlet_core::Session, Error> {
        self.lock()
            .handles
            .get(&handle)
            .cloned()
            .ok_or_else(|| Error::invalid("unknown session handle"))
    }

    /// The attachment number, if this connection may use the session.
    fn visible(&self, id: SessionId, token: &[u8]) -> Result<u64, Error> {
        if id.instance != self.shared.instance {
            return Err(unknown(id));
        }
        let granted = self.lock().granted.contains(&id.number);
        let presented = {
            let state = self.shared.lock();
            let attachment = state.sessions.get(&id.number).ok_or_else(|| unknown(id))?;
            let matches = token.len() == attachment.token.len()
                && token
                    .iter()
                    .zip(&attachment.token)
                    .fold(0, |diff, (a, b)| diff | (a ^ b))
                    == 0;
            if !(matches || granted || attachment.access == Access::User) {
                return Err(unknown(id));
            }
            matches
        };
        if presented && !granted {
            self.lock().granted.insert(id.number);
        }
        Ok(id.number)
    }

    fn sessions(&self) -> Result<pb::SessionList, Error> {
        let live = self.shared.live()?;
        let granted = self.lock().granted.clone();
        let state = self.shared.lock();
        Ok(pb::SessionList {
            sessions: state
                .sessions
                .iter()
                .filter(|(number, a)| a.access == Access::User || granted.contains(number))
                .filter_map(|(&number, a)| {
                    Some(pb::SessionInfo {
                        session: Some(convert::session_ref(self.shared.id(number))),
                        target: Some(convert::target(&a.target)),
                        state: live.get(&a.core)?.to_string(),
                        access: a.access.to_string(),
                        keep: a.keep,
                    })
                })
                .collect(),
        })
    }

    fn attach(&self, attach: pb::Attach) -> Result<pb::Attached, Error> {
        let access: Access = attach.access.parse()?;
        if attach.keep && access == Access::Private {
            return Err(Error::invalid("keep requires user access"));
        }
        let target = attach
            .target
            .ok_or_else(|| Error::invalid("missing target"))?;
        // A user session would hand these writes to every process of the user.
        if access != Access::Private && matches!(target, pb::attach::Target::RamEdit(_)) {
            return Err(Error::invalid("RAM edits require private access"));
        }
        {
            let mut state = self.shared.lock();
            if state.stopped {
                return Err(RuntimeError::Stopped.into());
            }
            // An attachment in progress keeps an otherwise idle daemon alive.
            state.attaching += 1;
        }
        let _attaching = Attaching(&self.shared);
        let core = self.shared.attach(target);
        let (id, token) =
            self.shared
                .register(core?, access, attach.keep, Some(self.id), || {
                    !self.is_closed()
                })?;
        self.lock().granted.insert(id.number);
        let target = self
            .shared
            .lock()
            .sessions
            .get(&id.number)
            .map(|a| convert::target(&a.target));
        Ok(pb::Attached {
            session: Some(convert::session_ref(id)),
            token: token.to_bytes().to_vec(),
            target,
        })
    }

    fn detach(&self, detach: pb::Detach) -> Result<(), Error> {
        let id = convert::session_id(detach.session)?;
        let number = self.visible(id, &detach.token)?;
        let granted = self.lock().granted.contains(&number);
        let core = {
            let mut state = self.shared.lock();
            let attachment = state.sessions.get(&number).ok_or_else(|| unknown(id))?;
            if !attachment.controlled(granted) {
                return Err(Error::new(
                    "permission_denied",
                    "detaching this session needs its token",
                ));
            }
            // A flash holds the probe to its end. Reporting a detached session
            // meanwhile would invite the user to unplug the board.
            if attachment.changing {
                return Err(Error::new("busy", "a client is changing the board state"));
            }
            state.sessions.remove(&number).expect("present").core
        };
        let writers = self.shared.lock().jobs.stopping(Some(core), jobs::DETACHED);
        // The jobs leave with their session, so this is the last chance to
        // report a file that could not be completed.
        let mut unfinished = None;
        for writer in writers {
            unfinished = unfinished.or(writer.finalize().err());
        }
        // The caller may reflash or attach the device next, so answer only
        // once it is free. A session that lost its device has retired already.
        match self.shared.runtime.detach_and_wait(core, RELEASE_TIMEOUT) {
            Ok(true) | Err(RuntimeError::UnknownSession(_)) => unfinished.map_or(Ok(()), Err),
            Ok(false) => Err(Error::new(
                "session_closing",
                format!("session {id} has ended, but its device is still in use"),
            )),
            Err(error) => Err(error.into()),
        }
    }

    fn open(&self, open: pb::Open) -> Result<pb::Opened, Error> {
        let id = convert::session_id(open.session)?;
        let number = self.visible(id, &open.token)?;
        let core = self
            .shared
            .lock()
            .sessions
            .get(&number)
            .map(|a| a.core)
            .ok_or_else(|| unknown(id))?;
        let session = self
            .shared
            .runtime
            .client()
            .open(core)
            .map_err(|e| match e {
                RuntimeError::UnknownSession(_) => unknown(id),
                RuntimeError::Closing(_) => {
                    Error::new("session_closing", format!("session {id} is closing"))
                }
                other => other.into(),
            })?;
        let target = convert::target(session.target());
        let mut state = self.lock();
        if state.handles.len() >= MAX_HANDLES {
            return Err(Error::new(
                "busy",
                "too many open sessions on this connection",
            ));
        }
        state.next_handle += 1;
        let handle = state.next_handle;
        state.handles.insert(handle, session);
        Ok(pb::Opened {
            handle,
            target: Some(target),
        })
    }

    fn watch(
        &self,
        request: pb::Watch,
    ) -> Result<(u64, ActiveWatch, wire::pb::Declaration), Error> {
        let session = self.session(request.handle)?;
        let selection =
            wire::selection(request.selection).map_err(|_| Error::invalid("invalid selection"))?;
        let options = WatchOptions {
            rate_hz: request.rate_hz,
            binding: request.binding.map(|b| b.parse()).transpose()?,
            clock: convert::clock(request.clock.as_deref())?,
        };
        let slot = Arc::clone(&self.watch_slots)
            .try_acquire_owned()
            .map_err(|_| Error::new("busy", "too many watches on this connection"))?;
        let watch = session.watch_with(&request.capability.parse()?, &selection, options)?;
        let wire::Body::Start(declaration) = wire::start(&session.target().id, &watch, None) else {
            unreachable!("a start frame holds a declaration")
        };
        let mut state = self.lock();
        state.next_watch += 1;
        Ok((
            state.next_watch,
            ActiveWatch { watch, _slot: slot },
            *declaration,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A simulated flash is too short to detach into. Hold its reservation.
    #[cfg(feature = "mock")]
    #[tokio::test]
    async fn a_board_change_keeps_its_session_until_it_ends() {
        let server = Server::new(Limits::default());
        let target = verlet_core::MockTarget::new("bench".parse().unwrap());
        let (id, _) = server.attach_mock(target, Access::User).unwrap();
        let (near, far) = tokio::io::duplex(4096);
        server.accept(far);
        let reserve = |held| {
            let mut state = server.shared.lock();
            state.sessions.get_mut(&id.number).unwrap().changing = held;
        };
        reserve(true);
        let client = tokio::task::spawn_blocking(move || crate::connect_over(near).unwrap())
            .await
            .unwrap();
        let detach = || {
            let client = client.clone();
            tokio::task::spawn_blocking(move || client.detach(id))
        };
        assert_eq!(detach().await.unwrap().unwrap_err().code(), "busy");
        assert!(server.shared.lock().sessions.contains_key(&id.number));
        reserve(false);
        detach().await.unwrap().unwrap();
        assert!(server.shared.lock().sessions.is_empty());
    }

    #[tokio::test]
    async fn failed_worker_replies_and_releases_idle_guard() {
        let server = Server::new(Limits::default());
        let shared = Arc::clone(&server.shared);
        let (tx, mut rx) = mpsc::channel(1);
        run_request(42, tx, move |_| {
            shared.lock().attaching += 1;
            let _guard = Attaching(&shared);
            panic!("simulated device failure");
        })
        .await;
        let message = rx.try_recv().unwrap();
        let Some(pb::message::Body::Reply(r)) = message.body else {
            panic!("expected reply")
        };
        assert_eq!(r.id, 42);
        assert!(matches!(r.body, Some(reply::Body::Error(e)) if e.code == "internal_error"));
        assert!(server.shared.idle());
    }
}
