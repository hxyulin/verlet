//! Render inspection results for both live and recorded captures.
use std::fmt::Write;
use verlet_core::diagnostic::{CoreReport, Diagnostic, DiagnosticKind};
use verlet_core::probe::inspection::{self, FaultReport, Stop};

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

pub(super) fn fault_report(f: &FaultReport) -> String {
    let mut text = fault_summary(f);
    raw_faults(&mut text, f);
    text
}

fn raw_faults(text: &mut String, f: &FaultReport) {
    for reg in &f.registers {
        write!(text, "\n{:<8} {:#010X}", reg.name, reg.value).unwrap();
    }
}

pub(crate) fn diagnostic_report(diagnostic: &Diagnostic) -> String {
    match &diagnostic.kind {
        DiagnosticKind::Fault(fault) => fault_report(fault),
        DiagnosticKind::Core(core) => core_report(core),
        _ => "Unsupported diagnostic".into(),
    }
}

pub(super) fn core_report(snapshot: &CoreReport) -> String {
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

/// The parts of a trace line that names its source: what comes before the path,
/// the path and the line number.
pub(crate) fn source_line(text: &str) -> Option<(&str, &str, u32)> {
    let (before, place) = text.trim_end().rsplit_once(SOURCE)?;
    let (path, line) = place.rsplit_once(':')?;
    Some((before, path, line.parse().ok()?))
}

/// Comes before the source of a function.
const SOURCE: &str = "   ";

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
                write!(text, "{SOURCE}{file}").unwrap();
                if let Some(line) = function.line {
                    write!(text, ":{line}").unwrap();
                }
            }
        }
    }
    writeln!(text, "\nTrace ended · {}", trace.end).unwrap();
}
