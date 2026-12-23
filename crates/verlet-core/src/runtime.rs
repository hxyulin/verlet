//! In-process attachment ownership and client discovery.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::{Connection, Error, MockStream, MockTarget, Session, Target, Watch};

/// Opaque identity of one managed attachment within this process.
/// All clients of that attachment share the same ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SessionId {
    runtime: u64,
    local: u64,
}

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.runtime, self.local)
    }
}

/// Lifecycle of a published attachment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    /// Clients may open new handles.
    Running,
    /// The connection has closed and the worker is finishing in-flight work.
    Closing,
}

wire_names!(SessionState, Running => "running", Closing => "closing");

/// A discovery snapshot. Retaining it cannot keep the attachment alive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    /// Use this ID to open the session, even when target names coincide.
    pub id: SessionId,
    /// Target and connection description.
    pub target: Target,
    /// State at discovery time.
    pub state: SessionState,
}

/// A failure managing or locating an attachment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeError {
    /// The runtime has shut down or been dropped.
    Stopped,
    /// The ID is foreign or retired.
    UnknownSession(SessionId),
    /// This attachment no longer accepts operations.
    Closing(SessionId),
    /// The target rejected setup or a mock stream request.
    Target(Error),
    /// The operating system could not start an acquisition thread.
    WorkerStart(std::io::ErrorKind),
    /// An acquisition worker unwound. Its readers were disconnected.
    WorkerPanicked(SessionId),
    /// No more attachment IDs are available.
    IdExhausted,
    /// The firmware runtime behind a link refused or never answered.
    #[cfg(feature = "link")]
    Link(crate::link::LinkError),
    /// A serial port did not open.
    #[cfg(feature = "serial")]
    Port(crate::link::serial::PortError),
}

impl From<Error> for RuntimeError {
    fn from(error: Error) -> Self {
        Self::Target(error)
    }
}

impl RuntimeError {
    /// Stable machine-readable category.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Stopped => "runtime_stopped",
            Self::UnknownSession(_) => "unknown_session",
            Self::Closing(_) => "session_closing",
            Self::Target(error) => error.code(),
            Self::WorkerStart(_) => "worker_start_failed",
            Self::WorkerPanicked(_) => "worker_panicked",
            Self::IdExhausted => "session_id_exhausted",
            #[cfg(feature = "link")]
            Self::Link(error) => error.code(),
            #[cfg(feature = "serial")]
            Self::Port(error) => error.code(),
        }
    }
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stopped => f.write_str("runtime stopped"),
            Self::UnknownSession(id) => write!(f, "unknown session {id}"),
            Self::Closing(id) => write!(f, "session {id} is closing"),
            Self::Target(error) => error.fmt(f),
            Self::WorkerStart(kind) => write!(f, "could not start acquisition worker: {kind}"),
            Self::WorkerPanicked(id) => write!(f, "acquisition worker for session {id} panicked"),
            Self::IdExhausted => f.write_str("session IDs exhausted"),
            #[cfg(feature = "link")]
            Self::Link(error) => error.fmt(f),
            #[cfg(feature = "serial")]
            Self::Port(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for RuntimeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Target(error) => Some(error),
            #[cfg(feature = "link")]
            Self::Link(error) => Some(error),
            #[cfg(feature = "serial")]
            Self::Port(error) => Some(error),
            _ => None,
        }
    }
}

#[derive(Debug)]
enum Publication {
    Opening(mpsc::Sender<Result<SessionId, RuntimeError>>),
    Ready(Session),
}

#[derive(Debug)]
struct Managed {
    publication: Publication,
    worker: JoinHandle<()>,
}

impl Managed {
    fn session(&self) -> Option<&Session> {
        match &self.publication {
            Publication::Opening(_) => None,
            Publication::Ready(session) => Some(session),
        }
    }
}

#[derive(Debug, Default)]
struct Registry {
    sessions: BTreeMap<SessionId, Managed>,
    stopped: bool,
    failed: Option<SessionId>,
    /// Signalled whenever a worker retires its session.
    retired: Arc<Condvar>,
}

/// Owns independent, automatically paced sessions. Dropping the runtime
/// requests close. Use [`Self::shutdown`] to also wait for worker completion.
///
/// ```
/// use std::time::Duration;
/// use verlet_core::{CapabilityId, MockSignal, MockTarget, Receive, Runtime, Unit};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut board = MockTarget::new("bench".parse()?);
/// let id: CapabilityId = "encoder.speed".parse()?;
/// board.add_signal(MockSignal::f32(id.clone(), Unit::RadiansPerSecond, |_| 1.5))?;
/// let runtime = Runtime::new();
/// let session_id = runtime.attach_mock(board)?;
/// let mut recorder = runtime.client().open(session_id)?.watch(&id, 100)?;
/// let mut plot = runtime.client().open(session_id)?.watch(&id, 100)?;
/// let event = recorder.recv_timeout(Duration::from_secs(1))?;
/// assert!(matches!(event, Receive::Event(_)));
/// let _ = plot.poll()?;
/// runtime.shutdown()?;
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct Runtime {
    instance: u64,
    next: AtomicU64,
    registry: Arc<Mutex<Registry>>,
}

impl Default for Runtime {
    fn default() -> Self {
        Self::new()
    }
}

impl Runtime {
    /// Create an empty runtime. Workers start only when a target is attached.
    pub fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            instance: NEXT
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
                .expect("runtime IDs exhausted"),
            next: AtomicU64::new(1),
            registry: Arc::default(),
        }
    }

    /// Create an independent client without extending the runtime's lifetime.
    pub fn client(&self) -> Client {
        Client {
            registry: Arc::downgrade(&self.registry),
        }
    }

    /// Transfer the mock to a worker. Its clock advances to pending poll
    /// and scheduled frame deadlines. Attaching two mocks with the same target name is allowed.
    ///
    /// # Errors
    /// Fails for a disconnected target, exhausted IDs or a thread creation error.
    pub fn attach_mock(&self, target: MockTarget) -> Result<SessionId, RuntimeError> {
        self.start_worker(move |_| {
            let owner = target.into_owner();
            Ok((owner.open()?, move || owner.run_mock()))
        })
    }

    /// Register the join handle before setup. Only publish a usable session.
    /// The factory and its returned loop both run on the device thread.
    pub(crate) fn start_worker<S, F>(&self, setup: S) -> Result<SessionId, RuntimeError>
    where
        S: FnOnce(&dyn Fn() -> bool) -> Result<(Session, F), RuntimeError> + Send + 'static,
        F: FnOnce(),
    {
        let local = self
            .next
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| RuntimeError::IdExhausted)?;
        let id = SessionId {
            runtime: self.instance,
            local,
        };
        let (send, ready) = mpsc::channel();
        // Keep setup (and any destructors it owns) outside the registry lock,
        // including on a thread creation failure.
        let (start, receive) = mpsc::sync_channel::<S>(1);
        let registry = Arc::downgrade(&self.registry);
        let worker = thread::Builder::new()
            .name(format!("verlet-{id}"))
            .spawn(move || {
                let retire = Retire { id, registry };
                let Ok(setup) = receive.recv() else { return };
                let cancelled = || {
                    retire.registry.upgrade().is_none_or(|registry| {
                        registry.lock().expect("runtime registry poisoned").stopped
                    })
                };
                if cancelled() {
                    return;
                }
                let result = setup(&cancelled);
                let Some(registry) = retire.registry.upgrade() else {
                    return;
                };
                let mut state = registry.lock().expect("runtime registry poisoned");
                let Some(managed) = state.sessions.get_mut(&id) else {
                    // Shutdown removed the opening and woke the caller.
                    drop(state);
                    return;
                };
                let Publication::Opening(reply) = &managed.publication else {
                    unreachable!("a worker publishes exactly once")
                };
                let (session, run) = match result {
                    Ok(started) => started,
                    Err(error) => {
                        let _ = reply.send(Err(error));
                        return;
                    }
                };
                session.shared.set_id(id);
                let _ = reply.send(Ok(id));
                managed.publication = Publication::Ready(session);
                drop(state);
                drop(registry);
                run();
            })
            .map_err(|error| RuntimeError::WorkerStart(error.kind()))?;
        let mut state = self.registry.lock().expect("runtime registry poisoned");
        if state.stopped {
            return Err(RuntimeError::Stopped);
        }
        state.sessions.insert(
            id,
            Managed {
                publication: Publication::Opening(send),
                worker,
            },
        );
        drop(state);
        start
            .send(setup)
            .map_err(|_| RuntimeError::WorkerPanicked(id))?;
        ready
            .recv()
            .unwrap_or(Err(RuntimeError::WorkerPanicked(id)))
    }

    /// Supply frames to a managed mock stream without holding a reader slot.
    ///
    /// # Errors
    /// Rejects stale IDs, foreign watches, polls and scheduled streams.
    pub fn mock_stream(&self, id: SessionId, watch: &Watch) -> Result<MockStream, RuntimeError> {
        let session = self.client().open(id)?;
        session
            .shared
            .stream_producer(watch)
            .map(MockStream)
            .map_err(RuntimeError::Target)
    }

    /// Request close, waking readers and the worker. In-flight work can finish
    /// after this returns. Repeated requests during teardown are harmless.
    ///
    /// # Errors
    /// Returns [`RuntimeError::UnknownSession`] for foreign or retired IDs.
    pub fn detach(&self, id: SessionId) -> Result<(), RuntimeError> {
        let session = self.client().lookup(id)?;
        session.shared.disconnect();
        Ok(())
    }

    /// [`Self::detach`], then wait until the worker has released the probe or
    /// port. Another owner can open the device once this returns `true`.
    ///
    /// Returns `false` if in-flight work still holds the device after
    /// `timeout`. The session has closed either way. Never call this from a
    /// provider callback, which runs on the worker being waited for.
    ///
    /// # Errors
    /// Returns [`RuntimeError::UnknownSession`] for foreign or retired IDs, and
    /// [`RuntimeError::Stopped`] if the runtime shuts down.
    pub fn detach_and_wait(&self, id: SessionId, timeout: Duration) -> Result<bool, RuntimeError> {
        self.detach(id)?;
        let registry = self.registry.lock().expect("runtime registry poisoned");
        let retired = Arc::clone(&registry.retired);
        let (registry, _) = retired
            .wait_timeout_while(registry, timeout, |r| {
                !r.stopped && r.sessions.contains_key(&id)
            })
            .expect("runtime registry poisoned");
        if registry.stopped {
            return Err(RuntimeError::Stopped);
        }
        Ok(!registry.sessions.contains_key(&id))
    }

    /// Extend the published catalog without reopening the transport or changing
    /// existing routes. Existing clients retain their discovery snapshot.
    ///
    /// # Errors
    /// Rejects closed or non-probe sessions, invalid RAM reads, conflicting
    /// declarations and catalogs at capacity.
    #[cfg(feature = "probe-rs")]
    pub fn add_probe_signal(
        &self,
        id: SessionId,
        signal: crate::probe::MemorySignal,
    ) -> Result<Session, RuntimeError> {
        self.add_probe_signals(id, vec![signal])
    }

    /// Publish a set of memory declarations in one catalog update.
    /// Identical existing declarations are reused. Earlier session handles
    /// keep their snapshots and running watches keep their routes.
    ///
    /// # Errors
    /// Rejects closed or non-probe sessions and invalid, conflicting or
    /// over-capacity updates without installing any of the new routes.
    #[cfg(feature = "probe-rs")]
    pub fn add_probe_signals(
        &self,
        id: SessionId,
        signals: Vec<crate::probe::MemorySignal>,
    ) -> Result<Session, RuntimeError> {
        self.add_probe_entries(id, signals.into_iter().map(Into::into).collect())
    }

    /// Append reviewed probe entries without upgrading existing read bindings.
    ///
    /// # Errors
    /// Fails atomically under the same conditions as [`Self::add_probe_signals`].
    #[cfg(feature = "probe-rs")]
    pub fn add_probe_entries(
        &self,
        id: SessionId,
        signals: Vec<crate::probe::ProbeEntry>,
    ) -> Result<Session, RuntimeError> {
        let mut state = self.registry.lock().expect("runtime registry poisoned");
        if state.stopped {
            return Err(RuntimeError::Stopped);
        }
        let Some(Managed {
            publication: Publication::Ready(session),
            ..
        }) = state.sessions.get_mut(&id)
        else {
            return Err(RuntimeError::UnknownSession(id));
        };
        session
            .shared
            .check_open()
            .map_err(|_| RuntimeError::Closing(id))?;
        session
            .append_memory(signals, true)
            .map_err(RuntimeError::Target)?;
        Ok(session.clone())
    }

    fn stop(&self) -> Registry {
        let mut state = self.registry.lock().expect("runtime registry poisoned");
        let previous = std::mem::replace(
            &mut *state,
            Registry {
                stopped: true,
                ..Registry::default()
            },
        );
        drop(state);
        previous.retired.notify_all();
        for managed in previous.sessions.values() {
            match &managed.publication {
                Publication::Opening(reply) => {
                    let _ = reply.send(Err(RuntimeError::Stopped));
                }
                Publication::Ready(session) => session.shared.disconnect(),
            }
        }
        previous
    }

    /// Close every attachment before joining any worker. When called from a
    /// worker, that worker finishes on return from its callback.
    ///
    /// # Errors
    /// Reports the first observed worker panic after waiting for the others.
    /// A second shutdown request returns [`RuntimeError::Stopped`].
    pub fn shutdown(&self) -> Result<(), RuntimeError> {
        let mut registry = self.stop();
        if registry.stopped {
            return Err(RuntimeError::Stopped);
        }
        for (id, managed) in registry.sessions {
            if managed.worker.thread().id() != thread::current().id()
                && managed.worker.join().is_err()
            {
                registry.failed.get_or_insert(id);
            }
        }
        match registry.failed {
            Some(id) => Err(RuntimeError::WorkerPanicked(id)),
            None => Ok(()),
        }
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Runs after the session owner drops, including during unwind. Shutdown can
/// take the join handle first, in which case the join reports any panic.
struct Retire {
    id: SessionId,
    registry: Weak<Mutex<Registry>>,
}

impl Drop for Retire {
    fn drop(&mut self) {
        if let Some(registry) = self.registry.upgrade() {
            let mut registry = registry.lock().expect("runtime registry poisoned");
            let retired = registry.sessions.remove(&self.id);
            if thread::panicking() && retired.is_some() {
                registry.failed.get_or_insert(self.id);
            }
            registry.retired.notify_all();
            drop(registry);
            drop(retired);
        }
    }
}

/// A cloneable view of the runtime. Clients cannot detach another client.
#[derive(Debug, Clone)]
pub struct Client {
    registry: Weak<Mutex<Registry>>,
}

impl Client {
    fn inspect<T>(&self, read: impl FnOnce(&Registry) -> T) -> Result<T, RuntimeError> {
        let registry = self.registry.upgrade().ok_or(RuntimeError::Stopped)?;
        let registry = registry.lock().expect("runtime registry poisoned");
        if registry.stopped {
            return Err(RuntimeError::Stopped);
        }
        Ok(read(&registry))
    }

    fn lookup(&self, id: SessionId) -> Result<Session, RuntimeError> {
        self.inspect(|r| r.sessions.get(&id).and_then(Managed::session).cloned())?
            .ok_or(RuntimeError::UnknownSession(id))
    }

    /// Join an attachment without opening another device or starting a worker.
    ///
    /// # Errors
    /// Rejects stopped runtimes and unknown or closing sessions.
    pub fn open(&self, id: SessionId) -> Result<Session, RuntimeError> {
        let session = self.lookup(id)?;
        session
            .shared
            .check_open()
            .map_err(|_| RuntimeError::Closing(id))?;
        Ok(session)
    }

    /// List published sessions in attachment order, including pending teardown.
    ///
    /// # Errors
    /// Returns [`RuntimeError::Stopped`] after runtime shutdown.
    pub fn sessions(&self) -> Result<Vec<SessionInfo>, RuntimeError> {
        let entries: Vec<_> = self.inspect(|r| {
            r.sessions
                .iter()
                .filter_map(|(&id, managed)| Some((id, managed.session()?.clone())))
                .collect()
        })?;
        Ok(entries
            .into_iter()
            .map(|(id, session)| SessionInfo {
                id,
                state: if session.shared.check_open().is_ok() {
                    SessionState::Running
                } else {
                    SessionState::Closing
                },
                target: session.target,
            })
            .collect())
    }

    /// List running target routes. Equal names can have different session IDs.
    ///
    /// # Errors
    /// Returns [`RuntimeError::Stopped`] after runtime shutdown.
    pub fn targets(&self) -> Result<Vec<(SessionId, Target)>, RuntimeError> {
        Ok(self
            .sessions()?
            .into_iter()
            .filter(|s| s.state == SessionState::Running)
            .map(|s| (s.id, s.target))
            .collect())
    }

    /// List connections supplied by currently managed sessions.
    /// This never probes USB or opens a device.
    ///
    /// # Errors
    /// Returns [`RuntimeError::Stopped`] after runtime shutdown.
    pub fn devices(&self) -> Result<Vec<(SessionId, Connection)>, RuntimeError> {
        Ok(self
            .targets()?
            .into_iter()
            .map(|(id, target)| (id, target.connection))
            .collect())
    }
}
