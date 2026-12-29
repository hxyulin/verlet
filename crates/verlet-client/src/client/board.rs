//! Board tools of a shared session, with the methods of the in-process
//! `verlet_core::probe::live::LiveBoard`.
use super::operations::Resource;
use super::{Error, Inner, Release, Session, mpsc, pb, reply, request};
use crate::convert::{IMAGE_PART, action_name};
use std::future::{Future as _, poll_fn};
use std::ops::Range;
use std::pin::pin;
use std::sync::Arc;
use std::task::Poll;
use verlet_core::diagnostic::{Diagnostic, DiagnosticKind, ImageMatch, Trace};
use verlet_core::probe::board::{
    Action, AfterFlash, BoardChange, BoardError, BoardId, BootImpact, Confirmed, CoreState,
    FlashPhase, FlashPlan, FlashProgress, Sector,
};
use verlet_core::probe::inspection::{
    CoreSnapshot, DebugImage, Halt, MAX_STACK_BYTES, RegisterWidth, StackWindow,
};
#[cfg(not(target_family = "wasm"))]
use verlet_core::wait;
use verlet_wire as wire;

/// Progress messages that wait for the caller. Later ones replace nothing and
/// are dropped.
const PROGRESS_QUEUE: usize = 64;

/// Inspection and control of the board behind one shared session. The daemon
/// keeps the probe, the watches and the other clients in place.
///
/// Clones share the handle.
#[derive(Clone)]
pub struct LiveBoard {
    _release: Arc<Release>,
    inner: Arc<Inner>,
    handle: u64,
    chip: String,
    probe: Option<String>,
    simulated: bool,
    flash: Vec<Range<u64>>,
}

impl std::fmt::Debug for LiveBoard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveBoard")
            .field("chip", &self.chip)
            .field("simulated", &self.simulated)
            .finish_non_exhaustive()
    }
}

async fn info(inner: &Inner, handle: u64) -> Result<pb::BoardInfo, Error> {
    let request = request::Body::Board(pb::GetBoard { handle });
    match inner.call_async(request).await? {
        reply::Body::Board(info) => Ok(info),
        _ => Err(Error::malformed()),
    }
}

fn length(bytes: usize) -> u32 {
    // The daemon rejects anything over its own much smaller limit.
    u32::try_from(bytes).unwrap_or(u32::MAX)
}

fn progress(p: &pb::FlashProgress) -> Option<FlashProgress> {
    let phase = [FlashPhase::Erase, FlashPhase::Program, FlashPhase::Verify]
        .into_iter()
        .find(|phase| phase.to_string() == p.phase)?;
    Some(FlashProgress {
        phase,
        done: p.done,
        total: p.total,
    })
}

impl Session {
    /// As [`Self::board_async`].
    ///
    /// # Errors
    /// As [`Self::board_async`].
    #[cfg(not(target_family = "wasm"))]
    pub fn board(&self) -> Result<Option<LiveBoard>, Error> {
        wait(self.board_async())
    }

    /// Board tools for an attached probe, or for a mock that stands for an
    /// STM32H723VG. Nothing reaches the target.
    ///
    /// # Errors
    /// `unsupported_request` from a daemon that predates them, and connection
    /// failures.
    pub async fn board_async(&self) -> Result<Option<LiveBoard>, Error> {
        let info = info(&self.inner, self.handle).await?;
        let flash = info
            .flash
            .iter()
            .map(|r| Ok(r.address..r.address.checked_add(r.size).ok_or_else(Error::malformed)?))
            .collect::<Result<_, Error>>()?;
        Ok(info.chip.map(|chip| LiveBoard {
            _release: Arc::clone(&self._release),
            inner: Arc::clone(&self.inner),
            handle: self.handle,
            chip,
            probe: info.probe,
            simulated: info.simulated,
            flash,
        }))
    }
}

impl LiveBoard {
    /// Whether the open device is a simulated board. It never reaches hardware.
    pub fn simulated(&self) -> bool {
        self.simulated
    }

    /// The exact chip of the session.
    pub fn chip(&self) -> &str {
        &self.chip
    }

    /// The selector of the probe that the session holds. Absent for a mock and
    /// from a daemon that predates it.
    pub fn probe(&self) -> Option<&str> {
        self.probe.as_deref()
    }

    /// As [`Self::ended_async`].
    ///
    /// # Errors
    /// As [`Self::ended_async`].
    #[cfg(not(target_family = "wasm"))]
    pub fn ended(&self) -> Result<bool, Error> {
        wait(self.ended_async())
    }

    /// Whether the session has closed.
    ///
    /// # Errors
    /// Reports a lost connection.
    pub async fn ended_async(&self) -> Result<bool, Error> {
        Ok(info(&self.inner, self.handle).await?.ended)
    }

    /// As [`Self::ends_session_async`].
    ///
    /// # Errors
    /// As [`Self::ends_session_async`].
    #[cfg(not(target_family = "wasm"))]
    pub fn ends_session(&self, action: Action) -> Result<bool, Error> {
        wait(self.ends_session_async(action))
    }

    /// Whether this action would close the session for every client.
    ///
    /// # Errors
    /// Reports a lost connection.
    pub async fn ends_session_async(&self, action: Action) -> Result<bool, Error> {
        let info = info(&self.inner, self.handle).await?;
        Ok(info.ending_actions.iter().any(|a| a == action_name(action)))
    }

    /// As [`Self::read_memory_async`].
    ///
    /// # Errors
    /// As [`Self::read_memory_async`].
    #[cfg(not(target_family = "wasm"))]
    pub fn read_memory(&self, address: u64, bytes: usize) -> Result<Vec<u8>, Error> {
        wait(self.read_memory_async(address, bytes))
    }

    /// Copy bytes from one RAM or flash region while the core keeps running.
    ///
    /// # Errors
    /// Rejects empty, long and unmapped ranges, and reports failed transfers.
    pub async fn read_memory_async(&self, address: u64, bytes: usize) -> Result<Vec<u8>, Error> {
        let read = request::Body::BoardMemory(pb::ReadBoardMemory {
            handle: self.handle,
            address,
            length: length(bytes),
        });
        match self.inner.call_async(read).await? {
            reply::Body::BoardMemory(data) if data.len() == bytes => Ok(data),
            _ => Err(Error::malformed()),
        }
    }

    /// As [`Self::read_register_async`].
    ///
    /// # Errors
    /// As [`Self::read_register_async`].
    #[cfg(not(target_family = "wasm"))]
    pub fn read_register(&self, address: u64, width: RegisterWidth) -> Result<u32, Error> {
        wait(self.read_register_async(address, width))
    }

    /// Read one peripheral register. The read can clear a flag or take data
    /// from a FIFO.
    ///
    /// # Errors
    /// Rejects addresses off the peripheral buses and reports failed transfers.
    pub async fn read_register_async(
        &self,
        address: u64,
        width: RegisterWidth,
    ) -> Result<u32, Error> {
        let read = request::Body::BoardRegister(pb::ReadBoardRegister {
            handle: self.handle,
            address,
            bits: width.bytes() as u32 * 8,
        });
        match self.inner.call_async(read).await? {
            reply::Body::BoardRegister(value) => Ok(value),
            _ => Err(Error::malformed()),
        }
    }

    /// As [`Self::faults_async`].
    ///
    /// # Errors
    /// As [`Self::faults_async`].
    #[cfg(not(target_family = "wasm"))]
    pub fn faults(&self) -> Result<Diagnostic, Error> {
        wait(self.faults_async())
    }

    /// Decode the fault status without halting. The session's recordings
    /// receive the report.
    ///
    /// # Errors
    /// Reports failed transfers.
    pub async fn faults_async(&self) -> Result<Diagnostic, Error> {
        let read = request::Body::BoardFaults(pb::GetBoard {
            handle: self.handle,
        });
        match self.inner.call_async(read).await? {
            reply::Body::BoardFaults(d) => Ok(wire::parse_diagnostic(d)?),
            _ => Err(Error::malformed()),
        }
    }

    fn copy(&self, halt: Halt, stack_bytes: usize, hold: bool) -> request::Body {
        request::Body::CaptureCore(pb::CaptureCore {
            handle: self.handle,
            halt: halt == Halt::Allow,
            stack_bytes: length(stack_bytes),
            hold,
        })
    }

    /// As [`Self::capture_async`].
    ///
    /// # Errors
    /// As [`Self::capture_async`].
    #[cfg(not(target_family = "wasm"))]
    pub fn capture(&self, halt: Halt, stack_bytes: usize) -> Result<Diagnostic, Error> {
        wait(self.capture_async(halt, stack_bytes))
    }

    /// Copy the core registers and fault status of a stopped core. The
    /// session's recordings receive the report.
    ///
    /// # Errors
    /// `halt_required` for a running core without [`Halt::Allow`], and failed
    /// transfers.
    pub async fn capture_async(&self, halt: Halt, stack_bytes: usize) -> Result<Diagnostic, Error> {
        let copy = self.copy(halt, stack_bytes, false);
        match self.inner.call_async(copy).await? {
            reply::Body::CoreCapture(capture) => diagnostic(capture.diagnostic),
            _ => Err(Error::malformed()),
        }
    }

    /// As [`Self::backtrace_async`].
    ///
    /// # Errors
    /// As [`Self::backtrace_async`].
    #[cfg(not(target_family = "wasm"))]
    pub fn backtrace(
        &self,
        image: &DebugImage,
        halt: Halt,
        stack_bytes: usize,
    ) -> Result<Diagnostic, Error> {
        wait(self.backtrace_async(image, halt, stack_bytes))
    }

    /// Capture and unwind with the running build's image. The image stays in
    /// this process. The daemon receives only the finished trace, which it adds
    /// to the report for the session's recordings.
    ///
    /// # Errors
    /// As [`Self::capture_async`], and `artifact_mismatch` for another build,
    /// before any halt.
    pub async fn backtrace_async(
        &self,
        image: &DebugImage,
        halt: Halt,
        stack_bytes: usize,
    ) -> Result<Diagnostic, Error> {
        let matched = self.check_image_async(image).await?;
        // If anything below fails, the release publishes the capture without
        // a trace.
        let copy = self.copy(halt, stack_bytes, true);
        let (reply, _held) = self.inner.hold(copy).await?;
        let reply::Body::CoreCapture(held) = reply else {
            return Err(Error::malformed());
        };
        let resource = held.resource.ok_or_else(Error::malformed)?;
        let snapshot = snapshot(diagnostic(held.diagnostic)?, held.stacks)?;
        let trace = Trace::new(matched, image.backtrace(&snapshot));
        let finish = request::Body::FinishCapture(pb::FinishCapture {
            resource,
            trace: Some(wire::backtrace(&trace)),
        });
        match self.inner.call_async(finish).await? {
            reply::Body::CoreCapture(capture) => diagnostic(capture.diagnostic),
            _ => Err(Error::malformed()),
        }
    }

    /// As [`Self::check_image_async`].
    ///
    /// # Errors
    /// As [`Self::check_image_async`].
    #[cfg(not(target_family = "wasm"))]
    pub fn check_image(&self, image: &DebugImage) -> Result<ImageMatch, Error> {
        wait(self.check_image_async(image))
    }

    /// Compare samples of the image's code with flash, without halting.
    ///
    /// # Errors
    /// Returns `artifact_mismatch` if any sampled byte differs, and
    /// `unsupported_request` from a daemon that does not name the chip's flash.
    pub async fn check_image_async(&self, image: &DebugImage) -> Result<ImageMatch, Error> {
        if self.flash.is_empty() {
            return Err(Error::new(
                "unsupported_request",
                "the running daemon is too old to check a debug image. Restart it",
            ));
        }
        let mut compared = 0;
        for (address, expected) in image.samples(&self.flash) {
            if self.read_memory_async(address, expected.len()).await? != expected {
                return Err(verlet_core::Error::ArtifactMismatch.into());
            }
            compared += expected.len();
        }
        Ok(ImageMatch::compared(compared))
    }

    /// As [`Self::identify_async`].
    ///
    /// # Errors
    /// As [`Self::identify_async`].
    #[cfg(not(target_family = "wasm"))]
    pub fn identify(&self) -> Result<BoardId, Error> {
        wait(self.identify_async())
    }

    /// Read the factory ID of the connected chip. The firmware keeps running.
    ///
    /// # Errors
    /// `board_unidentified` for a chip without a known or programmed ID,
    /// `unsupported_request` from a daemon that predates this, and failed
    /// transfers.
    pub async fn identify_async(&self) -> Result<BoardId, Error> {
        let request = request::Body::IdentifyBoard(pb::GetBoard {
            handle: self.handle,
        });
        match self.inner.call_async(request).await? {
            reply::Body::BoardIdentity(id) => id.parse().map_err(|_| Error::malformed()),
            _ => Err(Error::malformed()),
        }
    }

    /// As [`Self::verify_async`].
    ///
    /// # Errors
    /// As [`Self::verify_async`].
    #[cfg(not(target_family = "wasm"))]
    pub fn verify(&self, plan: &FlashPlan) -> Result<u64, Error> {
        wait(self.verify_async(plan))
    }

    /// Compare flash with a plan's image while the firmware runs. Returns the
    /// bytes compared.
    ///
    /// # Errors
    /// Reports the first differing byte, a plan for another chip and failed
    /// transfers.
    pub async fn verify_async(&self, plan: &FlashPlan) -> Result<u64, Error> {
        self.check_plan(plan)?;
        for (address, expected) in plan.pieces() {
            let found = self.read_memory_async(address, expected.len()).await?;
            FlashPlan::compare(address, expected, &found)?;
        }
        Ok(plan.image_bytes())
    }

    fn check_plan(&self, plan: &FlashPlan) -> Result<(), Error> {
        if plan.chip().eq_ignore_ascii_case(&self.chip) {
            return Ok(());
        }
        Err(BoardError::Image(format!(
            "the plan is for {}, not {}",
            plan.chip(),
            self.chip
        ))
        .into())
    }

    async fn stage(&self, data: &[(u64, Vec<u8>)]) -> Result<Resource, Error> {
        let mut image: Option<Resource> = None;
        for (start, bytes) in data {
            for (address, part) in (*start..).step_by(IMAGE_PART).zip(bytes.chunks(IMAGE_PART)) {
                let stage = request::Body::StageImage(pb::StageImage {
                    handle: self.handle,
                    image: image.as_ref().map(Resource::id),
                    address,
                    data: part.to_vec(),
                });
                match &image {
                    None => image = Some(self.inner.acquire_async(stage).await?.0),
                    Some(_) => match self.inner.call_async(stage).await? {
                        reply::Body::Resource(_) => {}
                        _ => return Err(Error::malformed()),
                    },
                }
            }
        }
        image.ok_or_else(|| BoardError::Image("it has no loadable data".into()).into())
    }

    /// As [`Self::plan_async`].
    ///
    /// # Errors
    /// As [`Self::plan_async`].
    #[cfg(not(target_family = "wasm"))]
    pub fn plan(&self, elf: &[u8]) -> Result<FlashPlan, Error> {
        wait(self.plan_async(elf))
    }

    /// Work out what flashing this ELF would erase and write. The daemon
    /// plans the image, because it knows the chip. Nothing reaches the target.
    ///
    /// # Errors
    /// `invalid_image` if the image does not fit the chip, and
    /// `unsupported_request` from a daemon that predates this.
    pub async fn plan_async(&self, elf: &[u8]) -> Result<FlashPlan, Error> {
        let mut data = FlashPlan::image_segments(elf)?;
        data.sort_by_key(|(address, _)| *address);
        let image = self.stage(&data).await?;
        let request = request::Body::PlanImage(pb::PlanImage {
            handle: self.handle,
            image: image.id(),
        });
        let reply::Body::FlashPlan(plan) = self.inner.call_async(request).await? else {
            return Err(Error::malformed());
        };
        let sectors = plan
            .erase
            .iter()
            .map(|s| Sector {
                address: s.address,
                size: s.size,
            })
            .collect();
        let boot = match plan.boot {
            Some(pb::flash_plan::Boot::Replaced(address)) => BootImpact::Replaced { address },
            Some(pb::flash_plan::Boot::Kept(address)) => BootImpact::Kept { address },
            None => BootImpact::Unknown,
        };
        Ok(FlashPlan::planned(
            plan.chip,
            data,
            sectors,
            boot,
            plan.vector_warning,
            plan.warnings,
        ))
    }

    fn changed(reply: reply::Body) -> Result<BoardChange, Error> {
        match reply {
            reply::Body::BoardChange(c) => Ok(BoardChange {
                core: CoreState {
                    halted: c.halted,
                    pc: c.pc,
                },
                session_ended: c.session_ended,
            }),
            _ => Err(Error::uncertain()),
        }
    }

    /// As [`Self::control_async`].
    ///
    /// # Errors
    /// As [`Self::control_async`].
    #[cfg(not(target_family = "wasm"))]
    pub fn control(&self, action: Action, confirmed: Confirmed) -> Result<BoardChange, Error> {
        wait(self.control_async(action, confirmed))
    }

    /// Reset, halt or resume the core. See [`Self::ends_session_async`].
    ///
    /// # Errors
    /// `permission_denied` unless this connection could detach the session,
    /// `recording_active` while a recording would lose its firmware, and
    /// `outcome_unknown` if the connection broke after the request was sent.
    /// After any other failure, ask [`Self::ended_async`].
    pub async fn control_async(
        &self,
        action: Action,
        _confirmed: Confirmed,
    ) -> Result<BoardChange, Error> {
        let control = request::Body::ControlBoard(pb::ControlBoard {
            handle: self.handle,
            action: action_name(action).into(),
            confirmed: true,
        });
        Self::changed(self.inner.call_async(control).await?)
    }

    /// As [`Self::flash_async`].
    ///
    /// # Errors
    /// As [`Self::flash_async`].
    #[cfg(not(target_family = "wasm"))]
    pub fn flash(
        &self,
        plan: &FlashPlan,
        after: AfterFlash,
        confirmed: Confirmed,
        progress: impl FnMut(FlashProgress),
    ) -> Result<BoardChange, Error> {
        wait(self.flash_async(plan, after, confirmed, progress))
    }

    /// Erase, program, verify and reset the board with a reviewed plan. The
    /// daemon plans the same bytes again and refuses if its sectors differ.
    ///
    /// On a physical board the daemon closes the session for every client and
    /// keeps the probe to the end. It finishes even if this process goes away.
    /// A daemon that predates `progress` never reports any.
    ///
    /// # Errors
    /// As [`Self::control_async`], and `wrong_board` or `board_unidentified` for
    /// a plan with [`FlashPlan::board`]. A refusal leaves the session open.
    pub async fn flash_async(
        &self,
        plan: &FlashPlan,
        after: AfterFlash,
        _confirmed: Confirmed,
        mut progress: impl FnMut(FlashProgress),
    ) -> Result<BoardChange, Error> {
        self.check_plan(plan)?;
        let image = self.stage(plan.data()).await?;
        let flash = pb::FlashBoard {
            handle: self.handle,
            image: image.id(),
            erase: plan
                .sectors()
                .iter()
                .map(|s| pb::FlashSector {
                    address: s.address,
                    size: s.size,
                })
                .collect(),
            halt: after == AfterFlash::Halt,
            confirmed: true,
            progress: true,
            board_id: plan.board().map(|id| id.to_string()),
        };
        let flash = match plan.board() {
            Some(_) => request::Body::FlashIdentified(flash),
            None => request::Body::FlashBoard(flash),
        };
        let (sender, mut reports) = mpsc::channel(PROGRESS_QUEUE);
        let mut answer = pin!(self.inner.send(flash, false, Some(sender)));
        let mut tell = |report: pb::FlashProgress| {
            if let Some(report) = self::progress(&report) {
                progress(report);
            }
        };
        let answer = poll_fn(|cx| {
            while let Poll::Ready(Some(report)) = reports.poll_recv(cx) {
                tell(report);
            }
            answer.as_mut().poll(cx)
        })
        .await?;
        while let Ok(report) = reports.try_recv() {
            tell(report);
        }
        Self::changed(answer.body)
    }
}

fn diagnostic(d: Option<wire::pb::Diagnostic>) -> Result<Diagnostic, Error> {
    Ok(wire::parse_diagnostic(d.ok_or_else(Error::malformed)?)?)
}

/// What the unwinder needs, rebuilt from a held capture.
fn snapshot(d: Diagnostic, stacks: Vec<pb::StackWindow>) -> Result<CoreSnapshot, Error> {
    let DiagnosticKind::Core(core) = d.kind else {
        return Err(Error::malformed());
    };
    if stacks.len() > 2 || stacks.iter().any(|s| s.data.len() > MAX_STACK_BYTES) {
        return Err(Error::malformed());
    }
    Ok(CoreSnapshot {
        stop: core.stop,
        locked_up: core.locked_up,
        registers: core.registers,
        faults: core.faults,
        stacks: stacks
            .into_iter()
            .map(|s| StackWindow {
                address: s.address,
                bytes: s.data,
            })
            .collect(),
    })
}
