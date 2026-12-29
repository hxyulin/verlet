//! Results and choices of board operations, without the driver that runs them.

mod id;
pub(crate) mod plan;

pub use id::{BoardId, InvalidBoardId};
pub use plan::FlashPlan;
use std::fmt;
#[cfg(feature = "probe-rs")]
use std::ops::Range;

/// What flashing does to the board besides changing flash.
pub const FLASH_IMPACT: &str = "Flashing stops and resets the firmware, clears hardware \
    breakpoints and overwrites RAM. Outputs keep their last or reset state meanwhile.";

/// A change to core execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Reset the system and let the firmware start.
    Reset,
    /// Reset the system and stop before its first instruction.
    ResetAndHalt,
    /// Resume a halted core. A running core stays untouched.
    Run,
}

impl Action {
    /// What the user must accept before this action.
    pub fn impact(self) -> &'static str {
        match self {
            Self::Reset => {
                "Reset restarts the firmware, which can drive outputs again. \
                 It also disables hardware breakpoints."
            }
            Self::ResetAndHalt => {
                "Reset and halt stops all firmware, including control loops, until a run or reset. \
                 Peripherals return to their reset state and a watchdog may restart the chip."
            }
            Self::Run => {
                "Run resumes the firmware where it stopped, which can drive outputs again. \
                 It also disables hardware breakpoints."
            }
        }
    }
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Reset => "reset",
            Self::ResetAndHalt => "reset and halt",
            Self::Run => "run",
        })
    }
}

/// The core state to leave behind after a verified flash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterFlash {
    /// Reset into the firmware.
    Run,
    /// Reset and stop before the first instruction.
    Halt,
}

/// Proof that the user accepted the effect of one operation.
#[derive(Debug)]
pub struct Confirmed(());

impl Confirmed {
    /// Call this only after showing the user the plan or [`Action::impact`].
    pub fn by_user() -> Self {
        Self(())
    }
}

/// Core state read back at the end of an operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoreState {
    pub halted: bool,
    /// Program counter of a halted core.
    pub pc: Option<u32>,
}

/// The result of an operation that changes execution or flash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoardChange {
    pub core: CoreState,
    /// The session has closed and its probe is free. Attach again and discover
    /// the catalog afresh.
    pub session_ended: bool,
}

/// A step that touches flash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlashPhase {
    Erase,
    Program,
    Verify,
}

impl fmt::Display for FlashPhase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Erase => "erase",
            Self::Program => "program",
            Self::Verify => "verify",
        })
    }
}

/// Bytes completed in one phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlashProgress {
    pub phase: FlashPhase,
    pub done: u64,
    pub total: u64,
}

/// Why a board operation failed, and what it left behind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoardError {
    /// A session or another operation holds the probe. Nothing was sent to it.
    Busy {
        /// Process ID of the holder, if known.
        holder: Option<u32>,
    },
    /// The chip definition cannot support the request.
    Unsupported(String),
    /// The image does not fit this chip. Found before opening a probe.
    Image(String),
    /// The probe or target did not respond. Flash is unchanged.
    Access(String),
    /// Another board is connected than the one that was named. It is unchanged.
    WrongBoard { expected: BoardId, found: BoardId },
    /// The board has no factory ID that Verlet can read. It is unchanged.
    Unidentified(String),
    /// The session closed before the request reached the board.
    Closed,
    /// Flashing stopped partway.
    Flash {
        /// `None` means that no erase had started.
        phase: Option<FlashPhase>,
        reason: String,
        /// Whether the core stayed halted, so that partial firmware never ran.
        halted: bool,
    },
    /// Flash differs from the image.
    Mismatch {
        address: u64,
        expected: u8,
        found: u8,
    },
    /// The action may have taken effect, but the core is not in the requested state.
    State { action: Action, reason: String },
    /// Flash is written and verified, but the final reset failed.
    AfterFlash {
        error: Box<BoardError>,
        /// Whether the core is still halted and has not run the new firmware.
        halted: bool,
    },
}

impl BoardError {
    /// Stable code that scripts can match on.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Busy { .. } => "probe_busy",
            Self::Unsupported(_) => "unsupported_chip",
            Self::Image(_) => "invalid_image",
            Self::Access(_) => "probe_error",
            Self::WrongBoard { .. } => "wrong_board",
            Self::Unidentified(_) => "board_unidentified",
            Self::Closed => "disconnected",
            Self::Flash { .. } => "flash_failed",
            Self::Mismatch { .. } => "verify_mismatch",
            Self::State { .. } => "core_state",
            Self::AfterFlash { .. } => "flashed_not_started",
        }
    }
}

impl fmt::Display for BoardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy { holder } => {
                f.write_str("the probe is in use")?;
                if let Some(pid) = holder {
                    write!(f, " by process {pid}")?;
                }
                f.write_str(". Detach the session that holds it, then retry")
            }
            Self::Unsupported(reason) => write!(f, "unsupported chip: {reason}"),
            Self::Image(reason) => write!(f, "cannot flash this image: {reason}"),
            Self::Access(reason) => write!(f, "cannot access the board: {reason}"),
            Self::WrongBoard { expected, found } => write!(
                f,
                "the connected board is {found}, not {expected}. Its flash is unchanged"
            ),
            Self::Unidentified(reason) => write!(
                f,
                "cannot identify the board: {reason}. Its flash is unchanged"
            ),
            Self::Closed => f.write_str("the session has closed. Nothing was sent to the board"),
            Self::Flash {
                phase,
                reason,
                halted,
            } => {
                match phase {
                    Some(phase) => write!(
                        f,
                        "{phase} failed: {reason}. Flash is incomplete, so flash again before use"
                    )?,
                    None => write!(f, "flashing failed before the first erase: {reason}")?,
                }
                f.write_str(if *halted {
                    ". The core is halted"
                } else {
                    ". The core state is unknown"
                })
            }
            Self::Mismatch {
                address,
                expected,
                found,
            } => write!(
                f,
                "flash differs at {address:#010x}: expected {expected:#04x}, found {found:#04x}"
            ),
            Self::State { action, reason } => write!(f, "{action} not confirmed: {reason}"),
            Self::AfterFlash { error, halted } => {
                write!(
                    f,
                    "flash is written and verified, but the final step failed: {error}"
                )?;
                f.write_str(if *halted {
                    ". The core is halted and has not run the new firmware"
                } else {
                    ". The core state is unknown"
                })
            }
        }
    }
}

impl std::error::Error for BoardError {}

/// A flash sector that the plan erases completely.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sector {
    pub address: u64,
    pub size: u64,
}

#[cfg(feature = "probe-rs")]
impl Sector {
    pub(crate) fn range(self) -> Range<u64> {
        self.address..self.address + self.size
    }
}

/// What the plan does to the flash that the chip starts from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootImpact {
    /// The image replaces the code at this boot address, including any bootloader.
    Replaced { address: u64 },
    /// The code at this boot address stays, and still runs first after a reset.
    Kept { address: u64 },
    /// The chip definition names no boot flash.
    Unknown,
}
