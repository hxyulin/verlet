//! One-shot operations on a free probe or a live session. Review owns an immutable plan.
//! Only the native confirmation moves that plan to the blocking worker.
use super::{ConnectionPage, Image, Setup, parse_address};
use crate::{Desk, Session};
use rxui::{CloseResponse, Context};
use std::sync::{Arc, Mutex};
use verlet_core::probe::SwdSpeed;
#[cfg(any(feature = "mock", test))]
use verlet_core::probe::board::MockBoard;
use verlet_core::probe::board::{
    Action, AfterFlash, Board, Confirmed, Endpoint, FLASH_IMPACT, FlashPhase,
};
mod flash;
pub use flash::{FlashReview, FlashShortcut};
mod inspect;
mod live;
mod reconnect;
mod relink;
pub(crate) use inspect::diagnostic_report;
use inspect::{fault_plan, inspection_plan, memory_plan, register_plan};
use live::{Link, Target};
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
    #[cfg(any(feature = "mock", test))]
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
            #[cfg(any(feature = "mock", test))]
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
        #[cfg(any(feature = "mock", test))]
        {
            self.mock.is_some()
        }
        #[cfg(not(any(feature = "mock", test)))]
        {
            false
        }
    }

    pub fn editing(&self) -> bool {
        matches!(self.phase, Phase::Edit)
    }
}

type Execute = Box<dyn FnOnce(&mut dyn FnMut(String), &mut bool) -> Result<String, String> + Send>;

pub struct Plan {
    pub flash: Option<Box<FlashReview>>,
    pub summary: String,
    pub effect: String,
    execute: Execute,
}

struct Request {
    endpoint: Target,
    chip: String,
    operation: Operation,
}

enum Firmware {
    File(Arc<Image>),
    #[cfg(any(feature = "mock", test))]
    Example,
}

impl Firmware {
    fn label(&self) -> String {
        match self {
            Self::File(image) => image.label(),
            #[cfg(any(feature = "mock", test))]
            Self::Example => "unwind.elf · bundled example".into(),
        }
    }

    fn reviewed_bytes(&self) -> Result<Vec<u8>, String> {
        match self {
            Self::File(image) => image.reviewed_bytes(),
            #[cfg(any(feature = "mock", test))]
            Self::Example => Ok(MockBoard::ELF.to_vec()),
        }
    }
}

enum Operation {
    Firmware { image: Firmware, verify: bool },
    Control(Action),
    Register(String),
    Faults,
    Inspect(Option<Firmware>),
    Memory { address: u64, length: usize },
}

impl Setup {
    fn board_endpoint(&self) -> Result<Target, String> {
        if let Some(session) = &self.tools.live {
            return Ok(Target::Live(session.clone()));
        }
        #[cfg(any(feature = "mock", test))]
        if let Some(mock) = &self.tools.mock {
            return Ok(Target::Free(Endpoint::Mock(mock.clone())));
        }
        let probe = self
            .selected
            .and_then(|i| self.probes.get(i))
            .ok_or("Select a probe")?;
        Ok(Target::Free(Endpoint::Swd(probe.clone(), self.speed)))
    }

    fn board_image(&self) -> Result<Firmware, String> {
        if let Some(image) = &self.image {
            return Ok(Firmware::File(image.clone()));
        }
        #[cfg(any(feature = "mock", test))]
        if self.tools.simulated() {
            return Ok(Firmware::Example);
        }
        Err("Choose a firmware ELF".into())
    }

    pub fn board_image_label(&self) -> String {
        self.board_image()
            .map_or_else(|_| "Choose a firmware image".into(), |i| i.label())
    }

    fn board_request(&self) -> Result<Request, String> {
        if self.page != ConnectionPage::Tools
            || self.restore.is_some()
            || self.rebind.is_some()
            || self.session.is_some()
            || self.busy.is_some()
            || self.build.is_some()
            || self.picker.is_some()
            || !self.tools.editing()
        {
            return Err("Open Board tools first".into());
        }
        let endpoint = self.board_endpoint()?;
        let chip = self.chip.trim();
        if chip.is_empty() {
            return Err("Enter the exact chip name".into());
        }
        let operation = match self.tools.tool {
            Tool::Flash | Tool::Verify => Operation::Firmware {
                image: self.board_image()?,
                verify: self.tools.tool == Tool::Verify,
            },
            Tool::Reset => Operation::Control(Action::Reset),
            Tool::ResetHalt => Operation::Control(Action::ResetAndHalt),
            Tool::Run => Operation::Control(Action::Run),
            Tool::Register => Operation::Register(self.tools.register.trim().to_owned()),
            Tool::Faults => Operation::Faults,
            Tool::Inspect => Operation::Inspect(None),
            Tool::Backtrace => Operation::Inspect(Some(self.board_image()?)),
            Tool::Memory => {
                let address = parse_address(&self.tools.address)
                    .map_err(|_| "Enter a decimal or hexadecimal address")?;
                let length = self
                    .tools
                    .length
                    .trim()
                    .parse::<usize>()
                    .ok()
                    .filter(|n| (1..=4096).contains(n))
                    .ok_or("Enter a length from 1 to 4096 bytes")?;
                if address
                    .checked_add(length as u64)
                    .is_none_or(|end| end > 1 << 32)
                {
                    return Err("Memory range exceeds the 32-bit address space".into());
                }
                Operation::Memory { address, length }
            }
        };
        Ok(Request {
            endpoint,
            chip: chip.into(),
            operation,
        })
    }

    fn take_plan(&mut self, progress: Arc<Mutex<String>>) -> Option<Plan> {
        if self.page != ConnectionPage::Tools
            || self.busy.is_some()
            || !matches!(self.tools.phase, Phase::Review(_))
        {
            return None;
        }
        let Phase::Review(plan) =
            std::mem::replace(&mut self.tools.phase, Phase::Running(progress))
        else {
            unreachable!()
        };
        Some(plan)
    }
}

impl Image {
    // The path can point to a new build by the time the user requests a review.
    fn reviewed_bytes(&self) -> Result<Vec<u8>, String> {
        let bytes = verlet_core::elf::read_image(&self.path).map_err(|e| e.to_string())?;
        if verlet_core::elf::image_digest(&bytes) != self.index.artifact().fingerprint() {
            return Err("The ELF changed. Choose Reload ELF to review the new build.".into());
        }
        Ok(bytes)
    }
}

impl Desk {
    // The mock gets a fresh dialog. It never inherits a USB selection or
    // copies a demonstration image into a hardware request.
    #[cfg(any(feature = "mock", test))]
    pub fn open_mock_board(&mut self, cx: &mut Context<'_, Self>) {
        let mut setup = Setup {
            page: ConnectionPage::Tools,
            chip: MockBoard::CHIP.into(),
            ..Setup::default()
        };
        setup.tools.tool = Tool::Backtrace;
        setup.tools.address = "0x24000FC8".into();
        setup.tools.register = "USART1.CR1".into();
        setup.busy = Some(cx.spawn_blocking(MockBoard::new, |app, result, _| {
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

    pub fn review_board(&mut self, cx: &mut Context<'_, Self>) {
        self.prepare_board(false, cx);
    }

    pub fn repeat_flash(&mut self, cx: &mut Context<'_, Self>) {
        if self.offers_flash_shortcut() {
            self.prepare_board(true, cx);
        }
    }

    fn prepare_board(&mut self, repeat: bool, cx: &mut Context<'_, Self>) {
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
        s.error = None;
        s.busy = Some(cx.spawn_blocking(
            move || request.prepare(destination),
            move |app, result, cx| {
                let same_target = app.offers_flash_shortcut();
                let Some(s) = &mut app.setup else { return };
                s.busy = None;
                match result.map_err(|e| e.to_string()).and_then(|r| r) {
                    Ok(mut plan) => {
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
                        s.tools.phase = Phase::Review(plan);
                        if repeat && matched {
                            app.execute_board(cx);
                        }
                    }
                    Err(e) => s.error = Some(e),
                }
            },
        ));
    }

    pub fn execute_board(&mut self, cx: &mut Context<'_, Self>) {
        if self.board_operation_running() {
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
        let flash = plan.flash;
        let sid = s.tools.live.as_ref().and_then(Session::id);
        let reset_halt = s.tools.tool == Tool::ResetHalt;
        let runtime = self.runtime.clone();
        let wake = self.inspect_wake.clone();
        s.busy = Some(cx.spawn_blocking(
            move || {
                let mut ended = false;
                let mut update = |line| {
                    *progress.lock().unwrap() = line;
                    if let Some(wake) = &wake {
                        wake();
                    }
                };
                let result = (plan.execute)(&mut update, &mut ended);
                let fresh = if ended && result.is_ok() {
                    reconnect.map(|r| {
                        update("Reconnecting…".into());
                        r.connect(runtime)
                    })
                } else {
                    None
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

impl Request {
    fn prepare(self, destination: Option<flash::Destination>) -> Result<Plan, String> {
        let Self {
            endpoint,
            chip,
            operation,
        } = self;
        let (endpoint, mut summary) = endpoint.prepare(&chip)?;
        let reconnect = match operation {
            Operation::Firmware { verify: false, .. } => endpoint.physical_session(),
            Operation::Control(action) => endpoint.ends_session(action)?,
            _ => false,
        };
        if reconnect {
            summary.push_str("\nEnds this session for all clients. Previous write access expires.");
        }
        let board = Board::new(&chip).map_err(|e| e.to_string())?;
        match operation {
            Operation::Control(action) => {
                let effect = action.impact();
                Ok(Plan {
                    flash: None,
                    summary,
                    effect: effect.into(),
                    execute: Box::new(move |_, ended| {
                        let state = endpoint.control(&board, action, ended)?;
                        Ok(core_state(state))
                    }),
                })
            }
            Operation::Firmware { image, verify } => {
                let bytes = image.reviewed_bytes()?;
                let plan = board.plan(&bytes).map_err(|e| e.to_string())?;
                write!(
                    summary,
                    "\n{}\n{} image bytes",
                    image.label(),
                    plan.image_bytes()
                )
                .unwrap();
                for segment in plan.segments() {
                    write!(
                        summary,
                        "\n{:#010X} – {:#010X}   {} B",
                        segment.start,
                        segment.end - 1,
                        segment.end - segment.start
                    )
                    .unwrap();
                }
                if verify {
                    return Ok(Plan {
                        flash: None,
                        summary,
                        effect: "Compare flash with the selected ELF.".into(),
                        execute: Box::new(move |_, _| {
                            let count = endpoint.verify(&board, &plan)?;
                            Ok(format!("Verified {count} bytes"))
                        }),
                    });
                }
                write!(summary, "\nErase   {} bytes", plan.erased_bytes()).unwrap();
                for sector in plan.sectors() {
                    write!(
                        summary,
                        "\n{:#010X} – {:#010X}   {} B",
                        sector.address,
                        sector.address + sector.size - 1,
                        sector.size
                    )
                    .unwrap();
                }
                let effect = format!("{}\n{FLASH_IMPACT}", plan.warnings().join("\n"));
                let target = match &endpoint {
                    Link::Free(e) => e.probe().map_or_else(
                        || format!("{chip} · Simulated"),
                        |(p, _)| format!("{chip} · {p}"),
                    ),
                    _ => format!("{chip} · Live session"),
                };
                let mut flash = FlashReview::new(&plan, &image, target, reconnect);
                flash.shortcut = destination.and_then(|d| FlashShortcut::new(d, &plan));
                Ok(Plan {
                    flash: Some(Box::new(flash)),
                    summary,
                    effect,
                    execute: Box::new(move |update, ended| {
                        let state = endpoint.flash(&board, &plan, ended, &mut |p| {
                            let label = match p.phase {
                                FlashPhase::Erase => "Erasing",
                                FlashPhase::Program => "Programming",
                                FlashPhase::Verify => "Verifying",
                            };
                            update(format!("{label}   {} / {} B", p.done, p.total));
                        })?;
                        Ok(format!(
                            "Flashed and verified {} bytes\n{}",
                            plan.image_bytes(),
                            core_state(state)
                        ))
                    }),
                })
            }
            Operation::Register(path) => register_plan(chip, endpoint, summary, path),
            Operation::Faults => Ok(fault_plan(chip, endpoint, summary)),
            Operation::Memory { address, length } => {
                Ok(memory_plan(chip, endpoint, summary, address, length))
            }
            Operation::Inspect(image) => inspection_plan(chip, endpoint, summary, image),
        }
    }
}

fn core_state(state: verlet_core::probe::board::CoreState) -> String {
    let run = if state.halted { "Halted" } else { "Running" };
    state.pc.map_or_else(
        || run.to_string(),
        |pc| format!("{run}   ·   PC {pc:#010X}"),
    )
}

#[cfg(test)]
mod tests;
