//! One-shot operations on a free probe. Review owns an immutable plan.
//! Only the native confirmation moves that plan to the blocking worker.
use super::{ConnectionPage, Image, Setup, parse_address};
use crate::Desk;
use rxui::{CloseResponse, Context};
use std::sync::{Arc, Mutex};
use verlet_core::probe::SwdSpeed;
#[cfg(any(feature = "mock", test))]
use verlet_core::probe::board::MockBoard;
use verlet_core::probe::board::{
    Action, AfterFlash, Board, Confirmed, Endpoint, FLASH_IMPACT, FlashPhase,
};
mod inspect;
use inspect::{fault_plan, inspection_plan, memory_plan, register_plan};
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

type Execute = Box<dyn FnOnce(&mut dyn FnMut(String)) -> Result<String, String> + Send>;

pub struct Plan {
    pub summary: String,
    pub effect: String,
    execute: Execute,
}

struct Request {
    endpoint: Endpoint,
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
    fn board_endpoint(&self) -> Result<Endpoint, String> {
        #[cfg(any(feature = "mock", test))]
        if let Some(mock) = &self.tools.mock {
            return Ok(Endpoint::Mock(mock.clone()));
        }
        let probe = self
            .selected
            .and_then(|i| self.probes.get(i))
            .ok_or("Select a probe")?;
        Ok(Endpoint::Swd(probe.clone(), self.speed))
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
            || self.picker.is_some()
            || !self.tools.editing()
        {
            return Err("Open Board tools for a free probe".into());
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
        use sha2::{Digest, Sha256};
        let bytes = verlet_core::elf::read_image(&self.path).map_err(|e| e.to_string())?;
        if verlet_core::elf::hex(&Sha256::digest(&bytes)) != self.index.artifact().fingerprint() {
            return Err("The ELF changed. Open it again to review the new build.".into());
        }
        Ok(bytes)
    }
}

impl Desk {
    // The mock gets a fresh dialog. It never inherits a USB selection or
    // copies a demonstration image into a hardware request.
    #[cfg(any(feature = "mock", test))]
    pub fn open_mock_board(&mut self, cx: &mut Context<'_, Self>) {
        self.demos = false;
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
        if self.board_operation_running() {
            CloseResponse::KeepOpen
        } else {
            CloseResponse::Close
        }
    }

    pub fn review_board(&mut self, cx: &mut Context<'_, Self>) {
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
            move || request.prepare(),
            |app, result, _| {
                let Some(s) = &mut app.setup else { return };
                s.busy = None;
                match result.map_err(|e| e.to_string()).and_then(|r| r) {
                    Ok(plan) => s.tools.phase = Phase::Review(plan),
                    Err(e) => s.error = Some(e),
                }
            },
        ));
    }

    pub fn execute_board(&mut self, cx: &mut Context<'_, Self>) {
        let Some(s) = self.setup.as_mut() else { return };
        let progress = Arc::new(Mutex::new(String::new()));
        let Some(plan) = s.take_plan(progress.clone()) else {
            return;
        };
        let wake = self.inspect_wake.clone();
        s.busy = Some(cx.spawn_blocking(
            move || {
                (plan.execute)(&mut |line| {
                    *progress.lock().unwrap() = line;
                    if let Some(wake) = &wake {
                        wake();
                    }
                })
            },
            |app, result, _| {
                let Some(s) = &mut app.setup else { return };
                s.busy = None;
                s.tools.phase = Phase::Finished(result.map_err(|e| e.to_string()).and_then(|r| r));
            },
        ));
    }
}

impl Request {
    fn prepare(self) -> Result<Plan, String> {
        let Self {
            endpoint,
            chip,
            operation,
        } = self;
        let mut summary = match endpoint.probe() {
            Some((probe, speed)) => {
                let clock = match speed {
                    SwdSpeed::Auto => "Auto".to_owned(),
                    SwdSpeed::Khz(k) => format!("{k} kHz"),
                };
                format!("{chip}   ·   SWD {clock}\nProbe  {probe}")
            }
            None => format!("{chip}   ·   Simulated"),
        };
        let board = Board::new(&chip).map_err(|e| e.to_string())?;
        match operation {
            Operation::Control(action) => {
                let effect = action.impact();
                Ok(Plan {
                    summary,
                    effect: effect.into(),
                    execute: Box::new(move |_| {
                        let state = board
                            .control(&endpoint, action, Confirmed::by_user())
                            .map_err(|e| e.to_string())?;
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
                        summary,
                        effect: "Compare flash with the selected ELF.".into(),
                        execute: Box::new(move |_| {
                            let count =
                                board.verify(&endpoint, &plan).map_err(|e| e.to_string())?;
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
                Ok(Plan {
                    summary,
                    effect,
                    execute: Box::new(move |update| {
                        let state = board
                            .flash(
                                &endpoint,
                                &plan,
                                AfterFlash::Run,
                                Confirmed::by_user(),
                                &mut |p| {
                                    let label = match p.phase {
                                        FlashPhase::Erase => "Erasing",
                                        FlashPhase::Program => "Programming",
                                        FlashPhase::Verify => "Verifying",
                                    };
                                    update(format!("{label}   {} / {} B", p.done, p.total));
                                },
                            )
                            .map_err(|e| e.to_string())?;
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
