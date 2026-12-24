//! Registers, memory, faults and stack traces on a free probe or a shared session.

use std::io::Write;

use clap::Subcommand;
use serde_json::{Value as Json, json};
use verlet_chip::{Access, Description, FieldValue};
use verlet_core::diagnostic::{
    CoreReport, Diagnostic, DiagnosticKind, FaultReport, Frame, ImageMatch, Stop, Trace, Via,
};
use verlet_core::probe::board::Endpoint;
use verlet_core::probe::inspection::{DEFAULT_STACK_BYTES, DebugImage, Error, Halt, RegisterWidth};
use verlet_daemon::{LiveBoard, SessionId};

use super::{Cli, CliError, terminal::OUT};

#[derive(Debug, clap::Args)]
pub(super) struct Args {
    /// Read through this shared session, which keeps its probe
    #[arg(long, global = true, value_name = "ID")]
    pub(super) session: Option<SessionId>,
    #[command(subcommand)]
    pub(super) command: Command,
}

#[derive(Debug, Subcommand)]
pub(super) enum Command {
    /// Copy bytes from one RAM or flash region while the core keeps running
    Memory {
        /// Decimal or 0x-prefixed address
        #[arg(value_parser = super::hardware::address)]
        address: u64,
        /// Bytes to read, up to 65536
        #[arg(default_value_t = 64)]
        length: usize,
        /// Print a JSON object
        #[arg(long)]
        json: bool,
    },
    /// Read one peripheral register. The read can clear flags or take FIFO data
    Register {
        /// Instance and register, such as TIM2.CR1, GPIOA.AFR[1] or DMA1.ST[2].CR
        #[arg(value_name = "PERIPHERAL.REGISTER")]
        path: String,
        /// Print a JSON object
        #[arg(long)]
        json: bool,
    },
    /// Decode the fault status registers while the core keeps running
    Fault {
        /// Print a JSON object
        #[arg(long)]
        json: bool,
    },
    /// Read the core registers of a halted core
    Core {
        /// Stop a running core for the read, then resume it
        #[arg(long)]
        halt: bool,
        /// Print a JSON object
        #[arg(long)]
        json: bool,
    },
    /// Show the call stack of a halted core, using the running build's --elf
    Backtrace {
        /// Stop a running core to copy its stack, then resume it
        #[arg(long)]
        halt: bool,
        /// Bytes to copy from each stack, up to 65536. More bytes take a longer halt
        #[arg(long, value_name = "N", default_value_t = DEFAULT_STACK_BYTES)]
        stack_bytes: usize,
        /// Print a JSON object
        #[arg(long)]
        json: bool,
    },
}

impl Command {
    pub(super) fn needs_image(&self) -> bool {
        matches!(self, Self::Backtrace { .. })
    }

    fn json(&self) -> bool {
        match self {
            Self::Memory { json, .. }
            | Self::Register { json, .. }
            | Self::Fault { json }
            | Self::Core { json, .. }
            | Self::Backtrace { json, .. } => *json,
        }
    }
}

const HALT_REQUIRED: &str = ". Add --halt to stop it for the read and then resume it. \
    Motor outputs and watchdogs keep running meanwhile";

impl From<Error> for CliError {
    fn from(error: Error) -> Self {
        let mut message = error.to_string();
        if error == Error::HaltRequired {
            message += HALT_REQUIRED;
        }
        Self::Edit(error.code(), message)
    }
}

fn shared(error: verlet_daemon::Error) -> CliError {
    if error.code() == Error::HaltRequired.code() {
        return Error::HaltRequired.into();
    }
    error.into()
}

fn hex(value: impl Into<u64>) -> String {
    format!("{:#010x}", value.into())
}

/// Where a command finds its core. A free probe is opened for one read.
enum Route<'a> {
    Free(&'a Endpoint),
    Shared(LiveBoard),
}

impl Route<'_> {
    fn memory(&self, chip: &str, address: u64, length: usize) -> Result<Vec<u8>, CliError> {
        match self {
            Self::Free(probe) => Ok(probe.inspect(chip)?.read_memory(address, length)?),
            Self::Shared(board) => board.read_memory(address, length).map_err(shared),
        }
    }

    fn register(&self, chip: &str, address: u64, width: RegisterWidth) -> Result<u32, CliError> {
        match self {
            Self::Free(probe) => Ok(probe.inspect(chip)?.read_register(address, width)?),
            Self::Shared(board) => board.read_register(address, width).map_err(shared),
        }
    }

    fn faults(&self, chip: &str) -> Result<DiagnosticKind, CliError> {
        match self {
            Self::Free(probe) => Ok(DiagnosticKind::Fault(probe.inspect(chip)?.faults()?)),
            Self::Shared(board) => Ok(board.faults().map_err(shared)?.kind),
        }
    }

    fn core(&self, chip: &str, halt: Halt) -> Result<DiagnosticKind, CliError> {
        match self {
            Self::Free(probe) => {
                let snapshot = probe.inspect(chip)?.capture(halt, 4)?;
                Ok(DiagnosticKind::Core(Box::new(snapshot.report(None))))
            }
            Self::Shared(board) => Ok(board.capture(halt, 4).map_err(shared)?.kind),
        }
    }

    fn backtrace(
        &self,
        chip: &str,
        image: &DebugImage,
        halt: Halt,
        stack_bytes: usize,
    ) -> Result<DiagnosticKind, CliError> {
        match self {
            Self::Free(probe) => {
                let mut inspector = probe.inspect(chip)?;
                // A wrong ELF must not cost a halt.
                let matched = inspector.check_image(image)?;
                let snapshot = inspector.capture(halt, stack_bytes)?;
                drop(inspector);
                let trace = Trace::new(matched, image.backtrace(&snapshot));
                Ok(DiagnosticKind::Core(Box::new(snapshot.report(Some(trace)))))
            }
            Self::Shared(board) => {
                let capture = board.backtrace(image, halt, stack_bytes);
                Ok(capture.map_err(shared)?.kind)
            }
        }
    }
}

pub(super) fn run(cli: &Cli, args: &Args, out: &mut impl Write) -> Result<(), CliError> {
    let command = &args.command;
    if let Some(id) = args.session {
        let (board, image) = super::board::shared(cli, id, command.needs_image())?;
        let chip = board.chip().to_owned();
        let simulated = board.simulated();
        let route = Route::Shared(board);
        if simulated {
            return super::board::labelled(super::board::SIMULATED, command.json(), out, |out| {
                execute(&chip, || Ok(route), image.as_deref(), command, out)
            });
        }
        return execute(&chip, || Ok(route), image.as_deref(), command, out);
    }
    if cli.serial.is_some() || cli.baud.is_some() || cli.target.is_some() {
        return Err(CliError::Arguments(super::hardware::INSPECT_OPTIONS));
    }
    let options = cli.board_options()?;
    let probe = || super::board::endpoint(options.endpoint.as_ref()).map(Route::Free);
    execute(options.chip, probe, options.image.as_deref(), command, out)
}

fn execute<'a>(
    chip: &str,
    route: impl FnOnce() -> Result<Route<'a>, CliError>,
    image: Option<&[u8]>,
    command: &Command,
    out: &mut impl Write,
) -> Result<(), CliError> {
    let backtrace = command.needs_image();
    if image.is_some() != backtrace {
        return Err(CliError::Arguments(if backtrace {
            "a backtrace needs the running build's --elf FILE"
        } else {
            "only inspect backtrace takes --elf"
        }));
    }
    // Settle everything that needs no board before opening the probe.
    let route = route()?;
    match command {
        Command::Memory {
            address,
            length,
            json,
        } => {
            let bytes = route.memory(chip, *address, *length)?;
            write_memory(out, *address, &bytes, *json)
        }
        Command::Register { path, json } => {
            let description = Description::builtin(chip)?;
            let (instance, name) = path.split_once('.').ok_or(CliError::Arguments(
                "name a register as PERIPHERAL.REGISTER, such as TIM2.CR1",
            ))?;
            let peripheral = description.peripheral(instance)?;
            let (register, address) = description.locate(peripheral, name)?;
            if register.access == Access::Write {
                return Err(CliError::Arguments("this register is write-only"));
            }
            let width = RegisterWidth::from_bits(register.bits)
                .ok_or(CliError::Arguments("unsupported register width"))?;
            let value = route.register(chip, address, width)?;
            let fields = description.decode(peripheral, &register, value.into())?;
            let label = format!("{}.{}", peripheral.name, name.to_ascii_uppercase());
            write_register(out, &label, address, value, &fields, *json)
        }
        Command::Fault { json } => write_report(out, &route.faults(chip)?, *json),
        Command::Core { halt, json } => {
            write_report(out, &route.core(chip, consent(*halt)?)?, *json)
        }
        Command::Backtrace {
            halt,
            stack_bytes,
            json,
        } => {
            let image = DebugImage::from_bytes(image.expect("checked above"))?;
            let halt = consent(*halt)?;
            let report = route.backtrace(chip, &image, halt, *stack_bytes)?;
            write_report(out, &report, *json)
        }
    }
}

/// Print one capture, live or replayed, as the inspect commands do.
pub(super) fn write_diagnostic(
    out: &mut impl Write,
    diagnostic: &Diagnostic,
    json: bool,
) -> Result<(), CliError> {
    write_report(out, &diagnostic.kind, json)
}

/// The JSON object that `inspect fault`, `core` and `backtrace` print.
pub(super) fn diagnostic_json(diagnostic: &Diagnostic) -> Json {
    report_json(&diagnostic.kind)
}

fn report_json(report: &DiagnosticKind) -> Json {
    match report {
        DiagnosticKind::Fault(faults) => faults_json(faults),
        DiagnosticKind::Core(core) => core_json(core),
        _ => json!({}),
    }
}

fn write_report(out: &mut impl Write, report: &DiagnosticKind, json: bool) -> Result<(), CliError> {
    if json {
        writeln!(out, "{}", report_json(report))?;
        return Ok(());
    }
    match report {
        DiagnosticKind::Fault(faults) => write_faults(out, faults),
        DiagnosticKind::Core(core) => match &core.trace {
            Some(trace) => write_trace(out, core, trace),
            None => write_core(out, core),
        },
        _ => Ok(writeln!(out, "Unknown report")?),
    }
}

/// Ctrl-C during a halt would leave the core stopped. Record it instead. Each
/// capture is bounded, so the command still ends promptly.
fn consent(halt: bool) -> Result<Halt, CliError> {
    if !halt {
        return Ok(Halt::Never);
    }
    super::install_interrupt_handler()?;
    Ok(Halt::Allow)
}

fn write_memory(
    out: &mut impl Write,
    address: u64,
    bytes: &[u8],
    json: bool,
) -> Result<(), CliError> {
    if json {
        let text: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let row = json!({"address": hex(address), "length": bytes.len(), "bytes": text});
        writeln!(out, "{row}")?;
        return Ok(());
    }
    for (at, row) in (address..).step_by(16).zip(bytes.chunks(16)) {
        let text: String = row.iter().map(|b| format!("{b:02x} ")).collect();
        let printable: String = row
            .iter()
            .map(|&b| match b {
                b' '..=b'~' => b.into(),
                _ => '.',
            })
            .collect();
        writeln!(out, "{}  {text:<48} {printable}", hex(at))?;
    }
    Ok(())
}

fn write_register(
    out: &mut impl Write,
    label: &str,
    address: u64,
    value: u32,
    fields: &[FieldValue],
    json: bool,
) -> Result<(), CliError> {
    if json {
        let fields: Vec<_> = fields
            .iter()
            .map(|f| {
                json!({"name": f.name, "ranges": f.ranges, "value": f.value, "variant": f.variant})
            })
            .collect();
        let row = json!({
            "register": label, "address": hex(address), "value": hex(value), "fields": fields,
        });
        writeln!(out, "{row}")?;
        return Ok(());
    }
    writeln!(out, "{label} = {} at {}", hex(value), hex(address))?;
    let width = fields.iter().map(|f| f.name.len()).max().unwrap_or(0);
    for f in fields {
        write!(out, "  {:<width$}  {}", f.name, f.value)?;
        match &f.variant {
            Some(name) => writeln!(out, "  {name}")?,
            None => writeln!(out)?,
        }
    }
    Ok(())
}

fn faults_json(report: &FaultReport) -> Json {
    let causes: Vec<_> = report
        .causes
        .iter()
        .map(|c| json!({"register": c.register, "bit": c.bit, "meaning": c.meaning}))
        .collect();
    let registers: Vec<_> = report
        .registers
        .iter()
        .map(|r| json!({"name": r.name, "address": hex(r.address), "value": hex(r.value)}))
        .collect();
    json!({
        "active": report.active.map(|e| json!({"number": e.number(), "name": e.to_string()})),
        "detailed": report.detailed,
        "causes": causes,
        "memory_address": report.memory_address.map(hex),
        "bus_address": report.bus_address.map(hex),
        "registers": registers,
    })
}

fn write_faults(out: &mut impl Write, report: &FaultReport) -> Result<(), CliError> {
    match report.active {
        Some(exception) => writeln!(out, "Handling {exception}")?,
        None => writeln!(out, "Thread mode, no exception in progress")?,
    }
    write_causes(out, report)?;
    for r in &report.registers {
        writeln!(out, "  {:<5}  {}", r.name, hex(r.value))?;
    }
    Ok(())
}

fn write_causes(out: &mut impl Write, report: &FaultReport) -> Result<(), CliError> {
    if !report.detailed {
        writeln!(out, "This core has no registers that explain a fault")?;
    } else if report.causes.is_empty() {
        writeln!(out, "No fault recorded")?;
    } else {
        // The bits outlive the handler that dealt with them.
        let title = OUT.title;
        writeln!(
            out,
            "\n{title}Faults since reset or the last clear{title:#}"
        )?;
    }
    let warning = OUT.warning;
    let width = report
        .causes
        .iter()
        .map(|c| c.register.len() + c.bit.len() + 1)
        .max()
        .unwrap_or(0);
    for c in &report.causes {
        let code = format!("{}.{}", c.register, c.bit);
        writeln!(out, "  {warning}{code:width$}{warning:#}  {}", c.meaning)?;
    }
    for (kind, address) in [("MPU", report.memory_address), ("Bus", report.bus_address)] {
        if let Some(address) = address {
            writeln!(out, "  {kind} fault address {}", hex(address))?;
        }
    }
    Ok(())
}

fn stop_json(core: &CoreReport) -> Json {
    let (state, time) = match core.stop {
        Stop::AlreadyStopped => ("already_halted", None),
        Stop::DebugEvent => ("debug_event", None),
        Stop::Halted(time) => ("resumed", Some(time.as_micros() as u64)),
    };
    json!({"state": state, "halted_us": time, "locked_up": core.locked_up})
}

fn write_stop(out: &mut impl Write, core: &CoreReport) -> Result<(), CliError> {
    match core.stop {
        Stop::AlreadyStopped => writeln!(out, "Core was already halted and stays halted")?,
        Stop::DebugEvent => writeln!(out, "A debug event stopped the core. It stays halted")?,
        Stop::Halted(time) => writeln!(
            out,
            "Core halted for {:.1} ms, then resumed",
            time.as_secs_f64() * 1e3
        )?,
    }
    if core.locked_up {
        writeln!(
            out,
            "The core had locked up after a fault in a fault handler"
        )?;
    }
    Ok(())
}

fn registers_json(core: &CoreReport) -> Json {
    let named = core.registers.named().into_iter();
    named
        .map(|(name, value)| (name, json!(hex(value))))
        .collect()
}

fn core_json(core: &CoreReport) -> Json {
    let mut row = json!({
        "core": stop_json(core),
        "registers": registers_json(core),
        "faults": faults_json(&core.faults),
    });
    let Some(Trace {
        image,
        backtrace,
        clipped,
    }) = &core.trace
    else {
        return row;
    };
    let compared = match image {
        ImageMatch::Sampled(bytes) => *bytes,
        ImageMatch::Unchecked => 0,
    };
    row["elf"] = json!({"compared_bytes": compared});
    row["frames"] = backtrace.frames.iter().map(frame_json).collect();
    row["clipped"] = json!(clipped);
    row["end"] = json!({
        "code": backtrace.end.code(),
        "complete": backtrace.end.is_complete(),
        "message": backtrace.end.to_string(),
    });
    row
}

fn write_core(out: &mut impl Write, core: &CoreReport) -> Result<(), CliError> {
    write_stop(out, core)?;
    for row in core.registers.named().chunks(4) {
        let cells: Vec<_> = row
            .iter()
            .map(|(name, value)| format!("{name:<9} {}", hex(*value)))
            .collect();
        writeln!(out, "  {}", cells.join("  "))?;
    }
    if let Some(exception) = core.registers.exception() {
        writeln!(out, "Handling {exception}")?;
    }
    if !core.faults.causes.is_empty() {
        write_causes(out, &core.faults)?;
    }
    Ok(())
}

fn frame_json(frame: &Frame) -> Json {
    let functions: Vec<_> = frame
        .functions
        .iter()
        .map(|f| json!({"name": f.name, "file": f.file, "line": f.line}))
        .collect();
    let (via, exception) = match frame.via {
        Via::Current => ("current", None),
        Via::Call => ("call", None),
        Via::Exception(e) => ("exception", e),
        Via::Guess => ("guess", None),
    };
    json!({
        "pc": hex(frame.pc), "sp": frame.sp.map(hex), "via": via,
        "exception": exception.map(|e| e.to_string()), "functions": functions,
    })
}

fn write_trace(out: &mut impl Write, core: &CoreReport, trace: &Trace) -> Result<(), CliError> {
    let Trace {
        image,
        backtrace,
        clipped,
    } = trace;
    write_stop(out, core)?;
    if *image == ImageMatch::Unchecked {
        writeln!(
            out,
            "Could not compare the ELF with the target. Check that it is the running build"
        )?;
    }
    if backtrace
        .frames
        .iter()
        .any(|f| matches!(f.via, Via::Exception(_)))
    {
        write_causes(out, &core.faults)?;
    }
    let (muted, accent, warning) = (OUT.muted, OUT.accent, OUT.warning);
    let width = backtrace
        .frames
        .iter()
        .flat_map(|frame| {
            frame.functions.iter().rev().enumerate().map(|(depth, f)| {
                f.name.chars().count() + if depth > 0 { " (inlined)".len() } else { 0 }
            })
        })
        .max()
        .unwrap_or(0)
        .min(32);
    writeln!(out)?;
    for (i, frame) in backtrace.frames.iter().enumerate() {
        match frame.via {
            Via::Exception(Some(e)) => {
                writeln!(out, "  {warning}-- {e} interrupted --{warning:#}")?
            }
            Via::Exception(None) => {
                writeln!(out, "  {warning}-- exception interrupted --{warning:#}")?
            }
            Via::Guess => writeln!(out, "  {warning}-- unproven, from LR only --{warning:#}")?,
            Via::Current | Via::Call => {}
        }
        if frame.functions.is_empty() {
            writeln!(out, "{muted}{i:>3}  {}  no symbol{muted:#}", hex(frame.pc))?;
        }
        let last = frame.functions.len().saturating_sub(1);
        for (depth, f) in frame.functions.iter().enumerate() {
            let style = if matches!(frame.via, Via::Exception(_)) {
                accent
            } else {
                OUT.title
            };
            let suffix = if depth != last { " (inlined)" } else { "" };
            write!(
                out,
                "{muted}{i:>3}  {}{muted:#}  {style}{}{suffix}{style:#}",
                hex(frame.pc),
                f.name
            )?;
            if let Some(file) = &f.file {
                let pad = width.saturating_sub(f.name.chars().count() + suffix.len());
                write!(out, "{:pad$}  {file}", "")?;
                if let Some(line) = f.line {
                    write!(out, ":{line}")?;
                }
            }
            writeln!(out)?;
        }
    }
    if *clipped {
        writeln!(out, "Long names or inlined functions were cut")?;
    }
    if backtrace.end.is_complete() {
        writeln!(out, "\n{muted}Complete, {}{muted:#}", backtrace.end)?;
    } else {
        writeln!(out, "\n{warning}Incomplete{warning:#}, {}", backtrace.end)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use verlet_core::diagnostic::{
        Backtrace, CoreRegisters, End, FaultCause, Function, RawRegister,
    };

    fn text(write: impl FnOnce(&mut Vec<u8>) -> Result<(), CliError>) -> String {
        let mut out = Vec::new();
        write(&mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    fn report(stop: Stop, trace: Option<Trace>) -> DiagnosticKind {
        DiagnosticKind::Core(Box::new(CoreReport {
            stop,
            locked_up: false,
            registers: CoreRegisters {
                r: [0; 13],
                sp: 0x2400_1000,
                lr: 0xffff_fff9,
                pc: 0x0800_0100,
                xpsr: 0x0100_0003,
                msp: 0x2400_1000,
                psp: 0,
                control: 0,
                faultmask: 0,
                basepri: 0,
                primask: 0,
            },
            faults: FaultReport {
                active: None,
                causes: vec![FaultCause {
                    register: "CFSR",
                    bit: "PRECISERR",
                    meaning: "bus error",
                }],
                memory_address: None,
                bus_address: Some(0x6000_0000),
                detailed: true,
                registers: vec![RawRegister {
                    name: "CFSR",
                    address: 0xe000_ed28,
                    value: 0x8200,
                }],
            },
            trace,
        }))
    }

    #[test]
    fn memory_prints_rows_with_addresses_and_packed_json() {
        let bytes: Vec<u8> = (b'A'..).take(18).collect();
        let table = text(|out| write_memory(out, 0x2400_0000, &bytes, false));
        let rows: Vec<_> = table.lines().collect();
        assert!(rows[0].starts_with("0x24000000  41 42 43"));
        assert!(rows[0].ends_with(" ABCDEFGHIJKLMNOP"));
        assert!(rows[1].starts_with("0x24000010  51 52 "));
        let row: Json =
            serde_json::from_str(&text(|out| write_memory(out, 16, &[1, 255], true))).unwrap();
        assert_eq!(
            row,
            json!({"address": "0x00000010", "length": 2, "bytes": "01ff"})
        );
    }

    #[test]
    fn a_trace_says_what_happened_to_the_core_and_why_it_ended() {
        let function = |name: &str, line| Function {
            name: name.into(),
            file: Some("control.rs".into()),
            line,
        };
        let frame = |pc, via, functions| Frame {
            pc,
            sp: None,
            via,
            functions,
        };
        let trace = Backtrace {
            frames: vec![
                frame(0x0800_0100, Via::Current, vec![]),
                frame(
                    0x0800_0200,
                    Via::Exception(None),
                    vec![function("divide", Some(7)), function("control", Some(9))],
                ),
                frame(0x0800_0300, Via::Guess, vec![function("main", None)]),
            ],
            end: End::NoFrameInfo(0x0800_0200),
        };
        let halted = report(
            Stop::Halted(Duration::from_micros(12_340)),
            Some(Trace::new(ImageMatch::Unchecked, trace.clone())),
        );
        let shown = text(|out| write_report(out, &halted, false));
        for line in [
            "Core halted for 12.3 ms, then resumed",
            "Could not compare the ELF",
            "  CFSR.PRECISERR  bus error",
            "  Bus fault address 0x60000000",
            "  0  0x08000100  no symbol",
            "  1  0x08000200  divide (inlined)  control.rs:7",
            "  1  0x08000200  control           control.rs:9",
            "unproven, from LR only",
            "Incomplete, the ELF has no .debug_frame entry for 0x08000200",
        ] {
            assert!(shown.contains(line), "{line}\n{shown}");
        }
        let stays = report(
            Stop::AlreadyStopped,
            Some(Trace::new(ImageMatch::Sampled(64), trace)),
        );
        let row = text(|out| write_report(out, &stays, true));
        let row: Json = serde_json::from_str(&row).unwrap();
        assert_eq!(row["core"]["state"], "already_halted");
        assert_eq!(row["core"]["halted_us"], Json::Null);
        assert_eq!(row["registers"]["LR"], "0xfffffff9");
        assert_eq!(row["frames"][1]["via"], "exception");
        assert_eq!(row["end"]["code"], "no_frame_info");
        assert_eq!(row["end"]["complete"], false);
        assert_eq!(row["elf"]["compared_bytes"], 64);
        let stays = report(Stop::AlreadyStopped, None);
        let core = text(|out| write_report(out, &stays, false));
        assert!(core.contains("stays halted"), "{core}");
        assert!(core.contains("PC        0x08000100"), "{core}");
        assert!(core.contains("Handling HardFault"), "{core}");
    }

    #[test]
    fn a_refused_halt_names_the_flag_that_allows_it() {
        let error = CliError::from(Error::HaltRequired);
        assert_eq!(error.code(), "halt_required");
        assert!(error.to_string().contains("--halt"));
    }
}
