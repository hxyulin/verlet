use verlet_core::probe::{AttachMode, MemorySignal, ProbeSelector, SwdSpeed};
use verlet_core::{SessionState, TargetId};

use crate::{Access, SessionId, Token};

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
    /// Scalars that a client may write straight to RAM, from the image with
    /// this identity if there is one. The firmware does not check these
    /// writes. The attachment must be private. No later request adds one.
    RamEdit(Swd, Option<verlet_core::Identity>),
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
    /// Opens a private session from another connection, and lets that
    /// connection detach the session and change its board.
    pub token: Token,
    /// Target and route.
    pub target: verlet_core::Target,
}

/// One row of the session list.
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

    /// As [`Self::actions`], for a catalog with `can_sources` CAN observers.
    pub fn catalog_actions(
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
