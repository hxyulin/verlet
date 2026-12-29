//! The `verlet` command-line client.

#[cfg(test)]
use verlet_core::demo;
mod board;
mod build;
mod can;
mod capture;
mod console;
mod desktop;
mod hardware;
mod host;
mod inspect;
mod mcp;
#[cfg(any(feature = "mock", test))]
mod mock;
mod operations;
mod output;
mod peripherals;
mod remote;
mod sample;
mod serve;
mod serve_assets;
mod service;
mod status;
mod summary;
mod symbols;
mod terminal;
mod transfer;
mod usage;
mod window;

use std::{
    ffi::OsStr,
    fmt,
    io::{self, Write},
    process::ExitCode,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use clap::{Parser, Subcommand};
use serde_json::json;
use verlet_core::stm32::{Associations, Problem};
use verlet_core::{
    Binding, BindingId, Capability, CapabilityId, Client, ClockSource, Error, Reading, Receive,
    Runtime, RuntimeError, Selector, TargetId, WatchOptions,
};
use verlet_daemon::SessionId;

#[cfg(any(feature = "mock", test))]
use verlet_core::MockTarget;

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

/// Inspect and watch values on embedded targets.
#[derive(Debug, Parser)]
#[command(
    version,
    after_help = "Use verlet --remote <HOST> [OPTIONS] <COMMAND> to run over SSH. All paths refer to the remote host."
)]
struct Cli {
    /// Target name for this layout (defaults to board)
    #[arg(long, global = true, value_name = "ID")]
    target: Option<TargetId>,
    #[command(flatten)]
    hardware: hardware::Hardware,
    /// Use a serial port for the firmware runtime or a receive-only console
    #[arg(long, global = true, value_name = "PORT")]
    serial: Option<String>,
    /// Serial baud rate (default 115200 for console, 921600 for runtime)
    #[arg(long, global = true, value_name = "RATE", value_parser = parse_baud)]
    baud: Option<u32>,
    /// Use a built-in demo, or a simulated STM32H723VG for board and inspect
    #[cfg(any(feature = "mock", test))]
    #[arg(long, global = true)]
    mock: bool,
    /// Use the mock target that a TOML profile describes
    #[cfg(any(feature = "mock", test))]
    #[arg(long, global = true, value_name = "FILE")]
    mock_profile: Option<std::path::PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[cfg(any(feature = "mock", test))]
impl Cli {
    /// Whether the command names a mock instead of a device.
    fn mocked(&self) -> bool {
        self.mock || self.mock_profile.is_some()
    }
}

// Eagerly building every argument alongside the desktop subcommands overflows
// the Windows main thread's 1 MiB stack in debug builds.
#[derive(Debug, Subcommand)]
#[command(defer = true)]
enum Command {
    /// Build trusted firmware with Cargo, PolyFW, a preset or a command without opening a probe
    Build(Box<build::Args>),
    /// Inspect and control tabs on a shared desktop
    #[command(subcommand)]
    Desktop(desktop::Action),
    /// Check this installation and find sessions and shared desktop tabs without touching hardware
    Doctor {
        #[arg(long)]
        json: bool,
    },
    /// Serve desktop tools or read-only session tools over MCP stdio
    Mcp {
        /// Serve this session of the shared service instead of the desktop tools
        #[arg(long, value_name = "ID")]
        session: Option<SessionId>,
        /// Discover shared sessions and require an explicit ID on each read
        #[arg(long, conflicts_with = "session")]
        sessions: bool,
        /// Show tool calls and selected values on stderr. Keep stdout for MCP.
        #[arg(long)]
        trace: bool,
    },
    /// Search or inspect static data in an ELF file without opening a probe
    Symbols {
        /// Substring of a source, demangled, linker or member name
        query: Option<String>,
        /// Browse scalar fields by compact or physical path, optionally within one root
        #[arg(long)]
        members: bool,
        /// Print artifact, symbol and diagnostic metadata
        #[arg(long)]
        json: bool,
    },
    /// Flash, verify, reset, halt or run a board through a free probe or a session
    Board(board::Args),
    /// Read registers, memory, faults or a stack trace through a free probe or a session
    Inspect(inspect::Args),
    /// Browse a chip's peripherals, pin routes and register layouts offline
    Peripherals(peripherals::Peripherals),
    /// List probe selectors without attaching to a target
    Probes {
        /// Print a JSON array
        #[arg(long)]
        json: bool,
    },
    /// Show the local probe driver or inspect a live SWD or serial session
    Diagnostics {
        /// Session ID from a running service. Omit to check this binary offline
        #[arg(long)]
        session: Option<SessionId>,
        /// Print a JSON object
        #[arg(long)]
        json: bool,
    },
    /// List configured targets without attaching
    Targets {
        /// Print a JSON array
        #[arg(long)]
        json: bool,
    },
    /// Show operations and bindings from a layout, serial device or session
    Capabilities {
        /// Match text in a capability ID or display path, ignoring case
        #[arg(long, conflicts_with = "check")]
        search: Option<String>,
        /// List every entry, even if there are more than 40
        #[arg(long)]
        all: bool,
        /// Refresh the live catalog from a session of the shared service
        #[arg(long, conflicts_with = "catalog")]
        session: Option<SessionId>,
        /// Inspect all declarations, including operations omitted at runtime
        #[arg(long)]
        catalog: bool,
        /// Require a nonempty catalog and an available binding for each operation
        #[arg(long, conflicts_with = "catalog")]
        check: bool,
        /// Add the session's actions, such as RTT and task tracing, without starting a reader
        #[arg(long, requires = "session", conflicts_with_all = ["catalog", "check"])]
        map: bool,
        /// Print a JSON array, or a JSON object with --map
        #[arg(long)]
        json: bool,
    },
    /// Add read-only --memory or --f32 declarations to a shared probe session
    AddSignals {
        /// Session ID from a running service
        #[arg(long)]
        session: SessionId,
        /// Print a JSON object
        #[arg(long)]
        json: bool,
    },
    /// Attach a target in the shared service and print its session ID
    Attach {
        /// Receive raw serial bytes without sending a firmware handshake
        #[arg(long, requires = "serial", conflicts_with = "rtt")]
        console: bool,
        /// Allow RTT up-channel reads to advance target read offsets
        #[arg(long)]
        rtt: bool,
        /// RTT control block address if the ELF lacks _SEGGER_RTT
        #[arg(long, requires = "rtt", value_parser = hardware::address)]
        rtt_address: Option<u64>,
        /// Print a JSON object
        #[arg(long)]
        json: bool,
    },
    /// Stream an RTT up channel over SWD (advances its read offset in target RAM)
    Rtt(console::Rtt),
    /// Receive raw serial logs from --serial PORT or a session opened with attach --console
    Console(console::Stream),
    /// Capture CAN, run a bench test or inspect a firmware CAN history
    Can(can::Args),
    /// Close a session of the shared service for every client
    Detach {
        /// Session ID from `verlet attach` or `verlet sessions`
        #[arg(
            required_unless_present = "session",
            conflicts_with = "session",
            value_name = "SESSION"
        )]
        id: Option<SessionId>,
        /// Session ID as a named option
        #[arg(long, value_name = "ID")]
        session: Option<SessionId>,
        /// Print a JSON object
        #[arg(long)]
        json: bool,
    },
    /// List the sessions of the shared service
    Sessions {
        /// Print a JSON array
        #[arg(long)]
        json: bool,
    },
    /// Run the shared service in the foreground
    #[command(hide = true)]
    Daemon {
        /// Exit after this long without a session or connection
        #[arg(long, value_name = "MS", default_value_t = 10_000)]
        idle_ms: u64,
        /// Serve SWD attachments from a simulated core, without opening USB
        #[cfg(any(feature = "mock", test))]
        #[arg(long)]
        fake_probes: bool,
    },
    /// Connect the views of an editor extension to the shared service
    #[command(hide = true)]
    Host {
        /// Exchange frames on stdin and stdout until stdin closes
        #[arg(long, required_unless_present = "build")]
        stdio: bool,
        /// Run the build job on stdin. Closing stdin cancels it
        #[arg(long, conflicts_with = "stdio")]
        build: bool,
    },
    /// Check the current value and replace a declared parameter
    Write {
        /// Use a shared session instead of opening an SDK firmware layout
        #[arg(long, value_name = "ID")]
        session: Option<SessionId>,
        /// Parameter ID from the catalog
        id: CapabilityId,
        #[arg(allow_negative_numbers = true)]
        value: String,
        /// Required current value. A mismatch cancels the request
        #[arg(long, allow_negative_numbers = true)]
        expect: String,
        #[arg(long)]
        json: bool,
    },
    /// Invoke one declared procedure on a shared target, without retries
    Invoke {
        id: CapabilityId,
        /// Scalar or complete JSON input in the declared schema
        #[arg(allow_negative_numbers = true)]
        input: String,
        #[arg(long, value_name = "ID")]
        session: SessionId,
        #[arg(long)]
        json: bool,
    },
    /// Follow newly dispatched writes across all clients of this session
    Journal {
        #[arg(long, value_name = "ID")]
        session: SessionId,
        /// Stop after this many writes or loss reports
        #[arg(long, value_parser=clap::value_parser!(u64).range(1..))]
        count: Option<u64>,
        #[arg(long)]
        jsonl: bool,
    },
    /// Edit one direct RAM scalar. Bypasses firmware validation. Never retries
    WriteRam {
        /// ID of the single explicit ELF selection or RAM declaration
        id: CapabilityId,
        /// Replacement at the declared scalar width
        #[arg(allow_negative_numbers = true)]
        value: String,
        /// Required current value. A mismatch cancels the store
        #[arg(long, allow_negative_numbers = true)]
        expect: String,
        #[arg(long)]
        json: bool,
    },
    /// Read one or more values in one session
    Read {
        /// Always return a JSON array, even for one ID
        #[arg(long, requires = "json")]
        array: bool,
        /// Capability ID, as listed by `verlet capabilities`
        id: CapabilityId,
        /// Additional IDs in output order. Reads run sequentially unless --batch is set
        #[arg(value_name = "ID", conflicts_with = "select")]
        additional: Vec<CapabilityId>,
        /// Allow independent RAM reads to share a transfer and timestamp
        #[arg(long, requires = "additional")]
        batch: bool,
        /// Field or array path within the result, e.g. `speed` or `motors[1].current`
        #[arg(long, value_name = "PATH", value_parser = parse_path)]
        select: Option<FieldPath>,
        /// Read from this session of the shared service instead of attaching
        #[arg(long, value_name = "ID")]
        session: Option<SessionId>,
        /// Print a JSON object
        #[arg(long)]
        json: bool,
    },
    /// Record independent watches to a new MCAP file
    Record(capture::Record),
    /// Capture task scheduling events from a serial session to MCAP
    Trace(capture::Trace),
    /// Copy firmware to a probe host and recordings back over SSH
    #[command(subcommand)]
    Remote(transfer::Remote),
    /// The probe host's side of `verlet remote`
    #[command(subcommand, hide = true)]
    RemoteHost(transfer::Host),
    /// Show shared sessions and whether their recordings advance
    Status(status::Status),
    /// List, inspect or stop MCAP writers on a shared session
    Recordings(capture::Recordings),
    /// Save the complete checkpoints of an interrupted watch recording to a new file
    Recover {
        file: std::path::PathBuf,
        #[arg(short, long)]
        output: std::path::PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Replay a Verlet MCAP file offline
    Replay(capture::Replay),
    /// Serve a read-only live view of one session to browsers on this machine
    Serve(serve::Serve),
    /// Sample independent signals as JSON Lines for a fixed count or duration
    Sample(sample::Sample),
    /// Stream values until interrupted
    Watch {
        /// Capability ID, as listed by `verlet capabilities`
        id: CapabilityId,
        /// Field or array path within the result, e.g. `speed` or `motors[1].current`
        #[arg(long, value_name = "PATH", value_parser = parse_path)]
        select: Option<FieldPath>,
        #[command(flatten)]
        options: WatchArgs,
        /// Watch this session of the shared service instead of attaching
        #[arg(long, value_name = "ID")]
        session: Option<SessionId>,
        /// Stop after this many sample or gap records
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u64).range(1..))]
        count: Option<u64>,
        /// Print JSON Lines
        #[arg(long)]
        jsonl: bool,
    },
}

#[derive(Debug, clap::Args)]
struct WatchArgs {
    /// Require this subscription binding ID, as listed by capabilities
    #[arg(long, value_name = "ID")]
    binding: Option<BindingId>,
    /// Require timestamps from the host or target clock
    #[arg(long, value_name = "SOURCE", value_parser = parse_clock)]
    clock: Option<ClockSource>,
    /// Sample rate in hertz, from 1 to 1000
    #[arg(long, value_name = "HZ", default_value_t = 10)]
    rate: u32,
}

impl WatchArgs {
    fn options(&self) -> WatchOptions {
        WatchOptions {
            binding: self.binding.clone(),
            clock: self.clock,
            rate_hz: self.rate,
        }
    }
}

fn path(select: &Option<FieldPath>) -> &[Selector] {
    select.as_ref().map_or(&[], |p| p.0.as_slice())
}

#[derive(Debug, Clone)]
struct FieldPath(Vec<Selector>);

fn parse_baud(text: &str) -> Result<u32, String> {
    use verlet_core::link::serial::{MAX_BAUD, MIN_BAUD};
    text.parse::<u32>()
        .ok()
        .filter(|baud| (MIN_BAUD..=MAX_BAUD).contains(baud))
        .ok_or_else(|| format!("choose a baud rate from {MIN_BAUD} to {MAX_BAUD}"))
}

fn parse_clock(text: &str) -> Result<ClockSource, &'static str> {
    match text {
        "host" => Ok(ClockSource::Host),
        "target" => Ok(ClockSource::Target),
        _ => Err("expected host or target"),
    }
}

fn parse_path(text: &str) -> Result<FieldPath, &'static str> {
    let mut steps = Vec::new();
    for (i, part) in text.split('.').enumerate() {
        let mut pieces = part.split('[');
        let name = pieces.next().unwrap_or_default();
        if name.is_empty() {
            if i != 0 || !part.starts_with('[') {
                return Err("expected a field name");
            }
        } else {
            if name.contains(']') {
                return Err("unmatched closing bracket");
            }
            steps.push(Selector::Field(name.to_owned()));
        }
        for subscript in pieces {
            let digits = subscript
                .strip_suffix(']')
                .ok_or("missing closing bracket")?;
            if !digits.bytes().all(|c| c.is_ascii_digit()) {
                return Err("expected an array index");
            }
            steps.push(Selector::Index(
                digits.parse().map_err(|_| "invalid array index")?,
            ));
        }
    }
    Ok(FieldPath(steps))
}

#[derive(Debug)]
enum CliError {
    UnknownIds(String),
    Build(String),
    ImageMismatch(String),
    Edit(&'static str, String),
    Rtt(String),
    Console(String),
    Can(verlet_can::damiao::Error),
    Parameter(Box<verlet_inspect::ParameterReply>),
    Inspection(verlet_inspect::Error),
    Recording(verlet_recording::Error),
    Elf(verlet_core::elf::Error),
    Chip(verlet_chip::Error),
    Runtime(RuntimeError),
    /// The shared service reported a failure, with the code of the in-process API.
    Service(verlet_daemon::Error),
    /// No shared service is running, so it holds no session.
    Stopped(String),
    AmbiguousTarget(TargetId),
    Arguments(&'static str),
    /// Declared operations that `capabilities --check` found unusable.
    Check(Vec<Unusable>, Vec<Problem>),
    /// A mock profile that did not load, with a stable code.
    #[cfg(any(feature = "mock", test))]
    Profile(&'static str, String),
    Io(io::Error),
}

fn check_message(rows: &[Unusable], problems: &[Problem]) -> &'static str {
    if rows.is_empty() && !problems.is_empty() {
        "peripheral declarations that this image or chip does not support"
    } else if rows.is_empty() {
        "no capabilities found. For SDK firmware, check that the linker kept the .verlet section"
    } else {
        "declared operations without an available binding"
    }
}
const UNBOUND_ADVICE: &str = "An unbound operation is declared in the catalog only. In SDK firmware, \
    declare it with signals!, watch! or swd_parameters!, add it to a mirror, or remove it.";

/// One declared operation without an available binding.
#[derive(Debug)]
struct Unusable {
    id: CapabilityId,
    operation: verlet_core::Operation,
    /// None means no binding was declared.
    binding: Option<verlet_core::Availability>,
}

impl Unusable {
    fn status(&self) -> String {
        self.binding
            .as_ref()
            .map_or_else(|| "unbound".into(), ToString::to_string)
    }

    fn reason(&self) -> Option<&str> {
        self.binding.as_ref()?.reason()
    }
}

impl CliError {
    fn code(&self) -> &str {
        match self {
            Self::UnknownIds(_) => "unknown_capability",
            Self::Edit(code, _) => code,
            Self::Build(_) => "build_failed",
            Self::ImageMismatch(_) => "image_mismatch",
            Self::Rtt(_) => "rtt_error",
            Self::Console(_) => "console_error",
            Self::Can(error) => match error {
                verlet_can::damiao::Error::ListenOnlyUnsupported => "listen_only_unsupported",
                verlet_can::damiao::Error::Mismatch => "can_adapter_mismatch",
                verlet_can::damiao::Error::Transmission(_) => "can_transmission_incomplete",
                verlet_can::damiao::Error::Busy => "can_adapter_busy",
                _ => "can_adapter_error",
            },
            Self::Parameter(_) => "parameter_failed",
            Self::Inspection(e) => e.code.as_str(),
            Self::Recording(verlet_recording::Error::NotTriggered) => "not_triggered",
            Self::Recording(verlet_recording::Error::Limit) => "recording_limit",
            Self::Recording(_) => "recording_error",
            Self::Elf(error) => error.code(),
            Self::Chip(error) => error.code(),
            Self::Runtime(error) => error.code(),
            Self::Service(error) => error.code(),
            Self::Stopped(_) => "unknown_session",
            Self::AmbiguousTarget(_) => "ambiguous_target",
            Self::Arguments(_) => "invalid_arguments",
            Self::Check(..) => "check_failed",
            #[cfg(any(feature = "mock", test))]
            Self::Profile(code, _) => code,
            Self::Io(_) => "io_error",
        }
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownIds(message)
            | Self::Edit(_, message)
            | Self::ImageMismatch(message)
            | Self::Build(message)
            | Self::Rtt(message)
            | Self::Console(message) => f.write_str(message),
            Self::Can(error) => error.fmt(f),
            Self::Parameter(reply) => f.write_str(&desktop::parameter::describe(&reply.parameter)),
            Self::Inspection(e) => e.fmt(f),
            Self::Recording(error) => error.fmt(f),
            Self::Elf(error) => error.fmt(f),
            Self::Chip(error) => error.fmt(f),
            Self::Runtime(error) => fmt::Display::fmt(error, f),
            Self::Service(error) => fmt::Display::fmt(error, f),
            Self::Stopped(reason) => f.write_str(reason),
            Self::AmbiguousTarget(id) => write!(f, "multiple sessions for target {id}"),
            Self::Arguments(reason) => f.write_str(reason),
            #[cfg(any(feature = "mock", test))]
            Self::Profile(_, message) => f.write_str(message),
            Self::Check(rows, problems) => {
                f.write_str(check_message(rows, problems))?;
                for row in rows {
                    write!(f, "\n  {} {}: {}", row.id, row.operation, row.status())?;
                    if let Some(reason) = row.reason() {
                        write!(f, ", {reason}")?;
                    }
                }
                if rows.iter().any(|row| row.binding.is_none()) {
                    write!(f, "\n{UNBOUND_ADVICE}")?;
                }
                for problem in problems {
                    write!(f, "\n  {problem}")?;
                }
                Ok(())
            }
            Self::Io(error) => fmt::Display::fmt(error, f),
        }
    }
}

impl From<verlet_recording::Error> for CliError {
    fn from(error: verlet_recording::Error) -> Self {
        match error {
            verlet_recording::Error::Live(e) => e.into(),
            verlet_recording::Error::Io(e) => e.into(),
            other => Self::Recording(other),
        }
    }
}

impl From<verlet_core::elf::Error> for CliError {
    fn from(error: verlet_core::elf::Error) -> Self {
        Self::Elf(error)
    }
}

impl From<verlet_chip::Error> for CliError {
    fn from(error: verlet_chip::Error) -> Self {
        Self::Chip(error)
    }
}

impl From<verlet_core::Error> for CliError {
    fn from(error: verlet_core::Error) -> Self {
        Self::Runtime(RuntimeError::Target(error))
    }
}

impl From<verlet_daemon::Error> for CliError {
    fn from(error: verlet_daemon::Error) -> Self {
        Self::Service(error)
    }
}

impl From<RuntimeError> for CliError {
    fn from(error: RuntimeError) -> Self {
        Self::Runtime(error)
    }
}

impl From<io::Error> for CliError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Run the Verlet CLI with the current process arguments and standard streams.
///
/// Handles process signals and exits directly for human-readable help and parse errors.
pub fn run_cli() -> ExitCode {
    // Clap discards parsed flags on failure, so find the requested error format first.
    let structured = std::env::args_os()
        .skip(1)
        .take_while(|arg| arg != OsStr::new("--"))
        .any(|arg| arg == OsStr::new("--json") || arg == OsStr::new("--jsonl"));

    // Let the installed CLI on the probe host parse its own flags and
    // report its own version, even if it has different features enabled.
    match remote::run() {
        Ok(Some(status)) => return status,
        Ok(None) => {}
        Err(error) => return finish(Err(error), structured, &mut io::stderr().lock()),
    }

    let cli = match Cli::try_parse().map_err(usage::suggest) {
        Ok(cli) => cli,
        Err(error) if structured && error.use_stderr() => {
            // Keep the message, without the usage and help hints that follow a blank line.
            let text = error.to_string();
            let message = text.split("\n\n").next().unwrap_or(&text);
            let message = message.strip_prefix("error: ").unwrap_or(message);
            print_json_error(&mut io::stderr(), "invalid_arguments", message.trim());
            return ExitCode::from(2);
        }
        Err(error) => error.exit(),
    };

    #[cfg(any(feature = "mock", test))]
    if cli.mocked() && matches!(cli.command, Command::Board(_) | Command::Inspect(_)) {
        let result = mock::board_output(&cli, structured, &mut io::stdout().lock());
        return finish(result, structured, &mut io::stderr().lock());
    }

    // The MCP transport and the editor helper own stdout on their own workers. The service prints
    // nothing itself, and a lock held here would block any worker that does.
    let result = if matches!(
        cli.command,
        Command::Mcp { .. } | Command::Daemon { .. } | Command::Host { .. }
    ) {
        dispatch(&cli, &mut io::stdout())
    } else {
        dispatch(&cli, &mut io::stdout().lock())
    };
    finish(result, structured, &mut io::stderr().lock())
}

fn install_interrupt_handler() -> Result<(), CliError> {
    ctrlc::set_handler(|| INTERRUPTED.store(true, Ordering::Relaxed)).map_err(io::Error::other)?;
    Ok(())
}

fn dispatch(cli: &Cli, out: &mut impl Write) -> Result<(), CliError> {
    // Clap misses a conflict between global options around a subcommand.
    #[cfg(any(feature = "mock", test))]
    if cli.mock && cli.mock_profile.is_some() {
        return Err(CliError::Arguments("choose --mock or --mock-profile"));
    }
    if let Command::Remote(_) | Command::RemoteHost(_) = &cli.command {
        #[cfg(any(feature = "mock", test))]
        if cli.mocked() {
            return Err(CliError::Arguments(transfer::OPTIONS));
        }
        if !cli.hardware.is_empty()
            || cli.target.is_some()
            || cli.serial.is_some()
            || cli.baud.is_some()
        {
            return Err(CliError::Arguments(transfer::OPTIONS));
        }
        return match &cli.command {
            Command::Remote(args) => args.run(out),
            Command::RemoteHost(args) => args.run(out),
            _ => unreachable!("checked above"),
        };
    }
    if let Command::Console(args) = &cli.command {
        return console::serial(cli, args, out);
    }
    if matches!(
        cli.command,
        Command::Rtt(_) | Command::Attach { rtt: true, .. }
    ) {
        return console::rtt(cli, out);
    }
    if let Command::Build(args) = &cli.command {
        return args.run(cli, out);
    }
    if let Command::Board(args) = &cli.command {
        board::run(cli, args, out)?;
        return Ok(out.flush()?);
    }
    if let Command::Inspect(args) = &cli.command {
        inspect::run(cli, args, out)?;
        return Ok(out.flush()?);
    }
    // A chip description is local data. Answer before any device, port or
    // service code can run.
    if let Command::Peripherals(args) = &cli.command {
        #[cfg(any(feature = "mock", test))]
        let mock = cli.mock;
        #[cfg(not(any(feature = "mock", test)))]
        let mock = false;
        if mock || cli.serial.is_some() || cli.baud.is_some() || cli.target.is_some() {
            return Err(CliError::Arguments(peripherals::OFFLINE));
        }
        #[cfg(any(feature = "mock", test))]
        if let Some(path) = &cli.mock_profile {
            mock::peripherals(path, args, &cli.hardware, out)?;
            return Ok(out.flush()?);
        }
        args.run(&cli.hardware, out)?;
        return Ok(out.flush()?);
    }
    if let Command::Trace(args) = &cli.command {
        if args.session.is_some() == cli.serial.is_some() {
            return Err(CliError::Arguments(
                "trace requires either --serial PORT or --session ID",
            ));
        }
        if args.output.try_exists()? {
            return Err(
                io::Error::new(io::ErrorKind::AlreadyExists, "recording already exists").into(),
            );
        }
        install_interrupt_handler()?;
    }
    if let Some(port) = &cli.serial {
        service::serial(cli, port, out)?;
        return Ok(out.flush()?);
    }
    if cli.baud.is_some() {
        return Err(CliError::Arguments("--baud requires --serial"));
    }
    if matches!(
        cli.command,
        Command::Write { .. }
            | Command::WriteRam { .. }
            | Command::Watch { session: None, .. }
            | Command::Read { session: None, .. }
            | Command::Record(capture::Record { session: None, .. })
            | Command::Replay(_)
    ) {
        install_interrupt_handler()?;
    }
    if let Command::Desktop(_) | Command::Mcp { .. } = &cli.command {
        let session = match cli.command {
            Command::Mcp { session, .. } => session,
            _ => None,
        };
        #[cfg(any(feature = "mock", test))]
        if cli.mocked() {
            return Err(CliError::Arguments(if session.is_some() {
                "a service session cannot be combined with --mock"
            } else {
                "desktop inspection cannot use --mock"
            }));
        }
        if !cli.hardware.is_empty() || cli.target.is_some() {
            return Err(CliError::Arguments(if session.is_some() {
                "a service session accepts no target or probe options"
            } else {
                "desktop inspection accepts no target or probe options"
            }));
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        return match &cli.command {
            Command::Desktop(action) => runtime.block_on(action.run(out)),
            Command::Mcp {
                sessions, trace, ..
            } => runtime
                .block_on(mcp::run(session, *sessions, *trace))
                .map_err(CliError::Io),
            _ => unreachable!(),
        };
    }
    if let Some(result) = service_command(cli, out) {
        return result;
    }
    if let Command::Recover { file, output, json } = &cli.command {
        #[cfg(any(feature = "mock", test))]
        if cli.mocked() {
            return Err(CliError::Arguments("recovery cannot open a mock target"));
        }
        if !cli.hardware.is_empty() || cli.target.is_some() {
            return Err(CliError::Arguments(
                "recovery accepts no target or probe options",
            ));
        }
        let events = verlet_recording::recover(file, output)?;
        if *json {
            writeln!(
                out,
                "{}",
                serde_json::json!({"file":output,"events":events,"partial":true})
            )?;
        } else {
            writeln!(
                out,
                "Recovered {events} watch events to {}. The last samples may be missing.",
                output.display()
            )?;
        }
        return Ok(());
    }
    if let Command::Replay(args) = &cli.command {
        #[cfg(any(feature = "mock", test))]
        if cli.mocked() {
            return Err(CliError::Arguments("replay cannot open a mock target"));
        }
        if !cli.hardware.is_empty() || cli.target.is_some() {
            return Err(CliError::Arguments(
                "replay accepts no target or probe options",
            ));
        }
        return args.run(out);
    }
    if let Command::Record(args) = &cli.command
        && args.output.try_exists()?
    {
        return Err(
            io::Error::new(io::ErrorKind::AlreadyExists, "recording already exists").into(),
        );
    }
    #[cfg(any(feature = "mock", test))]
    if cli.mocked() {
        if !cli.hardware.is_empty()
            || matches!(
                cli.command,
                Command::Write { .. }
                    | Command::WriteRam { .. }
                    | Command::Probes { .. }
                    | Command::AddSignals { .. }
                    | Command::Symbols { .. }
            )
        {
            return Err(CliError::Arguments(
                "--mock cannot be combined with probe options or discovery",
            ));
        }
        if let Command::Attach { .. } | Command::Serve(_) = cli.command {
            let target = mock::shared(cli)?;
            return match &cli.command {
                Command::Serve(args) => args.run(Some(target), out),
                Command::Attach { json, .. } => service::attach(target, *json, out),
                _ => unreachable!("checked above"),
            };
        }
        return run(cli, mock::local(cli)?, out);
    }
    if let Command::Serve(_) = cli.command
        && cli.hardware.is_empty()
    {
        return Err(CliError::Arguments(
            "serve needs --session <id>, or the target options of verlet attach",
        ));
    }
    hardware::run(cli, out)?;
    out.flush()?;
    Ok(())
}

/// Commands that name a session of the shared service, or the service itself.
/// They take no target, probe or layout options.
fn service_command(cli: &Cli, out: &mut impl Write) -> Option<Result<(), CliError>> {
    let uses_service = matches!(
        cli.command,
        Command::Daemon { .. }
            | Command::Host { .. }
            | Command::Can(_)
            | Command::Trace(_)
            | Command::Record(capture::Record {
                session: Some(_),
                ..
            })
            | Command::Recordings(_)
            | Command::Status(_)
            | Command::Write {
                session: Some(_),
                ..
            }
            | Command::Invoke { .. }
            | Command::Journal { .. }
            | Command::Diagnostics { .. }
            | Command::Capabilities {
                session: Some(_),
                ..
            }
            | Command::Doctor { .. }
            | Command::Sessions { .. }
            | Command::Detach { .. }
            | Command::Read {
                session: Some(_),
                ..
            }
            | Command::Sample(sample::Sample {
                session: Some(_),
                ..
            })
            | Command::Watch {
                session: Some(_),
                ..
            }
            | Command::Serve(serve::Serve {
                session: Some(_),
                ..
            })
    );
    if !uses_service {
        return None;
    }
    #[cfg(any(feature = "mock", test))]
    if cli.mocked() {
        return Some(Err(CliError::Arguments(
            "a service session cannot be combined with --mock",
        )));
    }
    if !cli.hardware.is_empty() || cli.target.is_some() {
        return Some(Err(CliError::Arguments(
            "a service session accepts no target or probe options",
        )));
    }
    let result = match &cli.command {
        #[cfg(any(feature = "mock", test))]
        Command::Daemon {
            idle_ms,
            fake_probes,
        } => service::daemon(*idle_ms, *fake_probes),
        #[cfg(not(any(feature = "mock", test)))]
        Command::Daemon { idle_ms } => service::daemon(*idle_ms, false),
        Command::Host { build: true, .. } => host::build().map_err(CliError::Io),
        Command::Host { .. } => host::run().map_err(CliError::Io),
        Command::Capabilities {
            session: Some(id), ..
        }
        | Command::Read {
            session: Some(id), ..
        }
        | Command::Sample(sample::Sample {
            session: Some(id), ..
        })
        | Command::Watch {
            session: Some(id), ..
        } => service::open(*id).and_then(|session| run_remote(&cli.command, &session, out)),
        Command::Can(args) => args.run(out),
        Command::Trace(args) => service::open(args.session.expect("checked in dispatch"))
            .and_then(|session| args.run(&session, out)),
        Command::Record(args) => args.start(out),
        Command::Recordings(args) => args.run(out),
        Command::Status(args) => args.run(out),
        Command::Write {
            session: Some(session),
            id,
            expect,
            value,
            json,
        } => operations::write(*session, id, expect, value, *json, out),
        Command::Invoke {
            session,
            id,
            input,
            json,
        } => operations::invoke(*session, id, input, *json, out),
        Command::Journal {
            session,
            count,
            jsonl,
        } => operations::journal(*session, *count, *jsonl, out),
        Command::Diagnostics { session, json } => service::diagnostics(*session, *json, out),
        Command::Doctor { json } => service::doctor(*json, out),
        Command::Sessions { json } => service::sessions(*json, out),
        Command::Detach { id, session, json } => service::detach(
            id.or(*session).expect("clap requires one session"),
            *json,
            out,
        ),
        Command::Serve(args) => args.run(None, out),
        _ => unreachable!("checked above"),
    };
    Some(result.and_then(|()| Ok(out.flush()?)))
}

fn run_remote(
    command: &Command,
    session: &verlet_daemon::Session,
    out: &mut impl Write,
) -> Result<(), CliError> {
    match command {
        Command::Capabilities {
            map: true, json, ..
        } => service::map(command, session, *json, out),
        Command::Capabilities { check, json, .. } => {
            service::capabilities(command, session, *check, *json, out)
        }
        Command::Read {
            id,
            additional,
            array,
            batch,
            select,
            json,
            ..
        } => {
            usage::validate(id, additional, session.discovery().map(|(c, _)| &c.id))?;
            let ids: Vec<_> = std::iter::once(id).chain(additional).collect();
            service::read(session, &ids, *batch, path(select), *json, *array, out)
        }
        Command::Sample(args) => args.run(
            session.discovery().map(|(c, _)| &c.id),
            |id| Ok(session.watch_with(id, &[], args.options.options())?),
            out,
        ),
        Command::Watch {
            id,
            select,
            options,
            count,
            jsonl,
            ..
        } => service::watch(
            session,
            id,
            path(select),
            options.options(),
            *count,
            *jsonl,
            out,
        ),
        _ => unreachable!("expected a remote read, watch or catalog"),
    }
}

fn finish(result: Result<(), CliError>, structured: bool, stderr: &mut impl Write) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        // The reader has what it wanted, as with `verlet watch ID | head`.
        Err(CliError::Io(error)) if error.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(error) => {
            if structured {
                if let CliError::Parameter(reply) = &error {
                    let _ = writeln!(stderr, "{}", json!(reply));
                } else if let CliError::Inspection(e) = &error {
                    let _ = writeln!(stderr, "{}", json!(e));
                } else if let CliError::Elf(verlet_core::elf::Error::Ambiguous(candidates)) = &error
                {
                    let rows: Vec<_> = candidates
                        .iter()
                        .map(|c| {
                            json!({
                                "id":c.id.to_string(), "location":c.location, "name":c.name,
                                "status": c.problem.map_or("resolved", |p|p.code()),
                            })
                        })
                        .collect();
                    let _ = writeln!(
                        stderr,
                        "{}",
                        json!({
                            "code": error.code(),
                            "message": "ambiguous symbol, select by --symbol-id",
                            "candidates": rows,
                        })
                    );
                } else if let CliError::Check(rows, problems) = &error {
                    let message = check_message(rows, problems);
                    let rows: Vec<_> = rows
                        .iter()
                        .map(|row| {
                            let mut entry = json!({
                                "id": row.id.as_str(), "operation": row.operation.to_string(),
                                "status": row.status(),
                            });
                            if let Some(reason) = row.reason() {
                                entry["reason"] = json!(reason);
                            }
                            entry
                        })
                        .collect();
                    let mut row =
                        json!({"code": error.code(), "message": message, "operations": rows});
                    if !problems.is_empty() {
                        row["associations"] = peripherals::problems(problems);
                    }
                    let _ = writeln!(stderr, "{row}");
                } else {
                    print_json_error(stderr, error.code(), &error.to_string());
                }
            } else {
                // Nothing is left to report to if stderr is closed.
                let _ = terminal::failure(stderr, &error);
            }
            if matches!(error, CliError::Arguments(_)) {
                ExitCode::from(2)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}

fn print_json_error(stderr: &mut impl Write, code: &str, message: &str) {
    let error = json!({ "code": code, "message": message });
    // Nothing is left to report to if stderr is closed.
    let _ = writeln!(stderr, "{error}");
}

#[cfg(any(feature = "mock", test))]
fn run(cli: &Cli, target: MockTarget, out: &mut impl Write) -> Result<(), CliError> {
    if let Command::Capabilities {
        catalog: true,
        json,
        ..
    } = cli.command
    {
        if let Some(id) = &cli.target
            && target.descriptor().id != *id
        {
            return Err(Error::UnknownTarget(id.clone()).into());
        }
        let entries = target
            .catalog()
            .capabilities()
            .filter(|cap| cli.command.matches_search(cap))
            .map(|cap| (cap, &[][..]))
            .collect::<Vec<_>>();
        let full = cli.command.lists_all();
        capabilities(out, &target.descriptor().id, &entries, full, json)?;
    } else {
        let runtime = Runtime::new();
        runtime.attach_mock(target)?;
        run_managed(cli, &runtime, out, &symbols::Origins::new())?;
    }
    out.flush()?;
    Ok(())
}

fn capabilities(
    out: &mut impl Write,
    target: &TargetId,
    entries: &[(&Capability, &[Binding])],
    full: bool,
    json: bool,
) -> io::Result<()> {
    if json {
        writeln!(out, "{}", output::capabilities_json(entries))
    } else {
        output::write_capabilities(out, target, entries, full)
    }
}

/// Requires an available binding for every declared operation, and no problem
/// with the peripherals the firmware declares. Call after printing, so the
/// listing is the same with and without `--check`.
fn check(entries: &[(&Capability, &[Binding])], stm32: &Associations) -> Result<(), CliError> {
    let mut rows = Vec::new();
    for &(capability, bindings) in entries {
        for signature in &capability.operations {
            let operation = signature.operation();
            let mut routes = bindings.iter().filter(|b| b.operation == operation);
            let first = routes.next();
            if !first
                .into_iter()
                .chain(routes)
                .any(|b| b.status == verlet_core::Availability::Available)
            {
                rows.push(Unusable {
                    id: capability.id.clone(),
                    operation,
                    binding: first.map(|b| b.status.clone()),
                });
            }
        }
    }
    if !entries.is_empty() && rows.is_empty() && stm32.problems().is_empty() {
        Ok(())
    } else {
        Err(CliError::Check(rows, stm32.problems().to_vec()))
    }
}

fn run_managed(
    cli: &Cli,
    runtime: &Runtime,
    out: &mut impl Write,
    origins: &symbols::Origins,
) -> Result<(), CliError> {
    // Always stop and join the worker, including on a closed output pipe.
    let result = if INTERRUPTED.load(Ordering::Relaxed) {
        Ok(())
    } else {
        run_live(cli, &runtime.client(), out, origins)
    };
    result.and(runtime.shutdown().map_err(CliError::from))
}

fn run_live(
    cli: &Cli,
    client: &Client,
    out: &mut impl Write,
    origins: &symbols::Origins,
) -> Result<(), CliError> {
    let targets = client.targets()?;
    let open = || -> Result<_, CliError> {
        let mut matching = targets.iter().filter(|(_, target)| {
            cli.target
                .as_ref()
                .is_none_or(|requested| target.id == *requested)
        });
        let (id, target) = matching.next().ok_or_else(|| {
            cli.target.clone().map_or(
                Error::Source(verlet_core::SourceError::Disconnected),
                Error::UnknownTarget,
            )
        })?;
        if matching.next().is_some() {
            return Err(CliError::AmbiguousTarget(target.id.clone()));
        }
        Ok(client.open(*id)?)
    };
    match &cli.command {
        Command::Record(args) => args.run(&open()?, origins, out)?,
        Command::Build(_)
        | Command::Desktop(_)
        | Command::Mcp { .. }
        | Command::Recover { .. }
        | Command::Replay(_) => {
            return Err(CliError::Arguments("command does not use a session"));
        }
        Command::Write { .. }
        | Command::WriteRam { .. }
        | Command::Probes { .. }
        | Command::Board(_)
        | Command::Inspect(_)
        | Command::Peripherals(_)
        | Command::Symbols { .. } => {
            return Err(CliError::Arguments("probe discovery requires no session"));
        }
        Command::Attach { .. }
        | Command::Rtt(_)
        | Command::Console(_)
        | Command::AddSignals { .. }
        | Command::Detach { .. }
        | Command::Doctor { .. }
        | Command::Sessions { .. }
        | Command::Diagnostics { .. }
        | Command::Invoke { .. }
        | Command::Journal { .. }
        | Command::Recordings(_)
        | Command::Status(_)
        | Command::Remote(_)
        | Command::RemoteHost(_)
        | Command::Can(_)
        | Command::Trace(_)
        | Command::Serve(_)
        | Command::Host { .. }
        | Command::Daemon { .. } => {
            return Err(CliError::Arguments("command uses the shared service"));
        }
        Command::Targets { json } => {
            let targets = targets.iter().map(|(_, target)| target);
            if *json {
                writeln!(out, "{}", output::targets_json(targets))?;
            } else {
                output::write_targets(out, &targets.collect::<Vec<_>>())?;
            }
        }
        Command::Capabilities { json, check, .. } => {
            let session = open()?;
            let entries = session
                .discovery()
                .filter(|(c, _)| cli.command.matches_search(c))
                .collect::<Vec<_>>();
            let full = cli.command.lists_all();
            capabilities(out, &session.target().id, &entries, full, *json)?;
            if *check {
                let (_, stm32) =
                    peripherals::describe(session.stm32().cloned().unwrap_or_default())?;
                self::check(&entries, &stm32)?;
            }
        }
        Command::Read {
            id,
            additional,
            array,
            batch,
            json,
            select,
            session: _,
        } => {
            let session = open()?;
            usage::validate(id, additional, session.discovery().map(|(c, _)| &c.id))?;
            // Finish all reads before writing any output.
            let ids = std::iter::once(id).chain(additional);
            let readings = if *batch {
                session.read_many(&ids.cloned().collect::<Vec<_>>())?
            } else {
                ids.map(|key| session.read_selected(key, path(select)))
                    .collect::<Result<Vec<_>, _>>()?
            };
            write_readings(
                out,
                &session.target().id,
                &readings,
                *array || !additional.is_empty(),
                *json,
                origins,
            )?;
        }
        Command::Sample(args) => {
            let session = open()?;
            args.run(
                session.discovery().map(|(c, _)| &c.id),
                |id| Ok(session.watch_with(id, &[], args.options.options())?),
                out,
            )?;
        }
        Command::Watch {
            id,
            select,
            options,
            count,
            jsonl,
            session: _,
        } => {
            let session = open()?;
            let subscription = session.watch_with(id, path(select), options.options())?;
            watch(
                out,
                &session.target().id,
                subscription,
                *count,
                *jsonl,
                origins.get(id),
            )?;
        }
    }
    Ok(())
}

/// One JSON object for a single ID, an array for several, or one text line each.
fn write_readings(
    out: &mut impl Write,
    target: &TargetId,
    readings: &[Reading<'_>],
    several: bool,
    json: bool,
    origins: &symbols::Origins,
) -> Result<(), CliError> {
    if json {
        let mut rows = readings.iter().map(|reading| {
            let mut row = output::reading_json(target, reading);
            if let Some(origin) = origins.get(&reading.capability.id) {
                row["origin"] = origin.json();
            }
            row
        });
        if several {
            writeln!(out, "{}", serde_json::Value::Array(rows.collect()))?;
        } else {
            writeln!(out, "{}", rows.next().expect("the command requires one ID"))?;
        }
    } else {
        for reading in readings {
            if let Some(origin) = origins.get(&reading.capability.id) {
                origin.write(out)?;
            }
            output::write_reading(out, reading)?;
        }
    }
    Ok(())
}

fn watch(
    out: &mut impl Write,
    target_id: &TargetId,
    mut watch: impl output::Stream,
    count: Option<u64>,
    jsonl: bool,
    origin: Option<&symbols::Origin>,
) -> Result<(), CliError> {
    let table = if jsonl {
        let mut header = output::stream_header(target_id, &watch);
        if let Some(origin) = origin {
            header[1]["origin"] = origin.json();
        }
        for record in header {
            writeln!(out, "{record}")?;
        }
        None
    } else {
        if let Some(origin) = origin {
            origin.write(out)?;
        }
        Some(output::WatchTable::start(out, &watch)?)
    };
    out.flush()?;

    let mut printed = 0;
    loop {
        if INTERRUPTED.load(Ordering::Relaxed) {
            return Ok(());
        }
        let event = match watch.next(Duration::from_millis(100))? {
            Receive::Event(event) => event,
            Receive::TimedOut => continue,
            Receive::Closed => return Ok(()),
        };
        if jsonl {
            writeln!(out, "{}", output::event_json(&event))?;
        } else {
            output::write_event(out, &event, watch.descriptor(), table.as_ref())?;
        }
        out.flush()?;
        printed += 1;
        if count == Some(printed) {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value as Json;
    use verlet_core::{
        Descriptor, Length, Limits, MockSignal, Operation, ScalarType, SourceError, Unit, Value,
    };

    #[test]
    fn command_tree_fits_the_windows_main_stack() {
        use clap::CommandFactory;

        std::thread::Builder::new()
            .stack_size(1024 * 1024)
            .spawn(|| Cli::command().debug_assert())
            .unwrap()
            .join()
            .unwrap();
    }

    fn execute(signal: MockSignal, args: &[&str]) -> (ExitCode, Vec<Json>, Vec<Json>) {
        let mut target = MockTarget::new("bench".parse().unwrap());
        target.add_signal(signal).unwrap();
        let cli = Cli::try_parse_from(
            ["verlet", "--target", "bench"]
                .into_iter()
                .chain(args.iter().copied()),
        )
        .unwrap();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let status = finish(run(&cli, target, &mut out), true, &mut err);
        let records = |bytes: Vec<u8>| {
            String::from_utf8(bytes)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<Json>(line).unwrap())
                .collect::<Vec<_>>()
        };
        (status, records(out), records(err))
    }

    #[test]
    fn a_blocked_header_does_not_stop_telemetry_and_a_gap_counts_as_one_record() {
        use std::sync::mpsc;
        use verlet_core::{MockHandlers, Signature};

        struct SlowOutput {
            bytes: Vec<u8>,
            ready: Option<mpsc::Receiver<()>>,
        }

        impl Write for SlowOutput {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.bytes.write(buf)
            }

            fn flush(&mut self) -> io::Result<()> {
                // Block the CLI at the header until more than one history buffer
                // has been published. Only the acquisition worker can unblock it.
                if let Some(ready) = self.ready.take() {
                    ready.recv_timeout(Duration::from_secs(30)).unwrap();
                }
                Ok(())
            }
        }

        let (tx, rx) = mpsc::channel();
        let mut target = MockTarget::new("bench".parse().unwrap());
        target
            .add_capability(
                Capability::new(
                    "frames".parse().unwrap(),
                    vec![],
                    vec![Signature::Subscribe(Descriptor::scalar(ScalarType::U64))],
                ),
                &[Operation::Subscribe],
                MockHandlers::default()
                    .subscriptions([Binding::stream(
                        "telemetry".parse().unwrap(),
                        1000,
                        ClockSource::Target,
                    )])
                    .scheduled_stream("telemetry".parse().unwrap())
                    .sample(move |us| {
                        if us == 65_000 {
                            tx.send(()).unwrap();
                            return Err(SourceError::Failed("end".into()));
                        }
                        Ok(Value::U64(us))
                    }),
            )
            .unwrap();
        let cli = Cli::try_parse_from([
            "verlet", "--target", "bench", "watch", "frames", "--rate", "1000", "--count", "1",
            "--jsonl",
        ])
        .unwrap();
        let mut out = SlowOutput {
            bytes: Vec::new(),
            ready: Some(rx),
        };
        run(&cli, target, &mut out).unwrap();
        let lines: Vec<Json> = String::from_utf8(out.bytes)
            .unwrap()
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[3]["code"], "buffer_overrun");
        assert_eq!(lines[3]["time_us"], "0");
        assert_eq!(lines[3]["count"], "1");
    }

    #[test]
    fn live_commands_reject_ambiguous_target_names() {
        let runtime = Runtime::new();
        let first = runtime.attach_mock(demo::target().unwrap()).unwrap();
        runtime.attach_mock(demo::target().unwrap()).unwrap();
        let cli = Cli::try_parse_from(["verlet", "read", "sim.counter", "--json"]).unwrap();
        let mut out = Vec::new();
        let client = runtime.client();
        assert_eq!(
            run_live(&cli, &client, &mut out, &symbols::Origins::new())
                .unwrap_err()
                .code(),
            "ambiguous_target"
        );
        assert!(out.is_empty());
        runtime.detach(first).unwrap();
        run_live(&cli, &client, &mut out, &symbols::Origins::new()).unwrap();
        assert_eq!(
            serde_json::from_slice::<Json>(&out).unwrap()["time_us"],
            "0"
        );
        runtime.shutdown().unwrap();
    }

    #[test]
    fn check_accepts_any_available_route_and_reports_the_first_reason() {
        use verlet_core::{Availability, ClockSource, Signature};
        let f32 = || Descriptor::scalar(ScalarType::F32);
        let capability = Capability::new(
            "motor.speed".parse().unwrap(),
            vec![],
            vec![
                Signature::Read(f32()),
                Signature::Subscribe(f32()),
                Signature::Write(f32()),
            ],
        );
        let route = |id: &str, operation, status| Binding {
            operation,
            status,
            subscription: None,
            ..Binding::poll(id.parse().unwrap(), 10, ClockSource::Host)
        };
        let blocked = || Availability::Blocked("probe is busy".into());
        // A second, available route covers a blocked first one.
        let bindings = [
            route("swd", Operation::Read, blocked()),
            route("rtt", Operation::Read, Availability::Available),
            route("swd", Operation::Subscribe, Availability::Unknown),
            route("swd", Operation::Write, blocked()),
            route(
                "rtt",
                Operation::Write,
                Availability::Unsupported("no handler".into()),
            ),
        ];
        let none = Associations::default();
        let Err(CliError::Check(rows, _)) = check(&[(&capability, &bindings)], &none) else {
            panic!("expected a failed check")
        };
        let rows: Vec<_> = rows.into_iter().map(|r| (r.operation, r.binding)).collect();
        assert_eq!(
            rows,
            [
                (Operation::Subscribe, Some(Availability::Unknown)),
                (Operation::Write, Some(blocked())),
            ]
        );
        assert!(check(&[(&capability, &bindings[1..2])], &none).is_err());
        let all = [
            route("rtt", Operation::Read, Availability::Available),
            route("rtt", Operation::Subscribe, Availability::Available),
            route("rtt", Operation::Write, Availability::Available),
        ];
        assert!(check(&[(&capability, &all)], &none).is_ok());

        let mut err = Vec::new();
        let status = finish(check(&[(&capability, &[])], &none), false, &mut err);
        assert_eq!(status, ExitCode::FAILURE);
        let text = String::from_utf8(err).unwrap();
        assert!(text.starts_with("error: declared operations without an available binding\n"));
        assert!(text.contains("  motor.speed write: unbound\n") && text.contains("signals!"));
    }

    #[test]
    fn offline_catalog_needs_no_live_attachment() {
        let target = demo::target().unwrap();
        target.disconnect();
        let cli = Cli::try_parse_from(["verlet", "capabilities", "--catalog"]).unwrap();
        let mut out = Vec::new();
        run(&cli, target, &mut out).unwrap();
        assert!(String::from_utf8(out).unwrap().contains("home"));
    }

    #[test]
    fn a_failed_read_and_an_unsupported_watch_emit_no_stdout() {
        let make = || {
            MockSignal::try_f32("adc.0".parse().unwrap(), "mV".parse().unwrap(), |_| {
                Err(SourceError::Failed("no voltage".into()))
            })
            .only(Operation::Read)
        };
        let (status, out, err) = execute(make(), &["read", "adc.0", "--json"]);
        assert_eq!(status, ExitCode::FAILURE);
        assert!(out.is_empty());
        assert_eq!(err[0]["code"], "source_failed");
        let (status, out, err) = execute(make(), &["watch", "adc.0", "--count", "1", "--jsonl"]);
        assert_eq!(status, ExitCode::FAILURE);
        assert!(out.is_empty());
        assert_eq!(err[0]["code"], "unsupported_operation");
    }

    #[test]
    fn a_gap_preserves_sequence_and_a_disconnect_keeps_previous_records() {
        let signal =
            MockSignal::try_u64("sensor.raw".parse().unwrap(), Unit::Count, |us| match us {
                1000 => Err(SourceError::Gap("missing_frame".into())),
                3000 => Err(SourceError::Disconnected),
                _ => Ok(us),
            });
        let (status, out, err) = execute(
            signal,
            &[
                "watch",
                "sensor.raw",
                "--rate",
                "1000",
                "--count",
                "5",
                "--jsonl",
            ],
        );
        assert_eq!(status, ExitCode::FAILURE);
        assert_eq!(err.len(), 1);
        assert_eq!(err[0]["code"], "disconnected");
        assert_eq!(out.len(), 6);
        assert_eq!(out[1]["target"], "bench");
        assert_eq!(out[3]["value"], "0");
        assert_eq!(
            out[4],
            json!({"kind":"gap","stream":1,"sequence":"1","time_us":"1000","count":"1","code":"sample_gap","reason":"missing_frame"})
        );
        assert_eq!(out[5]["sequence"], "2");
        assert_eq!(out[5]["value"], "2000");
    }

    #[test]
    fn bounded_capture_finishes_even_if_every_sample_is_missing() {
        let signal = MockSignal::try_u64("sensor.raw".parse().unwrap(), Unit::Count, |_| {
            Err(SourceError::Gap("late_poll".into()))
        });
        let (status, out, err) =
            execute(signal, &["watch", "sensor.raw", "--count", "1", "--jsonl"]);
        assert_eq!(status, ExitCode::SUCCESS);
        assert!(err.is_empty());
        assert_eq!(out.len(), 4);
        assert_eq!(out[3]["kind"], "gap");
        assert_eq!(out[3]["code"], "sample_gap");
        assert_eq!(out[3]["reason"], "late_poll");
    }

    #[test]
    fn array_lengths_and_indices_are_numbers_but_u64_limits_are_strings() {
        let make = || {
            MockSignal::structured(
                "bank".parse().unwrap(),
                Descriptor::array(
                    Descriptor::scalar(ScalarType::U64)
                        .with_unit(Unit::Count)
                        .with_limits(Limits::U64(0, u64::MAX)),
                    Length::Fixed(1),
                ),
                |_| Ok(Value::Array(vec![Value::U64(u64::MAX)])),
            )
        };
        let (_, read, _) = execute(make(), &["read", "bank", "--json"]);
        let element = json!({"unit":"count", "min":"0", "max":"18446744073709551615"});
        assert_eq!(read[0]["type"], 1);
        assert_eq!(
            read[0]["types"],
            json!(["u64", {"array":0, "count":1, "element":element}])
        );
        let (_, watch, _) = execute(
            make(),
            &[
                "watch", "bank", "--select", "[0]", "--count", "1", "--jsonl",
            ],
        );
        assert_eq!(watch[0]["types"], json!(["u64"]));
        assert_eq!(watch[1]["type"], 0);
        assert_eq!(watch[1]["select"], json!([{"index":0}]));
        for key in ["unit", "min", "max"] {
            assert_eq!(watch[1][key], element[key]);
        }
        assert_eq!(watch[3]["value"], read[0]["value"][0]);
    }

    #[test]
    fn a_short_array_is_absent_on_read_and_recoverable_on_watch() {
        let make = |short_at| {
            MockSignal::structured(
                "bank".parse().unwrap(),
                Descriptor::array(Descriptor::scalar(ScalarType::U64), Length::AtMost(2)),
                move |time| {
                    let len = if time == short_at { 1 } else { 2 };
                    Ok(Value::Array(vec![Value::U64(time); len]))
                },
            )
        };
        let (status, out, err) = execute(make(0), &["read", "bank", "--select", "[1]", "--json"]);
        assert_eq!(status, ExitCode::FAILURE);
        assert!(out.is_empty());
        assert_eq!(err[0]["code"], "element_absent");
        let (status, out, err) = execute(
            make(1000),
            &[
                "watch", "bank", "--select", "[1]", "--rate", "1000", "--count", "3", "--jsonl",
            ],
        );
        assert_eq!(status, ExitCode::SUCCESS);
        assert!(err.is_empty());
        assert_eq!(out.len(), 6);
        assert_eq!(out[3]["value"], "0");
        assert_eq!(
            out[4],
            json!({
                "kind": "gap", "stream": 1, "sequence": "1", "time_us": "1000", "count": "1",
                "code": "element_absent", "reason": "index 1 is absent from an array of length 1"
            })
        );
        assert_eq!(out[5]["sequence"], "2");
        assert_eq!(out[5]["value"], "2000");
    }

    #[test]
    fn malformed_source_results_report_invalid_result() {
        let signal = MockSignal::structured(
            "bank".parse().unwrap(),
            Descriptor::scalar(ScalarType::U64),
            |_| Ok(Value::F32(0.0)),
        );
        let (status, out, err) = execute(signal, &["read", "bank", "--json"]);
        assert_eq!(status, ExitCode::FAILURE);
        assert!(out.is_empty());
        assert_eq!(err[0]["code"], "invalid_result");
    }
    #[test]
    fn selector_syntax_preserves_field_and_index_steps() {
        assert_eq!(
            parse_path("motors[1].current").unwrap().0,
            [
                Selector::Field("motors".into()),
                Selector::Index(1),
                Selector::Field("current".into())
            ]
        );
        assert_eq!(
            parse_path("[0][2]").unwrap().0,
            [Selector::Index(0), Selector::Index(2)]
        );
        for bad in ["", "a..b", "a.[1]", "a[]", "a[-1]", "[", "a[1]b"] {
            assert!(parse_path(bad).is_err(), "{bad}");
        }
    }
}
