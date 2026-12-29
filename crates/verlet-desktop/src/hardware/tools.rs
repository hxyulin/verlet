//! One-shot operations on a free probe or a live session. Review owns an immutable plan.
//! Only the native confirmation moves that plan to the blocking worker.
use super::{ConnectionPage, Image, Setup};
use crate::shell::CloseResponse;
use crate::{Desk, Session};
use rxui::Cx;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
#[cfg(all(feature = "native", any(feature = "mock", test)))]
use verlet_core::probe::board::MockBoard;
mod flash;
pub use flash::{FlashReview, FlashShortcut};
mod inspect;
mod live;
mod plan;
mod reconnect;
mod relink;
pub(crate) use inspect::{diagnostic_report, source_line};
use reconnect::Reconnect;
pub(crate) use relink::Relink;
use std::fmt::Write;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tool {
    Flash,
    #[default]
    Verify,
    Run,
    Reset,
    ResetHalt,
    Register,
    Faults,
    Inspect,
    Backtrace,
    Memory,
}

impl Tool {
    /// A live session already supplies the probe and chip.
    pub fn no_inputs(self) -> bool {
        match self {
            Self::Run | Self::Reset | Self::ResetHalt | Self::Inspect | Self::Faults => true,
            Self::Flash | Self::Verify | Self::Register | Self::Backtrace | Self::Memory => false,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Flash => "Flash & run",
            Self::Verify => "Verify",
            Self::Run => "Run",
            Self::Reset => "Reset",
            Self::ResetHalt => "Reset & halt",
            Self::Register => "Read register",
            Self::Faults => "Read faults",
            Self::Backtrace => "Backtrace",
            Self::Inspect => "Inspect core",
            Self::Memory => "Read memory",
        }
    }
}

pub struct Tools {
    pub tool: Tool,
    pub address: String,
    pub length: String,
    pub register: String,
    pub phase: Phase,
    pub live: Option<Session>,
    pub ended: bool,
    pub(crate) review: Option<Arc<Review>>,
    #[cfg(all(feature = "native", any(feature = "mock", test)))]
    mock: Option<MockBoard>,
}

impl Default for Tools {
    fn default() -> Self {
        Self {
            tool: Tool::default(),
            address: String::new(),
            length: "64".into(),
            register: String::new(),
            phase: Phase::Edit,
            live: None,
            ended: false,
            review: None,
            #[cfg(all(feature = "native", any(feature = "mock", test)))]
            mock: None,
        }
    }
}

pub enum Phase {
    Edit,
    Review(Plan),
    Running(Arc<Mutex<String>>),
    Finished(Result<String, String>),
}

impl Tools {
    pub fn simulated(&self) -> bool {
        if let Some(session) = &self.live {
            return session.target().connection.device == verlet_core::Device::Mock;
        }
        #[cfg(all(feature = "native", any(feature = "mock", test)))]
        {
            self.mock.is_some()
        }
        #[cfg(not(all(feature = "native", any(feature = "mock", test))))]
        {
            false
        }
    }

    pub fn editing(&self) -> bool {
        matches!(self.phase, Phase::Edit)
    }
}

type Update = Box<dyn FnMut(String) + Send>;

struct Outcome {
    result: Result<String, String>,
    /// The change closed the session and freed its probe.
    ended: bool,
}

type Execute = Box<dyn FnOnce(Update) -> Pin<Box<dyn Future<Output = Outcome> + Send>> + Send>;

pub struct Plan {
    pub flash: Option<Box<FlashReview>>,
    pub summary: String,
    pub effect: String,
    execute: Execute,
}

/// One immutable identity per request, even when two reviews have identical labels.
pub(crate) struct Review {
    tool: Tool,
    chip: String,
    probe: Option<verlet_core::probe::ProbeSelector>,
    speed: verlet_core::probe::SwdSpeed,
    session: Option<crate::SessionId>,
    simulated: bool,
    image: Option<Arc<Image>>,
    address: String,
    length: String,
    register: String,
}

impl Review {
    fn capture(s: &Setup) -> Self {
        Self {
            tool: s.tools.tool,
            chip: s.chip.clone(),
            probe: s.selected.and_then(|i| s.probes.get(i)).cloned(),
            speed: s.speed,
            session: s.tools.live.as_ref().and_then(Session::id),
            simulated: s.tools.simulated(),
            image: s.image.clone(),
            address: s.tools.address.clone(),
            length: s.tools.length.clone(),
            register: s.tools.register.clone(),
        }
    }

    fn matches(&self, s: &Setup) -> bool {
        self.tool == s.tools.tool
            && self.chip == s.chip
            && self.probe.as_ref() == s.selected.and_then(|i| s.probes.get(i))
            && self.speed == s.speed
            && self.session == s.tools.live.as_ref().and_then(Session::id)
            && self.simulated == s.tools.simulated()
            && self.address == s.tools.address
            && self.length == s.tools.length
            && self.register == s.tools.register
            && match (&self.image, &s.image) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
    }
}

impl Setup {
    fn take_plan(&mut self, progress: Arc<Mutex<String>>) -> Option<Plan> {
        if self.page != ConnectionPage::Tools
            || self.busy.is_some()
            || self.picker.is_some()
            || self.build.is_some()
            || !matches!(self.tools.phase, Phase::Review(_))
        {
            return None;
        }
        let Phase::Review(plan) =
            std::mem::replace(&mut self.tools.phase, Phase::Running(progress))
        else {
            unreachable!()
        };
        self.tools.review = None;
        Some(plan)
    }
}

impl Desk {
    // The mock gets a fresh dialog. It never inherits a USB selection or
    // copies a demonstration image into a hardware request.
    #[cfg(all(feature = "native", any(feature = "mock", test)))]
    pub fn open_mock_board(&mut self, cx: &mut Cx<'_, Self>) {
        if self.setup.as_ref().is_some_and(|s| !s.editable()) {
            return;
        }
        let mut setup = Setup {
            page: ConnectionPage::Tools,
            chip: MockBoard::CHIP.into(),
            ..Setup::default()
        };
        setup.tools.tool = Tool::Backtrace;
        setup.tools.address = "0x24000FC8".into();
        setup.tools.register = "USART1.CR1".into();
        setup.busy = Some(cx.spawn_blocking(MockBoard::new, |app, result, cx| {
            cx.notify();
            let Some(s) = app.setup.as_mut() else { return };
            s.busy = None;
            match result
                .map_err(|e| e.to_string())
                .and_then(|b| b.map_err(|e| e.to_string()))
            {
                Ok(mock) => s.tools.mock = Some(mock),
                Err(e) => {
                    app.setup = None;
                    app.error = Some(e);
                }
            }
        }));
        self.setup = Some(setup);
    }

    pub fn board_operation_running(&self) -> bool {
        self.setup
            .as_ref()
            .is_some_and(|s| matches!(s.tools.phase, Phase::Running(_)))
    }

    pub fn board_close_response(&self) -> CloseResponse {
        if let Some(job) = &self.media.job {
            // Let the monitor report the footer result, including any disk error.
            job.stop();
            return CloseResponse::KeepOpen;
        }
        if let Some(build) = self.setup.as_ref().and_then(|s| s.build.as_ref())
            && build.cancel()
        {
            return CloseResponse::KeepOpen;
        }
        if self.board_operation_running() {
            CloseResponse::KeepOpen
        } else {
            CloseResponse::Close
        }
    }

    pub fn review_board(&mut self, cx: &mut Cx<'_, Self>) {
        self.prepare_board(false, cx);
    }

    pub fn repeat_flash(&mut self, cx: &mut Cx<'_, Self>) {
        if self.offers_flash_shortcut() {
            self.prepare_board(true, cx);
        }
    }

    fn prepare_board(&mut self, repeat: bool, cx: &mut Cx<'_, Self>) {
        if let Err(e) = self.validate_live_action() {
            if let Some(s) = &mut self.setup {
                s.error = Some(e);
            }
            return;
        }
        let destination = self.flash_destination();
        let Some(s) = self.setup.as_mut() else { return };
        let request = match s.board_request() {
            Ok(request) => request,
            Err(e) => {
                s.error = Some(e);
                return;
            }
        };
        let review = Arc::new(Review::capture(s));
        s.error = None;
        s.busy = Some(crate::job::request(
            cx,
            request.prepare(destination),
            move |app, result, cx| {
                let same_target = app.offers_flash_shortcut();
                let Some(s) = &mut app.setup else { return };
                s.busy = None;
                match result.map_err(|e| e.to_string()).and_then(|r| r) {
                    Ok(mut plan) => {
                        if !review.matches(s) || !s.tools.editing() {
                            s.error = Some("Board request changed. Review it again.".into());
                            return;
                        }
                        if let Some(id) = s.tools.live.as_ref().and_then(Session::id)
                            && let Some(board) = app
                                .tabs
                                .iter()
                                .find(|t| t.work.id == id)
                                .and_then(|t| t.work.board.as_ref())
                        {
                            if let Some(flash) = &mut plan.flash {
                                flash.target = format!("{} · {}", board.chip, board.selector);
                            }
                            plan.summary = format!("Probe  {}\n{}", board.selector, plan.summary);
                        }
                        let matched = plan.flash.as_mut().is_some_and(|flash| {
                            flash.remember = same_target
                                && flash.shortcut.is_some()
                                && flash.shortcut == app.prefs.flash_shortcut;
                            flash.changed = repeat && !flash.remember;
                            flash.remember
                        });
                        s.tools.review = Some(review.clone());
                        s.tools.phase = Phase::Review(plan);
                        if repeat && matched {
                            app.execute_board(&review, cx);
                        }
                    }
                    Err(e) => s.error = Some(e),
                }
            },
        ));
    }

    pub(crate) fn execute_board(&mut self, review: &Arc<Review>, cx: &mut Cx<'_, Self>) {
        let Some(s) = &mut self.setup else { return };
        if !s
            .tools
            .review
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, review))
            || !matches!(s.tools.phase, Phase::Review(_))
            || s.busy.is_some()
            || s.picker.is_some()
            || s.build.is_some()
        {
            return;
        }
        if !review.matches(s) {
            s.tools.review = None;
            s.tools.phase = Phase::Finished(Err("Board request changed. Review it again.".into()));
            return;
        }
        if let Err(e) = self.validate_live_action() {
            if let Some(s) = &mut self.setup {
                s.tools.phase = Phase::Finished(Err(e));
            }
            return;
        }
        let reconnect = Reconnect::for_action(self);
        let Some(s) = self.setup.as_mut() else { return };
        let progress = Arc::new(Mutex::new(String::new()));
        let Some(plan) = s.take_plan(progress.clone()) else {
            return;
        };
        let image = match review.tool {
            Tool::Flash | Tool::Verify | Tool::Backtrace => review.image.clone(),
            _ => None,
        };
        let flash = plan.flash;
        let sid = s.tools.live.as_ref().and_then(Session::id);
        let reset_halt = s.tools.tool == Tool::ResetHalt;
        let runtime = self.runtime.clone();
        let wake = self.inspect_wake.clone();
        s.busy = Some(crate::job::request(
            cx,
            async move {
                // Recheck on the worker before opening the endpoint. The plan still
                // executes only its own immutable bytes.
                if let Some(image) = image
                    && let Err(e) = image.reviewed_bytes()
                {
                    return (Err(e), false, None);
                }
                let update = move |line| {
                    *progress.lock().unwrap() = line;
                    if let Some(wake) = &wake {
                        wake();
                    }
                };
                let Outcome { result, ended } = (plan.execute)(Box::new(update.clone())).await;
                let fresh = match reconnect.filter(|_| ended && result.is_ok()) {
                    Some(reconnect) => {
                        update("Reconnecting…".into());
                        Some(reconnect.connect(runtime).await)
                    }
                    None => None,
                };
                (result, ended, fresh)
            },
            move |app, outcome, _| {
                let (mut result, ended, fresh) =
                    outcome.unwrap_or_else(|e| (Err(e.to_string()), false, None));
                if result.is_ok()
                    && let Some(flash) = flash
                {
                    flash.save_choice(&mut app.prefs);
                }
                if let Some(id) = sid {
                    if ended {
                        app.retire_tabs(id, Ok(()));
                        if let Ok(text) = &mut result {
                            let note =
                                match fresh.map(|f| f.and_then(|f| app.restore_session(id, f))) {
                                    None => "Session ended. Attach again to continue.".to_owned(),
                                    Some(Ok(info)) => info,
                                    Some(Err(e)) => format!("Reconnect failed · {e}"),
                                };
                            write!(text, "\n{note}").unwrap();
                        }
                    } else if reset_halt && result.is_ok() {
                        app.forget_parameters(id);
                    }
                }
                let Some(s) = &mut app.setup else { return };
                s.busy = None;
                s.tools.ended = ended;
                s.tools.phase = Phase::Finished(result);
            },
        ));
    }
}

#[cfg(test)]
mod tests;
