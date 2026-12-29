//! Board tools on the probe that an attachment already holds.
//!
//! Every client with a handle can inspect. Only a client that could detach the
//! session, by attaching it or presenting its token, can change the core or flash, and only with the user's consent.
use super::operations::Resource;
use super::{Conn, Error, pb, reply};
use crate::convert::{ACTIONS, IMAGE_PART, action_name};
use tokio::sync::mpsc;
use verlet_core::probe::board::{
    Action, AfterFlash, Board, BoardError, BoardId, BootImpact, Confirmed, FLASH_IMPACT, FlashPlan,
    FlashProgress, Sector,
};
use verlet_core::probe::inspection::{Halt, RegisterWidth};
use verlet_core::probe::live::{BoardChange, LiveBoard};
use verlet_core::{SessionId, SourceError};
use verlet_wire as wire;

/// More than the flash of any chip that Verlet knows.
const MAX_IMAGE: usize = 32 * 1024 * 1024;

/// Keeps new recordings out while the board changes, and forgets a session
/// that the change has ended.
struct Changing<'a> {
    conn: &'a Conn,
    core: SessionId,
    board: &'a LiveBoard,
}

impl Drop for Changing<'_> {
    fn drop(&mut self) {
        let ended = self.board.ended();
        self.conn.shared.lock().sessions.retain(|_, a| {
            if a.core == self.core {
                a.changing = false;
            }
            !(ended && a.core == self.core)
        });
    }
}

fn change(change: BoardChange) -> reply::Body {
    reply::Body::BoardChange(pb::BoardChange {
        halted: change.core.halted,
        pc: change.core.pc,
        session_ended: change.session_ended,
    })
}

fn confirm(confirmed: bool, impact: &str) -> Result<Confirmed, Error> {
    if !confirmed {
        return Err(Error::new("confirmation_required", impact));
    }
    Ok(Confirmed::by_user())
}

fn plan(
    session: &verlet_core::Session,
    parts: Vec<(u64, Vec<u8>)>,
) -> Result<FlashPlan, BoardError> {
    let chip = session.chip().expect("a board session names its chip");
    Board::new(chip)?.plan_segments(parts)
}

impl Conn {
    fn board(&self, handle: u64) -> Result<(verlet_core::Session, LiveBoard), Error> {
        let session = self.session(handle)?;
        let board = session
            .board()
            .ok_or_else(|| Error::new("unsupported_target", "this session has no board tools"))?;
        Ok((session, board))
    }

    pub(super) fn board_info(&self, handle: u64) -> Result<reply::Body, Error> {
        let session = self.session(handle)?;
        let info = session
            .board()
            .map_or_else(pb::BoardInfo::default, |b| pb::BoardInfo {
                chip: session.chip().map(str::to_owned),
                simulated: b.simulated(),
                ended: b.ended(),
                flash: b
                    .flash_regions()
                    .unwrap_or_default()
                    .iter()
                    .map(|r| pb::FlashSector {
                        address: r.start,
                        size: r.end - r.start,
                    })
                    .collect(),
                probe: b.probe().map(ToString::to_string),
                ending_actions: ACTIONS
                    .into_iter()
                    .filter(|&action| b.ends_session(action))
                    .map(|action| action_name(action).to_owned())
                    .collect(),
            });
        Ok(reply::Body::Board(info))
    }

    pub(super) fn identify_board(&self, handle: u64) -> Result<reply::Body, Error> {
        let (_, board) = self.board(handle)?;
        Ok(reply::Body::BoardIdentity(board.identify()?.to_string()))
    }

    pub(super) fn board_memory(&self, r: &pb::ReadBoardMemory) -> Result<reply::Body, Error> {
        let (_, board) = self.board(r.handle)?;
        let bytes = board.read_memory(r.address, r.length as usize)?;
        Ok(reply::Body::BoardMemory(bytes))
    }

    pub(super) fn board_register(&self, r: &pb::ReadBoardRegister) -> Result<reply::Body, Error> {
        let (_, board) = self.board(r.handle)?;
        let width = RegisterWidth::from_bits(r.bits)
            .ok_or_else(|| Error::invalid("a register has 8, 16 or 32 bits"))?;
        let value = board.read_register(r.address, width)?;
        Ok(reply::Body::BoardRegister(value))
    }

    pub(super) fn board_faults(&self, handle: u64) -> Result<reply::Body, Error> {
        let (_, board) = self.board(handle)?;
        Ok(reply::Body::BoardFaults(wire::diagnostic(&board.faults()?)))
    }

    pub(super) fn capture_core(&self, r: &pb::CaptureCore) -> Result<reply::Body, Error> {
        let (_, board) = self.board(r.handle)?;
        let halt = if r.halt { Halt::Allow } else { Halt::Never };
        let held = board.hold(halt, r.stack_bytes as usize)?;
        if !r.hold {
            let diagnostic = held.finish(None)?;
            return Ok(reply::Body::CoreCapture(pb::CoreCapture {
                diagnostic: Some(wire::diagnostic(&diagnostic)),
                ..Default::default()
            }));
        }
        let mut capture = pb::CoreCapture {
            diagnostic: Some(wire::diagnostic(&held.diagnostic())),
            resource: None,
            stacks: held
                .snapshot()
                .stacks
                .iter()
                .map(|s| pb::StackWindow {
                    address: s.address,
                    data: s.bytes.clone(),
                })
                .collect(),
        };
        capture.resource = Some(self.store(Resource::Capture(held))?.id);
        Ok(reply::Body::CoreCapture(capture))
    }

    pub(super) fn finish_capture(&self, r: pb::FinishCapture) -> Result<reply::Body, Error> {
        let trace = r
            .trace
            .map(wire::parse_backtrace)
            .transpose()
            .map_err(|_| Error::invalid("invalid stack trace"))?;
        let held = {
            let mut state = self.lock();
            if !matches!(state.resources.get(&r.resource), Some(Resource::Capture(_))) {
                return Err(Error::invalid("unknown core capture"));
            }
            state.resources.remove(&r.resource)
        };
        let Some(Resource::Capture(held)) = held else {
            unreachable!("checked under the same lock")
        };
        let diagnostic = held.finish(trace)?;
        Ok(reply::Body::CoreCapture(pb::CoreCapture {
            diagnostic: Some(wire::diagnostic(&diagnostic)),
            ..Default::default()
        }))
    }

    /// Reserve the board for a change. A recording cannot span a change that
    /// `restarts` the firmware.
    fn change<'a>(
        &'a self,
        core: SessionId,
        board: &'a LiveBoard,
        restarts: bool,
    ) -> Result<Changing<'a>, Error> {
        let granted = self.lock().granted.clone();
        let mut state = self.shared.lock();
        if state.stopped || self.is_closed() {
            return Err(Error::lost());
        }
        let recording = state.jobs.recording(core);
        let (number, attachment) = state
            .sessions
            .iter_mut()
            .find(|(_, a)| a.core == core)
            .ok_or(verlet_core::Error::Source(SourceError::Disconnected))?;
        if !attachment.controlled(granted.contains(number)) {
            return Err(Error::new(
                "permission_denied",
                "changing this board needs the session's token",
            ));
        }
        if attachment.changing {
            return Err(Error::new("busy", "a client is changing the board state"));
        }
        if restarts && recording {
            return Err(Error::new(
                "recording_active",
                "stop the recordings of this session before the firmware restarts",
            ));
        }
        attachment.changing = true;
        Ok(Changing {
            conn: self,
            core,
            board,
        })
    }

    pub(super) fn control_board(&self, r: &pb::ControlBoard) -> Result<reply::Body, Error> {
        let (session, board) = self.board(r.handle)?;
        let action = ACTIONS
            .into_iter()
            .find(|&a| action_name(a) == r.action)
            .ok_or_else(|| Error::invalid("expected reset, reset_halt or run"))?;
        let confirmed = confirm(r.confirmed, action.impact())?;
        let restarts = action != Action::Run || board.ends_session(action);
        let core = session.id().expect("managed session");
        let _changing = self.change(core, &board, restarts)?;
        Ok(change(board.control(action, confirmed)?))
    }

    pub(super) fn stage_image(&self, r: pb::StageImage) -> Result<reply::Body, Error> {
        self.board(r.handle)?;
        if r.data.is_empty() || r.data.len() > IMAGE_PART {
            return Err(Error::invalid("invalid flash image part"));
        }
        let Some(id) = r.image else {
            let parts = vec![(r.address, r.data)];
            return Ok(reply::Body::Resource(self.store(Resource::Image(parts))?));
        };
        let mut state = self.lock();
        let Some(Resource::Image(parts)) = state.resources.get_mut(&id) else {
            return Err(Error::invalid("unknown flash image"));
        };
        let held: usize = parts.iter().map(|(_, bytes)| bytes.len()).sum();
        if held + r.data.len() > MAX_IMAGE {
            return Err(Error::invalid("the flash image is too large"));
        }
        match parts.last_mut() {
            Some((start, bytes)) if start.checked_add(bytes.len() as u64) == Some(r.address) => {
                bytes.extend(r.data);
            }
            _ => parts.push((r.address, r.data)),
        }
        Ok(reply::Body::Resource(pb::Resource { id }))
    }

    pub(super) fn plan_image(&self, r: &pb::PlanImage) -> Result<reply::Body, Error> {
        let (session, _) = self.board(r.handle)?;
        let parts = match self.lock().resources.get(&r.image) {
            Some(Resource::Image(parts)) => parts.clone(),
            _ => return Err(Error::invalid("unknown flash image")),
        };
        let plan = plan(&session, parts)?;
        Ok(reply::Body::FlashPlan(pb::FlashPlan {
            chip: plan.chip().into(),
            erase: plan
                .sectors()
                .iter()
                .map(|s| pb::FlashSector {
                    address: s.address,
                    size: s.size,
                })
                .collect(),
            boot: match plan.boot() {
                BootImpact::Replaced { address } => Some(pb::flash_plan::Boot::Replaced(address)),
                BootImpact::Kept { address } => Some(pb::flash_plan::Boot::Kept(address)),
                BootImpact::Unknown => None,
            },
            vector_warning: plan.vector_warning().map(str::to_owned),
            warnings: plan.warnings().to_vec(),
        }))
    }

    pub(super) fn flash_board(
        &self,
        id: u64,
        r: &pb::FlashBoard,
        out: &mpsc::Sender<pb::Message>,
    ) -> Result<reply::Body, Error> {
        let (session, board) = self.board(r.handle)?;
        let confirmed = confirm(r.confirmed, FLASH_IMPACT)?;
        let image = {
            let mut state = self.lock();
            if !matches!(state.resources.get(&r.image), Some(Resource::Image(_))) {
                return Err(Error::invalid("unknown flash image"));
            }
            state.resources.remove(&r.image)
        };
        let Some(Resource::Image(parts)) = image else {
            unreachable!("checked under the same lock")
        };
        let mut plan = plan(&session, parts)?;
        if let Some(board) = &r.board_id {
            let board: BoardId = board.parse().map_err(|e| Error::invalid(&format!("{e}")))?;
            plan = plan.for_board(board);
        }
        // The user accepted these sectors. Another build may plan differently.
        let reviewed = |(planned, seen): (&Sector, &pb::FlashSector)| {
            planned.address == seen.address && planned.size == seen.size
        };
        if plan.sectors().len() != r.erase.len()
            || !plan.sectors().iter().zip(&r.erase).all(reviewed)
        {
            return Err(Error::new(
                "invalid_image",
                "this daemon would erase other sectors than the reviewed plan",
            ));
        }
        let after = if r.halt {
            AfterFlash::Halt
        } else {
            AfterFlash::Run
        };
        let core = session.id().expect("managed session");
        let _changing = self.change(core, &board, true)?;
        let mut sent = None;
        let mut progress = |p: FlashProgress| {
            // One message for each percent, and none that would wait.
            let step = (p.phase, p.done * 100 / p.total.max(1));
            if r.progress && sent.replace(step) != Some(step) {
                let _ = out.try_send(pb::Message {
                    body: Some(pb::message::Body::Progress(pb::FlashProgress {
                        id,
                        phase: p.phase.to_string(),
                        done: p.done,
                        total: p.total,
                    })),
                });
            }
        };
        Ok(change(board.flash(
            &plan,
            after,
            confirmed,
            &mut progress,
        )?))
    }
}
