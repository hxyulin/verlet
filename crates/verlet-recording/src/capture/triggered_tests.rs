use super::*;
use crate::{Bound, ChangeKind, Edge, Outcome, Recording, Slope};
use std::{cell::Cell, io::Cursor};
use verlet_core::{
    Capability, Descriptor, MockHandlers, MockTarget, Operation, ScalarType, Signature, Value,
};

pub(super) fn setup(level: u64) -> (MockTarget, Session, Capture, Trigger<'static>) {
    let mut target = MockTarget::new("bench".parse().unwrap());
    let ty = Descriptor::scalar(ScalarType::U64);
    let id: CapabilityId = "ticks".parse().unwrap();
    target
        .add_capability(
            Capability::new(
                id.clone(),
                vec![],
                vec![Signature::Write(ty.clone()), Signature::Subscribe(ty)],
            ),
            &[Operation::Write, Operation::Subscribe],
            MockHandlers::default()
                .sample(|us| Ok(Value::U64(us)))
                .write(|_| Ok(())),
        )
        .unwrap();
    let session = target.open().unwrap();
    let capture = Capture::subscribe(
        &session,
        [Request {
            id,
            selection: vec![],
            options: WatchOptions::new(1000),
            origin_json: None,
        }],
    )
    .unwrap();
    let trigger = Trigger {
        stream: 0,
        selection: vec![],
        edge: Edge::new(
            Slope::Rising,
            Bound::Integer(level.into()),
            Bound::Integer(0),
        )
        .unwrap(),
        before: Duration::from_secs(5),
        after: Duration::from_secs(2),
    };
    (target, session, capture, trigger)
}

fn simulate(capture: Capture, trigger: Trigger<'_>, drive: impl FnMut(Progress) -> u64) -> Vec<u8> {
    let now = Cell::new(0);
    let mut drive = drive;
    let window = Window::new(trigger, &capture).unwrap();
    let budget = capture.budget(MAX_EVENTS).unwrap();
    let (file, _, failure) = capture
        .record(
            writer_to(Cursor::new(Vec::new())).unwrap(),
            Run {
                start: 0,
                limit: None,
                budget,
                capacity: window::CAPACITY,
                window: Some(window),
                progress: |p| {
                    now.set(drive(p) * 1000);
                    Control::Continue
                },
                now: || now.get(),
            },
        )
        .unwrap();
    assert!(failure.is_none(), "{failure:?}");
    file.into_inner()
}

#[test]
fn one_khz_window_rebases_samples_writes_and_core_captures() {
    use verlet_core::diagnostic::{Diagnostic, DiagnosticKind, FaultReport, FaultStatus};
    let (mut target, session, capture, trigger) = setup(10_000_000);
    let mut tick = 0;
    let bytes = simulate(capture, trigger, |_| {
        assert!(tick <= 12501);
        let us = tick * 1000;
        if matches!(tick, 0 | 7000 | 11000) {
            session
                .write(&"ticks".parse().unwrap(), Value::U64(us))
                .unwrap();
            session
                .publish_diagnostic(Diagnostic {
                    simulated: true,
                    started_us: us,
                    finished_us: Some(us),
                    kind: DiagnosticKind::Fault(FaultReport::decode(
                        0,
                        1,
                        FaultStatus::Detailed {
                            words: [0; 7],
                            confirmed: 0,
                        },
                    )),
                })
                .unwrap();
        }
        target.sample_due();
        target.advance_us(1000).unwrap();
        tick += 1;
        us
    });
    let r = Recording::from_reader(bytes.as_slice()).unwrap();
    let t = r.trigger().unwrap();
    assert_eq!(
        (t.sequence, t.time_us, t.previous_us),
        (Some(5500), Some(10_000_000), Some(9_999_000))
    );
    assert_eq!(t.history_us, 5_500_000);
    let events = r.seek(0);
    let mut inside = 0;
    for (i, event) in events.iter().enumerate() {
        let WatchEvent::Sample(s) = &event.observation else {
            panic!("unexpected gap")
        };
        assert_eq!(s.sequence, i as u64);
        assert_eq!(s.time_us, 4_500_000 + i as u64 * 1000);
        if (5_000_000..=12_000_000).contains(&s.time_us) {
            inside += 1;
        }
        if Some(s.sequence) == t.sequence {
            assert_eq!(Some(s.time_us), t.time_us);
        }
    }
    assert_eq!(inside, 7001);
    assert_eq!(r.changes().len(), 2);
    assert_eq!(r.diagnostics().len(), 2);
    for (i, us) in [7_000_000, 11_000_000].into_iter().enumerate() {
        let ChangeKind::Write(w) = &r.changes()[i].kind else {
            panic!("lost write")
        };
        assert_eq!(w.value, Value::U64(us));
        assert_eq!(w.outcome, Outcome::Acknowledged);
        assert_eq!(r.changes()[i].sequence, i as u64);
        assert_eq!(r.diagnostics()[i].sequence, i as u64);
    }

    // Cut exactly at the first completed chunk, before any tail or summary.
    let mut end = mcap::MAGIC.len();
    loop {
        let op = bytes[end];
        let len = u64::from_le_bytes(bytes[end + 1..end + 9].try_into().unwrap());
        end += 9 + len as usize;
        if op == mcap::records::op::CHUNK {
            break;
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let partial = dir.path().join("cut.mcap");
    let saved = dir.path().join("saved.mcap");
    std::fs::write(&partial, &bytes[..end]).unwrap();
    assert_eq!(crate::recover(partial, &saved).unwrap(), 5501);
    let recovered = Recording::open(saved).unwrap();
    assert_eq!(recovered.trigger(), Some(t));
    assert_eq!(recovered.changes().len(), 1);
}

#[test]
fn hour_armed_keeps_the_boundary_gap_whole() {
    let (mut target, _, capture, trigger) = setup(3_600_000_000);
    let mut times = [
        0,
        3_594_500_000,
        3_594_500_000,
        3_600_000_000,
        3_600_000_000,
        3_602_501_000,
    ]
    .into_iter();
    let mut previous = None;
    let bytes = simulate(capture, trigger, |_| {
        let us = times.next().unwrap();
        if previous != Some(us) {
            target
                .advance_us(us - previous.unwrap_or_default())
                .unwrap();
            target.sample_due();
        }
        previous = Some(us);
        us
    });
    let r = Recording::from_reader(bytes.as_slice()).unwrap();
    assert_eq!(r.start_ns(), 3_594_500_000_000);
    let t = r.trigger().unwrap();
    assert_eq!(t.cause, "level_after_gap");
    assert_eq!(t.sequence, Some(3_599_999));
    assert_eq!(t.previous_us, Some(3_594_500_000));
    assert!(matches!(
        r.seek(0)[0].observation,
        WatchEvent::Gap {
            sequence: 0,
            count: 3_594_499,
            ..
        }
    ));
}

#[test]
fn early_crossing_reports_actual_history() {
    let (mut target, _, capture, trigger) = setup(1_000_000);
    let mut times = [0, 1_000_000, 1_000_000, 3_501_000].into_iter();
    let bytes = simulate(capture, trigger, |_| {
        let us = times.next().unwrap();
        target.advance_us(us - target.time_us().unwrap()).unwrap();
        target.sample_due();
        us
    });
    assert_eq!(
        Recording::from_reader(bytes.as_slice())
            .unwrap()
            .trigger()
            .unwrap()
            .history_us,
        1_000_000
    );
}

#[test]
fn disarm_removes_only_the_new_reservation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arm.mcap");
    let (_, _, capture, trigger) = setup(1);
    assert!(matches!(
        capture.write_triggered(&path, trigger, |_| {
            assert_eq!(path.metadata().unwrap().len(), 0);
            Control::Stop
        }),
        Err(Error::NotTriggered)
    ));
    assert!(!path.exists());
    std::fs::write(&path, b"existing").unwrap();
    let (_, _, capture, trigger) = setup(1);
    assert!(
        capture
            .write_triggered(&path, trigger, |_| panic!())
            .is_err()
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"existing");
}

#[test]
fn disconnect_saves_armed_history_without_a_crossing() {
    let (mut target, _, capture, trigger) = setup(10_000);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loss.mcap");
    target.sample_due();
    target.disconnect();
    assert!(matches!(
        capture.write_triggered(&path, trigger, |_| Control::Continue),
        Err(Error::Live(_))
    ));
    let r = Recording::open(path).unwrap();
    let t = r.trigger().unwrap();
    assert_eq!(t.cause, "stream_lost");
    assert_eq!((t.sequence, t.time_us, t.previous_us), (None, None, None));
    assert_eq!(r.seek(0).len(), 1);
}
