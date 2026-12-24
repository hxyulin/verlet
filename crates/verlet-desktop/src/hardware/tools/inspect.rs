//! Prepare one inspection and render its result for both live and recorded captures.
use super::live::dispatch;
use super::{Firmware, Link, Plan};
use std::fmt::Write;
use verlet_core::diagnostic::{CoreReport, Diagnostic, DiagnosticKind, Trace};

use verlet_core::probe::inspection::{self, DebugImage, FaultReport, Halt, Stop};

pub(super) fn memory_plan(
    chip: String,
    endpoint: Link,
    mut summary: String,
    address: u64,
    length: usize,
) -> Plan {
    write!(
        summary,
        "\n{address:#010X} – {:#010X}   {length} B",
        address + length as u64 - 1
    )
    .unwrap();
    Plan {
        flash: None,
        summary,
        effect: "Read RAM or flash without stopping the core. Bytes can change during the read."
            .into(),
        execute: Box::new(move |_, _| {
            let bytes = match &endpoint {
                Link::Free(e) => e
                    .inspect(&chip)
                    .and_then(|mut i| i.read_memory(address, length))
                    .map_err(|e| e.to_string())?,
                _ => dispatch!(&endpoint, b => b.read_memory(address, length))?,
            };
            Ok(hex_dump(address, &bytes))
        }),
    }
}

pub(super) fn hex_dump(address: u64, bytes: &[u8]) -> String {
    let mut out = String::new();
    for (i, line) in bytes.chunks(16).enumerate() {
        if i > 0 {
            out.push('\n');
        }
        write!(out, "{:08X}  ", address + 16 * i as u64).unwrap();
        for b in line {
            write!(out, " {b:02X}").unwrap();
        }
    }
    out
}

pub(super) fn register_plan(
    chip: String,
    endpoint: Link,
    mut summary: String,
    path: String,
) -> Result<Plan, String> {
    let (name, field) = path
        .split_once('.')
        .ok_or("Enter a register such as USART1.CR1")?;
    let desc = verlet_chip::Description::builtin(&chip).map_err(|e| e.to_string())?;
    let peripheral = desc.peripheral(name).map_err(|e| e.to_string())?;
    let (register, address) = desc.locate(peripheral, field).map_err(|e| e.to_string())?;
    if register.access == verlet_chip::Access::Write {
        return Err(format!("{path} is write-only"));
    }
    let width =
        inspection::RegisterWidth::from_bits(register.bits).ok_or("Unsupported register width")?;
    let peripheral = peripheral.clone();
    write!(
        summary,
        "\n{path}   {address:#010X}   {} bits",
        register.bits
    )
    .unwrap();
    let effect = "Reads once without halting. A read can clear a flag or consume FIFO data.";
    Ok(Plan {
        flash: None,
        summary,
        effect: effect.into(),
        execute: Box::new(move |_, _| {
            let value = match &endpoint {
                Link::Free(e) => e
                    .inspect(&chip)
                    .and_then(|mut i| i.read_register(address, width))
                    .map_err(|e| e.to_string())?,
                _ => dispatch!(&endpoint, b => b.read_register(address, width))?,
            };
            let mut text = format!("{path}   {value:#010X}");
            match desc.decode(&peripheral, &register, value.into()) {
                Ok(fields) => {
                    for field in fields {
                        let name = field.variant.as_deref().unwrap_or_default();
                        write!(text, "\n{:<16} {}   {name}", field.name, field.value).unwrap();
                    }
                }
                Err(e) => write!(text, "\nCould not decode fields: {e}").unwrap(),
            }
            Ok(text)
        }),
    })
}

pub(super) fn fault_plan(chip: String, endpoint: Link, summary: String) -> Plan {
    Plan {
        flash: None,
        summary,
        effect: "Read fault status without stopping the core. Flags can describe earlier faults."
            .into(),
        execute: Box::new(move |_, _| {
            let Link::Free(endpoint) = &endpoint else {
                return dispatch!(&endpoint, b => b.faults()).map(|d| diagnostic_report(&d));
            };
            let faults = endpoint
                .inspect(&chip)
                .and_then(|mut i| i.faults())
                .map_err(|e| e.to_string())?;
            Ok(fault_report(&faults))
        }),
    }
}

fn fault_summary(f: &FaultReport) -> String {
    let mut text = f.active.map_or_else(
        || "Thread mode".to_string(),
        |a| format!("Active exception   {a}"),
    );
    if !f.detailed {
        text.push_str("\nDetailed fault status unavailable on this core");
    }
    for cause in &f.causes {
        write!(
            text,
            "\n{}.{}   {}",
            cause.register, cause.bit, cause.meaning
        )
        .unwrap();
    }
    for (label, address) in [
        ("Memory fault", f.memory_address),
        ("Bus fault", f.bus_address),
    ] {
        if let Some(a) = address {
            write!(text, "\n{label} at {a:#010X}").unwrap();
        }
    }
    text
}

fn fault_report(f: &FaultReport) -> String {
    let mut text = fault_summary(f);
    raw_faults(&mut text, f);
    text
}

fn raw_faults(text: &mut String, f: &FaultReport) {
    for reg in &f.registers {
        write!(text, "\n{:<8} {:#010X}", reg.name, reg.value).unwrap();
    }
}

pub(super) fn inspection_plan(
    chip: String,
    endpoint: Link,
    mut summary: String,
    image: Option<Firmware>,
) -> Result<Plan, String> {
    let (debug, stack) = if let Some(image) = image {
        write!(
            summary,
            "\n{}\nUp to {} bytes per stack",
            image.label(),
            inspection::DEFAULT_STACK_BYTES
        )
        .unwrap();
        (
            Some(DebugImage::from_bytes(&image.reviewed_bytes()?).map_err(|e| e.to_string())?),
            inspection::DEFAULT_STACK_BYTES,
        )
    } else {
        // Capture only one word per stack for a register snapshot.
        (None, 4)
    };
    let effect = "Halts a running core, copies registers and stack data, then resumes it. \
        A stopped core stays stopped. Peripherals and watchdogs can keep running.";
    Ok(Plan {
        flash: None,
        summary,
        effect: effect.into(),
        execute: Box::new(move |update, _| {
            let Link::Free(endpoint) = &endpoint else {
                update("Capturing core state…".into());
                let capture = match &debug {
                    Some(elf) => dispatch!(&endpoint, b => b.backtrace(elf, Halt::Allow, stack)),
                    None => dispatch!(&endpoint, b => b.capture(Halt::Allow, stack)),
                }?;
                return Ok(diagnostic_report(&capture));
            };
            let mut link = endpoint.inspect(&chip).map_err(|e| e.to_string())?;
            let matched = debug
                .as_ref()
                .map(|elf| link.check_image(elf))
                .transpose()
                .map_err(|e| e.to_string())?;
            update("Capturing core state…".into());
            let snapshot = link
                .capture(Halt::Allow, stack)
                .map_err(|e| e.to_string())?;
            drop(link);
            let trace = debug
                .zip(matched)
                .map(|(elf, checked)| Trace::new(checked, elf.backtrace(&snapshot)));
            Ok(core_report(&snapshot.report(trace)))
        }),
    })
}

pub(crate) fn diagnostic_report(diagnostic: &Diagnostic) -> String {
    match &diagnostic.kind {
        DiagnosticKind::Fault(fault) => fault_report(fault),
        DiagnosticKind::Core(core) => core_report(core),
        _ => "Unsupported diagnostic".into(),
    }
}

fn core_report(snapshot: &CoreReport) -> String {
    let mut text = match snapshot.stop {
        Stop::AlreadyStopped => "Already halted · left halted".into(),
        Stop::DebugEvent => "Debug event · left halted".into(),
        Stop::Halted(dt) => format!("Resumed after {:.2} ms", dt.as_secs_f64() * 1000.),
    };
    if snapshot.locked_up {
        text.push_str("\nCore lockup detected");
    }
    write!(text, "\n{}", fault_summary(&snapshot.faults)).unwrap();
    if let Some(trace) = &snapshot.trace {
        match trace.image {
            inspection::ImageMatch::Sampled(n) => {
                write!(text, "\n{n} sampled flash bytes matched\n").unwrap();
            }
            inspection::ImageMatch::Unchecked => {
                text.push_str("\nELF unverified · no flash samples");
            }
        }
        trace_report(&mut text, &trace.backtrace);
        if trace.clipped {
            text.push_str("\nTrace truncated");
        }
    }
    for row in snapshot.registers.named().chunks(3) {
        text.push('\n');
        for (name, value) in row {
            write!(text, "{name:<9} {value:#010X}   ").unwrap();
        }
    }
    text.push('\n');
    raw_faults(&mut text, &snapshot.faults);
    text
}

fn trace_report(text: &mut String, trace: &inspection::Backtrace) {
    use inspection::Via;
    for (i, frame) in trace.frames.iter().enumerate() {
        match frame.via {
            Via::Exception(Some(e)) => write!(text, "\n     Interrupted by {e}").unwrap(),
            Via::Exception(None) => text.push_str("\n     Interrupted by exception"),
            _ => {}
        }
        write!(text, "\n#{i:<2} {:#010X}", frame.pc).unwrap();
        if frame.via == Via::Guess {
            text.push_str("   LR guess");
        }
        for (j, function) in frame.functions.iter().enumerate() {
            if j != 0 {
                text.push_str("\n              ");
            }
            write!(text, "   {}", function.name).unwrap();
            if j + 1 < frame.functions.len() {
                text.push_str(" (inlined)");
            }
            if let Some(file) = &function.file {
                write!(text, "   {file}").unwrap();
                if let Some(line) = function.line {
                    write!(text, ":{line}").unwrap();
                }
            }
        }
    }
    writeln!(text, "\nTrace ended · {}", trace.end).unwrap();
}
