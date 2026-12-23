//! Flash, verify and execution control on a probe that no session holds.

use std::io::{self, IsTerminal as _, Write};

use clap::{Args, Subcommand};
use serde_json::{Value as Json, json};
use verlet_core::probe::board::{
    Action, AfterFlash, Board, BoardError, BootImpact, Confirmed, CoreState, Endpoint,
    FLASH_IMPACT, FlashPlan, FlashProgress,
};

use super::{Cli, CliError};

#[derive(Debug, Subcommand)]
pub(super) enum Command {
    /// Erase the needed sectors, write --elf, verify it and reset
    Flash {
        /// Print the plan without opening a probe
        #[arg(long, conflicts_with_all = ["yes", "halt"])]
        dry_run: bool,
        /// Leave the core halted at its reset vector instead of running it
        #[arg(long)]
        halt: bool,
        #[command(flatten)]
        confirm: Confirm,
        #[command(flatten)]
        format: Format,
    },
    /// Compare flash with --elf while the firmware keeps running
    Verify {
        #[command(flatten)]
        format: Format,
    },
    /// Reset the chip and let its firmware start
    Reset(Execute),
    /// Reset the chip and stop before its first instruction
    ResetHalt(Execute),
    /// Resume a halted core
    Run(Execute),
}

#[derive(Debug, Args)]
pub(super) struct Confirm {
    /// Accept the printed effect on the board
    #[arg(long)]
    yes: bool,
}

#[derive(Debug, Args)]
pub(super) struct Format {
    /// Print a JSON object
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
pub(super) struct Execute {
    #[command(flatten)]
    confirm: Confirm,
    #[command(flatten)]
    format: Format,
}

/// The global options that board commands accept.
pub(super) struct Options<'a> {
    pub chip: &'a str,
    pub endpoint: Option<Endpoint>,
    pub image: Option<Vec<u8>>,
}

impl Options<'_> {
    pub(super) fn endpoint(&self) -> Result<&Endpoint, CliError> {
        self.endpoint.as_ref().ok_or(CliError::Arguments(
            "select an exact --probe from 'verlet probes'",
        ))
    }

    fn plan(&self, board: &Board) -> Result<FlashPlan, CliError> {
        let image = self.image.as_deref().ok_or(CliError::Arguments(
            "flash and verify need the firmware image, --elf FILE",
        ))?;
        Ok(board.plan(image)?)
    }
}

impl From<BoardError> for CliError {
    fn from(error: BoardError) -> Self {
        Self::Edit(error.code(), error.to_string())
    }
}

fn unconfirmed(impact: &str) -> CliError {
    CliError::Edit(
        "confirmation_required",
        format!("{impact} Nothing was sent to the board. Add --yes to continue"),
    )
}

/// An interrupted erase or write leaves the board without firmware, so only
/// record the signal once the operation starts.
fn defer_interrupts() -> Result<(), CliError> {
    super::install_interrupt_handler()
}

pub(super) fn run(cli: &Cli, command: &Command, out: &mut impl Write) -> Result<(), CliError> {
    if cli.serial.is_some() || cli.baud.is_some() || cli.target.is_some() {
        return Err(CliError::Arguments(
            "board commands take --chip, --probe, --speed-khz and --elf only",
        ));
    }
    let options = cli.board_options()?;
    let board = Board::new(options.chip)?;
    let (args, action) = match command {
        Command::Flash {
            dry_run,
            halt,
            confirm,
            format,
        } => {
            let plan = options.plan(&board)?;
            if *dry_run {
                return write_plan(out, &plan, format.json);
            }
            let probe = options.endpoint()?;
            if !confirm.yes {
                write_plan(out, &plan, format.json)?;
                out.flush()?;
                return Err(unconfirmed(FLASH_IMPACT));
            }
            if !format.json {
                write_plan(out, &plan, false)?;
                out.flush()?;
            }
            defer_interrupts()?;
            let after = if *halt {
                AfterFlash::Halt
            } else {
                AfterFlash::Run
            };
            let mut bar = Bar::new(!format.json && io::stderr().is_terminal());
            let state = board.flash(probe, &plan, after, Confirmed::by_user(), &mut |step| {
                bar.show(step)
            });
            bar.finish();
            let state = state?;
            if format.json {
                let mut row = plan_json(&plan);
                row["status"] = json!("verified");
                row["core"] = core_json(state);
                writeln!(out, "{row}")?;
            } else {
                writeln!(
                    out,
                    "Flashed and verified {} bytes. {}",
                    plan.image_bytes(),
                    core_text(state, probe)
                )?;
            }
            return Ok(());
        }
        Command::Verify { format } => {
            let plan = options.plan(&board)?;
            let bytes = board.verify(options.endpoint()?, &plan)?;
            if format.json {
                writeln!(
                    out,
                    "{}",
                    json!({"chip": board.chip(), "status": "verified", "bytes": bytes})
                )?;
            } else {
                writeln!(out, "Flash matches all {bytes} bytes of the image")?;
            }
            return Ok(());
        }
        Command::Reset(args) => (args, Action::Reset),
        Command::ResetHalt(args) => (args, Action::ResetAndHalt),
        Command::Run(args) => (args, Action::Run),
    };
    if options.image.is_some() {
        return Err(CliError::Arguments("only flash and verify take --elf"));
    }
    let probe = options.endpoint()?;
    if !args.confirm.yes {
        return Err(unconfirmed(action.impact()));
    }
    defer_interrupts()?;
    let state = board.control(probe, action, Confirmed::by_user())?;
    if args.format.json {
        writeln!(
            out,
            "{}",
            json!({"chip": board.chip(), "action": action_code(action), "core": core_json(state)})
        )?;
    } else {
        writeln!(out, "{}", core_text(state, probe))?;
    }
    Ok(())
}

fn action_code(action: Action) -> &'static str {
    match action {
        Action::Reset => "reset",
        Action::ResetAndHalt => "reset_halt",
        Action::Run => "run",
    }
}

fn hex(address: u64) -> String {
    format!("{address:#010x}")
}

fn core_json(state: CoreState) -> Json {
    json!({"halted": state.halted, "pc": state.pc.map(|pc| hex(pc.into()))})
}

fn core_text(state: CoreState, endpoint: &Endpoint) -> String {
    match (state.halted, state.pc) {
        (true, Some(pc)) if endpoint.probe().is_none() => {
            format!("The simulated core halted at {}", hex(pc.into()))
        }
        (true, Some(pc)) => format!(
            "The core is halted at {}. Resume it with 'verlet board run'",
            hex(pc.into())
        ),
        (true, None) => "The core is halted".into(),
        (false, _) => "The core is running".into(),
    }
}

fn plan_json(plan: &FlashPlan) -> Json {
    let segments: Vec<_> = plan
        .segments()
        .map(|r| json!({"address": hex(r.start), "size": r.end - r.start}))
        .collect();
    let sectors: Vec<_> = plan
        .sectors()
        .iter()
        .map(|s| json!({"address": hex(s.address), "size": s.size}))
        .collect();
    let boot = match plan.boot() {
        BootImpact::Replaced { address } => {
            json!({"impact": "replaced", "address": hex(address)})
        }
        BootImpact::Kept { address } => json!({"impact": "kept", "address": hex(address)}),
        BootImpact::Unknown => json!({"impact": "unknown", "address": null}),
    };
    json!({
        "chip": plan.chip(),
        "status": "planned",
        "segments": segments,
        "erase": sectors,
        "image_bytes": plan.image_bytes(),
        "erase_bytes": plan.erased_bytes(),
        "chip_erase": false,
        "boot": boot,
        "warnings": plan.warnings(),
        "impact": FLASH_IMPACT,
    })
}

fn write_plan(out: &mut impl Write, plan: &FlashPlan, json: bool) -> Result<(), CliError> {
    if json {
        writeln!(out, "{}", plan_json(plan))?;
        return Ok(());
    }
    writeln!(out, "{}", plan.chip())?;
    for range in plan.segments() {
        writeln!(
            out,
            "  write  {}  {:>8} bytes",
            hex(range.start),
            range.end - range.start
        )?;
    }
    for sector in plan.sectors() {
        writeln!(
            out,
            "  erase  {}  {:>8} bytes",
            hex(sector.address),
            sector.size
        )?;
    }
    for warning in plan.warnings() {
        writeln!(out, "{warning}")?;
    }
    writeln!(out, "{FLASH_IMPACT}")?;
    Ok(())
}

/// One rewritten line on a terminal, and nothing in a script.
struct Bar {
    visible: bool,
    last: String,
}

impl Bar {
    fn new(visible: bool) -> Self {
        Self {
            visible,
            last: String::new(),
        }
    }

    fn show(&mut self, step: FlashProgress) {
        let percent = (step.done * 100).checked_div(step.total).unwrap_or(0);
        let line = format!("{:<8}{:>3}%", step.phase.to_string(), percent.min(100));
        if self.visible && line != self.last {
            // A closed terminal must not stop the write.
            let _ = write!(io::stderr(), "\r{line}");
            self.last = line;
        }
    }

    fn finish(&self) {
        if !self.last.is_empty() {
            let _ = writeln!(io::stderr());
        }
    }
}
