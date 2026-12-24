//! Resolve the session's board off the UI thread. A live operation never
//! falls back to opening a free probe, even if the session is already gone.
//!
//! Only a native build holds a probe itself. Its calls block the thread that
//! `job::request` gives them.
use super::Outcome;
use crate::Session;
use verlet_core::diagnostic::{Diagnostic, Trace};
use verlet_core::probe::board::{
    Action, AfterFlash, BoardChange, Confirmed, CoreState, FlashPlan, FlashProgress,
};
use verlet_core::probe::inspection::{DebugImage, Halt, RegisterWidth};
#[cfg(feature = "native")]
use verlet_core::probe::{
    SwdSpeed,
    board::{Board, Endpoint},
    live::LiveBoard,
};

pub(super) enum Target {
    #[cfg(feature = "native")]
    Free(Endpoint),
    Live(Session),
}

pub(super) enum Link {
    #[cfg(feature = "native")]
    Free(Endpoint, Board),
    #[cfg(feature = "native")]
    Local(LiveBoard),
    Service(verlet_client::LiveBoard),
}

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

impl Target {
    pub(super) async fn prepare(self, chip: &str) -> Result<(Link, String), String> {
        match self {
            #[cfg(feature = "native")]
            Self::Free(endpoint) => {
                let summary = match endpoint.probe() {
                    Some((probe, speed)) => {
                        let clock = match speed {
                            SwdSpeed::Auto => "Auto".to_owned(),
                            SwdSpeed::Khz(k) => format!("{k} kHz"),
                        };
                        format!("{chip}   ·   SWD {clock}\nProbe  {probe}")
                    }
                    None => format!("{chip}   ·   Simulated"),
                };
                let board = Board::new(chip).map_err(text)?;
                Ok((Link::Free(endpoint, board), summary))
            }
            Self::Live(session) => {
                let id = session.id().ok_or("Session closed")?;
                if session.chip() != Some(chip) {
                    return Err("Session chip changed".into());
                }
                let link = match &session {
                    #[cfg(feature = "native")]
                    Session::Local(s) => s.board().map(Link::Local),
                    #[cfg(not(feature = "native"))]
                    Session::Local(_) => None,
                    Session::Service(s) => s
                        .handle
                        .board_async()
                        .await
                        .map_err(text)?
                        .map(Link::Service),
                }
                .ok_or("Board tools unavailable for this session")?;
                let mode = if link.physical_session() {
                    "SWD"
                } else {
                    "Simulated"
                };
                Ok((
                    link,
                    format!(
                        "{chip}   ·   {mode}\nSession  {id}   ·   {}",
                        session.target().id
                    ),
                ))
            }
        }
    }
}

impl Link {
    /// Where a flash goes, for the review.
    pub(super) fn destination(&self, chip: &str) -> String {
        match self {
            #[cfg(feature = "native")]
            Self::Free(endpoint, _) => endpoint.probe().map_or_else(
                || format!("{chip} · Simulated"),
                |(p, _)| format!("{chip} · {p}"),
            ),
            _ => format!("{chip} · Live session"),
        }
    }

    pub(super) fn physical_session(&self) -> bool {
        match self {
            #[cfg(feature = "native")]
            Self::Free(..) => false,
            #[cfg(feature = "native")]
            Self::Local(b) => !b.simulated(),
            Self::Service(b) => !b.simulated(),
        }
    }

    pub(super) async fn ends_session(&self, action: Action) -> Result<bool, String> {
        match self {
            #[cfg(feature = "native")]
            Self::Free(..) => Ok(false),
            #[cfg(feature = "native")]
            Self::Local(b) => Ok(b.ends_session(action)),
            Self::Service(b) => b.ends_session_async(action).await.map_err(text),
        }
    }

    /// Whoever holds the probe knows the chip, so it plans the image.
    pub(super) async fn plan(&self, elf: &[u8]) -> Result<FlashPlan, String> {
        match self {
            #[cfg(feature = "native")]
            Self::Free(_, board) => board.plan(elf).map_err(text),
            #[cfg(feature = "native")]
            Self::Local(b) => b.plan(elf).map_err(text),
            Self::Service(b) => b.plan_async(elf).await.map_err(text),
        }
    }

    async fn changed(
        &self,
        result: Result<BoardChange, String>,
        report: impl FnOnce(CoreState) -> String,
    ) -> Outcome {
        let ended = match &result {
            Ok(change) => change.session_ended,
            Err(_) => match self {
                #[cfg(feature = "native")]
                Self::Free(..) => false,
                #[cfg(feature = "native")]
                Self::Local(b) => b.ended(),
                Self::Service(b) => b.ended_async().await.unwrap_or(true),
            },
        };
        Outcome {
            result: result.map(|change| report(change.core)),
            ended,
        }
    }

    pub(super) async fn control(
        &self,
        action: Action,
        report: impl FnOnce(CoreState) -> String,
    ) -> Outcome {
        let consent = Confirmed::by_user();
        let result = match self {
            #[cfg(feature = "native")]
            Self::Free(e, board) => board.control(e, action, consent).map(free).map_err(text),
            #[cfg(feature = "native")]
            Self::Local(b) => b.control(action, consent).map_err(text),
            Self::Service(b) => b.control_async(action, consent).await.map_err(text),
        };
        self.changed(result, report).await
    }

    pub(super) async fn verify(&self, plan: &FlashPlan) -> Result<u64, String> {
        match self {
            #[cfg(feature = "native")]
            Self::Free(e, board) => board.verify(e, plan).map_err(text),
            #[cfg(feature = "native")]
            Self::Local(b) => b.verify(plan).map_err(text),
            Self::Service(b) => b.verify_async(plan).await.map_err(text),
        }
    }

    pub(super) async fn flash(
        &self,
        plan: &FlashPlan,
        #[cfg_attr(not(feature = "native"), allow(unused_mut))] mut progress: impl FnMut(FlashProgress)
        + Send,
        report: impl FnOnce(CoreState) -> String,
    ) -> Outcome {
        let consent = Confirmed::by_user();
        let run = AfterFlash::Run;
        let result = match self {
            #[cfg(feature = "native")]
            Self::Free(e, board) => board
                .flash(e, plan, run, consent, &mut progress)
                .map(free)
                .map_err(text),
            #[cfg(feature = "native")]
            Self::Local(b) => b.flash(plan, run, consent, &mut progress).map_err(text),
            Self::Service(b) => b
                .flash_async(plan, run, consent, progress)
                .await
                .map_err(text),
        };
        self.changed(result, report).await
    }

    pub(super) async fn read_memory(&self, address: u64, length: usize) -> Result<Vec<u8>, String> {
        match self {
            #[cfg(feature = "native")]
            Self::Free(e, board) => e
                .inspect(board.chip())
                .and_then(|mut i| i.read_memory(address, length))
                .map_err(text),
            #[cfg(feature = "native")]
            Self::Local(b) => b.read_memory(address, length).map_err(text),
            Self::Service(b) => b.read_memory_async(address, length).await.map_err(text),
        }
    }

    pub(super) async fn read_register(
        &self,
        address: u64,
        width: RegisterWidth,
    ) -> Result<u32, String> {
        match self {
            #[cfg(feature = "native")]
            Self::Free(e, board) => e
                .inspect(board.chip())
                .and_then(|mut i| i.read_register(address, width))
                .map_err(text),
            #[cfg(feature = "native")]
            Self::Local(b) => b.read_register(address, width).map_err(text),
            Self::Service(b) => b.read_register_async(address, width).await.map_err(text),
        }
    }

    pub(super) async fn faults(&self) -> Result<String, String> {
        let live: Result<Diagnostic, String> = match self {
            #[cfg(feature = "native")]
            Self::Free(e, board) => {
                return e
                    .inspect(board.chip())
                    .and_then(|mut i| i.faults())
                    .map(|faults| super::fault_report(&faults))
                    .map_err(text);
            }
            #[cfg(feature = "native")]
            Self::Local(b) => b.faults().map_err(text),
            Self::Service(b) => b.faults_async().await.map_err(text),
        };
        live.map(|d| super::diagnostic_report(&d))
    }

    /// Halts a running core for the copy. A debug image adds the call stack.
    pub(super) async fn inspect(
        &self,
        debug: Option<&DebugImage>,
        stack: usize,
    ) -> Result<String, String> {
        let live: Result<Diagnostic, String> = match self {
            #[cfg(feature = "native")]
            Self::Free(e, board) => {
                let mut link = e.inspect(board.chip()).map_err(text)?;
                let matched = debug.map(|elf| link.check_image(elf));
                let matched = matched.transpose().map_err(text)?;
                let snapshot = link.capture(Halt::Allow, stack).map_err(text)?;
                drop(link);
                let trace = debug
                    .zip(matched)
                    .map(|(elf, checked)| Trace::new(checked, elf.backtrace(&snapshot)));
                return Ok(super::core_report(&snapshot.report(trace)));
            }
            #[cfg(feature = "native")]
            Self::Local(b) => match debug {
                Some(elf) => b.backtrace(elf, Halt::Allow, stack).map_err(text),
                None => b.capture(Halt::Allow, stack).map_err(text),
            },
            Self::Service(b) => match debug {
                Some(elf) => b.backtrace_async(elf, Halt::Allow, stack).await,
                None => b.capture_async(Halt::Allow, stack).await,
            }
            .map_err(text),
        };
        live.map(|d| super::diagnostic_report(&d))
    }
}

/// A free probe has no session to end.
#[cfg(feature = "native")]
fn free(core: CoreState) -> BoardChange {
    BoardChange {
        core,
        session_ended: false,
    }
}
