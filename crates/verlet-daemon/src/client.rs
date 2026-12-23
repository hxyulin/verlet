//! A blocking client. One background thread owns the connection.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use prost::Message as _;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;
use verlet_core::probe::{AttachMode, MemorySignal, ProbeSelector, SwdSpeed};
use verlet_core::{
    Acquisition, Binding, Capability, CapabilityId, ClockSource, Descriptor, GapReason, Operation,
    Reading, Receive, Selector, SessionState, Source, TargetId, Value, WatchEvent, WatchOptions,
};
use verlet_inspect::endpoint;
use verlet_wire as wire;

use crate::pb::{self, reply, request};
use crate::{Access, BUILD, Endpoint, Error, PROTOCOL, SessionId, Token, Uuid, convert, frame};

pub(crate) mod board;
pub(crate) mod operations;
mod recording;

/// Requests waiting for the socket.
// Reserve room for each live handle's eventual Close or Unwatch as well.
const REQUEST_QUEUE: usize =
    64 + super::server::MAX_HANDLES + super::server::MAX_WATCHES + super::server::MAX_RESOURCES;
/// Events one watch holds for a reader that has not taken them. Past this
/// the watch drops events and reports them as one `buffer_overrun` gap, so a
/// slow reader never delays a reply or another watch.
const WATCH_QUEUE: usize = 1024;
const HELLO_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a new daemon gets to start listening.
const START_TIMEOUT: Duration = Duration::from_secs(5);

/// What to attach.
#[derive(Debug, Clone)]
pub enum Attach {
    /// The built-in demo target. The daemon needs its `mock` feature.
    Demo,
    /// The writable PI controller demo. The daemon needs its mock feature.
    Tuning,
    /// The text of a mock profile. The daemon needs its `mock` feature. It
    /// checks the text and opens no file on behalf of a client.
    MockProfile(String),
    /// Declared RAM reads through a debug probe.
    Swd(Swd),
    /// Memory reads that require a matching firmware publication.
    Identified(Swd, verlet_core::Identity),
    /// Exposed operations from a resolved firmware SDK catalog, and the
    /// peripherals that the same image declares. The daemon checks both again.
    Sdk(
        Swd<verlet_core::probe::SdkSignal>,
        verlet_core::stm32::Associations,
    ),
    /// Exclusive receive-only serial port. No firmware protocol is sent.
    SerialConsole {
        /// Name shown in discovery.
        target: TargetId,
        /// Device path on the daemon host.
        path: String,
        /// 8N1 line rate in baud.
        baud: u32,
    },
    /// The firmware runtime behind a serial port of the daemon host. The
    /// board supplies the catalog, so this needs no ELF and no probe. The
    /// daemon opens the port for this attachment alone, at 8 data bits, no
    /// parity, one stop bit and no flow control.
    Serial {
        /// Name of the board in discovery.
        target: TargetId,
        /// A device path such as `/dev/ttyUSB0`, or a name such as `COM3`.
        path: String,
        /// Line rate in baud. Clients default to 921,600.
        baud: u32,
    },
}

/// Memory declarations and the probe to read them through. The daemon
/// validates them again before it opens USB.
#[derive(Debug, Clone)]
pub struct Swd<S = MemorySignal> {
    /// Name of the board in discovery.
    pub target: TargetId,
    /// Exact chip name from the probe-rs registry.
    pub chip: String,
    /// Exact probe selector.
    pub probe: ProbeSelector,
    /// Requested SWD clock.
    pub speed: SwdSpeed,
    /// How to reach the RAM.
    pub mode: AttachMode,
    /// The signals of the session. May be empty beside a CAN observer.
    pub signals: Vec<S>,
    /// The CAN observers of the image that the signals come from.
    pub can: verlet_core::can::Observers,
}

/// A new attachment. The connection that made it is its administrator.
#[derive(Debug, Clone)]
pub struct Attached {
    /// Opens the session from any connection that may see it.
    pub id: SessionId,
    /// Opens a private session from another connection.
    pub token: Token,
    /// Target and route.
    pub target: verlet_core::Target,
}

/// One row of [`Client::sessions`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSummary {
    /// Use this ID to open or detach the session.
    pub id: SessionId,
    /// Target and route.
    pub target: verlet_core::Target,
    /// State when listed.
    pub state: SessionState,
    /// Who can list and open it.
    pub access: Access,
    /// Whether it outlives the connection that attached it.
    pub keep: bool,
}

type Waiter = std::sync::mpsc::SyncSender<reply::Body>;

struct Route {
    descriptor: Descriptor,
    queue: Arc<Queue>,
}

/// State that the connection thread and the handles both reach.
#[derive(Default)]
struct Shared {
    disconnect: tokio::sync::Notify,
    /// `None` once the connection has closed.
    pending: Mutex<Option<HashMap<u64, Waiter>>>,
    watches: Mutex<HashMap<u64, Route>>,
}

impl Shared {
    fn deliver(&self, message: pb::Message) {
        match message.body {
            Some(pb::message::Body::Reply(reply)) => {
                // An older client can decode a reply ID but miss a newer
                // oneof variant. Complete its call instead of losing the waiter.
                let body = reply
                    .body
                    .unwrap_or_else(|| reply::Body::Error(Error::malformed().into()));
                // Route the watch before its first events can arrive.
                if let reply::Body::Watching(w) = &body
                    && let Some(declaration) = w.declaration.clone()
                    && let Ok(stream) = wire::stream(declaration)
                {
                    let route = Route {
                        descriptor: stream.descriptor,
                        queue: Arc::default(),
                    };
                    self.watches
                        .lock()
                        .expect("poisoned")
                        .insert(w.watch, route);
                }
                let waiter = self
                    .pending
                    .lock()
                    .expect("poisoned")
                    .as_mut()
                    .and_then(|pending| pending.remove(&reply.id));
                if let Some(waiter) = waiter {
                    let _ = waiter.try_send(body);
                }
            }
            Some(pb::message::Body::Events(events)) => {
                let mut watches = self.watches.lock().expect("poisoned");
                let Some(route) = watches.get(&events.watch) else {
                    return;
                };
                for frame in events.frames {
                    let event = frame.body.ok_or(()).and_then(|body| {
                        wire::event(
                            body,
                            &route.descriptor,
                            frame.sequence,
                            frame.source_time_us,
                        )
                        .map_err(drop)
                    });
                    match event {
                        Ok(event) => route.queue.push(event),
                        Err(()) => {
                            route.queue.end(Some(Error::malformed()));
                            watches.remove(&events.watch);
                            return;
                        }
                    }
                }
            }
            Some(pb::message::Body::End(end)) => {
                if let Some(route) = self.watches.lock().expect("poisoned").remove(&end.watch) {
                    route.queue.end(end.error.map(Error::from));
                }
            }
            None => {}
        }
    }

    /// Fail every waiting request and end every watch.
    fn close(&self) {
        drop(self.pending.lock().expect("poisoned").take());
        for (_, route) in self.watches.lock().expect("poisoned").drain() {
            route.queue.end(Some(Error::lost()));
        }
    }
}

struct Inner {
    out: mpsc::Sender<pb::Request>,
    shared: Arc<Shared>,
    next: AtomicU64,
    instance: Uuid,
    build: String,
}

impl Inner {
    fn request(&self, body: request::Body) -> pb::Request {
        pb::Request {
            id: self.next.fetch_add(1, Ordering::Relaxed),
            body: Some(body),
        }
    }

    fn call(&self, body: request::Body) -> Result<reply::Body, Error> {
        let mutating = matches!(
            body,
            request::Body::Invoke(_)
                | request::Body::Write(_)
                | request::Body::Replace(_)
                | request::Body::StartRecording(_)
                | request::Body::LinkedRecording(_)
                | request::Body::StopRecording(_)
                | request::Body::ControlBoard(_)
                | request::Body::FlashBoard(_)
        );
        let request = self.request(body);
        if request.encoded_len() > frame::MAX_REQUEST {
            return Err(Error::invalid("request too large"));
        }
        let (waiter, reply) = std::sync::mpsc::sync_channel(1);
        self.shared
            .pending
            .lock()
            .expect("poisoned")
            .as_mut()
            .ok_or_else(Error::lost)?
            .insert(request.id, waiter);
        let id = request.id;
        if let Err(error) = self.out.try_send(request) {
            if let Some(pending) = self.shared.pending.lock().expect("poisoned").as_mut() {
                pending.remove(&id);
            }
            return Err(match error {
                mpsc::error::TrySendError::Closed(_) => Error::lost(),
                mpsc::error::TrySendError::Full(_) => busy(),
            });
        }
        match reply.recv() {
            Ok(reply::Body::Error(failure))
                if mutating
                    && matches!(failure.code.as_str(), "internal_error" | "invalid_message") =>
            {
                Err(Error::uncertain())
            }
            Ok(reply::Body::Error(failure)) => Err(failure.into()),
            Err(_) if mutating => Err(Error::uncertain()),
            Ok(body) => Ok(body),
            // The connection thread dropped the waiter when the stream closed.
            Err(_) => Err(Error::lost()),
        }
    }

    // Claim capacity before asking the daemon for a resource. Drop cannot
    // wait for capacity, even if the application drops a handle on Tokio.
    fn reserve_release(&self) -> Result<mpsc::OwnedPermit<pb::Request>, Error> {
        self.out
            .clone()
            .try_reserve_owned()
            .map_err(|error| match error {
                mpsc::error::TrySendError::Closed(_) => Error::lost(),
                mpsc::error::TrySendError::Full(_) => busy(),
            })
    }
}

fn busy() -> Error {
    Error::new("busy", "daemon request queue is full")
}

struct Release {
    permit: Option<mpsc::OwnedPermit<pb::Request>>,
    request: pb::Request,
}

impl Release {
    fn new(permit: mpsc::OwnedPermit<pb::Request>, request: pb::Request) -> Self {
        Self {
            permit: Some(permit),
            request,
        }
    }
}

impl Drop for Release {
    fn drop(&mut self) {
        if let Some(permit) = self.permit.take() {
            permit.send(std::mem::take(&mut self.request));
        }
    }
}

/// A connection to a daemon. Clones share it. The connection closes when the
/// last clone, session and watch have dropped.
///
/// Every call blocks the calling thread. Do not call from a Tokio worker.
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("instance", &self.inner.instance)
            .finish_non_exhaustive()
    }
}

impl Client {
    /// Connect to a running daemon. Returns `None` if nothing listens.
    ///
    /// # Errors
    /// Reports a daemon that speaks another protocol version, by its build,
    /// and any failure of the local endpoint checks.
    pub fn connect(endpoint: &Endpoint) -> Result<Option<Self>, Error> {
        let name = endpoint.name().to_owned();
        Self::start(move || async move { endpoint::connect(&name).await })
    }

    /// Connect, calling `start` once to launch a daemon if none listens.
    ///
    /// # Errors
    /// As [`Self::connect`], and `daemon_unavailable` if the launch fails or
    /// the new daemon does not listen in time.
    pub fn connect_or_start(
        endpoint: &Endpoint,
        start: impl FnOnce() -> io::Result<()>,
    ) -> Result<Self, Error> {
        let unavailable = |reason: String| Error::new("daemon_unavailable", reason);
        if let Some(client) = Self::connect(endpoint)? {
            return Ok(client);
        }
        start().map_err(|e| unavailable(format!("could not start the daemon: {e}")))?;
        let deadline = Instant::now() + START_TIMEOUT;
        loop {
            if let Some(client) = Self::connect(endpoint)? {
                return Ok(client);
            }
            if Instant::now() >= deadline {
                return Err(unavailable("the daemon did not start listening".into()));
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Speak the protocol over an established stream, such as an in-memory pipe.
    ///
    /// # Errors
    /// Reports a closed stream and a daemon that speaks another protocol version.
    pub fn over<S>(stream: S) -> Result<Self, Error>
    where
        S: AsyncRead + AsyncWrite + Send + 'static,
    {
        Self::start(move || async move { Ok(stream) })?.ok_or_else(Error::lost)
    }

    fn start<S, F, Fut>(connect: F) -> Result<Option<Self>, Error>
    where
        S: AsyncRead + AsyncWrite + Send + 'static,
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = io::Result<S>>,
    {
        let unavailable = |e: io::Error| Error::new("daemon_unavailable", e.to_string());
        let (ready, started) = std::sync::mpsc::sync_channel(1);
        let (out, mut requests) = mpsc::channel::<pb::Request>(REQUEST_QUEUE);
        let shared = Arc::new(Shared {
            pending: Mutex::new(Some(HashMap::new())),
            ..Default::default()
        });
        let background = Arc::clone(&shared);
        thread::Builder::new()
            .name("verlet-daemon-client".into())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(e) => {
                        let _ = ready.send(Err(e));
                        return;
                    }
                };
                runtime.block_on(async move {
                    let stream = match connect().await {
                        Ok(stream) => stream,
                        Err(e) => {
                            let _ = ready.send(Err(e));
                            return;
                        }
                    };
                    let (mut reader, mut writer) = tokio::io::split(stream);
                    let hello = pb::Hello {
                        protocol: PROTOCOL.into(),
                        build: BUILD.into(),
                    };
                    let welcome = tokio::time::timeout(HELLO_TIMEOUT, async {
                        frame::write(&mut writer, &hello, frame::MAX_REQUEST).await?;
                        frame::read::<pb::Welcome>(&mut reader, 1024).await
                    })
                    .await;
                    let welcome = match welcome {
                        Ok(Ok(Some(welcome))) => Ok(welcome),
                        // A daemon that is exiting closes without an answer.
                        Ok(Ok(None)) => Err(io::ErrorKind::UnexpectedEof.into()),
                        Ok(Err(e)) => Err(e),
                        Err(_) => Err(io::ErrorKind::TimedOut.into()),
                    };
                    let connected = welcome.is_ok();
                    let _ = ready.send(welcome);
                    if !connected {
                        return;
                    }
                    let reads = async {
                        while let Ok(Some(message)) =
                            frame::read::<pb::Message>(&mut reader, frame::MAX_MESSAGE).await
                        {
                            background.deliver(message);
                        }
                    };
                    let writes = async {
                        // Ends when the last handle drops its sender.
                        while let Some(request) = requests.recv().await {
                            if frame::write(&mut writer, &request, frame::MAX_REQUEST)
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                    };
                    tokio::select! {
                        () = background.disconnect.notified()=>{}
                        () = reads => {}
                        () = writes => {}
                    }
                    background.close();
                });
            })
            .map_err(unavailable)?;
        let welcome = match started.recv() {
            Ok(Ok(welcome)) => welcome,
            Ok(Err(e)) => {
                use io::ErrorKind as K;
                return match e.kind() {
                    K::NotFound
                    | K::ConnectionRefused
                    | K::ConnectionReset
                    | K::BrokenPipe
                    | K::UnexpectedEof => Ok(None),
                    _ => Err(unavailable(e)),
                };
            }
            Err(_) => return Err(Error::lost()),
        };
        if welcome.protocol != PROTOCOL {
            return Err(Error::new(
                "version_mismatch",
                format!(
                    "the running daemon is build {} and speaks {}, this client speaks {PROTOCOL}",
                    welcome.build, welcome.protocol
                ),
            ));
        }
        Ok(Some(Self {
            inner: Arc::new(Inner {
                out,
                shared,
                next: AtomicU64::new(1),
                instance: welcome.instance.parse().map_err(|_| Error::malformed())?,
                build: welcome.build,
            }),
        }))
    }

    /// Close this connection even if views retain handles or parameter snapshots.
    /// This interrupts all clones and releases non-kept attachments on the server.
    /// An in-flight write may already have reached its target.
    pub fn disconnect(&self) {
        self.inner.shared.disconnect.notify_one();
        self.inner.shared.close();
    }

    /// Identity of the daemon start this connection reached.
    pub fn instance(&self) -> Uuid {
        self.inner.instance
    }

    /// Build version the daemon reported.
    pub fn build(&self) -> &str {
        &self.inner.build
    }

    /// List the sessions this connection may open, in attachment order.
    ///
    /// # Errors
    /// Reports a closed connection.
    pub fn sessions(&self) -> Result<Vec<SessionSummary>, Error> {
        let reply::Body::Sessions(list) =
            self.inner.call(request::Body::Sessions(pb::Sessions {}))?
        else {
            return Err(Error::malformed());
        };
        list.sessions
            .into_iter()
            .map(|s| {
                Ok(SessionSummary {
                    id: convert::session_id(s.session).map_err(|_| Error::malformed())?,
                    target: convert::parse_target(s.target)?,
                    state: s.state.parse().map_err(|_| Error::malformed())?,
                    access: s.access.parse().map_err(|_| Error::malformed())?,
                    keep: s.keep,
                })
            })
            .collect()
    }

    /// Open a device and publish its session. This connection becomes the
    /// administrator. Without `keep`, the session ends with this connection.
    ///
    /// # Errors
    /// Reports invalid declarations, a busy probe and device failures with
    /// the codes of the in-process runtime. `keep` requires user access.
    pub fn attach(&self, target: Attach, access: Access, keep: bool) -> Result<Attached, Error> {
        self.attach_inner(target, access, keep, None)
    }

    /// Attach an SWD target with an RTT console. Reading it may advance
    /// target read offsets. No bytes are drained until a client polls.
    ///
    /// # Errors
    /// Rejects non-probe targets, invalid addresses and failed attachments.
    pub fn attach_rtt(
        &self,
        target: Attach,
        access: Access,
        keep: bool,
        address: u64,
    ) -> Result<Attached, Error> {
        self.attach_inner(target, access, keep, Some(address))
    }

    fn attach_inner(
        &self,
        target: Attach,
        access: Access,
        keep: bool,
        rtt: Option<u64>,
    ) -> Result<Attached, Error> {
        let serial = match target {
            Attach::Serial { .. } => Some(verlet_core::Interface::Runtime),
            Attach::SerialConsole { .. } => Some(verlet_core::Interface::Console),
            _ => None,
        };
        let profile = matches!(target, Attach::MockProfile(_));
        let target = match target {
            Attach::MockProfile(toml) => pb::attach::Target::MockProfile(pb::MockProfile { toml }),
            Attach::Tuning => pb::attach::Target::Mock(pb::Mock {
                name: "pi-demo".into(),
            }),
            Attach::Demo => pb::attach::Target::Mock(pb::Mock {
                name: "demo".into(),
            }),
            Attach::Swd(s) => {
                pb::attach::Target::Swd(convert::swd(&s, convert::signals(&s.signals), vec![]))
            }
            Attach::Identified(s, id) => {
                let mut wire = convert::swd(&s, vec![], vec![]);
                wire.identified = Some(convert::identified(&s.signals, id));
                pb::attach::Target::Swd(wire)
            }
            Attach::Sdk(s, stm32) => {
                let mut wire = convert::swd(&s, vec![], convert::sdk_signals(&s.signals));
                wire.stm32 = convert::stm32(&stm32);
                pb::attach::Target::Swd(wire)
            }
            Attach::Serial { target, path, baud }
            | Attach::SerialConsole { target, path, baud } => {
                let port = pb::Serial {
                    target: target.to_string(),
                    path,
                    baud,
                };
                // Refuse here what the daemon would refuse, before it starts.
                convert::serial(&port)?;
                if serial == Some(verlet_core::Interface::Console) {
                    pb::attach::Target::SerialConsole(port)
                } else {
                    pb::attach::Target::Serial(port)
                }
            }
        };
        let target = if let Some(address) = rtt {
            let pb::attach::Target::Swd(swd) = target else {
                return Err(Error::invalid("RTT requires an SWD probe"));
            };
            pb::attach::Target::Rtt(pb::RttProbe {
                swd: Some(swd),
                address,
            })
        } else {
            target
        };
        let attach = pb::Attach {
            access: access.to_string(),
            keep,
            target: Some(target),
        };
        let reply = match self.inner.call(request::Body::Attach(attach)) {
            Err(e)
                if rtt.is_some()
                    && e.code() == "invalid_request"
                    && e.message() == "missing target" =>
            {
                return Err(Error::new(
                    "unsupported_target",
                    "the running daemon lacks RTT support. Stop it and retry",
                ));
            }
            Err(e)
                if profile && e.code() == "invalid_request" && e.message() == "missing target" =>
            {
                return Err(Error::new(
                    "unsupported_target",
                    "the running daemon lacks mock profiles. Stop it and retry",
                ));
            }
            // A daemon from before serial attachments decodes no target.
            Err(e)
                if serial.is_some()
                    && e.code() == "invalid_request"
                    && e.message() == "missing target" =>
            {
                return Err(self.no_serial());
            }
            other => other?,
        };
        let reply::Body::Attached(attached) = reply else {
            return Err(Error::malformed());
        };
        let attached = Attached {
            id: convert::session_id(attached.session).map_err(|_| Error::malformed())?,
            token: Token(attached.token.try_into().map_err(|_| Error::malformed())?),
            target: convert::parse_target(attached.target)?,
        };
        // Never hand out a session that reached the board another way.
        if let Some(interface) = serial
            && (attached.target.connection.device != verlet_core::Device::Serial
                || attached.target.connection.interface != interface)
        {
            let _ = self.detach(attached.id);
            return Err(self.no_serial());
        }
        Ok(attached)
    }

    fn no_serial(&self) -> Error {
        Error::new(
            "unsupported_target",
            format!(
                "the running daemon is build {} and cannot attach the requested serial interface. Stop it and retry",
                self.inner.build
            ),
        )
    }

    /// Close an attachment for every client. Only its administrator can, or
    /// any connection for a kept user session.
    ///
    /// # Errors
    /// Returns `unknown_session`, `permission_denied` or `busy` during a board
    /// change. A recording error or `session_closing` means the session ended,
    /// but a file failed to finish or the worker still holds the device.
    pub fn detach(&self, id: SessionId) -> Result<(), Error> {
        let detach = pb::Detach {
            session: Some(convert::session_ref(id)),
            token: Vec::new(),
        };
        match self.inner.call(request::Body::Detach(detach))? {
            reply::Body::Done(_) => Ok(()),
            _ => Err(Error::malformed()),
        }
    }

    /// Join a session that this connection attached or that has user access.
    ///
    /// # Errors
    /// Returns `unknown_session` for a private, retired or foreign ID.
    pub fn open(&self, id: SessionId) -> Result<Session, Error> {
        self.open_inner(id, Vec::new())
    }

    /// Join a private session that another connection attached.
    ///
    /// # Errors
    /// Returns `unknown_session` if the token does not match.
    pub fn open_with(&self, id: SessionId, token: Token) -> Result<Session, Error> {
        self.open_inner(id, token.0.to_vec())
    }

    fn open_inner(&self, id: SessionId, token: Vec<u8>) -> Result<Session, Error> {
        let open = pb::Open {
            session: Some(convert::session_ref(id)),
            token,
        };
        let permit = self.inner.reserve_release()?;
        let reply::Body::Opened(opened) = self.inner.call(request::Body::Open(open))? else {
            return Err(Error::malformed());
        };
        // From here the handle closes on drop, including on a failed catalog.
        let release = Release::new(
            permit,
            self.inner.request(request::Body::Close(pb::Close {
                handle: opened.handle,
            })),
        );
        let mut session = Session {
            _release: Arc::new(release),
            inner: Arc::clone(&self.inner),
            id,
            handle: opened.handle,
            target: convert::parse_target(opened.target)?,
            entries: Arc::from([]),
            probe: None,
            can: None,
        };
        let mut entries = Vec::new();
        let mut offset = 0;
        loop {
            let request = pb::GetCatalog {
                handle: session.handle,
                offset: Some(offset),
                include_can: offset == 0,
            };
            let reply::Body::Catalog(page) = self.inner.call(request::Body::Catalog(request))?
            else {
                return Err(Error::malformed());
            };
            let next = catalog_next(offset, &page)?;
            if let Some(chip) = page.chip.filter(|_| offset == 0) {
                session.probe = Some((chip, convert::parse_stm32(page.stm32)));
            }
            if let Some(can) = page.can.filter(|_| offset == 0) {
                session.can = Some(convert::parse_can(can)?);
            }
            for row in page.capabilities {
                let (capability, bindings) = convert::parse_capability(row)?;
                entries.push(Entry {
                    capability,
                    bindings,
                });
            }
            let Some(next) = next else {
                break;
            };
            offset = next;
        }
        session.entries = entries.into();
        Ok(session)
    }
}

fn catalog_next(offset: u32, page: &pb::Catalog) -> Result<Option<u32>, Error> {
    // Only probe catalogs can grow across requests. Reject a non-progressing,
    // inconsistent or unbounded sequence of continuation offsets.
    if let Some(next) = page.next
        && (next <= offset
            || (next - offset) as usize != page.capabilities.len()
            || next as usize >= verlet_core::probe::MAX_PROBE_SIGNALS)
    {
        return Err(Error::malformed());
    }
    Ok(page.next)
}

#[test]
fn catalog_pages_require_a_bounded_forward_step() {
    let mut page = pb::Catalog {
        next: Some(0),
        ..pb::Catalog::default()
    };
    assert!(catalog_next(0, &page).is_err());
    page.capabilities.push(pb::Capability::default());
    assert!(catalog_next(1, &page).is_err());
    page.next = Some(2);
    assert!(catalog_next(0, &page).is_err());
    assert_eq!(catalog_next(1, &page).unwrap(), Some(2));
    let max = verlet_core::probe::MAX_PROBE_SIGNALS as u32;
    page.next = Some(max);
    assert!(catalog_next(max - 1, &page).is_err());
}

struct Entry {
    capability: Capability,
    bindings: Vec<Binding>,
}

fn locate(
    entries: &[Entry],
    capability: &str,
    binding: &str,
    operation: Operation,
) -> Result<(usize, usize), Error> {
    let entry = entries
        .iter()
        .position(|e| e.capability.id.as_str() == capability)
        .ok_or_else(Error::malformed)?;
    let binding = entries[entry]
        .bindings
        .iter()
        .position(|b| b.operation == operation && b.id.as_str() == binding)
        .ok_or_else(Error::malformed)?;
    Ok((entry, binding))
}

/// Cached data from the session owner. Every field is absent for a demo.
#[derive(Clone, Debug)]
pub struct SessionStatus {
    /// Control block selected by the owner, if RTT was enabled.
    pub rtt_address: Option<u64>,
    /// Transfer statistics and actual clock.
    pub probe: Option<verlet_core::probe::ProbeDiagnostics>,
    /// Most recent identity check.
    pub firmware: Option<verlet_core::probe::FirmwareStatus>,
    /// Identity and counters of a firmware link. Absent for other sessions.
    pub link: Option<verlet_core::link::Status>,
    /// RTT channel observations and trace occupancy. `None` from a daemon
    /// that predates the session map.
    pub observations: Option<Observations>,
}

/// Owner facts for the session map that the other status fields lack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observations {
    /// Baud when the worker owns a receive-only port.
    pub serial_baud: Option<u32>,
    /// Present for an SWD attachment, whether or not RTT is enabled.
    pub rtt: Option<verlet_core::RttAccess>,
    /// Present for an attachment with a task trace reader.
    pub trace: Option<verlet_core::TraceAccess>,
}

impl SessionStatus {
    /// The session actions of `target` as of this status. Uses cached
    /// data only, so a view can call it while rendering.
    ///
    /// An older daemon reports no observations. An RTT address then
    /// still proves that RTT is on, and its absence proves nothing, so
    /// the RTT action is omitted. Channel and profiler checks stay unknown.
    pub fn actions(&self, target: &verlet_core::Target) -> Vec<verlet_core::SessionAction> {
        self.catalog_actions(target, 0)
    }

    fn catalog_actions(
        &self,
        target: &verlet_core::Target,
        can_sources: usize,
    ) -> Vec<verlet_core::SessionAction> {
        use verlet_core::{Device, RttAccess, SessionFacts, TraceAccess, Transport};
        let route = target.connection;
        let (rtt, trace) = match &self.observations {
            Some(seen) => (seen.rtt.clone(), seen.trace),
            None => (
                self.rtt_address
                    .filter(|_| route.transport == Transport::Swd)
                    .map(|_| RttAccess::unchecked()),
                (route.device == Device::Serial
                    && route.interface == verlet_core::Interface::Runtime)
                    .then(TraceAccess::default),
            ),
        };
        let mut facts = SessionFacts {
            can_sources,
            serial_baud: self.observations.as_ref().and_then(|o| o.serial_baud),
            rtt,
            trace,
            probe: self.probe.is_some(),
            link: self.link.is_some(),
            ..SessionFacts::default()
        };
        if let Some(firmware) = &self.firmware {
            facts.monitor(firmware.health);
        }
        facts.actions()
    }
}

/// One catalog snapshot of a daemon session. Dropping it leaves its watches
/// and the attachment running.
pub struct Session {
    _release: Arc<Release>,
    inner: Arc<Inner>,
    id: SessionId,
    handle: u64,
    target: verlet_core::Target,
    entries: Arc<[Entry]>,
    probe: Option<(String, verlet_core::stm32::Associations)>,
    can: Option<verlet_core::can::Observers>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl Session {
    /// The attachment this handle opened.
    pub fn id(&self) -> SessionId {
        self.id
    }

    /// Target and route.
    pub fn target(&self) -> &verlet_core::Target {
        &self.target
    }

    /// Capabilities with their live bindings, as at open.
    pub fn discovery(&self) -> impl Iterator<Item = (&Capability, &[Binding])> {
        self.entries
            .iter()
            .map(|e| (&e.capability, e.bindings.as_slice()))
    }

    /// The exact chip of a probe session, or the chip that a mock stands for.
    /// `None` for other sessions and from a daemon that does not report it.
    pub fn chip(&self) -> Option<&str> {
        Some(&self.probe.as_ref()?.0)
    }

    /// STM32 peripherals declared by the attached image or mock, as the daemon
    /// checked them. `None` whenever [`chip`](Self::chip) is.
    pub fn stm32(&self) -> Option<&verlet_core::stm32::Associations> {
        Some(&self.probe.as_ref()?.1)
    }

    /// The CAN observers of the attached image, as the daemon checked them.
    /// `None` for a session without a probe and from a daemon that does not
    /// report them.
    pub fn can(&self) -> Option<&verlet_core::can::Observers> {
        self.can.as_ref()
    }

    /// Combine cached status and the histories declared by this handle.
    pub fn actions(&self, status: &SessionStatus) -> Vec<verlet_core::SessionAction> {
        status.catalog_actions(self.target(), self.can().map_or(0, |o| o.observers().len()))
    }

    /// The catalog of this handle with the actions of its attachment.
    /// One status request reaches the daemon. Nothing reaches the target,
    /// no reader starts and no cursor moves.
    ///
    /// # Errors
    /// Reports a closed session or transport failure.
    pub fn capability_map(
        &self,
    ) -> Result<verlet_core::SessionMap<'_, impl Iterator<Item = (&Capability, &[Binding])>>, Error>
    {
        let actions = self.actions(&self.status()?);
        Ok(verlet_core::SessionMap {
            target: &self.target,
            capabilities: self.discovery(),
            actions,
        })
    }

    /// Atomically append read-only RAM declarations. Existing handles retain
    /// their catalog. Reopen this session to discover the new signals.
    ///
    /// # Errors
    /// Rejects non-probe sessions, conflicting IDs and invalid memory layouts.
    pub fn add_probe_signals(&self, signals: &[MemorySignal]) -> Result<(), Error> {
        self.add_memory(signals, None)
    }

    /// Add read-only signals, requiring the specified firmware if present.
    ///
    /// # Errors
    /// Rejects a mismatched identity or invalid memory layout.
    pub fn add_memory(
        &self,
        signals: &[MemorySignal],
        identity: Option<verlet_core::Identity>,
    ) -> Result<(), Error> {
        let req = pb::AddProbeSignals {
            handle: self.handle,
            signals: if identity.is_some() {
                vec![]
            } else {
                convert::signals(signals)
            },
            identified: identity.map(|id| convert::identified(signals, id)),
        };
        let reply::Body::Done(_) = self.inner.call(request::Body::AddProbeSignals(req))? else {
            return Err(Error::malformed());
        };
        Ok(())
    }

    /// Read an RTT up channel. Start at cursor zero, then request the
    /// returned offset plus byte count. A jump in offset indicates lost history.
    ///
    /// # Errors
    /// Requires an RTT-enabled SWD session, a valid channel and a live device.
    pub fn read_rtt(
        &self,
        channel: u32,
        cursor: u64,
    ) -> Result<verlet_core::probe::RttChunk, Error> {
        let req = pb::ReadRtt {
            handle: self.handle,
            channel,
            cursor,
        };
        let reply::Body::Rtt(chunk) = self.inner.call(request::Body::ReadRtt(req))? else {
            return Err(Error::malformed());
        };
        Self::console_chunk(chunk, cursor, verlet_core::RTT_MAX_DRAIN_BYTES)
    }

    /// Read the serial console history from an absolute byte cursor.
    ///
    /// # Errors
    /// Reports an incorrect session type, future cursor or closed connection.
    pub fn read_serial(&self, cursor: u64) -> Result<verlet_core::ConsoleChunk, Error> {
        let req = pb::ReadSerial {
            handle: self.handle,
            cursor,
        };
        let reply::Body::Serial(chunk) = self.inner.call(request::Body::ReadSerial(req))? else {
            return Err(Error::malformed());
        };
        Self::console_chunk(chunk, cursor, verlet_core::SERIAL_CHUNK_BYTES)
    }

    fn console_chunk(
        chunk: pb::ConsoleChunk,
        cursor: u64,
        limit: usize,
    ) -> Result<verlet_core::ConsoleChunk, Error> {
        if chunk.offset < cursor
            || chunk.data.len() > limit
            || chunk.offset.checked_add(chunk.data.len() as u64).is_none()
        {
            return Err(Error::malformed());
        }
        Ok(verlet_core::ConsoleChunk {
            offset: chunk.offset,
            bytes: chunk.data,
        })
    }

    /// Read the counters of one CAN observer. This copies no frame and moves
    /// no reader.
    ///
    /// # Errors
    /// Requires an observer from [`can`](Self::can). Reports firmware that
    /// has not initialized it and transfer failures.
    pub fn read_can_stats(&self, id: &CapabilityId) -> Result<verlet_core::can::Stats, Error> {
        self.can_observer(id)?;
        let req = pb::ReadCanStats {
            handle: self.handle,
            observer: id.to_string(),
        };
        let reply::Body::CanStats(stats) = self.inner.call(request::Body::ReadCanStats(req))?
        else {
            return Err(Error::malformed());
        };
        convert::parse_can_stats(stats)
    }

    /// Read up to `limit` events of one CAN observer. Start without a cursor
    /// to get everything retained, then pass
    /// [`Batch::next`](verlet_core::can::Batch::next). All connections share
    /// the frames that the daemon copied, and each keeps its own cursor.
    ///
    /// # Errors
    /// Requires an observer from [`can`](Self::can), a limit from 1 to 256
    /// and a cursor from this attachment. The cursor stays valid after a
    /// failed read.
    pub fn read_can(
        &self,
        id: &CapabilityId,
        cursor: Option<u64>,
        limit: usize,
    ) -> Result<verlet_core::can::Batch, Error> {
        let observer = self.can_observer(id)?;
        let req = pb::ReadCan {
            handle: self.handle,
            observer: id.to_string(),
            cursor,
            // The daemon refuses anything above the limit alike.
            limit: limit.try_into().unwrap_or(u32::MAX),
        };
        let reply::Body::Can(batch) = self.inner.call(request::Body::ReadCan(req))? else {
            return Err(Error::malformed());
        };
        convert::parse_can_batch(batch, observer, cursor, limit)
    }

    fn can_observer(&self, id: &CapabilityId) -> Result<&verlet_core::can::Observer, Error> {
        self.can()
            .and_then(|can| can.get(id))
            .ok_or_else(|| verlet_core::Error::UnknownCapability(id.clone()).into())
    }

    /// Fetch cached health and diagnostics without touching the target.
    ///
    /// # Errors
    /// Reports a closed session or transport failure.
    pub fn status(&self) -> Result<SessionStatus, Error> {
        let reply::Body::Status(s) =
            self.inner.call(request::Body::Status(pb::GetDiagnostics {
                handle: self.handle,
            }))?
        else {
            return Err(Error::malformed());
        };
        convert::parse_session_status(s)
    }

    /// Read passive probe diagnostics from the process holding the session.
    ///
    /// # Errors
    /// Returns an error for non-SWD sessions or a failed service request.
    pub fn probe_diagnostics(&self) -> Result<verlet_core::probe::ProbeDiagnostics, Error> {
        let request = pb::GetDiagnostics {
            handle: self.handle,
        };
        let reply::Body::Diagnostics(stats) =
            self.inner.call(request::Body::Diagnostics(request))?
        else {
            return Err(Error::malformed());
        };
        convert::parse_diagnostics(stats)
    }

    /// Read one observation.
    ///
    /// # Errors
    /// Reports the lookup, binding and source failures of a core read.
    pub fn read(&self, id: &CapabilityId) -> Result<Observation, Error> {
        self.read_selected(id, &[])
    }

    /// Read one field or element of an observation.
    ///
    /// # Errors
    /// As [`Self::read`], and `invalid_selection` or `element_absent`.
    pub fn read_selected(
        &self,
        id: &CapabilityId,
        selection: &[Selector],
    ) -> Result<Observation, Error> {
        let read = pb::Read {
            handle: self.handle,
            capability: id.to_string(),
            selection: wire::select(selection),
        };
        let mut readings = self.readings(request::Body::Read(read))?;
        match (readings.pop(), readings.is_empty()) {
            (Some(reading), true) => Ok(reading),
            _ => Err(Error::malformed()),
        }
    }

    /// Read independent values in caller order. A probe may fetch them in
    /// one transfer with one timestamp.
    ///
    /// # Errors
    /// An error discards the whole group.
    pub fn read_many(&self, ids: &[CapabilityId]) -> Result<Vec<Observation>, Error> {
        let read = pb::ReadMany {
            handle: self.handle,
            capabilities: ids.iter().map(ToString::to_string).collect(),
        };
        let readings = self.readings(request::Body::ReadMany(read))?;
        if readings.len() != ids.len() {
            return Err(Error::malformed());
        }
        Ok(readings)
    }

    fn readings(&self, body: request::Body) -> Result<Vec<Observation>, Error> {
        let reply::Body::Readings(readings) = self.inner.call(body)? else {
            return Err(Error::malformed());
        };
        readings
            .items
            .into_iter()
            .map(|r| {
                let (entry, binding) =
                    locate(&self.entries, &r.capability, &r.binding, Operation::Read)?;
                let descriptor = wire::descriptor(r.output.ok_or_else(Error::malformed)?)?;
                Ok(Observation {
                    entries: Arc::clone(&self.entries),
                    entry,
                    binding,
                    selection: wire::selection(r.selection)?,
                    source: r.source.parse().map_err(|_| Error::malformed())?,
                    clock: wire::clock(&r.clock)?,
                    time_us: r.time_us,
                    value: wire::decode(r.value.ok_or_else(Error::malformed)?, &descriptor)?,
                    descriptor,
                })
            })
            .collect()
    }

    /// Start a watch. Compatible watches from any client share one source
    /// subscription in the daemon.
    ///
    /// # Errors
    /// Reports the route, rate, clock and selection failures of a core watch.
    pub fn watch_with(
        &self,
        id: &CapabilityId,
        selection: &[Selector],
        options: WatchOptions,
    ) -> Result<Watch, Error> {
        let watch = pb::Watch {
            handle: self.handle,
            capability: id.to_string(),
            selection: wire::select(selection),
            rate_hz: options.rate_hz,
            binding: options.binding.map(|b| b.to_string()),
            clock: options.clock.map(|c| c.to_string()),
        };
        let permit = self.inner.reserve_release()?;
        let reply::Body::Watching(watching) = self.inner.call(request::Body::Watch(watch))? else {
            return Err(Error::malformed());
        };
        let number = watching.watch;
        let release = Release::new(
            permit,
            self.inner
                .request(request::Body::Unwatch(pb::Unwatch { watch: number })),
        );
        let stop = || {
            self.inner
                .shared
                .watches
                .lock()
                .expect("poisoned")
                .remove(&number);
            Error::malformed()
        };
        let stream = watching
            .declaration
            .and_then(|d| wire::stream(d).ok())
            .ok_or_else(stop)?;
        let located = locate(
            &self.entries,
            stream.id.as_str(),
            stream.binding.as_str(),
            Operation::Subscribe,
        );
        let queue = self
            .inner
            .shared
            .watches
            .lock()
            .expect("poisoned")
            .get(&number)
            .map(|route| Arc::clone(&route.queue));
        let (Ok((entry, binding)), Some(queue)) = (located, queue) else {
            return Err(stop());
        };
        Ok(Watch {
            _release: release,
            inner: Arc::clone(&self.inner),
            number,
            entries: Arc::clone(&self.entries),
            entry,
            binding,
            stream,
            queue,
        })
    }
}

/// One read, with the catalog entries it refers to.
pub struct Observation {
    entries: Arc<[Entry]>,
    entry: usize,
    binding: usize,
    descriptor: Descriptor,
    selection: Vec<Selector>,
    source: Source,
    clock: ClockSource,
    time_us: u64,
    value: Value,
}

impl std::fmt::Debug for Observation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Observation")
            .field("capability", &self.entries[self.entry].capability.id)
            .field("selection", &self.selection)
            .field("clock", &self.clock)
            .field("time_us", &self.time_us)
            .field("value", &self.value)
            .finish_non_exhaustive()
    }
}

impl Observation {
    /// The same view that a core read returns.
    pub fn reading(&self) -> Reading<'_> {
        let entry = &self.entries[self.entry];
        Reading {
            capability: &entry.capability,
            descriptor: &self.descriptor,
            selection: self.selection.clone(),
            binding: &entry.bindings[self.binding],
            source: self.source,
            clock: self.clock,
            time_us: self.time_us,
            value: self.value.clone(),
        }
    }
}

/// How many observation slots an event covers. Sequence numbers count slots.
fn span(event: &WatchEvent) -> (u64, u64, u64) {
    match event {
        WatchEvent::Sample(s) => (s.sequence, s.time_us, 1),
        WatchEvent::Gap {
            sequence,
            time_us,
            count,
            ..
        } => (*sequence, *time_us, *count),
    }
}

#[derive(Default)]
struct Pending {
    events: VecDeque<WatchEvent>,
    /// First sequence, its time and the slot count of events dropped since
    /// the queue filled.
    lost: Option<(u64, u64, u64)>,
    /// Set once. The error is taken by the first reader to reach it.
    end: Option<Option<Error>>,
}

impl Pending {
    fn report_loss(&mut self) {
        if let Some((sequence, time_us, count)) = self.lost.take() {
            self.events.push_back(WatchEvent::Gap {
                sequence,
                time_us,
                count,
                reason: GapReason::BufferOverrun,
            });
        }
    }
}

#[derive(Default)]
struct Queue {
    state: Mutex<Pending>,
    ready: Condvar,
}

impl Queue {
    /// Never blocks. A full queue turns further events into one pending gap.
    fn push(&self, event: WatchEvent) {
        let mut state = self.state.lock().expect("poisoned");
        // Keep room for the gap that reports a loss, and the event after it.
        if state.events.len() + 2 > WATCH_QUEUE {
            let (sequence, time_us, count) = span(&event);
            let lost = state.lost.get_or_insert((sequence, time_us, 0));
            lost.2 += count;
            return;
        }
        state.report_loss();
        state.events.push_back(event);
        self.ready.notify_all();
    }

    fn end(&self, error: Option<Error>) {
        let mut state = self.state.lock().expect("poisoned");
        if state.end.is_none() {
            state.report_loss();
            state.end = Some(error);
        }
        self.ready.notify_all();
    }

    fn recv(&self, timeout: Duration) -> Result<Receive, Error> {
        let deadline = Instant::now().checked_add(timeout);
        let mut state = self.state.lock().expect("poisoned");
        loop {
            if let Some(event) = state.events.pop_front() {
                return Ok(Receive::Event(event));
            }
            if let Some(end) = &mut state.end {
                return end.take().map_or(Ok(Receive::Closed), Err);
            }
            let left = deadline.map_or(Duration::MAX, |d| {
                d.saturating_duration_since(Instant::now())
            });
            if left.is_zero() {
                return Ok(Receive::TimedOut);
            }
            state = self
                .ready
                .wait_timeout(state, left.min(Duration::from_secs(3600)))
                .expect("poisoned")
                .0;
        }
    }
}

/// One reader of a daemon subscription, with the cursor semantics of a core watch.
pub struct Watch {
    _release: Release,
    inner: Arc<Inner>,
    number: u64,
    entries: Arc<[Entry]>,
    entry: usize,
    binding: usize,
    stream: verlet_wire::Stream,
    queue: Arc<Queue>,
}

impl std::fmt::Debug for Watch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Watch")
            .field("number", &self.number)
            .field("capability", &self.capability().id)
            .field("rate_hz", &self.rate_hz())
            .finish_non_exhaustive()
    }
}

impl Watch {
    /// The watched capability.
    pub fn capability(&self) -> &Capability {
        &self.entries[self.entry].capability
    }

    /// Type and metadata of each delivered value.
    pub fn descriptor(&self) -> &Descriptor {
        &self.stream.descriptor
    }

    /// Path within the capability value.
    pub fn selection(&self) -> &[Selector] {
        &self.stream.selection
    }

    /// Provider of the observations.
    pub fn source(&self) -> Source {
        self.stream.source
    }

    /// The route the daemon resolved.
    pub fn binding(&self) -> &Binding {
        &self.entries[self.entry].bindings[self.binding]
    }

    /// Requested rate in hertz.
    pub fn rate_hz(&self) -> u32 {
        self.stream.rate_hz
    }

    /// Clock of the sample and gap timestamps.
    pub fn clock_source(&self) -> ClockSource {
        self.stream.clock
    }

    /// Whether the session polls or the provider streams.
    pub fn acquisition(&self) -> Acquisition {
        self.stream.acquisition
    }

    /// Take the next buffered event without waiting.
    ///
    /// # Errors
    /// As [`Self::recv_timeout`].
    pub fn poll(&mut self) -> Result<Option<WatchEvent>, Error> {
        match self.recv_timeout(Duration::ZERO)? {
            Receive::Event(event) => Ok(Some(event)),
            Receive::TimedOut | Receive::Closed => Ok(None),
        }
    }

    /// Wait for the next event.
    ///
    /// # Errors
    /// A terminal failure arrives once, after the buffered events. A lost
    /// daemon ends the watch with `disconnected`. Later calls return
    /// [`Receive::Closed`].
    pub fn recv_timeout(&mut self, timeout: Duration) -> Result<Receive, Error> {
        self.queue.recv(timeout)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // Events already on the wire have no route and are discarded.
        self.inner
            .shared
            .watches
            .lock()
            .expect("poisoned")
            .remove(&self.number);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use verlet_core::Sample;

    #[test]
    fn an_unrecognized_reply_completes_its_waiter() {
        let (waiter, response) = std::sync::mpsc::sync_channel(1);
        let shared = Shared {
            pending: Mutex::new(Some(HashMap::from([(41, waiter)]))),
            ..Default::default()
        };
        shared.deliver(pb::Message {
            body: Some(pb::message::Body::Reply(pb::Reply { id: 41, body: None })),
        });
        assert!(
            matches!(response.try_recv(), Ok(reply::Body::Error(e)) if e.code == Error::malformed().code())
        );
    }

    #[test]
    fn losing_a_reply_after_dispatch_reports_unknown_and_never_retries() {
        let (out, mut rx) = mpsc::channel(2);
        let inner = Inner {
            out,
            shared: Arc::new(Shared {
                pending: Mutex::new(Some(HashMap::new())),
                ..Default::default()
            }),
            next: AtomicU64::new(1),
            instance: Uuid::new_v4(),
            build: BUILD.into(),
        };
        thread::scope(|scope| {
            let call = scope.spawn(|| inner.call(request::Body::Replace(pb::Replace::default())));
            assert!(matches!(
                rx.blocking_recv().unwrap().body,
                Some(request::Body::Replace(_))
            ));
            inner.shared.close();
            assert_eq!(call.join().unwrap().unwrap_err().code(), "outcome_unknown");
            assert!(rx.try_recv().is_err());
        });
        assert_eq!(
            inner
                .call(request::Body::Write(pb::Call::default()))
                .unwrap_err()
                .code(),
            "disconnected"
        );
    }

    #[test]
    fn a_full_request_queue_still_accepts_a_handle_release() {
        let (out, mut rx) = mpsc::channel(2);
        let inner = Inner {
            out,
            shared: Arc::new(Shared {
                pending: Mutex::new(Some(HashMap::new())),
                ..Default::default()
            }),
            next: AtomicU64::new(1),
            instance: Uuid::new_v4(),
            build: BUILD.into(),
        };
        let release = Release::new(
            inner.reserve_release().unwrap(),
            inner.request(request::Body::Close(pb::Close { handle: 17 })),
        );
        inner.out.try_send(pb::Request::default()).unwrap();
        assert_eq!(
            inner
                .call(request::Body::Sessions(pb::Sessions {}))
                .unwrap_err()
                .code(),
            "busy"
        );
        assert!(
            inner
                .shared
                .pending
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .is_empty()
        );
        drop(release);
        rx.try_recv().unwrap();
        assert!(
            matches!(rx.try_recv().unwrap().body, Some(request::Body::Close(c)) if c.handle == 17)
        );
    }

    fn sample(sequence: u64) -> WatchEvent {
        WatchEvent::Sample(Sample {
            sequence,
            time_us: sequence * 10,
            value: Value::U8(0),
        })
    }

    #[test]
    fn a_reader_that_falls_behind_gets_one_gap_with_the_exact_slots() {
        let queue = Queue::default();
        let held = WATCH_QUEUE as u64 - 1;
        for n in 0..held + 5 {
            queue.push(sample(n));
        }
        // A dropped gap counts every slot it covered.
        queue.push(WatchEvent::Gap {
            sequence: held + 5,
            time_us: 0,
            count: 7,
            reason: GapReason::LatePoll,
        });
        for n in 0..held {
            assert_eq!(
                queue.recv(Duration::ZERO).unwrap(),
                Receive::Event(sample(n))
            );
        }
        assert_eq!(queue.recv(Duration::ZERO).unwrap(), Receive::TimedOut);
        queue.push(sample(held + 12));
        assert_eq!(
            queue.recv(Duration::ZERO).unwrap(),
            Receive::Event(WatchEvent::Gap {
                sequence: held,
                time_us: held * 10,
                count: 12,
                reason: GapReason::BufferOverrun,
            })
        );
        assert_eq!(
            queue.recv(Duration::ZERO).unwrap(),
            Receive::Event(sample(held + 12))
        );
    }

    #[test]
    fn the_end_follows_a_pending_gap_and_its_error_arrives_once() {
        let queue = Queue::default();
        for n in 0..WATCH_QUEUE as u64 + 1 {
            queue.push(sample(n));
        }
        queue.end(Some(Error::lost()));
        queue.end(None);
        let mut last = None;
        let error = loop {
            match queue.recv(Duration::ZERO) {
                Ok(Receive::Event(event)) => last = Some(event),
                Ok(other) => panic!("{other:?} before the terminal error"),
                Err(error) => break error,
            }
        };
        assert_eq!(error.code(), "disconnected");
        assert!(matches!(
            last,
            Some(WatchEvent::Gap {
                count: 2,
                reason: GapReason::BufferOverrun,
                ..
            })
        ));
        assert_eq!(queue.recv(Duration::ZERO).unwrap(), Receive::Closed);
    }
}
