//! Core captures to and from their messages, for recordings and live replies.
use crate::{BAD, Error, pb};
use std::time::Duration;
use verlet_core::diagnostic::{
    Backtrace, CoreRegisters, CoreReport, Diagnostic, DiagnosticEvent, DiagnosticKind, End,
    Exception, FaultReport, FaultStatus, Frame, Function, ImageMatch, Stop, Trace, Via,
};

/// One entry of a session's diagnostic journal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiagnosticRecord {
    /// An explicit capture.
    Capture(Box<Diagnostic>),
    /// The session discarded this many captures before the recorder took them.
    Missed {
        /// Number of captures without a record.
        count: u64,
    },
}

/// Encode one diagnostic journal entry.
pub fn diagnostic_event(event: &DiagnosticEvent) -> pb::Event {
    use pb::event::Body;
    let body = match event {
        DiagnosticEvent::Capture {
            sequence,
            diagnostic: capture,
        } => Body::Diagnostic(Box::new(pb::DiagnosticEntry {
            sequence: *sequence,
            diagnostic: Some(diagnostic(capture)),
        })),
        DiagnosticEvent::Missed { sequence, count } => {
            Body::MissedDiagnostics(pb::MissedDiagnostics {
                sequence: *sequence,
                count: *count,
            })
        }
    };
    pb::Event { body: Some(body) }
}

/// Encode one capture.
pub fn diagnostic(d: &Diagnostic) -> pb::Diagnostic {
    use pb::diagnostic::Kind;
    pb::Diagnostic {
        simulated: d.simulated,
        started_us: d.started_us,
        finished_us: d.finished_us,
        kind: match &d.kind {
            DiagnosticKind::Fault(faults) => Some(Kind::Fault(fault(faults))),
            DiagnosticKind::Core(core) => Some(Kind::Core(state(core))),
            // Decoding rejects a capture without a kind.
            _ => None,
        },
    }
}

/// Decode one capture.
///
/// # Errors
/// Rejects a missing or inconsistent part and anything over the core's bounds.
pub fn parse_diagnostic(d: pb::Diagnostic) -> Result<Diagnostic, Error> {
    use pb::diagnostic::Kind;
    let kind = match d.kind.ok_or(BAD)? {
        Kind::Fault(faults) => DiagnosticKind::Fault(parse_fault(faults)?),
        Kind::Core(core) => DiagnosticKind::Core(Box::new(parse_state(core)?)),
    };
    let diagnostic = Diagnostic {
        simulated: d.simulated,
        started_us: d.started_us,
        finished_us: d.finished_us,
        kind,
    };
    diagnostic.check().map_err(|_| BAD)?;
    Ok(diagnostic)
}

fn fault(report: &FaultReport) -> pb::FaultStatus {
    // A session publishes only reports that have their raw words.
    let Some((cpuid, icsr, status)) = report.raw() else {
        return pb::FaultStatus::default();
    };
    let (dfsr, detail) = match status {
        FaultStatus::Basic { dfsr } => (dfsr, None),
        FaultStatus::Detailed { words, .. } => {
            let [shcsr, cfsr, hfsr, dfsr, mmfar, bfar, afsr] = words;
            let detail = pb::FaultDetail {
                shcsr,
                cfsr,
                hfsr,
                mmfar,
                bfar,
                afsr,
                mmfar_valid: report.memory_address.is_some(),
                bfar_valid: report.bus_address.is_some(),
            };
            (dfsr, Some(detail))
        }
    };
    pb::FaultStatus {
        cpuid,
        icsr,
        dfsr,
        detail,
    }
}

fn parse_fault(f: pb::FaultStatus) -> Result<FaultReport, Error> {
    let status = match f.detail {
        None => FaultStatus::Basic { dfsr: f.dfsr },
        Some(d) => FaultStatus::Detailed {
            words: [d.shcsr, d.cfsr, d.hfsr, f.dfsr, d.mmfar, d.bfar, d.afsr],
            confirmed: FaultReport::confirmed(d.mmfar_valid, d.bfar_valid),
        },
    };
    let report = FaultReport::decode(f.cpuid, f.icsr, status);
    // A valid flag needs its bit in CFSR.
    let marked = f.detail.is_some_and(|d| d.mmfar_valid);
    let bus_marked = f.detail.is_some_and(|d| d.bfar_valid);
    if marked != report.memory_address.is_some() || bus_marked != report.bus_address.is_some() {
        return Err(BAD);
    }
    Ok(report)
}

fn state(core: &CoreReport) -> pb::CoreState {
    let (state, halted_us) = match core.stop {
        Stop::AlreadyStopped => ("already_halted", None),
        Stop::DebugEvent => ("debug_event", None),
        Stop::Halted(time) => (
            "resumed",
            Some(u64::try_from(time.as_micros()).unwrap_or(u64::MAX)),
        ),
    };
    let r = &core.registers;
    pb::CoreState {
        state: state.into(),
        halted_us,
        locked_up: core.locked_up,
        registers: Some(pb::CoreRegisters {
            r: r.r.to_vec(),
            sp: r.sp,
            lr: r.lr,
            pc: r.pc,
            xpsr: r.xpsr,
            msp: r.msp,
            psp: r.psp,
            control: r.control.into(),
            faultmask: r.faultmask.into(),
            basepri: r.basepri.into(),
            primask: r.primask.into(),
        }),
        faults: Some(fault(&core.faults)),
        backtrace: core.trace.as_ref().map(backtrace),
    }
}

fn parse_state(core: pb::CoreState) -> Result<CoreReport, Error> {
    let r = core.registers.ok_or(BAD)?;
    let byte = |value: u32| u8::try_from(value).map_err(|_| BAD);
    Ok(CoreReport {
        stop: match (core.state.as_str(), core.halted_us) {
            ("already_halted", None) => Stop::AlreadyStopped,
            ("debug_event", None) => Stop::DebugEvent,
            ("resumed", Some(us)) => Stop::Halted(Duration::from_micros(us)),
            _ => return Err(BAD),
        },
        locked_up: core.locked_up,
        registers: CoreRegisters {
            r: r.r.try_into().map_err(|_| BAD)?,
            sp: r.sp,
            lr: r.lr,
            pc: r.pc,
            xpsr: r.xpsr,
            msp: r.msp,
            psp: r.psp,
            control: byte(r.control)?,
            faultmask: byte(r.faultmask)?,
            basepri: byte(r.basepri)?,
            primask: byte(r.primask)?,
        },
        faults: parse_fault(core.faults.ok_or(BAD)?)?,
        trace: core.backtrace.map(parse_backtrace).transpose()?,
    })
}

/// Encode a symbolized backtrace.
pub fn backtrace(trace: &Trace) -> pb::Backtrace {
    let (end, end_address) = (trace.backtrace.end.code(), trace.backtrace.end.address());
    pb::Backtrace {
        compared_bytes: match trace.image {
            ImageMatch::Sampled(bytes) => Some(bytes as u64),
            ImageMatch::Unchecked => None,
        },
        frames: trace.backtrace.frames.iter().map(frame).collect(),
        end: end.into(),
        end_address,
        clipped: trace.clipped,
    }
}

/// Decode a symbolized backtrace.
///
/// # Errors
/// Rejects an unknown code and a trace over the core's bounds.
pub fn parse_backtrace(t: pb::Backtrace) -> Result<Trace, Error> {
    let trace = Trace {
        image: match t.compared_bytes {
            Some(bytes) => ImageMatch::Sampled(bytes.try_into().map_err(|_| BAD)?),
            None => ImageMatch::Unchecked,
        },
        backtrace: Backtrace {
            frames: t
                .frames
                .into_iter()
                .map(parse_frame)
                .collect::<Result<_, _>>()?,
            end: End::from_code(&t.end, t.end_address).ok_or(BAD)?,
        },
        clipped: t.clipped,
    };
    if trace.is_bounded() {
        Ok(trace)
    } else {
        Err(BAD)
    }
}

fn frame(f: &Frame) -> pb::StackFrame {
    let (via, exception) = match f.via {
        Via::Current => ("current", None),
        Via::Call => ("call", None),
        Via::Exception(e) => ("exception", e.map(|e| e.number().into())),
        Via::Guess => ("guess", None),
    };
    pb::StackFrame {
        pc: f.pc,
        sp: f.sp,
        via: via.into(),
        exception,
        functions: f
            .functions
            .iter()
            .map(|f| pb::Function {
                name: f.name.clone(),
                file: f.file.clone(),
                line: f.line,
            })
            .collect(),
    }
}

fn parse_frame(f: pb::StackFrame) -> Result<Frame, Error> {
    Ok(Frame {
        pc: f.pc,
        sp: f.sp,
        via: match (f.via.as_str(), f.exception) {
            ("current", None) => Via::Current,
            ("call", None) => Via::Call,
            ("guess", None) => Via::Guess,
            ("exception", None) => Via::Exception(None),
            ("exception", Some(n)) => Via::Exception(Some(Exception::from_number(n).ok_or(BAD)?)),
            _ => return Err(BAD),
        },
        functions: f
            .functions
            .into_iter()
            .map(|f| Function {
                name: f.name,
                file: f.file,
                line: f.line,
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pb::diagnostic::Kind;

    fn capture() -> Diagnostic {
        let words = [0, 1 << 9 | 1 << 15, 1 << 30, 0, 7, 0x4000_0010, 0];
        let status = FaultStatus::Detailed {
            words,
            confirmed: u32::MAX,
        };
        let vias = [
            Via::Current,
            Via::Call,
            Via::Exception(None),
            Via::Exception(Exception::from_number(3)),
            Via::Guess,
        ];
        let frames = vias
            .map(|via| Frame {
                pc: 0x0800_0100,
                sp: (via != Via::Guess).then_some(0x2000_0100),
                via,
                functions: vec![Function {
                    name: "control::step".into(),
                    file: Some("src/control.rs".into()),
                    line: Some(42),
                }],
            })
            .into();
        let backtrace = Backtrace {
            frames,
            end: End::NoFrameInfo(0x0800_0100),
        };
        Diagnostic {
            simulated: true,
            started_us: 100,
            finished_us: Some(900),
            kind: DiagnosticKind::Core(Box::new(CoreReport {
                stop: Stop::Halted(Duration::from_micros(750)),
                locked_up: true,
                registers: CoreRegisters {
                    r: std::array::from_fn(|i| i as u32),
                    sp: 0x2000_0100,
                    lr: 0xffff_fff9,
                    pc: 0x0800_0100,
                    xpsr: 0x0100_0003,
                    msp: 0x2000_0100,
                    psp: 0,
                    control: 4,
                    faultmask: 0,
                    basepri: 0x40,
                    primask: 1,
                },
                faults: FaultReport::decode(0x411f_c271, 3, status),
                trace: Some(Trace::new(ImageMatch::Sampled(1024), backtrace)),
            })),
        }
    }

    #[test]
    fn captures_round_trip() {
        let full = capture();
        assert_eq!(parse_diagnostic(diagnostic(&full)), Ok(full.clone()));
        let DiagnosticKind::Core(core) = full.kind else {
            unreachable!()
        };
        for stop in [Stop::AlreadyStopped, Stop::DebugEvent] {
            let plain = Diagnostic {
                simulated: false,
                started_us: 1,
                finished_us: None,
                kind: DiagnosticKind::Core(Box::new(CoreReport {
                    stop,
                    trace: None,
                    ..(*core).clone()
                })),
            };
            assert_eq!(parse_diagnostic(diagnostic(&plain)), Ok(plain));
        }
        let status = FaultStatus::Basic { dfsr: 1 };
        let basic = Diagnostic {
            simulated: false,
            started_us: 0,
            finished_us: Some(0),
            kind: DiagnosticKind::Fault(FaultReport::decode(1, 0, status)),
        };
        assert_eq!(parse_diagnostic(diagnostic(&basic)), Ok(basic));
        for end in [
            End::Outermost,
            End::OutsideCode(1),
            End::NoFrameInfo(1),
            End::StackNotCaptured(1),
            End::NoReturnAddress(1),
            End::BadReturnAddress(1),
            End::UnsupportedRule(1),
            End::Stuck(1),
            End::Limit,
        ] {
            assert_eq!(End::from_code(end.code(), end.address()), Some(end));
        }
    }

    #[test]
    fn inconsistent_captures_are_rejected() {
        type Edit = fn(&mut pb::CoreState);
        let edits: [Edit; 16] = [
            |c| c.state = "running".into(),
            |c| c.halted_us = None,
            |c| c.state = "already_halted".into(),
            |c| c.registers = None,
            |c| c.registers.as_mut().unwrap().r.truncate(12),
            |c| c.registers.as_mut().unwrap().primask = 256,
            |c| c.faults = None,
            // MMFAR cannot be valid without its bit in CFSR.
            |c| {
                let detail = &mut c.faults.as_mut().unwrap().detail;
                detail.as_mut().unwrap().mmfar_valid = true;
            },
            |c| c.backtrace.as_mut().unwrap().end = "tired".into(),
            |c| c.backtrace.as_mut().unwrap().end_address = None,
            |c| c.backtrace.as_mut().unwrap().frames[0].via = "luck".into(),
            |c| c.backtrace.as_mut().unwrap().frames[0].exception = Some(3),
            |c| c.backtrace.as_mut().unwrap().frames[3].exception = Some(512),
            |c| c.backtrace.as_mut().unwrap().frames[3].exception = Some(0),
            |c| {
                let trace = c.backtrace.as_mut().unwrap();
                trace.frames = vec![trace.frames[0].clone(); 129];
            },
            |c| {
                let trace = c.backtrace.as_mut().unwrap();
                trace.frames[0].functions[0].name = "x".repeat(513);
            },
        ];
        for (case, edit) in edits.into_iter().enumerate() {
            let mut message = diagnostic(&capture());
            let Some(Kind::Core(core)) = &mut message.kind else {
                unreachable!()
            };
            edit(core);
            assert!(parse_diagnostic(message).is_err(), "case {case}");
        }
        let mut message = diagnostic(&capture());
        message.finished_us = Some(99);
        assert!(parse_diagnostic(message).is_err());
        assert!(parse_diagnostic(pb::Diagnostic::default()).is_err());
    }
}
