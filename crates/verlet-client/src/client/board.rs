//! Board tools of a shared session, with the methods of the in-process
//! [`verlet_core::probe::live::LiveBoard`].
use super::operations::Resource;
use super::{Error, Inner, Release, Session, pb, reply, request};
use crate::convert::{IMAGE_PART, action_name};
use std::sync::Arc;
use verlet_core::diagnostic::{Diagnostic, DiagnosticKind, ImageMatch, Trace};
use verlet_core::probe::board::{
    Action, AfterFlash, BoardError, BoardId, Confirmed, CoreState, FlashPlan, FlashProgress,
};
use verlet_core::probe::inspection::{
    CoreSnapshot, DebugImage, Halt, MAX_STACK_BYTES, RegisterWidth, StackWindow,
};
use verlet_core::probe::live::BoardChange;
use verlet_wire as wire;

/// Inspection and control of the board behind one shared session. The daemon
/// keeps the probe, the watches and the other clients in place.
///
/// Every call blocks until the daemon answers. Clones share the handle.
#[derive(Clone)]
pub struct LiveBoard {
    _release: Arc<Release>,
    inner: Arc<Inner>,
    handle: u64,
    chip: String,
    probe: Option<String>,
    simulated: bool,
}

impl std::fmt::Debug for LiveBoard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveBoard")
            .field("chip", &self.chip)
            .field("simulated", &self.simulated)
            .finish_non_exhaustive()
    }
}

fn info(inner: &Inner, handle: u64) -> Result<pb::BoardInfo, Error> {
    match inner.call(request::Body::Board(pb::GetBoard { handle }))? {
        reply::Body::Board(info) => Ok(info),
        _ => Err(Error::malformed()),
    }
}

fn length(bytes: usize) -> u32 {
    // The daemon rejects anything over its own much smaller limit.
    u32::try_from(bytes).unwrap_or(u32::MAX)
}

impl Session {
    /// Board tools for an attached probe, or for a mock that stands for an
    /// STM32H723VG. Nothing reaches the target.
    ///
    /// # Errors
    /// `unsupported_request` from a daemon that predates them, and connection
    /// failures.
    pub fn board(&self) -> Result<Option<LiveBoard>, Error> {
        let info = info(&self.inner, self.handle)?;
        Ok(info.chip.map(|chip| LiveBoard {
            _release: Arc::clone(&self._release),
            inner: Arc::clone(&self.inner),
            handle: self.handle,
            chip,
            probe: info.probe,
            simulated: info.simulated,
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

    /// Whether the session has closed.
    ///
    /// # Errors
    /// Reports a lost connection.
    pub fn ended(&self) -> Result<bool, Error> {
        Ok(info(&self.inner, self.handle)?.ended)
    }

    /// Whether this action would close the session for every client.
    ///
    /// # Errors
    /// Reports a lost connection.
    pub fn ends_session(&self, action: Action) -> Result<bool, Error> {
        let info = info(&self.inner, self.handle)?;
        Ok(info.ending_actions.iter().any(|a| a == action_name(action)))
    }

    /// Copy bytes from one RAM or flash region while the core keeps running.
    ///
    /// # Errors
    /// Rejects empty, long and unmapped ranges, and reports failed transfers.
    pub fn read_memory(&self, address: u64, bytes: usize) -> Result<Vec<u8>, Error> {
        let read = pb::ReadBoardMemory {
            handle: self.handle,
            address,
            length: length(bytes),
        };
        match self.inner.call(request::Body::BoardMemory(read))? {
            reply::Body::BoardMemory(data) if data.len() == bytes => Ok(data),
            _ => Err(Error::malformed()),
        }
    }

    /// Read one peripheral register. The read can clear a flag or take data
    /// from a FIFO.
    ///
    /// # Errors
    /// Rejects addresses off the peripheral buses and reports failed transfers.
    pub fn read_register(&self, address: u64, width: RegisterWidth) -> Result<u32, Error> {
        let read = pb::ReadBoardRegister {
            handle: self.handle,
            address,
            bits: width.bytes() as u32 * 8,
        };
        match self.inner.call(request::Body::BoardRegister(read))? {
            reply::Body::BoardRegister(value) => Ok(value),
            _ => Err(Error::malformed()),
        }
    }

    /// Decode the fault status without halting. The session's recordings
    /// receive the report.
    ///
    /// # Errors
    /// Reports failed transfers.
    pub fn faults(&self) -> Result<Diagnostic, Error> {
        let request = pb::GetBoard {
            handle: self.handle,
        };
        match self.inner.call(request::Body::BoardFaults(request))? {
            reply::Body::BoardFaults(d) => Ok(wire::parse_diagnostic(d)?),
            _ => Err(Error::malformed()),
        }
    }

    fn copy(&self, halt: Halt, stack_bytes: usize, hold: bool) -> Result<pb::CoreCapture, Error> {
        let request = pb::CaptureCore {
            handle: self.handle,
            halt: halt == Halt::Allow,
            stack_bytes: length(stack_bytes),
            hold,
        };
        match self.inner.call(request::Body::CaptureCore(request))? {
            reply::Body::CoreCapture(capture) => Ok(capture),
            _ => Err(Error::malformed()),
        }
    }

    /// Copy the core registers and fault status of a stopped core. The
    /// session's recordings receive the report.
    ///
    /// # Errors
    /// `halt_required` for a running core without [`Halt::Allow`], and failed
    /// transfers.
    pub fn capture(&self, halt: Halt, stack_bytes: usize) -> Result<Diagnostic, Error> {
        diagnostic(self.copy(halt, stack_bytes, false)?.diagnostic)
    }

    /// Capture and unwind with the running build's image. The image stays in
    /// this process. The daemon receives only the finished trace, which it adds
    /// to the report for the session's recordings.
    ///
    /// # Errors
    /// As [`Self::capture`], and `artifact_mismatch` for another build, before
    /// any halt.
    pub fn backtrace(
        &self,
        image: &DebugImage,
        halt: Halt,
        stack_bytes: usize,
    ) -> Result<Diagnostic, Error> {
        let matched = self.check_image(image)?;
        let release = self.inner.reserve_release()?;
        let held = self.copy(halt, stack_bytes, true)?;
        let id = held.resource.ok_or_else(Error::malformed)?;
        // If anything below fails, this publishes the capture without a trace.
        let _held = Release::new(
            release,
            self.inner
                .request(request::Body::Release(pb::Resource { id })),
        );
        let snapshot = snapshot(diagnostic(held.diagnostic)?, held.stacks)?;
        let trace = Trace::new(matched, image.backtrace(&snapshot));
        let finish = pb::FinishCapture {
            resource: id,
            trace: Some(wire::backtrace(&trace)),
        };
        match self.inner.call(request::Body::FinishCapture(finish))? {
            reply::Body::CoreCapture(capture) => diagnostic(capture.diagnostic),
            _ => Err(Error::malformed()),
        }
    }

    /// Compare samples of the image's code with flash, without halting.
    ///
    /// # Errors
    /// Returns `artifact_mismatch` if any sampled byte differs.
    pub fn check_image(&self, image: &DebugImage) -> Result<ImageMatch, Error> {
        image.check_with(&self.chip, |address, length| {
            self.read_memory(address, length)
        })
    }

    /// Read the factory ID of the connected chip. The firmware keeps running.
    ///
    /// # Errors
    /// `board_unidentified` for a chip without a known or programmed ID,
    /// `unsupported_request` from a daemon that predates this, and failed
    /// transfers.
    pub fn identify(&self) -> Result<BoardId, Error> {
        let request = request::Body::IdentifyBoard(pb::GetBoard {
            handle: self.handle,
        });
        match self.inner.call(request)? {
            reply::Body::BoardIdentity(id) => id.parse().map_err(|_| Error::malformed()),
            _ => Err(Error::malformed()),
        }
    }

    /// Compare flash with a plan's image while the firmware runs. Returns the
    /// bytes compared.
    ///
    /// # Errors
    /// Reports the first differing byte, a plan for another chip and failed
    /// transfers.
    pub fn verify(&self, plan: &FlashPlan) -> Result<u64, Error> {
        self.check_plan(plan)?;
        plan.verify_with(|address, length| self.read_memory(address, length))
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

    fn changed(&self, body: request::Body) -> Result<BoardChange, Error> {
        match self.inner.call(body)? {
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

    /// Reset, halt or resume the core. See [`Self::ends_session`].
    ///
    /// # Errors
    /// `permission_denied` unless this connection could detach the session,
    /// `recording_active` while a recording would lose its firmware, and
    /// `outcome_unknown` if the connection broke after the request was sent.
    /// After any other failure, ask [`Self::ended`].
    pub fn control(&self, action: Action, _confirmed: Confirmed) -> Result<BoardChange, Error> {
        self.changed(request::Body::ControlBoard(pb::ControlBoard {
            handle: self.handle,
            action: action_name(action).into(),
            confirmed: true,
        }))
    }

    /// Erase, program, verify and reset the board with a reviewed plan. The
    /// daemon plans the same bytes again and refuses if its sectors differ.
    ///
    /// On a physical board the daemon closes the session for every client and
    /// keeps the probe to the end. It finishes even if this process goes away.
    /// `progress` is never called, because the daemon reports only the result.
    ///
    /// # Errors
    /// As [`Self::control`], and `wrong_board` or `board_unidentified` for a
    /// plan with [`FlashPlan::board`]. A refusal leaves the session open.
    pub fn flash(
        &self,
        plan: &FlashPlan,
        after: AfterFlash,
        _confirmed: Confirmed,
        _progress: &mut dyn FnMut(FlashProgress),
    ) -> Result<BoardChange, Error> {
        self.check_plan(plan)?;
        let mut image: Option<Resource> = None;
        for (start, bytes) in plan.data() {
            for (offset, part) in (0..).step_by(IMAGE_PART).zip(bytes.chunks(IMAGE_PART)) {
                let stage = request::Body::StageImage(pb::StageImage {
                    handle: self.handle,
                    image: image.as_ref().map(Resource::id),
                    address: start + offset,
                    data: part.to_vec(),
                });
                match &image {
                    None => image = Some(self.inner.acquire(stage)?.0),
                    Some(_) => match self.inner.call(stage)? {
                        reply::Body::Resource(_) => {}
                        _ => return Err(Error::malformed()),
                    },
                }
            }
        }
        let image = image.ok_or_else(|| Error::invalid("the flash plan is empty"))?;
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
            board_id: plan.board().map(|id| id.to_string()),
        };
        self.changed(match plan.board() {
            Some(_) => request::Body::FlashIdentified(flash),
            None => request::Body::FlashBoard(flash),
        })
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
