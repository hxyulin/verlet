//! Results and choices of core inspection, without the driver that runs it.

#[cfg(feature = "elf")]
mod backtrace;

use crate::SourceError;
pub use crate::diagnostic::{
    Backtrace, CoreRegisters, End, Exception, FaultCause, FaultReport, Frame, Function, ImageMatch,
    MAX_FRAMES, RawRegister, Stop, Via,
};
use crate::diagnostic::{CoreReport, Trace};
#[cfg(feature = "elf")]
pub use backtrace::DebugImage;

/// Longest range that one `Inspector::read_memory` accepts.
pub const MAX_MEMORY_BYTES: usize = 64 * 1024;
/// Longest window that `Inspector::capture` copies from each stack.
pub const MAX_STACK_BYTES: usize = 64 * 1024;
/// A stack window that covers most firmware without a long halt.
pub const DEFAULT_STACK_BYTES: usize = 4096;

/// Whether an operation may stop a running core.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Halt {
    /// Return [`Error::HaltRequired`] unless the core has already stopped.
    #[default]
    Never,
    /// Stop a running core, then resume it before returning.
    Allow,
}

/// The exact bus width of a register read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegisterWidth {
    Byte,
    Half,
    Word,
}

impl RegisterWidth {
    /// The width of a register of this many bits.
    pub fn from_bits(bits: u32) -> Option<Self> {
        match bits {
            8 => Some(Self::Byte),
            16 => Some(Self::Half),
            32 => Some(Self::Word),
            _ => None,
        }
    }

    pub fn bytes(self) -> u64 {
        match self {
            Self::Byte => 1,
            Self::Half => 2,
            Self::Word => 4,
        }
    }
}

/// Why an inspection failed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The probe, chip, transfer or image was unusable.
    Target(crate::Error),
    /// The range does not fit inside one readable RAM or flash region.
    OutsideMemory { address: u64, length: usize },
    /// The request exceeds this many bytes.
    TooLong(usize),
    /// Not an aligned address on a peripheral bus.
    InvalidRegister(u64),
    /// The core is running and the caller did not allow a halt.
    HaltRequired,
    /// The core did not stop in time. The request to halt was withdrawn.
    HaltTimeout,
    /// Verlet stopped the core and could not confirm that it runs again.
    NotReleased {
        /// The failure that interrupted the capture, if any.
        cause: Option<Box<Error>>,
        release: SourceError,
    },
}

impl Error {
    /// Stable code for scripts.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Target(error) => error.code(),
            Self::OutsideMemory { .. } => "outside_memory",
            Self::TooLong(_) => "too_long",
            Self::InvalidRegister(_) => "invalid_register",
            Self::HaltRequired => "halt_required",
            Self::HaltTimeout => "halt_timeout",
            Self::NotReleased { .. } => "core_not_released",
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Target(error) => error.fmt(f),
            Self::OutsideMemory { address, length } => write!(
                f,
                "{length} bytes at {address:#010x} do not fit in one RAM or flash region of this chip"
            ),
            Self::TooLong(limit) => write!(f, "request between 1 and {limit} bytes"),
            Self::InvalidRegister(address) => {
                write!(f, "{address:#010x} is not an aligned peripheral register")
            }
            Self::HaltRequired => {
                f.write_str("the core is running, and this read needs it to be halted")
            }
            Self::HaltTimeout => {
                f.write_str("the core did not halt in time. The halt request was withdrawn")
            }
            Self::NotReleased { cause, release } => {
                write!(
                    f,
                    "THE CORE MAY STILL BE HALTED. Verlet halted it and could not confirm that it resumed: {release}. Reset or power-cycle the board"
                )?;
                match cause {
                    Some(cause) => write!(f, ". The capture had failed: {cause}"),
                    None => Ok(()),
                }
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Target(error) => Some(error),
            Self::NotReleased { release, .. } => Some(release),
            _ => None,
        }
    }
}

impl From<crate::Error> for Error {
    fn from(error: crate::Error) -> Self {
        Self::Target(error)
    }
}

impl From<SourceError> for Error {
    fn from(error: SourceError) -> Self {
        Self::Target(crate::Error::Source(error))
    }
}

/// Bytes copied from one stack, starting at its stack pointer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackWindow {
    pub address: u32,
    pub bytes: Vec<u8>,
}

/// State copied during a single stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreSnapshot {
    pub stop: Stop,
    /// The core had stopped executing after a fault inside a fault handler.
    pub locked_up: bool,
    pub registers: CoreRegisters,
    pub faults: FaultReport,
    /// The main and process stacks. A stack pointer outside RAM has no window.
    pub stacks: Vec<StackWindow>,
}

impl CoreSnapshot {
    /// The state to publish or record. It leaves out the stack windows.
    pub fn report(&self, trace: Option<Trace>) -> CoreReport {
        CoreReport {
            stop: self.stop,
            locked_up: self.locked_up,
            registers: self.registers,
            faults: self.faults.clone(),
            trace,
        }
    }

    /// An aligned stack word, if the capture covered it.
    #[cfg(feature = "elf")]
    pub(crate) fn word(&self, address: u32) -> Option<u32> {
        self.stacks.iter().find_map(|window| {
            let at = address.checked_sub(window.address)? as usize;
            let bytes = window.bytes.get(at..at.checked_add(4)?)?;
            Some(u32::from_le_bytes(bytes.try_into().ok()?))
        })
    }
}
