//! The desktop owns view state. A service handle owns a catalog snapshot,
//! while all tabs of the attachment share its connection and cached health.
use crate::job::{self, Worker};
#[cfg(not(feature = "native"))]
use crate::portable::{ProbeSession, ProbeSnapshot};
use std::{
    fmt,
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::{self, Poll, Waker},
};
use verlet_client::{self as service, CheckedWrite, Error};
use verlet_core::{
    self as core, Binding, Capability, CapabilityId, Selector, Value, WatchOptions,
    probe::{FirmwareIdentity, FirmwareStatus, Health, ProbeDiagnostics},
};
use web_time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SessionId {
    Local(core::SessionId),
    Service(service::SessionId),
}
impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Local(id) => id.fmt(f),
            Self::Service(id) => id.fmt(f),
        }
    }
}
impl SessionId {
    pub fn run(self) -> crate::derived::Run {
        use crate::derived::Run;
        match self {
            Self::Local(id) => Run::Live(id),
            Self::Service(id) => Run::Service(*id.instance.as_bytes(), id.number),
        }
    }
}

#[derive(Clone)]
pub enum Session {
    Local(core::Session),
    Service(Arc<Remote>),
}

pub struct Remote {
    pub handle: Arc<service::Session>,
    link: Arc<Link>,
}
/// What this window may do to a session.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    /// It attached the board and ends the session.
    Owner,
    Member,
    /// The gateway refuses everything but reads and watches.
    #[cfg_attr(not(any(test, target_family = "wasm")), allow(dead_code))]
    Viewer,
}

/// Why a viewer's controls are off.
pub const VIEWER: &str = "This link can only read";
const NOT_RUNNING: &str = "The Verlet service is not running";

struct Link {
    client: service::Client,
    role: Role,
    closed: AtomicBool,
    status: Mutex<service::SessionStatus>,
}

impl Remote {
    pub async fn open(
        client: service::Client,
        id: service::SessionId,
        owner: bool,
    ) -> Result<Session, String> {
        let role = if owner { Role::Owner } else { Role::Member };
        let handle = client
            .open_async(id, None)
            .await
            .map_err(|e| e.to_string())?;
        Self::join(client, handle, role).await
    }

    pub(crate) async fn join(
        client: service::Client,
        handle: service::Session,
        role: Role,
    ) -> Result<Session, String> {
        let handle = Arc::new(handle);
        let status = handle.status_async().await.map_err(|e| {
            format!("Cannot get service status. Check that the daemon is up to date. {e}")
        })?;
        let link = Arc::new(Link {
            client,
            role,
            closed: AtomicBool::new(false),
            status: Mutex::new(status),
        });
        Ok(Session::Service(Arc::new(Self { handle, link })))
    }

    pub fn owner(&self) -> bool {
        self.link.role == Role::Owner
    }

    /// The gateway refuses board tools to a viewer.
    pub fn viewer(&self) -> bool {
        self.link.role == Role::Viewer
    }

    /// Whether the session can go on without this view. An editor keeps what
    /// its views attached until its window closes.
    pub fn outlives(&self) -> bool {
        !self.owner() || cfg!(target_family = "wasm")
    }

    pub(crate) fn status(&self) -> std::sync::MutexGuard<'_, service::SessionStatus> {
        self.link.status.lock().unwrap()
    }

    pub async fn extend(
        &self,
        signals: &[core::probe::MemorySignal],
        identity: Option<core::Identity>,
        edit: bool,
    ) -> Result<Session, String> {
        let added = if edit {
            self.handle.add_ram_edits_async(signals, identity).await
        } else {
            self.handle.add_memory_async(signals, identity).await
        };
        added.map_err(|e| e.to_string())?;
        let handle = Arc::new(
            self.link
                .client
                .open_async(self.handle.id(), None)
                .await
                .map_err(|e| e.to_string())?,
        );
        Ok(Session::Service(Arc::new(Self {
            handle,
            link: self.link.clone(),
        })))
    }

    // Poll health independently of frame rendering and watch delivery.
    pub fn monitor(&self, wake: impl Fn() -> bool + Send + 'static) -> Result<(), String> {
        let weak = Arc::downgrade(&self.link);
        let handle = self.handle.clone();
        Worker::start("verlet-health", async move {
            loop {
                job::sleep(Duration::from_millis(250)).await;
                let Some(link) = weak.upgrade() else { break };
                if link.closed.load(Ordering::Acquire) {
                    break;
                }
                let updated = match handle.status_async().await {
                    Ok(s) => s,
                    Err(e) if e.code() == "busy" => continue,
                    Err(_) => {
                        link.closed.store(true, Ordering::Release);
                        if let Some(s) = &mut link.status.lock().unwrap().firmware {
                            s.health = Health::Disconnected;
                        }
                        wake();
                        break;
                    }
                };
                let terminal = updated
                    .firmware
                    .is_some_and(|s| !matches!(s.health, Health::Matched | Health::Unavailable));
                let changed = {
                    let mut status = link.status.lock().unwrap();
                    // Readiness also changes when another client takes
                    // or releases a reader.
                    let target = handle.target();
                    let changed = status.probe != updated.probe
                        || status.firmware.map(|s| (s.health, s.observed))
                            != updated.firmware.map(|s| (s.health, s.observed))
                        || status.actions(target) != updated.actions(target);
                    *status = updated;
                    changed
                };
                if (changed && !wake()) || terminal {
                    break;
                }
            }
        })
        .map(drop)
    }

    /// Fetches the owner's facts now, after this client changed them.
    pub async fn refresh(&self) {
        if !self.link.closed.load(Ordering::Acquire)
            && let Ok(status) = self.handle.status_async().await
        {
            *self.link.status.lock().unwrap() = status;
        }
    }

    /// Closes this view of the session at once. The future ends a session that
    /// this window owns.
    pub fn leave(&self) -> impl Future<Output = Result<(), String>> + Send + use<> {
        let left = self.link.closed.swap(true, Ordering::AcqRel);
        let (link, id) = (self.link.clone(), self.handle.id());
        async move {
            if left {
                return Ok(());
            }
            let result = if link.role == Role::Owner {
                link.client.detach_async(id).await
            } else {
                Ok(())
            };
            link.client.disconnect();
            result.map_err(|e| e.to_string())
        }
    }
}

impl From<core::Session> for Session {
    fn from(s: core::Session) -> Self {
        Self::Local(s)
    }
}

/// A new connection to the service, if there is one.
#[cfg(target_family = "wasm")]
pub async fn running() -> Result<Option<service::Client>, String> {
    crate::shell::connect().await
}

#[cfg(not(any(feature = "native", target_family = "wasm")))]
pub async fn running() -> Result<Option<service::Client>, String> {
    Ok(None)
}

#[cfg(feature = "native")]
async fn running() -> Result<Option<service::Client>, String> {
    verlet_daemon::connect(&verlet_daemon::Endpoint::from_env()).map_err(|e| e.to_string())
}

impl Session {
    pub async fn list() -> Result<Vec<service::SessionSummary>, String> {
        let Some(client) = running().await? else {
            return Ok(vec![]);
        };
        let mut sessions = client.sessions_async().await.map_err(|e| e.to_string())?;
        sessions.retain(|s| {
            // An editor lists the private sessions of its own window, which
            // outlive the view that attached them.
            s.state == core::SessionState::Running
                && (s.access == service::Access::User || cfg!(target_family = "wasm"))
        });
        Ok(sessions)
    }
    pub async fn join(id: service::SessionId) -> Result<Self, String> {
        let client = running().await?.ok_or(NOT_RUNNING)?;
        Remote::open(client, id, false).await
    }
    /// The session that an earlier window or view showed, if it still runs.
    pub async fn resume(id: service::SessionId) -> Result<Option<Self>, String> {
        let Some(found) = Self::list().await?.into_iter().find(|s| s.id == id) else {
            return Ok(None);
        };
        let client = running().await?.ok_or(NOT_RUNNING)?;
        let owner = found.access == service::Access::Private;
        Remote::open(client, id, owner).await.map(Some)
    }
    /// The one session of a gateway that only lets this window read.
    #[cfg(target_family = "wasm")]
    pub async fn join_served() -> Result<Self, String> {
        let client = running().await?.ok_or(NOT_RUNNING)?;
        let handle = client.open_served_async().await;
        let handle = handle.map_err(|e| e.to_string())?;
        Remote::join(client, handle, Role::Viewer).await
    }

    pub fn id(&self) -> Option<SessionId> {
        match self {
            Self::Local(s) => s.id().map(SessionId::Local),
            Self::Service(s) => Some(SessionId::Service(s.handle.id())),
        }
    }
    pub fn remote(&self) -> Option<&Remote> {
        match self {
            Self::Local(_) => None,
            Self::Service(s) => Some(s),
        }
    }
    /// Whether this window can watch but never change the session.
    pub fn viewer(&self) -> bool {
        self.remote().is_some_and(|s| s.link.role == Role::Viewer)
    }
    pub fn closed(&self) -> bool {
        self.remote()
            .is_some_and(|s| s.link.closed.load(Ordering::Acquire))
    }
    pub fn target(&self) -> &core::Target {
        match self {
            Self::Local(s) => s.target(),
            Self::Service(s) => s.handle.target(),
        }
    }
    pub fn discovery(&self) -> Box<dyn Iterator<Item = (&Capability, &[Binding])> + '_> {
        match self {
            Self::Local(s) => Box::new(s.discovery()),
            Self::Service(s) => Box::new(s.handle.discovery()),
        }
    }
    /// The chip of a probe session.
    pub fn chip(&self) -> Option<&str> {
        match self {
            Self::Local(s) => s.chip(),
            Self::Service(s) => s.handle.chip(),
        }
    }
    /// Peripherals of the attached image, as the session owner checked them.
    pub fn stm32(&self) -> Option<&core::stm32::Associations> {
        match self {
            Self::Local(s) => s.stm32(),
            Self::Service(s) => s.handle.stm32(),
        }
    }
    pub fn bindings(&self, id: &CapabilityId) -> &[Binding] {
        self.discovery()
            .find(|(c, _)| c.id == *id)
            .map_or(&[], |(_, b)| b)
    }
    pub fn firmware_status(&self) -> Option<FirmwareStatus> {
        match self {
            Self::Local(s) => s.firmware_status(),
            Self::Service(s) => s.status().firmware,
        }
    }
    pub fn firmware_identity(&self) -> Option<FirmwareIdentity> {
        self.firmware_status()
            .filter(|s| s.health == Health::Matched)?
            .observed
    }
    pub fn rtt_address(&self) -> Option<u64> {
        match self {
            Self::Local(s) => s.rtt_address(),
            Self::Service(s) => s.status().rtt_address,
        }
    }

    pub async fn read_console(
        &self,
        channel: Option<u32>,
        cursor: u64,
    ) -> Result<core::ConsoleChunk, String> {
        let Some(channel) = channel else {
            return match self {
                Self::Local(s) => s.read_serial(cursor).map_err(|e| e.to_string()),
                Self::Service(s) => s
                    .handle
                    .read_serial_async(cursor)
                    .await
                    .map_err(|e| e.to_string()),
            };
        };
        match self {
            Self::Local(s) => s.read_rtt(channel, cursor).map_err(|e| e.to_string()),
            Self::Service(s) => s
                .handle
                .read_rtt_async(channel, cursor)
                .await
                .map_err(|e| e.to_string()),
        }
    }

    pub fn probe_diagnostics(&self) -> Option<ProbeDiagnostics> {
        match self {
            Self::Local(s) => s.probe_diagnostics(),
            Self::Service(s) => s.status().probe.clone(),
        }
    }
    pub fn attachment_mode(&self) -> Option<core::probe::AttachMode> {
        self.remote()?.status().probe.as_ref().map(|d| d.mode)
    }
    pub fn probe_speed_khz(&self) -> Option<u32> {
        match self {
            Self::Local(s) => s.probe_speed_khz(),
            Self::Service(s) => s.status().probe.as_ref().map(|p| p.speed_khz),
        }
    }
    pub async fn read_selected(
        &self,
        id: &CapabilityId,
        path: &[Selector],
    ) -> Result<Sample, Error> {
        let remote;
        let reading = match self {
            Self::Local(s) => s.read_selected(id, path)?,
            Self::Service(s) => {
                remote = s.handle.read_selected_async(id, path).await?;
                remote.reading()
            }
        };
        Ok(Sample {
            value: reading.value,
            time_us: reading.time_us,
        })
    }
    /// Starts a watch without waiting. The session owner resolves the route
    /// from the same catalog, so a refusal that this misses ends the stream.
    pub fn watch_with(
        &self,
        id: &CapabilityId,
        path: &[Selector],
        opts: WatchOptions,
    ) -> Result<Watch, Error> {
        Ok(match self {
            Self::Local(s) => s.watch_with(id, path, opts)?.into(),
            Self::Service(s) => Watch::Service(Joined::start(s, id, path, opts)?),
        })
    }
    pub async fn read_parameter(&self, id: &CapabilityId) -> Result<ParameterSnapshot, Error> {
        Ok(match self {
            Self::Local(s) => ParameterSnapshot::Local(s.read_parameter(id)?),
            // The gateway keeps no baselines, which only a write needs.
            Self::Service(_) if self.viewer() => {
                ParameterSnapshot::Seen(self.read_selected(id, &[]).await?.value)
            }
            Self::Service(s) => ParameterSnapshot::Service(
                s.handle.clone(),
                Arc::new(s.handle.read_parameter_async(id).await?),
            ),
        })
    }
    pub async fn replace(
        &self,
        id: &CapabilityId,
        base: &crate::parameters::Baseline,
        value: Value,
        authorized: impl FnOnce(Option<&Arc<service::WritePermit>>) -> bool + Send,
    ) -> Result<CheckedWrite, Error> {
        let cancelled = || Error::from(core::Error::WriteCancelled(id.clone()));
        match self {
            Self::Local(s) => {
                let gate = || authorized(None);
                let result = match &base.checked {
                    Some(ParameterSnapshot::Local(snapshot)) => {
                        s.write_parameter_if(snapshot, value, gate)
                    }
                    None => s.write_checked_if(id, &base.value, value, gate),
                    _ => return Err(cancelled()),
                }?;
                Ok(result.into())
            }
            Self::Service(s) => {
                let permit = Arc::new(s.link.client.write_permit_async().await?);
                if self.closed() || !authorized(Some(&permit)) {
                    return Err(cancelled());
                }
                match &base.checked {
                    Some(ParameterSnapshot::Service(handle, snapshot))
                        if handle.id() == s.handle.id() =>
                    {
                        handle
                            .write_parameter_if_async(snapshot, value, Some(&permit))
                            .await
                    }
                    None => {
                        s.handle
                            .write_checked_if_async(id, &base.value, value, Some(&permit))
                            .await
                    }
                    _ => Err(cancelled()),
                }
            }
        }
    }
    #[cfg(test)]
    pub fn local(&self) -> &core::Session {
        let Self::Local(s) = self else {
            panic!("expected local fixture")
        };
        s
    }
}

pub struct Sample {
    pub value: Value,
    pub time_us: u64,
}

#[derive(Clone)]
pub enum ParameterSnapshot {
    Local(core::ParameterSnapshot),
    /// A value without the evidence that a write checks.
    Seen(Value),
    // A baseline remains bound to the handle that issued it across catalog extensions.
    Service(Arc<service::Session>, Arc<service::ParameterSnapshot>),
}
impl ParameterSnapshot {
    pub fn value(&self) -> &Value {
        match self {
            Self::Local(s) => s.value(),
            Self::Seen(v) => v,
            Self::Service(_, s) => s.value(),
        }
    }
    pub fn revision(&self) -> Option<u32> {
        match self {
            Self::Local(s) => s.revision(),
            Self::Seen(_) => None,
            Self::Service(_, s) => s.revision(),
        }
    }
    pub fn firmware_identity(&self) -> Option<FirmwareIdentity> {
        match self {
            Self::Local(s) => s.firmware_identity(),
            Self::Seen(_) => None,
            Self::Service(_, s) => s.firmware_identity(),
        }
    }
}

pub enum Watch {
    Local(Box<core::Watch>),
    Service(Joined),
}
impl From<core::Watch> for Watch {
    fn from(w: core::Watch) -> Self {
        Self::Local(Box::new(w))
    }
}
impl Watch {
    /// The resolved route.
    pub fn binding(&self) -> &Binding {
        match self {
            Self::Local(w) => w.binding(),
            Self::Service(w) => &w.binding,
        }
    }
    pub fn clock_source(&self) -> core::ClockSource {
        match self {
            Self::Local(w) => w.clock_source(),
            Self::Service(w) => w.route.clock,
        }
    }
    pub fn acquisition(&self) -> core::Acquisition {
        match self {
            Self::Local(w) => w.acquisition(),
            Self::Service(w) => w.route.acquisition,
        }
    }
    /// Takes the next event, or [`core::Receive::TimedOut`] if there is none.
    pub fn poll(&mut self) -> Result<core::Receive, core::Error> {
        match self {
            Self::Local(w) => w.recv_timeout(Duration::ZERO),
            Self::Service(w) => w
                .poll()
                .map_err(|e| core::Error::Source(core::SourceError::Failed(e.to_string()))),
        }
    }
}

type Opening = Pin<Box<dyn Future<Output = Result<service::Watch, Error>> + Send>>;

/// A watch of a service session, also before the service has answered.
pub struct Joined {
    binding: Binding,
    route: core::SubscriptionSpec,
    stream: Stream,
}
enum Stream {
    Opening(Opening),
    Open(Box<service::Watch>),
}

impl Joined {
    fn start(
        remote: &Remote,
        id: &CapabilityId,
        path: &[Selector],
        options: WatchOptions,
    ) -> Result<Self, Error> {
        let unknown = || Error::from(core::Error::UnknownCapability(id.clone()));
        let handle = Arc::clone(&remote.handle);
        let (_, bindings) = handle
            .discovery()
            .find(|(c, _)| c.id == *id)
            .ok_or_else(unknown)?;
        let binding = options.resolve(id, bindings)?.clone();
        let route = binding.subscription.ok_or_else(unknown)?;
        let (id, path) = (id.clone(), path.to_vec());
        let mut watch = Self {
            binding,
            route,
            stream: Stream::Opening(Box::pin(async move {
                handle.watch_with_async(&id, &path, options).await
            })),
        };
        // The first poll sends the request.
        watch.open()?;
        Ok(watch)
    }

    fn open(&mut self) -> Result<Option<&mut service::Watch>, Error> {
        if let Stream::Opening(opening) = &mut self.stream {
            let mut context = task::Context::from_waker(Waker::noop());
            let Poll::Ready(watch) = opening.as_mut().poll(&mut context) else {
                return Ok(None);
            };
            let watch = watch?;
            if watch.binding().id != self.binding.id || watch.clock_source() != self.route.clock {
                return Err(Error::invalid("the service chose another route"));
            }
            self.stream = Stream::Open(Box::new(watch));
        }
        match &mut self.stream {
            Stream::Open(watch) => Ok(Some(watch)),
            Stream::Opening(_) => Ok(None),
        }
    }

    fn poll(&mut self) -> Result<core::Receive, Error> {
        match self.open()? {
            Some(watch) => watch.recv_timeout(Duration::ZERO),
            None => Ok(core::Receive::TimedOut),
        }
    }
}
