//! Flash, verify, reset and run a board through an otherwise free probe.
//!
//! Each operation here reserves the probe, does its work and releases it.
//! [`LiveBoard`](super::live::LiveBoard) offers the same operations on a
//! session that already holds the probe.
//! [`Board::plan`] works offline. Everything except [`Board::plan`] and
//! [`Board::verify`] changes execution and takes a [`Confirmed`].
//!
//! ```no_run
//! use verlet_core::probe::{ProbeSelector, SwdSpeed};
//! use verlet_core::probe::board::{AfterFlash, Board, Confirmed, Endpoint};
//!
//! # fn agreed() -> bool { false }
//! fn update(probe: &ProbeSelector, elf: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
//!     let board = Board::new("STM32H723VG")?;
//!     let plan = board.plan(elf)?;
//!     for sector in plan.sectors() {
//!         println!("erase {:#x}, {} bytes", sector.address, sector.size);
//!     }
//!     if agreed() {
//!         board.flash(&Endpoint::Swd(probe.clone(), SwdSpeed::Auto), &plan, AfterFlash::Run, Confirmed::by_user(), &mut |_| {})?;
//!     }
//!     Ok(())
//! }
//! ```

use std::fmt;
use std::sync::Arc;

use probe_rs::architecture::arm::{
    FullyQualifiedApAddress, memory::ArmMemoryInterface, sequences::ArmDebugSequence,
};
use probe_rs::config::{DebugSequence, Target};
use probe_rs::flashing::{
    DownloadOptions, FlashProgress as Events, ProgressEvent, ProgressOperation,
};
use probe_rs::probe::{Probe, WireProtocol};
use probe_rs::{CoreType, Permissions};

use super::{ProbeMemory, ProbeSelector, SwdSpeed, link};
use crate::{Error, SourceError};

mod cortex;
mod hold;
#[cfg(feature = "mock")]
mod mock;
mod plan;
#[cfg(feature = "mock")]
pub use mock::MockBoard;
#[cfg(feature = "mock")]
pub(crate) use mock::State as Simulated;

/// Destination of a one-shot board operation. A mock never resolves a USB selector.
#[derive(Clone, Debug)]
pub enum Endpoint {
    Swd(ProbeSelector, SwdSpeed),
    #[cfg(feature = "mock")]
    Mock(MockBoard),
}

impl Endpoint {
    /// Physical probe and requested clock, absent on a simulated board.
    pub fn probe(&self) -> Option<(&ProbeSelector, SwdSpeed)> {
        match self {
            Self::Swd(probe, speed) => Some((probe, *speed)),
            #[cfg(feature = "mock")]
            Self::Mock(_) => None,
        }
    }

    /// Reserve this endpoint for inspection without stopping the core.
    ///
    /// # Errors
    /// Rejects an incompatible chip, a busy endpoint or an inaccessible probe.
    pub fn inspect(
        &self,
        chip: &str,
    ) -> Result<super::inspection::Inspector, super::inspection::Error> {
        match self {
            Self::Swd(probe, speed) => super::inspection::Inspector::attach(probe, chip, *speed),
            #[cfg(feature = "mock")]
            Self::Mock(board) => board.inspect(chip),
        }
    }
}

pub use plan::{BootImpact, FlashPlan, Sector};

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

/// Keep the causes. The outer probe-rs messages rarely name the fault.
pub(super) fn chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(error) = cause {
        text = format!("{}: {error}", text.trim_end_matches('.'));
        cause = error.source();
    }
    text.trim_end_matches('.').to_owned()
}

fn access(error: Error) -> BoardError {
    BoardError::Access(match error {
        Error::Source(SourceError::Disconnected) => "probe not found".into(),
        Error::Source(SourceError::Failed(reason)) => reason,
        other => other.to_string(),
    })
}

/// A chip definition for board operations. Building it opens no probe.
///
/// Verlet cannot tell whether the connected board really carries this chip.
pub struct Board {
    chip: Target,
    port: u8,
    sequence: Arc<dyn ArmDebugSequence>,
}

impl fmt::Debug for Board {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Board")
            .field("chip", &self.chip.name)
            .finish_non_exhaustive()
    }
}

impl Board {
    /// Look up a single-core Cortex-M chip by its exact name.
    ///
    /// # Errors
    /// Returns [`BoardError::Unsupported`] for any other chip.
    pub fn new(chip: &str) -> Result<Self, BoardError> {
        let ProbeMemory { chip, port, .. } =
            ProbeMemory::new(chip).map_err(|e| BoardError::Unsupported(e.to_string()))?;
        let DebugSequence::Arm(sequence) = chip.debug_sequence.clone() else {
            return Err(BoardError::Unsupported("no Arm debug sequence".into()));
        };
        Ok(Self {
            chip,
            port,
            sequence,
        })
    }

    pub fn chip(&self) -> &str {
        &self.chip.name
    }

    /// Work out what flashing this ELF would erase and write, without a probe.
    ///
    /// # Errors
    /// Returns [`BoardError::Image`] if any loaded byte falls outside flash, or
    /// if the erase would destroy the boot sector without replacing its start.
    pub fn plan(&self, elf: &[u8]) -> Result<FlashPlan, BoardError> {
        FlashPlan::new(&self.chip, elf)
    }

    /// Plan the bytes that another process reviewed with [`Self::plan`], as
    /// address and data pairs.
    ///
    /// # Errors
    /// As [`Self::plan`].
    pub fn plan_segments(&self, data: Vec<(u64, Vec<u8>)>) -> Result<FlashPlan, BoardError> {
        FlashPlan::from_segments(&self.chip, data)
    }

    /// Compare flash with the image over MEM-AP. Returns the bytes compared.
    /// The firmware keeps running and no breakpoint changes.
    ///
    /// # Errors
    /// Reports the first differing byte, a busy probe or a failed transfer.
    pub fn verify(&self, endpoint: &Endpoint, plan: &FlashPlan) -> Result<u64, BoardError> {
        self.check(plan)?;
        match endpoint {
            Endpoint::Swd(probe, speed) => self
                .reserve(probe, *speed, || probe.open())?
                .memory(|memory| cortex::verify(memory, plan)),
            #[cfg(feature = "mock")]
            Endpoint::Mock(board) => board.reserve(self.chip())?.verify(plan),
        }
    }

    /// Erase the planned sectors, program them, verify and then reset. This
    /// blocks until done. Never stop the process while it runs.
    ///
    /// # Errors
    /// Reports a busy probe before touching the board. After a failed erase,
    /// program or verify step it tries to hold the core halted.
    pub fn flash(
        &self,
        endpoint: &Endpoint,
        plan: &FlashPlan,
        after: AfterFlash,
        _confirmed: Confirmed,
        progress: &mut dyn FnMut(FlashProgress),
    ) -> Result<CoreState, BoardError> {
        self.check(plan)?;
        match endpoint {
            Endpoint::Swd(probe, speed) => flash(
                &mut self.reserve(probe, *speed, || probe.open())?,
                plan,
                after,
                progress,
            ),
            #[cfg(feature = "mock")]
            Endpoint::Mock(board) => {
                flash(&mut *board.reserve(self.chip())?, plan, after, progress)
            }
        }
    }

    /// Reset, halt or resume the core over MEM-AP.
    ///
    /// # Errors
    /// Reports a busy probe before touching the board. [`BoardError::State`]
    /// means that the request was sent but its result is not the requested one.
    pub fn control(
        &self,
        endpoint: &Endpoint,
        action: Action,
        _confirmed: Confirmed,
    ) -> Result<CoreState, BoardError> {
        match endpoint {
            Endpoint::Swd(probe, speed) => self
                .reserve(probe, *speed, || probe.open())?
                .control(action),
            #[cfg(feature = "mock")]
            Endpoint::Mock(board) => Ok(board.reserve(self.chip())?.execute(action)),
        }
    }

    pub(super) fn check(&self, plan: &FlashPlan) -> Result<(), BoardError> {
        if plan.chip() == self.chip.name {
            Ok(())
        } else {
            Err(BoardError::Image(format!(
                "the plan is for {}, not {}",
                plan.chip(),
                self.chip.name
            )))
        }
    }

    /// Hold one lease for the whole operation, across every reopen.
    fn reserve<'a, F: FnMut() -> Result<Probe, Error>>(
        &'a self,
        selector: &ProbeSelector,
        speed: SwdSpeed,
        open: F,
    ) -> Result<BoardLink<'a, F>, BoardError> {
        speed.check().map_err(access)?;
        let lease = link::Lease::reserve(selector).map_err(|e| busy(e, selector))?;
        Ok(self.with_lease(lease, speed, open))
    }

    fn with_lease<F: FnMut() -> Result<Probe, Error>>(
        &self,
        lease: link::Lease,
        speed: SwdSpeed,
        open: F,
    ) -> BoardLink<'_, F> {
        BoardLink {
            board: self,
            selector: lease.selector().clone(),
            speed,
            open,
            _lease: lease,
        }
    }

    /// Flash through the probe of a session that has just closed, without
    /// letting go of its lease in between.
    pub(super) fn flash_after(
        &self,
        link: link::Link,
        speed: SwdSpeed,
        plan: &FlashPlan,
        after: AfterFlash,
        progress: &mut dyn FnMut(FlashProgress),
        mut open: impl FnMut(&ProbeSelector) -> Result<Probe, Error>,
    ) -> Result<CoreState, BoardError> {
        let lease = link.into_lease().ok_or_else(|| {
            BoardError::Access("a simulated board has no probe to flash through".into())
        })?;
        let selector = lease.selector().clone();
        flash(
            &mut self.with_lease(lease, speed, || open(&selector)),
            plan,
            after,
            progress,
        )
    }
}

/// Change execution through a memory port that the caller already holds.
pub(super) fn execute(
    memory: &mut dyn ArmMemoryInterface,
    sequence: &dyn ArmDebugSequence,
    core: CoreType,
    action: Action,
) -> Result<CoreState, BoardError> {
    cortex::control(memory, sequence, core, action)
}

fn busy(error: Error, selector: &ProbeSelector) -> BoardError {
    match error {
        Error::ProbeBusy => BoardError::Busy {
            holder: link::holder(selector),
        },
        other => access(other),
    }
}

/// The two ways to reach a board. Tests replace the flash algorithm run.
pub(super) trait Link {
    /// An error means that the debug session never opened.
    fn program(
        &mut self,
        plan: &FlashPlan,
        progress: &mut dyn FnMut(FlashProgress),
    ) -> Result<Programmed, BoardError>;
    fn control(&mut self, action: Action) -> Result<CoreState, BoardError>;
}

pub(super) struct Programmed {
    failure: Option<(Option<FlashPhase>, String)>,
    /// The core was seen halted before the session closed around it.
    held: bool,
}

pub(super) fn flash(
    link: &mut dyn Link,
    plan: &FlashPlan,
    after: AfterFlash,
    progress: &mut dyn FnMut(FlashProgress),
) -> Result<CoreState, BoardError> {
    let Programmed { failure, held } = link.program(plan, progress)?;
    // Only a request that reached the core can have ended the hold.
    let still = |error: &BoardError| held && !matches!(error, BoardError::State { .. });
    if let Some((phase, reason)) = failure {
        // Partial firmware must not start driving the board.
        let halted = match link.control(Action::ResetAndHalt) {
            Ok(core) => core.halted,
            Err(error) => still(&error),
        };
        return Err(BoardError::Flash {
            phase,
            reason,
            halted,
        });
    }
    link.control(match after {
        AfterFlash::Run => Action::Reset,
        AfterFlash::Halt => Action::ResetAndHalt,
    })
    .map_err(|error| BoardError::AfterFlash {
        halted: still(&error),
        error: Box::new(error),
    })
}

struct BoardLink<'a, F> {
    board: &'a Board,
    selector: ProbeSelector,
    speed: SwdSpeed,
    open: F,
    _lease: link::Lease,
}

impl<F: FnMut() -> Result<Probe, Error>> BoardLink<'_, F> {
    fn probe(&mut self) -> Result<Probe, BoardError> {
        let mut probe = (self.open)().map_err(|e| busy(e, &self.selector))?;
        probe
            .select_protocol(WireProtocol::Swd)
            .map_err(|e| BoardError::Access(chain(&e)))?;
        self.speed
            .configure(|khz| probe.set_speed(khz))
            .map_err(access)?;
        Ok(probe)
    }

    fn memory<T>(
        &mut self,
        run: impl FnOnce(&mut dyn ArmMemoryInterface) -> Result<T, BoardError>,
    ) -> Result<T, BoardError> {
        let probe = self.probe()?;
        let mut interface =
            link::mem_ap(probe, Arc::clone(&self.board.sequence)).map_err(access)?;
        let port = FullyQualifiedApAddress::v1_with_default_dp(self.board.port);
        let result = match interface.memory_interface(&port) {
            Ok(mut memory) => run(&mut *memory),
            Err(error) => Err(BoardError::Access(chain(&error))),
        };
        // Closing the port writes no core register, so a halted core stays halted.
        let _ = interface.close().detach();
        result
    }
}

impl<F: FnMut() -> Result<Probe, Error>> Link for BoardLink<'_, F> {
    fn control(&mut self, action: Action) -> Result<CoreState, BoardError> {
        let sequence = Arc::clone(&self.board.sequence);
        let core: CoreType = self.board.chip.cores[0].core_type;
        self.memory(|memory| cortex::control(memory, &*sequence, core, action))
    }

    fn program(
        &mut self,
        plan: &FlashPlan,
        progress: &mut dyn FnMut(FlashProgress),
    ) -> Result<Programmed, BoardError> {
        let probe = self.probe()?;
        let mut chip = self.board.chip.clone();
        let sequence = hold::HoldHalted(Arc::clone(&self.board.sequence));
        chip.debug_sequence = DebugSequence::Arm(Arc::new(sequence));
        // Default permissions refuse any unlock that would erase the chip.
        let mut session = probe
            .attach(chip, Permissions::default())
            .map_err(|e| BoardError::Access(chain(&e)))?;
        let mut phase = None;
        let result = plan.loader(&self.board.chip).and_then(|loader| {
            let mut options = DownloadOptions::default();
            options.verify = true;
            options.progress = events(&mut phase, progress);
            loader.commit(&mut session, options)
        });
        // Leave the flash algorithm behind. The hold keeps the core here until
        // the final step, across the close and reopen of the probe.
        let held = session.core(0).is_ok_and(|mut core| {
            core.reset_and_halt(cortex::HALT_TIMEOUT).is_ok()
                || core.halt(cortex::HALT_TIMEOUT).is_ok()
        });
        Ok(Programmed {
            failure: result.err().map(|error| (phase, chain(&error))),
            held,
        })
    }
}

fn events<'a>(
    current: &'a mut Option<FlashPhase>,
    progress: &'a mut dyn FnMut(FlashProgress),
) -> Events<'a> {
    let phase = |operation| match operation {
        ProgressOperation::Erase => Some(FlashPhase::Erase),
        ProgressOperation::Program => Some(FlashPhase::Program),
        ProgressOperation::Verify => Some(FlashPhase::Verify),
        ProgressOperation::Fill => None,
    };
    let mut totals = [0; 3];
    let mut done = [0; 3];
    Events::new(move |event| match event {
        ProgressEvent::AddProgressBar { operation, total } => {
            if let Some(phase) = phase(operation) {
                totals[phase as usize] += total.unwrap_or_default();
            }
        }
        ProgressEvent::Started(operation) => *current = phase(operation).or(*current),
        ProgressEvent::Progress {
            operation, size, ..
        } => {
            if let Some(phase) = phase(operation) {
                done[phase as usize] += size;
                progress(FlashProgress {
                    phase,
                    done: done[phase as usize],
                    total: totals[phase as usize],
                });
            }
        }
        _ => {}
    })
}

#[cfg(test)]
mod tests;
