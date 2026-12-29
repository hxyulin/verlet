//! What shared code names of the probe driver, for a build without it.
//!
//! Such a build reaches a board only through a session service. The service
//! checks each layout against the chip's memory map before it opens a probe,
//! so the types here accept everything. A [`Session`] in this process is a
//! replay or a mock, which has no probe, serial port or CAN reader.
use std::{convert::Infallible, path::Path, sync::Arc};
use verlet_core::{
    CapabilityId, ConsoleChunk, Error, Identity, MemoryRead, ParameterSnapshot, Runtime, Selector,
    Session, SessionId, TargetId, WatchOptions,
    can::{Batch, Observers},
    probe::{
        AttachMode, FirmwareIdentity, FirmwareStatus, ProbeDiagnostics, ProbeEntry, ProbeSelector,
        SwdSpeed,
    },
    stm32::Associations,
};
use verlet_inspect::{ShareId, snapshot::ViewId};

const NO_PROBE: &str = "This build of Verlet cannot open a probe";

fn no_probe() -> Error {
    Error::InvalidMetadata(NO_PROBE)
}

pub struct ProbeMemory;

impl ProbeMemory {
    pub fn new(_chip: &str) -> Result<Self, Error> {
        Ok(Self)
    }

    pub fn with_rtt(self, _address: u64) -> Result<Self, Error> {
        Ok(self)
    }

    pub fn with_can(self, _observers: Observers) -> Self {
        self
    }

    pub fn accepts(&self, _read: &MemoryRead) -> bool {
        true
    }

    pub fn idle_layout(
        self,
        _target: TargetId,
        _identity: Option<Identity>,
    ) -> Result<ProbeLayout, Error> {
        Ok(ProbeLayout)
    }

    pub fn layout_entries(
        self,
        _target: TargetId,
        _entries: Vec<ProbeEntry>,
    ) -> Result<ProbeLayout, Error> {
        Ok(ProbeLayout)
    }
}

pub struct ProbeLayout;

impl ProbeLayout {
    pub fn with_stm32(self, _associations: Associations) -> Self {
        self
    }

    pub fn validate_request(
        &self,
        _id: &CapabilityId,
        _path: &[Selector],
        _options: Option<WatchOptions>,
    ) -> Result<(), Error> {
        Ok(())
    }
}

pub trait ListProbes: Sized {
    fn list() -> Vec<Self>;
}

impl ListProbes for ProbeSelector {
    fn list() -> Vec<Self> {
        vec![]
    }
}

pub trait ProbeRuntime {
    fn attach_probe(
        &self,
        layout: ProbeLayout,
        selector: ProbeSelector,
        speed: SwdSpeed,
        mode: AttachMode,
    ) -> Result<SessionId, Error>;

    fn add_probe_entries(&self, id: SessionId, entries: Vec<ProbeEntry>) -> Result<Session, Error>;
}

impl ProbeRuntime for Arc<Runtime> {
    fn attach_probe(
        &self,
        _: ProbeLayout,
        _: ProbeSelector,
        _: SwdSpeed,
        _: AttachMode,
    ) -> Result<SessionId, Error> {
        Err(no_probe())
    }

    fn add_probe_entries(&self, _: SessionId, _: Vec<ProbeEntry>) -> Result<Session, Error> {
        Err(no_probe())
    }
}

pub trait ProbeSession {
    fn firmware_status(&self) -> Option<FirmwareStatus> {
        None
    }

    fn rtt_address(&self) -> Option<u64> {
        None
    }

    fn read_serial(&self, _cursor: u64) -> Result<ConsoleChunk, Error> {
        Err(no_probe())
    }

    fn read_rtt(&self, _channel: u32, _cursor: u64) -> Result<ConsoleChunk, Error> {
        Err(no_probe())
    }

    fn probe_diagnostics(&self) -> Option<ProbeDiagnostics> {
        None
    }

    fn probe_speed_khz(&self) -> Option<u32> {
        None
    }

    fn can(&self) -> Option<&Observers> {
        None
    }

    fn read_can(&self, _: &CapabilityId, _: Option<u64>, _: usize) -> Result<Batch, Error> {
        Err(no_probe())
    }
}

impl ProbeSession for Session {}

pub trait ProbeSnapshot {
    fn firmware_identity(&self) -> Option<FirmwareIdentity> {
        None
    }
}

impl ProbeSnapshot for ParameterSnapshot {}

/// Local processes ask the desktop for its views over a socket. There is none
/// here, so sharing never starts.
pub struct Server(Infallible);

impl Server {
    pub fn start(_wake: impl Fn() + Send + Sync + 'static) -> Result<Self, &'static str> {
        Err("Use the Verlet desktop to share views")
    }

    pub fn share_id(&self, _view: ViewId) -> Option<ShareId> {
        match self.0 {}
    }

    pub fn view_id(&self, _share: ShareId) -> Option<ViewId> {
        match self.0 {}
    }
}

/// Only a recorder that writes to a file leaves a checkpoint.
pub fn has_checkpoint(_: impl AsRef<Path>) -> bool {
    false
}

pub fn recover(_: impl AsRef<Path>, _: impl AsRef<Path>) -> Result<usize, &'static str> {
    Err("Use the Verlet desktop to recover a recording")
}
