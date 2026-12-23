//! Core captures recorded next to the signals of one session.
use std::{fs::File, io::BufWriter, num::NonZeroU64, path::Path, time::Duration};

use mcap::io::MessageReader;
use verlet_core::diagnostic::{
    Backtrace, CoreRegisters, CoreReport, DIAGNOSTIC_CAPACITY, Diagnostic, DiagnosticKind, End,
    FaultReport, FaultStatus, Frame, Function, ImageMatch, Stop, Trace, Via,
};
use verlet_core::{
    Capability, Descriptor, MockHandlers, MockTarget, Operation, ScalarType, Signature, Value,
    WatchOptions,
};
use verlet_recording::{
    Capture, DiagnosticRecord, Error, Recording, Request,
    wire::{self, Note},
};

fn target() -> MockTarget {
    let mut target = MockTarget::new("bench".parse().unwrap());
    let level = Descriptor::scalar(ScalarType::U64);
    target
        .add_capability(
            Capability::new(
                "level".parse().unwrap(),
                vec![],
                vec![Signature::Write(level.clone()), Signature::Subscribe(level)],
            ),
            &[Operation::Write, Operation::Subscribe],
            MockHandlers::default()
                .sample(|us| Ok(Value::U64(us)))
                .write(|_| Ok(())),
        )
        .unwrap();
    target
}

fn level() -> Request {
    Request {
        id: "level".parse().unwrap(),
        selection: vec![],
        options: WatchOptions::new(100),
        origin_json: None,
    }
}

fn faults() -> FaultReport {
    let words = [0, 1 << 25, 1 << 30, 0, 0, 0, 0];
    let confirmed = 0;
    FaultReport::decode(0x411f_c271, 3, FaultStatus::Detailed { words, confirmed })
}

fn fault(started_us: u64) -> Diagnostic {
    Diagnostic {
        simulated: false,
        started_us,
        finished_us: Some(started_us + 40),
        kind: DiagnosticKind::Fault(faults()),
    }
}

fn core(started_us: u64) -> Diagnostic {
    let backtrace = Backtrace {
        frames: vec![Frame {
            pc: 0x0800_0124,
            sp: Some(0x2000_0f00),
            via: Via::Current,
            functions: vec![Function {
                name: "divide".into(),
                file: Some("src/main.rs".into()),
                line: Some(12),
            }],
        }],
        end: End::Outermost,
    };
    Diagnostic {
        simulated: false,
        started_us,
        finished_us: Some(started_us + 900),
        kind: DiagnosticKind::Core(Box::new(CoreReport {
            stop: Stop::Halted(Duration::from_micros(850)),
            locked_up: false,
            registers: CoreRegisters {
                r: [7; 13],
                sp: 0x2000_0f00,
                lr: 0xffff_fff9,
                pc: 0x0800_0124,
                xpsr: 0x0100_0003,
                msp: 0x2000_0f00,
                psp: 0,
                control: 0,
                faultmask: 0,
                basepri: 0,
                primask: 0,
            },
            faults: faults(),
            trace: Some(Trace::new(ImageMatch::Sampled(2048), backtrace)),
        })),
    }
}

/// Two samples with a write, a fault read and a backtrace between them.
fn record(path: &Path) {
    let mut target = target();
    let session = target.open().unwrap();
    // The recorder keeps only what follows its subscription.
    session.publish_diagnostic(fault(0)).unwrap();
    let capture = Capture::subscribe(&session, [level()]).unwrap();
    target.sample_due();
    target.advance_us(5_000).unwrap();
    session
        .write(&"level".parse().unwrap(), Value::U64(1))
        .unwrap();
    session.publish_diagnostic(fault(5_000)).unwrap();
    // Any handle of the session reaches the recorder.
    let other = target.open().unwrap();
    other.publish_diagnostic(core(6_000)).unwrap();
    target.advance_us(5_000).unwrap();
    target.sample_due();
    capture.write(path, NonZeroU64::new(2), || false).unwrap();
}

/// Copies a recording, replacing each entry of the events channel.
fn rewrite(
    source: &Path,
    edit: impl Fn(usize, wire::Event) -> Vec<Vec<u8>>,
) -> Result<Recording, Error> {
    let path = source.with_extension("edited.mcap");
    let _ = std::fs::remove_file(&path);
    let mut writer = mcap::WriteOptions::new()
        .profile("verlet.v1")
        .create(BufWriter::new(File::create_new(&path).unwrap()))
        .unwrap();
    let mut index = 0;
    for message in MessageReader::new(File::open(source).unwrap()) {
        let mut message = message.unwrap();
        if message.channel.topic != "/verlet/events" {
            writer.write(&message).unwrap();
            continue;
        }
        let event = prost::Message::decode(message.data.as_ref()).unwrap();
        for data in edit(index, event) {
            message.data = data.into();
            writer.write(&message).unwrap();
        }
        index += 1;
    }
    writer.finish().unwrap();
    drop(writer);
    Recording::open(&path)
}

fn encode(event: &wire::Event) -> Vec<u8> {
    prost::Message::encode_to_vec(event)
}

#[test]
fn captures_replay_offline_next_to_the_signals() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.mcap");
    record(&path);
    // The target and its session are gone.
    let bytes = std::fs::read(&path).unwrap();
    let recording = Recording::from_reader(bytes.as_slice()).unwrap();
    assert_eq!(recording.seek(0).len(), 2);
    // Writes and captures number their own entries.
    assert_eq!(recording.changes().len(), 1);
    assert_eq!(recording.changes()[0].sequence, 0);
    assert_eq!(recording.unrecognized(), 0);
    let [first, second] = recording.diagnostics() else {
        panic!("expected two captures")
    };
    assert_eq!((first.sequence, second.sequence), (0, 1));
    assert!(first.elapsed_us <= second.elapsed_us);
    assert!(second.position <= 2);
    assert_eq!(
        first.kind,
        DiagnosticRecord::Capture(Box::new(fault(5_000)))
    );
    assert_eq!(
        second.kind,
        DiagnosticRecord::Capture(Box::new(core(6_000)))
    );
}

#[test]
fn a_file_without_captures_has_none() {
    let old = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v1-39359e3.mcap");
    assert!(Recording::open(old).unwrap().diagnostics().is_empty());
}

#[test]
fn a_recorder_that_falls_behind_reports_the_exact_loss() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("slow.mcap");
    let mut target = target();
    let session = target.open().unwrap();
    let capture = Capture::subscribe(&session, [level()]).unwrap();
    for n in 0..DIAGNOSTIC_CAPACITY as u64 + 5 {
        session.publish_diagnostic(fault(n)).unwrap();
    }
    target.sample_due();
    capture.write(&path, NonZeroU64::new(1), || false).unwrap();
    let recording = Recording::open(&path).unwrap();
    let all = recording.diagnostics();
    assert_eq!(all.len(), DIAGNOSTIC_CAPACITY + 1);
    assert_eq!(all[0].kind, DiagnosticRecord::Missed { count: 5 });
    assert_eq!((all[0].sequence, all[1].sequence), (0, 5));
}

#[test]
fn known_captures_stay_strict_and_later_kinds_are_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("source.mcap");
    record(&path);
    // The write is entry 0, the fault 1 and the backtrace 2.
    let entry = |event: &mut wire::Event| match &mut event.body {
        Some(Note::Diagnostic(entry)) => (**entry).clone(),
        _ => panic!("expected a capture"),
    };
    let edited = |change: &dyn Fn(&mut wire::pb::DiagnosticEntry)| {
        rewrite(&path, |i, mut event| {
            if i == 1 {
                let mut entry = entry(&mut event);
                change(&mut entry);
                event.body = Some(Note::Diagnostic(Box::new(entry)));
            }
            vec![encode(&event)]
        })
    };
    assert_eq!(edited(&|_| ()).unwrap().diagnostics().len(), 2);
    let later = edited(&|e| e.diagnostic.as_mut().unwrap().kind = None).unwrap();
    assert_eq!((later.diagnostics().len(), later.unrecognized()), (1, 1));

    assert!(edited(&|e| e.sequence = 1).is_err());
    assert!(edited(&|e| e.diagnostic = None).is_err());
    assert!(edited(&|e| e.diagnostic.as_mut().unwrap().finished_us = Some(0)).is_err());
    let dropped = rewrite(&path, |i, e| if i == 1 { vec![] } else { vec![encode(&e)] });
    assert!(matches!(
        dropped,
        Err(Error::Invalid("inconsistent event sequence"))
    ));
    let empty_loss = rewrite(&path, |i, mut e| {
        if i == 1 {
            e.body = Some(Note::MissedDiagnostics(Default::default()));
        }
        vec![encode(&e)]
    });
    assert!(empty_loss.is_err());
}
