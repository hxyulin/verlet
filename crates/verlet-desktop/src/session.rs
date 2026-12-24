//! The desktop owns view state. A service handle owns a catalog snapshot,
//! while all tabs of the attachment share its connection and cached health.
#[cfg(not(feature = "native"))]
use crate::portable::{ProbeSession, ProbeSnapshot};
use std::{
    fmt,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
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
struct Link {
    client: service::Client,
    owner: bool,
    closed: AtomicBool,
    status: Mutex<service::SessionStatus>,
}

impl Remote {
    pub fn open(
        client: service::Client,
        id: service::SessionId,
        owner: bool,
    ) -> Result<Session, String> {
        let handle = Arc::new(client.open(id).map_err(|e| e.to_string())?);
        let status = handle.status().map_err(|e| {
            format!("Cannot get service status. Check that the daemon is up to date. {e}")
        })?;
        let link = Arc::new(Link {
            client,
            owner,
            closed: AtomicBool::new(false),
            status: Mutex::new(status),
        });
        Ok(Session::Service(Arc::new(Self { handle, link })))
    }

    pub fn owner(&self) -> bool {
        self.link.owner
    }

    pub(crate) fn status(&self) -> std::sync::MutexGuard<'_, service::SessionStatus> {
        self.link.status.lock().unwrap()
    }

    pub fn extend(
        &self,
        signals: &[core::probe::MemorySignal],
        identity: Option<core::Identity>,
    ) -> Result<Session, String> {
        self.handle
            .add_memory(signals, identity)
            .map_err(|e| e.to_string())?;
        let handle = Arc::new(
            self.link
                .client
                .open(self.handle.id())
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
        std::thread::Builder::new()
            .name("verlet-health".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(Duration::from_millis(250));
                    let Some(link) = weak.upgrade() else { break };
                    if link.closed.load(Ordering::Acquire) {
                        break;
                    }
                    let updated = match handle.status() {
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
                    let terminal = updated.firmware.is_some_and(|s| {
                        !matches!(s.health, Health::Matched | Health::Unavailable)
                    });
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
            .map_err(|e| e.to_string())
    }

    /// Fetches the owner's facts now, after this client changed them. This
    /// asks the daemon, so call it from a worker thread.
    pub fn refresh(&self) {
        if !self.link.closed.load(Ordering::Acquire)
            && let Ok(status) = self.handle.status()
        {
            *self.link.status.lock().unwrap() = status;
        }
    }

    pub fn disconnect(&self) -> Result<(), String> {
        if self.link.closed.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        let result = if self.link.owner {
            self.link
                .client
                .detach(self.handle.id())
                .map_err(|e| e.to_string())
        } else {
            Ok(())
        };
        self.link.client.disconnect();
        result
    }
}

impl From<core::Session> for Session {
    fn from(s: core::Session) -> Self {
        Self::Local(s)
    }
}

/// The host of the workbench will supply this connection.
#[cfg(not(feature = "native"))]
pub fn running() -> Result<Option<service::Client>, String> {
    Ok(None)
}

#[cfg(feature = "native")]
fn running() -> Result<Option<service::Client>, String> {
    verlet_daemon::connect(&verlet_daemon::Endpoint::from_env()).map_err(|e| e.to_string())
}

impl Session {
    pub fn list() -> Result<Vec<service::SessionSummary>, String> {
        let Some(client) = running()? else {
            return Ok(vec![]);
        };
        let mut sessions = client.sessions().map_err(|e| e.to_string())?;
        sessions.retain(|s| {
            s.state == core::SessionState::Running && s.access == service::Access::User
        });
        Ok(sessions)
    }
    pub fn join(id: service::SessionId) -> Result<Self, String> {
        let client = running()?.ok_or("The Verlet service is not running")?;
        Remote::open(client, id, false)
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

    pub fn read_console(
        &self,
        channel: Option<u32>,
        cursor: u64,
    ) -> Result<core::ConsoleChunk, String> {
        let Some(channel) = channel else {
            return match self {
                Self::Local(s) => s.read_serial(cursor).map_err(|e| e.to_string()),
                Self::Service(s) => s.handle.read_serial(cursor).map_err(|e| e.to_string()),
            };
        };
        match self {
            Self::Local(s) => s.read_rtt(channel, cursor).map_err(|e| e.to_string()),
            Self::Service(s) => s
                .handle
                .read_rtt(channel, cursor)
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
    pub fn read_selected(&self, id: &CapabilityId, path: &[Selector]) -> Result<Sample, Error> {
        let remote;
        let reading = match self {
            Self::Local(s) => s.read_selected(id, path)?,
            Self::Service(s) => {
                remote = s.handle.read_selected(id, path)?;
                remote.reading()
            }
        };
        Ok(Sample {
            value: reading.value,
            time_us: reading.time_us,
        })
    }
    pub fn watch_with(
        &self,
        id: &CapabilityId,
        path: &[Selector],
        opts: WatchOptions,
    ) -> Result<Watch, Error> {
        Ok(match self {
            Self::Local(s) => s.watch_with(id, path, opts)?.into(),
            Self::Service(s) => Watch::Service(Box::new(s.handle.watch_with(id, path, opts)?)),
        })
    }
    pub fn read_parameter(&self, id: &CapabilityId) -> Result<ParameterSnapshot, Error> {
        Ok(match self {
            Self::Local(s) => ParameterSnapshot::Local(s.read_parameter(id)?),
            Self::Service(s) => {
                ParameterSnapshot::Service(s.handle.clone(), Arc::new(s.handle.read_parameter(id)?))
            }
        })
    }
    pub fn replace(
        &self,
        id: &CapabilityId,
        base: &crate::parameters::Baseline,
        value: Value,
        authorized: impl FnOnce(Option<&Arc<service::WritePermit>>) -> bool,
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
                let permit = Arc::new(s.link.client.write_permit()?);
                if self.closed() || !authorized(Some(&permit)) {
                    return Err(cancelled());
                }
                match &base.checked {
                    Some(ParameterSnapshot::Service(handle, snapshot))
                        if handle.id() == s.handle.id() =>
                    {
                        handle.write_parameter_if(snapshot, value, Some(&permit))
                    }
                    None => s
                        .handle
                        .write_checked_if(id, &base.value, value, Some(&permit)),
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
    // A baseline remains bound to the handle that issued it across catalog extensions.
    Service(Arc<service::Session>, Arc<service::ParameterSnapshot>),
}
impl ParameterSnapshot {
    pub fn value(&self) -> &Value {
        match self {
            Self::Local(s) => s.value(),
            Self::Service(_, s) => s.value(),
        }
    }
    pub fn revision(&self) -> Option<u32> {
        match self {
            Self::Local(s) => s.revision(),
            Self::Service(_, s) => s.revision(),
        }
    }
    pub fn firmware_identity(&self) -> Option<FirmwareIdentity> {
        match self {
            Self::Local(s) => s.firmware_identity(),
            Self::Service(_, s) => s.firmware_identity(),
        }
    }
}

pub enum Watch {
    Local(Box<core::Watch>),
    Service(Box<service::Watch>),
}
impl From<core::Watch> for Watch {
    fn from(w: core::Watch) -> Self {
        Self::Local(Box::new(w))
    }
}
impl Watch {
    pub fn clock_source(&self) -> core::ClockSource {
        match self {
            Self::Local(w) => w.clock_source(),
            Self::Service(w) => w.clock_source(),
        }
    }
    pub fn binding(&self) -> &Binding {
        match self {
            Self::Local(w) => w.binding(),
            Self::Service(w) => w.binding(),
        }
    }
    pub fn acquisition(&self) -> core::Acquisition {
        match self {
            Self::Local(w) => w.acquisition(),
            Self::Service(w) => w.acquisition(),
        }
    }
    pub fn recv_timeout(&mut self, wait: Duration) -> Result<core::Receive, core::Error> {
        match self {
            Self::Local(w) => w.recv_timeout(wait),
            Self::Service(w) => w
                .recv_timeout(wait)
                .map_err(|e| core::Error::Source(core::SourceError::Failed(e.to_string()))),
        }
    }
}
