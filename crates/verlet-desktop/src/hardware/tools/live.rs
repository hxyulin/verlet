//! Resolve the session's board off the UI thread. A live operation never
//! falls back to opening a free probe, even if the session is already gone.
use super::*;
use verlet_core::probe::{
    board::{CoreState, FlashPlan, FlashProgress},
    live::{BoardChange, LiveBoard},
};

pub(super) enum Target {
    Free(Endpoint),
    Live(Session),
}

pub(super) enum Link {
    Free(Endpoint),
    Local(LiveBoard),
    Service(verlet_client::LiveBoard),
}

// The driver and the daemon expose the same operations with different errors.
macro_rules! dispatch {
    ($link:expr, $b:ident => $call:expr) => {
        match $link {
            Link::Local($b) => $call.map_err(|e| e.to_string()),
            Link::Service($b) => $call.map_err(|e| e.to_string()),
            Link::Free(_) => unreachable!("free probe handled separately"),
        }
    };
}
pub(super) use dispatch;

impl Target {
    pub(super) fn prepare(self, chip: &str) -> Result<(Link, String), String> {
        match self {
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
                Ok((Link::Free(endpoint), summary))
            }
            Self::Live(session) => {
                let id = session.id().ok_or("Session closed")?;
                if session.chip() != Some(chip) {
                    return Err("Session chip changed".into());
                }
                let link = match &session {
                    Session::Local(s) => s.board().map(Link::Local),
                    Session::Service(s) => s
                        .handle
                        .board()
                        .map_err(|e| e.to_string())?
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
    pub(super) fn physical_session(&self) -> bool {
        match self {
            Self::Free(_) => false,
            Self::Local(b) => !b.simulated(),
            Self::Service(b) => !b.simulated(),
        }
    }

    pub(super) fn ends_session(&self, action: Action) -> Result<bool, String> {
        match self {
            Self::Free(_) => Ok(false),
            Self::Local(b) => Ok(b.ends_session(action)),
            Self::Service(b) => b.ends_session(action).map_err(|e| e.to_string()),
        }
    }

    fn changed(
        &self,
        ended: &mut bool,
        result: Result<BoardChange, String>,
    ) -> Result<CoreState, String> {
        *ended = match &result {
            Ok(change) => change.session_ended,
            Err(_) => match self {
                Self::Local(b) => b.ended(),
                Self::Service(b) => b.ended().unwrap_or(true),
                Self::Free(_) => false,
            },
        };
        result.map(|change| change.core)
    }

    pub(super) fn control(
        &self,
        board: &Board,
        action: Action,
        ended: &mut bool,
    ) -> Result<CoreState, String> {
        let consent = Confirmed::by_user();
        if let Self::Free(e) = self {
            return board.control(e, action, consent).map_err(|e| e.to_string());
        }
        self.changed(ended, dispatch!(self, b => b.control(action, consent)))
    }

    pub(super) fn verify(&self, board: &Board, plan: &FlashPlan) -> Result<u64, String> {
        if let Self::Free(e) = self {
            return board.verify(e, plan).map_err(|e| e.to_string());
        }
        dispatch!(self, b => b.verify(plan))
    }

    pub(super) fn flash(
        &self,
        board: &Board,
        plan: &FlashPlan,
        ended: &mut bool,
        progress: &mut dyn FnMut(FlashProgress),
    ) -> Result<CoreState, String> {
        let consent = Confirmed::by_user();
        if let Self::Free(e) = self {
            return board
                .flash(e, plan, AfterFlash::Run, consent, progress)
                .map_err(|e| e.to_string());
        }
        self.changed(
            ended,
            dispatch!(self, b => b.flash(plan, AfterFlash::Run, consent, progress)),
        )
    }
}

impl Session {
    pub(crate) fn supports_board_tools(&self) -> bool {
        match self {
            Self::Local(s) => s.board().is_some(),
            Self::Service(_) => match self.target().connection.device {
                verlet_core::Device::Probe => self.chip().is_some(),
                verlet_core::Device::Mock => self.chip() == Some("STM32H723VG"),
                _ => false,
            },
        }
    }
}

impl Desk {
    pub(crate) fn open_session_board(&mut self, tool: Option<Tool>) {
        let Some(tab) = self.tabs.get(self.current) else {
            return;
        };
        let session = &tab.work.session;
        if !tab.connected || !session.supports_board_tools() || self.setup.is_some() {
            return;
        }
        let Some(chip) = session.chip() else { return };
        let mut setup = Setup {
            page: ConnectionPage::Tools,
            chip: chip.into(),
            image: tab.work.board.as_ref().and_then(|b| b.image.clone()),
            ..Setup::default()
        };
        setup.tools.live = Some(session.clone());
        setup.tools.tool = Tool::Faults;
        if setup.tools.simulated() {
            #[cfg(any(feature = "mock", test))]
            {
                setup.tools.tool = Tool::Backtrace;
            }
            setup.tools.address = "0x24000FC8".into();
            setup.tools.register = "USART1.CR1".into();
        }
        if let Some(tool) = tool {
            setup.tools.tool = tool;
        }
        self.setup = Some(setup);
    }

    pub(super) fn validate_live_action(&self) -> Result<(), String> {
        let Some(s) = self.setup.as_ref() else {
            return Ok(());
        };
        let Some(session) = &s.tools.live else {
            return Ok(());
        };
        let id = session.id().ok_or("Session closed")?;
        if !self.tabs.iter().any(|t| t.connected && t.work.id == id) {
            return Err("Session closed".into());
        }
        if matches!(
            s.tools.tool,
            Tool::Flash | Tool::Reset | Tool::ResetHalt | Tool::Run
        ) && self.media.job.as_ref().is_some_and(|job| job.session == id)
        {
            return Err("Stop recording this session before changing the board state".into());
        }
        Ok(())
    }
}
