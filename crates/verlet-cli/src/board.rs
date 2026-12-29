//! Flash, verify and execution control on a free probe or a shared session.

use std::io::{self, IsTerminal as _, Write};

use clap::Subcommand;
use serde_json::{Value as Json, json};
use verlet_core::probe::board::{
    Action, AfterFlash, Board, BoardError, BoardId, BootImpact, Confirmed, CoreState, Endpoint,
    FLASH_IMPACT, FlashPlan, FlashProgress,
};
use verlet_core::probe::live::BoardChange;
use verlet_daemon::{LiveBoard, SessionId};

use super::{Cli, CliError};

pub(super) const SESSION_OPTIONS: &str =
    "--session already fixes the board and its probe, so it takes only --elf beside it";

const IMAGE_OPTION: &str = "only flash and verify take --elf";

#[derive(Debug, clap::Args)]
pub(super) struct Args {
    /// Use the board of this shared session, which keeps its probe
    #[arg(long, global = true, value_name = "ID")]
    pub(super) session: Option<SessionId>,
    #[command(subcommand)]
    pub(super) command: Command,
}

#[derive(Debug, Subcommand)]
pub(super) enum Command {
    /// Print the factory ID of the connected chip while its firmware runs
    Id(Format),
    /// Erase the needed sectors, write --elf, verify it and reset
    Flash {
        /// Require the exact SHA-256 of the reviewed ELF file
        #[arg(long)]
        sha256: Option<String>,
        /// Print the plan without opening a probe
        #[arg(long, conflicts_with_all = ["yes", "halt"])]
        dry_run: bool,
        /// Leave the core halted at its reset vector instead of running it
        #[arg(long)]
        halt: bool,
        /// Refuse any board but this one before erasing. See 'verlet board id'
        #[arg(long, value_name = "ID")]
        board_id: Option<BoardId>,
        #[command(flatten)]
        confirm: Confirm,
        #[command(flatten)]
        format: Format,
    },
    /// Compare flash with --elf while the firmware keeps running
    Verify {
        /// Require the exact SHA-256 of the reviewed ELF file
        #[arg(long)]
        sha256: Option<String>,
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

impl Command {
    pub(super) fn needs_image(&self) -> bool {
        matches!(self, Self::Flash { .. } | Self::Verify { .. })
    }

    fn json(&self) -> bool {
        match self {
            Self::Id(format) | Self::Flash { format, .. } | Self::Verify { format, .. } => {
                format.json
            }
            Self::Reset(args) | Self::ResetHalt(args) | Self::Run(args) => args.format.json,
        }
    }
}

#[derive(Debug, clap::Args)]
pub(super) struct Confirm {
    /// Accept the printed effect on the board
    #[arg(long)]
    yes: bool,
}

#[derive(Debug, clap::Args)]
pub(super) struct Format {
    /// Print a JSON object
    #[arg(long)]
    json: bool,
}

#[derive(Debug, clap::Args)]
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

/// A free probe has to be named before the user is asked to confirm.
pub(super) fn endpoint(probe: Option<&Endpoint>) -> Result<&Endpoint, CliError> {
    probe.ok_or(CliError::Arguments(
        "select an exact --probe from 'verlet probes'",
    ))
}

impl From<BoardError> for CliError {
    fn from(error: BoardError) -> Self {
        Self::Edit(error.code(), error.to_string())
    }
}

fn unconfirmed(impact: &str, ends: bool) -> CliError {
    let session = if ends {
        " It also closes the session for every client."
    } else {
        ""
    };
    CliError::Edit(
        "confirmation_required",
        format!("{impact}{session} Nothing was sent to the board. Add --yes to continue"),
    )
}

/// An interrupted erase or write leaves the board without firmware, so only
/// record the signal once the operation starts.
fn defer_interrupts() -> Result<(), CliError> {
    super::install_interrupt_handler()
}

/// Mark the single result of a simulated board, so that it stays recognizable
/// when copied. A refusal can also have printed one.
pub(super) fn labelled(
    title: &str,
    json: bool,
    out: &mut impl Write,
    run: impl FnOnce(&mut Vec<u8>) -> Result<(), CliError>,
) -> Result<(), CliError> {
    let mut bytes = Vec::new();
    let result = run(&mut bytes);
    if !bytes.is_empty() {
        if json {
            let mut row: Json = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
            row["mock"] = true.into();
            writeln!(out, "{row}")?;
        } else {
            let muted = crate::terminal::OUT.muted;
            writeln!(out, "{muted}{title}{muted:#}")?;
            out.write_all(&bytes)?;
        }
        out.flush()?;
    }
    result
}

pub(super) const SIMULATED: &str = "Simulated board";

/// The board of a shared session, and the image of this command.
pub(super) fn shared(
    cli: &Cli,
    id: SessionId,
    needs_image: bool,
) -> Result<(LiveBoard, Option<Vec<u8>>), CliError> {
    #[cfg(any(feature = "mock", test))]
    if cli.mocked() {
        return Err(CliError::Arguments(SESSION_OPTIONS));
    }
    if cli.serial.is_some() || cli.baud.is_some() || cli.target.is_some() {
        return Err(CliError::Arguments(SESSION_OPTIONS));
    }
    let image = cli.hardware.session_image()?;
    let board = super::service::open(id)?.board()?.ok_or_else(|| {
        CliError::Edit(
            "unsupported_target",
            "this session has no board tools. They need an attached probe, or a mock that \
             stands for an STM32H723VG"
                .into(),
        )
    })?;
    #[cfg(any(feature = "mock", test))]
    let image = image.or_else(|| {
        (needs_image && board.simulated())
            .then(|| verlet_core::probe::board::MockBoard::ELF.to_vec())
    });
    #[cfg(not(any(feature = "mock", test)))]
    let _ = needs_image;
    Ok((board, image))
}

/// Where a command finds its board.
enum Route {
    Free(Option<Endpoint>),
    Shared(LiveBoard, SessionId),
}

impl Route {
    fn check(&self) -> Result<(), CliError> {
        match self {
            Self::Free(probe) => endpoint(probe.as_ref()).map(drop),
            Self::Shared(..) => Ok(()),
        }
    }

    /// Whether the change closes a session. `None` stands for a flash.
    fn ends_session(&self, action: Option<Action>) -> Result<bool, CliError> {
        Ok(match (self, action) {
            (Self::Free(_), _) => false,
            (Self::Shared(board, _), Some(action)) => board.ends_session(action)?,
            (Self::Shared(board, _), None) => !board.simulated(),
        })
    }

    fn identify(&self, board: &Board) -> Result<BoardId, CliError> {
        Ok(match self {
            Self::Free(probe) => board.identify(endpoint(probe.as_ref())?)?,
            Self::Shared(live, _) => live.identify()?,
        })
    }

    fn verify(&self, board: &Board, plan: &FlashPlan) -> Result<u64, CliError> {
        Ok(match self {
            Self::Free(probe) => board.verify(endpoint(probe.as_ref())?, plan)?,
            Self::Shared(live, _) => live.verify(plan)?,
        })
    }

    fn flash(
        &self,
        board: &Board,
        plan: &FlashPlan,
        after: AfterFlash,
        progress: &mut dyn FnMut(FlashProgress),
    ) -> Result<BoardChange, CliError> {
        let confirmed = Confirmed::by_user();
        Ok(match self {
            Self::Free(probe) => BoardChange {
                core: board.flash(endpoint(probe.as_ref())?, plan, after, confirmed, progress)?,
                session_ended: false,
            },
            Self::Shared(live, _) => live.flash(plan, after, confirmed, progress)?,
        })
    }

    fn control(&self, board: &Board, action: Action) -> Result<BoardChange, CliError> {
        let confirmed = Confirmed::by_user();
        Ok(match self {
            Self::Free(probe) => BoardChange {
                core: board.control(endpoint(probe.as_ref())?, action, confirmed)?,
                session_ended: false,
            },
            Self::Shared(live, _) => live.control(action, confirmed)?,
        })
    }

    fn add_result(&self, row: &mut Json, change: BoardChange) {
        row["core"] = core_json(change.core);
        self.name(row);
        if let Self::Shared(..) = self {
            row["session_ended"] = json!(change.session_ended);
        }
    }

    /// Say which probe or session reached the board.
    fn name(&self, row: &mut Json) {
        match self {
            Self::Free(probe) => {
                if let Some((selector, _)) = probe.as_ref().and_then(Endpoint::probe) {
                    row["probe"] = json!(selector.to_string());
                }
            }
            Self::Shared(_, id) => row["session"] = json!(id.to_string()),
        }
    }

    fn text(&self, change: BoardChange) -> String {
        let core = change.core;
        let mut text = match (core.halted, core.pc) {
            (true, Some(pc)) => {
                let pc = hex(pc.into());
                match self {
                    Self::Free(Some(probe)) if probe.probe().is_none() => {
                        format!("The simulated core halted at {pc}")
                    }
                    // The probe of an ended session is free again.
                    Self::Shared(_, id) if !change.session_ended => format!(
                        "The core is halted at {pc}. \
                         Resume it with 'verlet board run --session {id}'"
                    ),
                    _ => format!("The core is halted at {pc}. Resume it with 'verlet board run'"),
                }
            }
            (true, None) => "The core is halted".into(),
            (false, _) => "The core is running".into(),
        };
        if change.session_ended {
            text += ". The session has ended and its probe is free. Attach again to continue";
        }
        text
    }
}

pub(super) fn run(cli: &Cli, args: &Args, out: &mut impl Write) -> Result<(), CliError> {
    let command = &args.command;
    if let Some(id) = args.session {
        let (live, image) = shared(cli, id, command.needs_image())?;
        let chip = live.chip().to_owned();
        let simulated = live.simulated();
        let route = Route::Shared(live, id);
        if simulated {
            return labelled(SIMULATED, command.json(), out, |out| {
                execute(&chip, &route, image.as_deref(), command, out)
            });
        }
        return execute(&chip, &route, image.as_deref(), command, out);
    }
    if cli.serial.is_some() || cli.baud.is_some() || cli.target.is_some() {
        return Err(CliError::Arguments(
            "board commands take --chip, --probe, --speed-khz and --elf only",
        ));
    }
    let options = cli.board_options()?;
    let route = Route::Free(options.endpoint);
    execute(options.chip, &route, options.image.as_deref(), command, out)
}

fn execute(
    chip: &str,
    route: &Route,
    image: Option<&[u8]>,
    command: &Command,
    out: &mut impl Write,
) -> Result<(), CliError> {
    let board = Board::new(chip)?;
    let plan = |expected: &Option<String>| {
        let image = image.ok_or(CliError::Arguments(
            "flash and verify need the firmware image, --elf FILE",
        ))?;
        let digest = verlet_core::elf::image_digest(image);
        if let Some(expected) = expected
            && !expected.eq_ignore_ascii_case(&digest)
        {
            return Err(CliError::ImageMismatch(format!(
                "ELF SHA-256 is {digest}. Review the image again before continuing."
            )));
        }
        Ok::<_, CliError>((board.plan(image)?, digest))
    };
    let (args, action) = match command {
        Command::Flash {
            sha256,
            dry_run,
            halt,
            board_id,
            confirm,
            format,
        } => {
            let (mut plan, digest) = plan(sha256)?;
            if let Some(id) = board_id {
                plan = plan.for_board(*id);
            }
            if *dry_run {
                return write_plan(out, &plan, &digest, format.json);
            }
            route.check()?;
            if !confirm.yes {
                write_plan(out, &plan, &digest, format.json)?;
                out.flush()?;
                return Err(unconfirmed(FLASH_IMPACT, route.ends_session(None)?));
            }
            if !format.json {
                write_plan(out, &plan, &digest, false)?;
                out.flush()?;
            }
            defer_interrupts()?;
            let after = if *halt {
                AfterFlash::Halt
            } else {
                AfterFlash::Run
            };
            let mut bar = Bar::new(!format.json && io::stderr().is_terminal());
            let change = route.flash(&board, &plan, after, &mut |step| bar.show(step));
            bar.finish();
            let change = change?;
            if format.json {
                let mut row = plan_json(&plan, &digest);
                row["status"] = json!("verified");
                if plan.board().is_some() {
                    row["board_check"] = json!("matched");
                }
                route.add_result(&mut row, change);
                writeln!(out, "{row}")?;
            } else {
                writeln!(
                    out,
                    "Flashed and verified {} bytes. {}",
                    plan.image_bytes(),
                    route.text(change)
                )?;
            }
            return Ok(());
        }
        Command::Verify { sha256, format } => {
            let (plan, digest) = plan(sha256)?;
            let bytes = route.verify(&board, &plan)?;
            if format.json {
                writeln!(
                    out,
                    "{}",
                    json!({"chip": board.chip(), "sha256": digest, "status": "verified", "bytes": bytes})
                )?;
            } else {
                writeln!(out, "Flash matches all {bytes} bytes of the image")?;
            }
            return Ok(());
        }
        Command::Id(format) => {
            if image.is_some() {
                return Err(CliError::Arguments(IMAGE_OPTION));
            }
            let id = route.identify(&board)?;
            if format.json {
                let mut row = json!({"chip": board.chip(), "board_id": id.to_string()});
                route.name(&mut row);
                writeln!(out, "{row}")?;
            } else {
                writeln!(out, "{id}")?;
            }
            return Ok(());
        }
        Command::Reset(args) => (args, Action::Reset),
        Command::ResetHalt(args) => (args, Action::ResetAndHalt),
        Command::Run(args) => (args, Action::Run),
    };
    if image.is_some() {
        return Err(CliError::Arguments(IMAGE_OPTION));
    }
    route.check()?;
    if !args.confirm.yes {
        let ends = route.ends_session(Some(action))?;
        return Err(unconfirmed(action.impact(), ends));
    }
    defer_interrupts()?;
    let change = route.control(&board, action)?;
    if args.format.json {
        let mut row = json!({"chip": board.chip(), "action": action_code(action)});
        route.add_result(&mut row, change);
        writeln!(out, "{row}")?;
    } else {
        writeln!(out, "{}", route.text(change))?;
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

fn plan_json(plan: &FlashPlan, digest: &str) -> Json {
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
        "sha256": digest,
        "status": "planned",
        "board_id": plan.board().map(|id| id.to_string()),
        "board_check": if plan.board().is_some() { "required" } else { "not_requested" },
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

fn write_plan(
    out: &mut impl Write,
    plan: &FlashPlan,
    digest: &str,
    json: bool,
) -> Result<(), CliError> {
    if json {
        writeln!(out, "{}", plan_json(plan, digest))?;
        return Ok(());
    }
    writeln!(out, "{}\n  SHA-256  {digest}", plan.chip())?;
    match plan.board() {
        Some(id) => writeln!(out, "  board    {id}")?,
        None => writeln!(out, "  board    not checked")?,
    }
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
