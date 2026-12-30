//! What a review runs. A native build can also open a free probe. A hosted one
//! has the service's sessions only.
use super::*;
use crate::hardware::parse_address;
#[cfg(feature = "native")]
use verlet_core::probe::board::Endpoint;
use verlet_core::probe::board::{Action, FLASH_IMPACT, FlashPhase, FlashProgress};

mod inspect;
mod link;
use super::inspect::{core_report, fault_report};
use inspect::{fault_plan, inspection_plan, memory_plan, register_plan};
use link::{Link, Target};

pub(super) struct Request {
    endpoint: Target,
    chip: String,
    operation: Operation,
}

pub(super) enum Firmware {
    File(Arc<Image>),
    #[cfg(all(feature = "native", any(feature = "mock", test)))]
    Example,
}

impl Firmware {
    pub(super) fn label(&self) -> String {
        match self {
            Self::File(image) => image.label(),
            #[cfg(all(feature = "native", any(feature = "mock", test)))]
            Self::Example => "unwind.elf · bundled example".into(),
        }
    }

    async fn reviewed_bytes(&self) -> Result<Vec<u8>, String> {
        match self {
            Self::File(image) => image.reviewed_bytes().await,
            #[cfg(all(feature = "native", any(feature = "mock", test)))]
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
        #[cfg(all(feature = "native", any(feature = "mock", test)))]
        if let Some(mock) = &self.tools.mock {
            return Ok(Target::Free(Endpoint::Mock(mock.clone())));
        }
        #[cfg(feature = "native")]
        {
            let probe = self
                .selected
                .and_then(|i| self.probes.get(i))
                .ok_or("Select a probe")?;
            Ok(Target::Free(Endpoint::Swd(probe.clone(), self.speed)))
        }
        #[cfg(not(feature = "native"))]
        Err("Open Board tools from a live tab".into())
    }

    fn board_image(&self) -> Result<Firmware, String> {
        if let Some(image) = &self.image {
            return Ok(Firmware::File(image.clone()));
        }
        #[cfg(all(feature = "native", any(feature = "mock", test)))]
        if self.tools.simulated() {
            return Ok(Firmware::Example);
        }
        Err("Choose a firmware ELF".into())
    }

    pub fn board_image_label(&self) -> String {
        self.board_image()
            .map_or_else(|_| "Choose a firmware image".into(), |i| i.label())
    }

    pub(super) fn board_request(&self) -> Result<Request, String> {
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
}

impl Image {
    // The path can point to a new build by the time the user requests a review.
    pub(super) async fn reviewed_bytes(&self) -> Result<Vec<u8>, String> {
        #[cfg(target_family = "wasm")]
        crate::shell::fetch(self.path.clone()).await;
        let bytes = crate::disk::open(&self.path)
            .map_err(verlet_core::elf::Error::Io)
            .and_then(verlet_core::elf::read_image_from)
            .map_err(|e| e.to_string())?;
        if verlet_core::elf::image_digest(&bytes) != self.index.artifact().fingerprint() {
            return Err("The ELF changed. Choose Reload ELF to review the new build.".into());
        }
        Ok(bytes)
    }
}

impl Request {
    pub(super) async fn prepare(
        self,
        destination: Option<flash::Destination>,
    ) -> Result<Plan, String> {
        let Self {
            endpoint,
            chip,
            operation,
        } = self;
        let (endpoint, mut summary) = endpoint.prepare(&chip).await?;
        let reconnect = match operation {
            Operation::Firmware { verify: false, .. } => endpoint.physical_session(),
            Operation::Control(action) => endpoint.ends_session(action).await?,
            _ => false,
        };
        if reconnect {
            summary.push_str("\nEnds this session for all clients. Previous write access expires.");
        }
        match operation {
            Operation::Control(action) => {
                let effect = action.impact();
                Ok(Plan {
                    flash: None,
                    summary,
                    effect: effect.into(),
                    execute: Box::new(move |_| {
                        Box::pin(async move { endpoint.control(action, core_state).await })
                    }),
                })
            }
            Operation::Firmware { image, verify } => {
                let bytes = image.reviewed_bytes().await?;
                let plan = endpoint.plan(&bytes).await?;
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
                        execute: execute(move |_| async move {
                            let count = endpoint.verify(&plan).await?;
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
                let target = endpoint.destination(&chip);
                let mut flash = FlashReview::new(&plan, &image, target, reconnect);
                flash.shortcut = destination.and_then(|d| FlashShortcut::new(d, &plan));
                Ok(Plan {
                    flash: Some(Box::new(flash)),
                    summary,
                    effect,
                    execute: Box::new(move |mut update| {
                        Box::pin(async move {
                            let progress = move |p: FlashProgress| {
                                let label = match p.phase {
                                    FlashPhase::Erase => "Erasing",
                                    FlashPhase::Program => "Programming",
                                    FlashPhase::Verify => "Verifying",
                                };
                                update(format!("{label}   {} / {} B", p.done, p.total));
                            };
                            let done = |state| {
                                format!(
                                    "Flashed and verified {} bytes\n{}",
                                    plan.image_bytes(),
                                    core_state(state)
                                )
                            };
                            endpoint.flash(&plan, progress, done).await
                        })
                    }),
                })
            }
            Operation::Register(path) => register_plan(&chip, endpoint, summary, path),
            Operation::Faults => Ok(fault_plan(endpoint, summary)),
            Operation::Memory { address, length } => {
                Ok(memory_plan(endpoint, summary, address, length))
            }
            Operation::Inspect(image) => inspection_plan(endpoint, summary, image).await,
        }
    }
}

/// An operation that leaves the session open.
fn execute<F: Future<Output = Result<String, String>> + Send + 'static>(
    run: impl FnOnce(Update) -> F + Send + 'static,
) -> Execute {
    Box::new(move |update| {
        let result = run(update);
        Box::pin(async move {
            Outcome {
                result: result.await,
                ended: false,
            }
        })
    })
}

fn core_state(state: verlet_core::probe::board::CoreState) -> String {
    let run = if state.halted { "Halted" } else { "Running" };
    state.pc.map_or_else(
        || run.to_string(),
        |pc| format!("{run}   ·   PC {pc:#010X}"),
    )
}
