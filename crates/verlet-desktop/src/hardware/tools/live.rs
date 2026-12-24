//! Board tools of an attached session.
use super::*;

impl Session {
    #[cfg(feature = "native")]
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

    /// Board plans still need the probe driver.
    #[cfg(not(feature = "native"))]
    pub(crate) fn supports_board_tools(&self) -> bool {
        false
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
