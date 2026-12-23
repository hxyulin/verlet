//! Registers, memory, faults and stack traces on a probe that no session holds.

use std::io::Write;

use clap::Subcommand;
use serde_json::{Value as Json, json};
use verlet_chip::{Access, Description, FieldValue};
use verlet_core::probe::inspection::{
    Backtrace, CoreSnapshot, DEFAULT_STACK_BYTES, DebugImage, Error, FaultReport, Frame, Halt,
    ImageMatch, RegisterWidth, Stop, Via,
};

use super::{Cli, CliError};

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

impl From<Error> for CliError {
    fn from(error: Error) -> Self {
        let mut message = error.to_string();
        if error == Error::HaltRequired {
            message += ". Add --halt to stop it for the read and then resume it. \
                Motor outputs and watchdogs keep running meanwhile";
        }
        Self::Edit(error.code(), message)
    }
}

fn hex(value: impl Into<u64>) -> String {
    format!("{:#010x}", value.into())
}

pub(super) fn run(cli: &Cli, command: &Command, out: &mut impl Write) -> Result<(), CliError> {
    if cli.serial.is_some() || cli.baud.is_some() || cli.target.is_some() {
        return Err(CliError::Arguments(super::hardware::INSPECT_OPTIONS));
    }
    let options = cli.board_options()?;
    let backtrace = matches!(command, Command::Backtrace { .. });
    if options.image.is_some() != backtrace {
        return Err(CliError::Arguments(if backtrace {
            "a backtrace needs the running build's --elf FILE"
        } else {
            "only inspect backtrace takes --elf"
        }));
    }
    // Settle everything that needs no board before opening the probe.
    let endpoint = options.endpoint()?;
    let attach = || endpoint.inspect(options.chip);
    match command {
        Command::Memory {
            address,
            length,
            json,
        } => {
            let bytes = attach()?.read_memory(*address, *length)?;
            write_memory(out, *address, &bytes, *json)
        }
        Command::Register { path, json } => {
            let chip = Description::builtin(options.chip)?;
            let (instance, name) = path.split_once('.').ok_or(CliError::Arguments(
                "name a register as PERIPHERAL.REGISTER, such as TIM2.CR1",
            ))?;
            let peripheral = chip.peripheral(instance)?;
            let (register, address) = chip.locate(peripheral, name)?;
            if register.access == Access::Write {
                return Err(CliError::Arguments("this register is write-only"));
            }
            let width = RegisterWidth::from_bits(register.bits)
                .ok_or(CliError::Arguments("unsupported register width"))?;
            let value = attach()?.read_register(address, width)?;
            let fields = chip.decode(peripheral, &register, value.into())?;
            let label = format!("{}.{}", peripheral.name, name.to_ascii_uppercase());
            write_register(out, &label, address, value, &fields, *json)
        }
        Command::Fault { json } => {
            let report = attach()?.faults()?;
            if *json {
                writeln!(out, "{}", faults_json(&report))?;
                return Ok(());
            }
            write_faults(out, &report)
        }
        Command::Core { halt, json } => {
            let halt = consent(*halt)?;
            let snapshot = attach()?.capture(halt, 4)?;
            write_core(out, &snapshot, *json)
        }
        Command::Backtrace {
            halt,
            stack_bytes,
            json,
        } => {
            let image = DebugImage::from_bytes(options.image.as_deref().expect("checked above"))?;
            let halt = consent(*halt)?;
            let mut inspector = attach()?;
            // A wrong ELF must not cost a halt.
            let matched = inspector.check_image(&image)?;
            let snapshot = inspector.capture(halt, *stack_bytes)?;
            drop(inspector);
            write_trace(out, &snapshot, &image.backtrace(&snapshot), matched, *json)
        }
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
        writeln!(out, "Faults since reset or the last clear")?;
    }
    for c in &report.causes {
        writeln!(out, "  {}.{}  {}", c.register, c.bit, c.meaning)?;
    }
    for (kind, address) in [("MPU", report.memory_address), ("Bus", report.bus_address)] {
        if let Some(address) = address {
            writeln!(out, "  {kind} fault address {}", hex(address))?;
        }
    }
    Ok(())
}

fn stop_json(snapshot: &CoreSnapshot) -> Json {
    let (state, time) = match snapshot.stop {
        Stop::AlreadyStopped => ("already_halted", None),
        Stop::DebugEvent => ("debug_event", None),
        Stop::Halted(time) => ("resumed", Some(time.as_micros() as u64)),
    };
    json!({"state": state, "halted_us": time, "locked_up": snapshot.locked_up})
}

fn write_stop(out: &mut impl Write, snapshot: &CoreSnapshot) -> Result<(), CliError> {
    match snapshot.stop {
        Stop::AlreadyStopped => writeln!(out, "Core was already halted and stays halted")?,
        Stop::DebugEvent => writeln!(out, "A debug event stopped the core. It stays halted")?,
        Stop::Halted(time) => writeln!(
            out,
            "Core halted for {:.1} ms, then resumed",
            time.as_secs_f64() * 1e3
        )?,
    }
    if snapshot.locked_up {
        writeln!(
            out,
            "The core had locked up after a fault in a fault handler"
        )?;
    }
    Ok(())
}

fn registers_json(snapshot: &CoreSnapshot) -> Json {
    let named = snapshot.registers.named().into_iter();
    named
        .map(|(name, value)| (name, json!(hex(value))))
        .collect()
}

fn write_core(out: &mut impl Write, snapshot: &CoreSnapshot, json: bool) -> Result<(), CliError> {
    if json {
        let row = json!({"core": stop_json(snapshot), "registers": registers_json(snapshot)});
        writeln!(out, "{row}")?;
        return Ok(());
    }
    write_stop(out, snapshot)?;
    for row in snapshot.registers.named().chunks(4) {
        let cells: Vec<_> = row
            .iter()
            .map(|(name, value)| format!("{name:<9} {}", hex(*value)))
            .collect();
        writeln!(out, "  {}", cells.join("  "))?;
    }
    if let Some(exception) = snapshot.registers.exception() {
        writeln!(out, "Handling {exception}")?;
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

fn write_trace(
    out: &mut impl Write,
    snapshot: &CoreSnapshot,
    trace: &Backtrace,
    matched: ImageMatch,
    json: bool,
) -> Result<(), CliError> {
    if json {
        let compared = match matched {
            ImageMatch::Sampled(bytes) => bytes,
            ImageMatch::Unchecked => 0,
        };
        let frames: Vec<_> = trace.frames.iter().map(frame_json).collect();
        let row = json!({
            "core": stop_json(snapshot),
            "registers": registers_json(snapshot),
            "faults": faults_json(&snapshot.faults),
            "elf": {"compared_bytes": compared},
            "frames": frames,
            "end": {
                "code": trace.end.code(),
                "complete": trace.end.is_complete(),
                "message": trace.end.to_string(),
            },
        });
        writeln!(out, "{row}")?;
        return Ok(());
    }
    write_stop(out, snapshot)?;
    if matched == ImageMatch::Unchecked {
        writeln!(
            out,
            "Could not compare the ELF with the target. Check that it is the running build"
        )?;
    }
    if trace
        .frames
        .iter()
        .any(|f| matches!(f.via, Via::Exception(_)))
    {
        write_causes(out, &snapshot.faults)?;
    }
    for (i, frame) in trace.frames.iter().enumerate() {
        match frame.via {
            Via::Exception(Some(e)) => writeln!(out, "  -- {e} interrupted --")?,
            Via::Exception(None) => writeln!(out, "  -- exception interrupted --")?,
            Via::Guess => writeln!(out, "  -- unproven, from LR only --")?,
            Via::Current | Via::Call => {}
        }
        if frame.functions.is_empty() {
            writeln!(out, "{i:>3}  {}  no symbol", hex(frame.pc))?;
        }
        let last = frame.functions.len().saturating_sub(1);
        for (depth, f) in frame.functions.iter().enumerate() {
            write!(out, "{i:>3}  {}  {}", hex(frame.pc), f.name)?;
            if depth != last {
                write!(out, " (inlined)")?;
            }
            match (&f.file, f.line) {
                (Some(file), Some(line)) => writeln!(out, "  {file}:{line}")?,
                (Some(file), None) => writeln!(out, "  {file}")?,
                (None, _) => writeln!(out)?,
            }
        }
    }
    if trace.end.is_complete() {
        writeln!(out, "Complete, {}", trace.end)?;
    } else {
        writeln!(out, "Incomplete, {}", trace.end)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use verlet_core::probe::inspection::{CoreRegisters, End, FaultCause, Function, RawRegister};

    fn text(write: impl FnOnce(&mut Vec<u8>) -> Result<(), CliError>) -> String {
        let mut out = Vec::new();
        write(&mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    fn snapshot(stop: Stop) -> CoreSnapshot {
        CoreSnapshot {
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
            stacks: Vec::new(),
        }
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
        let halted = snapshot(Stop::Halted(Duration::from_micros(12_340)));
        let shown = text(|out| write_trace(out, &halted, &trace, ImageMatch::Unchecked, false));
        for line in [
            "Core halted for 12.3 ms, then resumed",
            "Could not compare the ELF",
            "  CFSR.PRECISERR  bus error",
            "  Bus fault address 0x60000000",
            "  0  0x08000100  no symbol",
            "  1  0x08000200  divide (inlined)  control.rs:7",
            "  1  0x08000200  control  control.rs:9",
            "unproven, from LR only",
            "Incomplete, the ELF has no .debug_frame entry for 0x08000200",
        ] {
            assert!(shown.contains(line), "{line}\n{shown}");
        }
        let stays = snapshot(Stop::AlreadyStopped);
        let row = text(|out| write_trace(out, &stays, &trace, ImageMatch::Sampled(64), true));
        let row: Json = serde_json::from_str(&row).unwrap();
        assert_eq!(row["core"]["state"], "already_halted");
        assert_eq!(row["core"]["halted_us"], Json::Null);
        assert_eq!(row["registers"]["LR"], "0xfffffff9");
        assert_eq!(row["frames"][1]["via"], "exception");
        assert_eq!(row["end"]["code"], "no_frame_info");
        assert_eq!(row["end"]["complete"], false);
        assert_eq!(row["elf"]["compared_bytes"], 64);
        let core = text(|out| write_core(out, &stays, false));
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
