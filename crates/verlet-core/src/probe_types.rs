//! Probe data that needs no probe driver.
//!
//! Every build has these types, also one for wasm32 without probe-rs. A
//! client of a session service names them. [`crate::probe`] exports them.

use std::num::NonZeroU32;
use web_time::Instant;

pub use crate::Identity;
use crate::{Capability, CapabilityId, Error, MemoryRead, MemoryType, Unit};

pub mod board;
mod entry;
pub mod inspection;

pub use entry::ProbeEntry;
#[cfg(feature = "probe-rs")]
pub(crate) use entry::SdkPort;
#[cfg(all(feature = "elf", feature = "probe-rs"))]
pub(crate) use entry::memory_binding;

pub use crate::ConsoleChunk as RttChunk;

/// Maximum number of distinct declarations retained until disconnect.
pub const MAX_PROBE_SIGNALS: usize = 4096;

/// A probe interface found during enumeration. This identifies no particular board.
///
/// The text form is `VID:PID[-INTERFACE][:SERIAL]`, as in probe-rs. It also
/// names the lock that keeps two processes off one probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeSelector {
    pub(crate) vendor_id: u16,
    pub(crate) product_id: u16,
    pub(crate) interface: Option<u8>,
    pub(crate) serial_number: Option<String>,
}

impl ProbeSelector {
    /// The adapter serial number, when the probe reports one.
    pub fn serial_number(&self) -> Option<&str> {
        self.serial_number
            .as_deref()
            .filter(|s| !s.trim().is_empty())
    }
}

impl std::str::FromStr for ProbeSelector {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Error> {
        let parse = || {
            // A serial number can contain colons.
            let mut parts = text.splitn(3, ':');
            let vendor = parts.next()?;
            let product = parts.next()?;
            let (product, interface) = match product.split_once('-') {
                Some((product, "")) => (product, None),
                Some((product, interface)) => (product, Some(interface.parse().ok()?)),
                None => (product, None),
            };
            Some(Self {
                vendor_id: u16::from_str_radix(vendor, 16).ok()?,
                product_id: u16::from_str_radix(product, 16).ok()?,
                interface,
                serial_number: parts.next().map(Into::into),
            })
        };
        parse().ok_or(Error::InvalidMetadata("probe selector"))
    }
}

impl std::fmt::Display for ProbeSelector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:04x}:{:04x}", self.vendor_id, self.product_id)?;
        if let Some(interface) = self.interface {
            write!(f, "-{interface}")?;
        }
        if let Some(serial) = &self.serial_number {
            write!(f, ":{serial}")?;
        }
        Ok(())
    }
}

/// How to establish access to the same RAM. There is no fallback between modes.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum AttachMode {
    /// Open the Arm memory port without initializing core debugging.
    #[default]
    MemAp,
    /// Allow probe-rs to halt cores and clear breakpoints on attach and drop.
    Debug,
}

/// Requested SWD clock. Only an explicit rejection before attachment permits retry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SwdSpeed {
    /// Try 4 MHz, then 2 MHz, 1 MHz and 400 kHz on slower adapters.
    #[default]
    Auto,
    /// Request this clock alone. The driver may report a rounded value.
    Khz(NonZeroU32),
}

impl From<NonZeroU32> for SwdSpeed {
    fn from(speed: NonZeroU32) -> Self {
        Self::Khz(speed)
    }
}

/// A single aligned, little-endian IEEE 754 word in the running image.
/// The memory map can verify RAM bounds but cannot establish the firmware type.
#[derive(Debug, Clone)]
pub struct F32Signal {
    /// Stable capability identity.
    pub id: CapabilityId,
    /// Byte address of the four-byte word.
    pub address: u64,
    /// Unit of the decoded value.
    pub unit: Unit,
    /// Expose polling up to this rate. `None` exposes only one-shot reads.
    pub max_rate_hz: Option<u32>,
}

/// A named memory read in a probe session. Omit the rate for read-only access.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemorySignal {
    pub id: CapabilityId,
    pub read: MemoryRead,
    pub unit: Option<Unit>,
    pub max_rate_hz: Option<u32>,
}

impl From<F32Signal> for MemorySignal {
    fn from(s: F32Signal) -> Self {
        Self {
            id: s.id,
            read: MemoryRead::at(s.address, MemoryType::F32),
            unit: Some(s.unit),
            max_rate_hz: s.max_rate_hz,
        }
    }
}

/// A resolved SDK scalar. The receiving host validates these together
/// with `ProbeMemory::sdk_layout` before opening the adapter.
#[derive(Debug, Clone, PartialEq)]
pub struct SdkSignal {
    /// Only operations exposed by the SDK binding.
    pub capability: Capability,
    /// Scalar storage, or the active word of a parameter slot.
    pub address: u64,
    /// Exact storage type.
    pub ty: MemoryType,
    /// Existing application storage, rather than an SDK-owned mirror.
    pub direct: bool,
    /// Shared request mailbox of a writable parameter.
    pub mailbox: Option<u64>,
    /// Build ID publication for identity-enabled SDK images.
    pub identity: Option<Identity>,
}

/// Driver compiled into the process that owns the connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbeDriver {
    /// Exact probe-rs dependency version.
    pub version: String,
    /// The Git build uses Verlet's probe-rs fork.
    pub patched: bool,
    /// Packed CMSIS-DAP reads were compiled in.
    pub batch_enabled: bool,
}

/// One shared acquisition, independent of how many cursors consume it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SampleStats {
    /// Watched parent capability.
    pub capability: CapabilityId,
    /// Requested sample frequency.
    pub requested_hz: u32,
    /// Successful observations in the last complete second, once available.
    pub effective_hz: Option<u64>,
    /// Observations since this subscription started.
    pub samples: u64,
    /// Lost source slots, excluding overruns of individual readers.
    pub missed: u64,
}

/// Completed memory reads in a one-second interval.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReadStats {
    /// Successful word payload, including any padding in read blocks.
    pub bytes: u64,
    /// Host time in memory reads, including failed calls. Excludes writes.
    pub busy_us: u64,
}

/// A point-in-time view of one attached SWD session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbeDiagnostics {
    /// Build of the process holding the probe.
    pub driver: ProbeDriver,
    /// Probe backend name from probe-rs.
    pub backend: String,
    /// Selected attachment strategy.
    pub mode: AttachMode,
    /// User's requested clock policy.
    pub requested: SwdSpeed,
    /// Clock reported by the driver, not a wire measurement.
    pub speed_khz: u32,
    /// Packed reads enabled for this adapter.
    pub batch_active: bool,
    /// Last complete second since attach, once available.
    pub reads: Option<ReadStats>,
    /// Failed memory calls since attach.
    pub read_errors: u64,
    /// Currently active sources, in subscription order.
    pub sources: Vec<SampleStats>,
}

/// Session-local evidence. A missed health check invalidates old edits even
/// when the same firmware and boot return.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FirmwareIdentity {
    pub build_id: [u8; 20],
    /// Zero means the board cannot distinguish boots. Such a session is read-only for SWD v2.
    pub boot_id: u64,
    pub generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Health {
    Matched,
    Unavailable,
    Restarted,
    WrongFirmware,
    Disconnected,
}

#[derive(Clone, Copy, Debug)]
pub struct FirmwareStatus {
    pub expected: Identity,
    pub observed: Option<FirmwareIdentity>,
    pub health: Health,
    pub last_confirmed: Option<Instant>,
}
