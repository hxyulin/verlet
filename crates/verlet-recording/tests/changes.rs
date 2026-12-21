use std::{
    fs,
    num::NonZeroU64,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
};
use verlet_core::{
    CallError, Capability, CapabilityId, CheckedWrite, ClockSource, Descriptor, Field, Limits,
    MockHandlers, MockTarget, Observed, Operation, ScalarType, Signature, SourceError, Value,
    WatchEvent, WatchOptions,
};
use verlet_recording::{
    Capture, Change, ChangeKind, Checked, Outcome, RecordedWrite, Recording, Request,
};

fn gains_id() -> CapabilityId {
    "motor.gains".parse().unwrap()
}

fn gains_type() -> Descriptor {
    Descriptor::record(
        "Gains",
        vec![
            Field::new(
                "kp",
                Descriptor::scalar(ScalarType::F32).with_limits(Limits::F32(-10., 10.)),
            ),
            Field::new("ki", Descriptor::scalar(ScalarType::F32)),
        ],
    )
}

fn gains(kp: f32, ki: f32) -> Value {
    Value::Record([("kp".into(), Value::F32(kp)), ("ki".into(), Value::F32(ki))].into())
}

/// How the next write or read of the gains behaves.
#[derive(Clone, Copy, PartialEq)]
enum Fault {
    None,
    Reject,
    LostReply,
    Disconnect,
    ReadFails,
}

struct Bench {
    target: MockTarget,
    fault: Arc<Mutex<Fault>>,
    /// Writes that reached the handler.
    sent: Arc<AtomicUsize>,
}

fn bench() -> Bench {
    let fault = Arc::new(Mutex::new(Fault::None));
    let sent = Arc::new(AtomicUsize::new(0));
    let cell = Arc::new(Mutex::new(gains(0.5, 10.)));
    let mut target = MockTarget::new("bench".parse().unwrap());
    let (read, read_fault) = (cell.clone(), fault.clone());
    let (write_fault, count) = (fault.clone(), sent.clone());
    target
        .add_capability(
            Capability::new(
                gains_id(),
                vec![],
                vec![
                    Signature::Read(gains_type()),
                    Signature::Write(gains_type()),
                ],
            ),
            &[Operation::Read, Operation::Write],
            MockHandlers::default()
                .sample(move |_| {
                    if *read_fault.lock().unwrap() == Fault::ReadFails {
                        return Err(SourceError::Failed("bus fault".into()));
                    }
                    Ok(read.lock().unwrap().clone())
                })
                .write(move |v| {
                    count.fetch_add(1, SeqCst);
                    match *write_fault.lock().unwrap() {
                        Fault::Reject => Err(CallError::Rejected("locked".into())),
                        Fault::Disconnect => Err(CallError::Disconnected),
                        Fault::LostReply => Err(CallError::Failed("lost reply".into())),
                        _ => {
                            *cell.lock().unwrap() = v;
                            Ok(())
                        }
                    }
                }),
        )
        .unwrap();
    target
        .add_capability(
            Capability::new(
                "ticks".parse().unwrap(),
                vec![],
                vec![Signature::Subscribe(Descriptor::scalar(ScalarType::U64))],
            ),
            &[Operation::Subscribe],
            MockHandlers::default().sample(|us| Ok(Value::U64(us))),
        )
        .unwrap();
    Bench {
        target,
        fault,
        sent,
    }
}

fn ticks() -> Request {
    Request {
        id: "ticks".parse().unwrap(),
        selection: vec![],
        options: WatchOptions::new(100),
        origin_json: None,
    }
}

fn sample(bench: &mut Bench, count: usize) {
    for _ in 0..count {
        bench.target.sample_due();
        bench.target.advance_us(10_000).unwrap();
    }
}

fn channels(path: &Path) -> Vec<(String, String)> {
    let summary = mcap::Summary::read(&fs::read(path).unwrap())
        .unwrap()
        .unwrap();
    let mut channels: Vec<_> = summary
        .channels
        .values()
        .map(|c| (c.topic.clone(), c.schema.as_ref().unwrap().name.clone()))
        .collect();
    channels.sort();
    channels
}

#[test]
fn checked_and_ordinary_writes_round_trip_and_replay_sends_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tuned.mcap");
    let mut bench = bench();
    let other = self::bench();
    let (a, b) = (bench.target.open().unwrap(), bench.target.open().unwrap());
    let id = gains_id();

    // Neither a write before the capture nor one on another session is recorded.
    a.write(&id, gains(1., 10.)).unwrap();
    let capture = Capture::subscribe(&a, [ticks()]).unwrap();
    other
        .target
        .open()
        .unwrap()
        .write(&id, gains(9., 9.))
        .unwrap();

    sample(&mut bench, 1);
    b.write(&id, gains(-0.0, 8.)).unwrap();
    sample(&mut bench, 1);
    assert_eq!(
        a.write_checked(&id, &gains(-0.0, 8.), gains(1.8, 8.)),
        Ok(CheckedWrite::Applied {
            readback: Ok(gains(1.8, 8.))
        })
    );
    *bench.fault.lock().unwrap() = Fault::Reject;
    assert!(
        a.write_checked(&id, &gains(1.8, 8.), gains(2., 8.))
            .is_err()
    );
    *bench.fault.lock().unwrap() = Fault::LostReply;
    assert!(b.write(&id, gains(3., 8.)).is_err());
    *bench.fault.lock().unwrap() = Fault::None;
    // Attempts that send nothing leave no record.
    assert!(matches!(
        a.write_checked(&id, &gains(0., 0.), gains(4., 8.)),
        Ok(CheckedWrite::Conflict(_))
    ));
    assert!(b.write(&id, gains(11., 8.)).is_err());
    sample(&mut bench, 1);

    let stats = capture.write(&path, NonZeroU64::new(3), || false).unwrap();
    assert_eq!((stats.streams, stats.samples), (1, 3));
    let sent = bench.sent.load(SeqCst);
    assert_eq!(sent, 5);
    drop((a, b));

    let recording = Recording::open(&path).unwrap();
    assert_eq!(recording.unrecognized(), 0);
    assert_eq!(recording.seek(0).len(), 3);
    let binding = bench.target.open().unwrap().bindings(&id)[1].id.clone();
    let write = |value, dispatched_us, outcome, checked| {
        ChangeKind::Write(Box::new(RecordedWrite {
            id: gains_id(),
            binding: binding.clone(),
            descriptor: gains_type(),
            value,
            dispatched_us,
            received_us: Some(dispatched_us),
            outcome,
            checked,
        }))
    };
    let read = |value| Observed {
        clock: ClockSource::Target,
        time_us: 20_000,
        value,
    };
    let expected = [
        write(gains(-0.0, 8.), 10_000, Outcome::Acknowledged, None),
        write(
            gains(1.8, 8.),
            20_000,
            Outcome::Acknowledged,
            Some(Checked {
                descriptor: gains_type(),
                before: read(gains(-0.0, 8.)),
                readback: Some(Ok(read(gains(1.8, 8.)))),
            }),
        ),
        write(
            gains(2., 8.),
            20_000,
            Outcome::Rejected("locked".into()),
            Some(Checked {
                descriptor: gains_type(),
                before: read(gains(1.8, 8.)),
                readback: None,
            }),
        ),
        write(
            gains(3., 8.),
            20_000,
            Outcome::Unknown("lost reply".into()),
            None,
        ),
    ];
    let changes = recording.changes();
    assert_eq!(changes.len(), expected.len());
    for (i, (change, kind)) in changes.iter().zip(expected).enumerate() {
        assert_eq!((change.sequence, &change.kind), (i as u64, &kind));
        assert!(change.position <= 3 && change.elapsed_us <= recording.duration_us());
    }
    // Signed zero survives. Equality alone cannot tell.
    let ChangeKind::Write(first) = &changes[0].kind else {
        panic!()
    };
    assert!(first.value.identical(&gains(-0.0, 8.)));
    assert!(changes.is_sorted_by_key(|c| (c.elapsed_us, c.position)));
    assert_eq!(
        channels(&path),
        [
            ("/verlet/events".into(), "verlet.v1.Event".into()),
            ("/verlet/ticks/1".into(), "verlet.v1.Frame".into()),
        ]
    );

    // Opening and reading the file dispatched nothing to the live target.
    assert!(matches!(
        recording.seek(0)[0].observation,
        WatchEvent::Sample(_)
    ));
    assert_eq!(bench.sent.load(SeqCst), sent);

    // A damaged file with events is still rejected.
    let mut bytes = fs::read(&path).unwrap();
    bytes.truncate(bytes.len() - 9);
    fs::write(&path, &bytes).unwrap();
    assert!(Recording::open(&path).is_err());
}

#[test]
fn a_failed_readback_keeps_the_acknowledgement_and_the_failure() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("unverified.mcap");
    let mut bench = bench();
    let session = bench.target.open().unwrap();
    let capture = Capture::subscribe(&session, [ticks()]).unwrap();
    let fault = bench.fault.clone();
    assert!(matches!(
        session.write_checked_if(&gains_id(), &gains(0.5, 10.), gains(0.7, 10.), || {
            // The baseline read succeeded. Only the verification fails.
            *fault.lock().unwrap() = Fault::ReadFails;
            true
        }),
        Ok(CheckedWrite::Applied { readback: Err(_) })
    ));
    sample(&mut bench, 1);
    capture.write(&path, NonZeroU64::new(1), || false).unwrap();
    let recording = Recording::open(&path).unwrap();
    let [
        Change {
            kind: ChangeKind::Write(write),
            ..
        },
    ] = recording.changes()
    else {
        panic!("{:?}", recording.changes())
    };
    assert_eq!(write.outcome, Outcome::Acknowledged);
    let checked = write.checked.as_ref().unwrap();
    assert_eq!(checked.before.value, gains(0.5, 10.));
    let Some(Err((code, message))) = &checked.readback else {
        panic!("{checked:?}")
    };
    assert_eq!(code, "source_failed");
    assert!(message.contains("bus fault"), "{message}");
    assert_eq!(bench.sent.load(SeqCst), 1);
}

#[test]
fn a_disconnect_records_the_unknown_write_before_the_terminal_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("disconnect.mcap");
    let bench = bench();
    let session = bench.target.open().unwrap();
    let capture = Capture::subscribe(&session, [ticks()]).unwrap();
    *bench.fault.lock().unwrap() = Fault::Disconnect;
    assert!(session.write(&gains_id(), gains(1., 8.)).is_err());
    assert!(matches!(
        capture.write(&path, None, || false),
        Err(verlet_recording::Error::Live(_))
    ));
    let recording = Recording::open(&path).unwrap();
    assert!(recording.streams()[0].failure.is_some());
    let ChangeKind::Write(write) = &recording.changes()[0].kind else {
        panic!()
    };
    assert!(matches!(write.outcome, Outcome::Unknown(_)));
}

#[test]
fn older_in_flight_writes_neither_split_a_capture_sequence_nor_count_as_loss() {
    let dir = tempfile::tempdir().unwrap();
    for count in [2, 258] {
        let path = dir.path().join(format!("overlap-{count}.mcap"));
        let mut bench = bench();
        let outer: CapabilityId = "outer".parse().unwrap();
        let handle = Arc::new(Mutex::new(None::<verlet_core::Session>));
        let opened = Arc::new(Mutex::new(None));
        let (session_slot, capture_slot) = (handle.clone(), opened.clone());
        // The outer write finishes between the first two writes in this capture.
        bench
            .target
            .add_capability(
                Capability::new(
                    outer.clone(),
                    vec![],
                    vec![Signature::Write(Descriptor::scalar(ScalarType::Bool))],
                ),
                &[Operation::Write],
                MockHandlers::default().write(move |_| {
                    let session = session_slot.lock().unwrap().take().unwrap();
                    *capture_slot.lock().unwrap() =
                        Some(Capture::subscribe(&session, [ticks()]).unwrap());
                    session.write(&gains_id(), gains(1., 0.)).unwrap();
                    Ok(())
                }),
            )
            .unwrap();
        let session = bench.target.open().unwrap();
        *handle.lock().unwrap() = Some(session.clone());
        let _earlier = session.write_journal();
        session.write(&outer, Value::Bool(true)).unwrap();
        let capture = opened.lock().unwrap().take().unwrap();
        for n in 1..count {
            session.write(&gains_id(), gains(1., n as f32)).unwrap();
        }
        sample(&mut bench, 1);
        capture.write(&path, NonZeroU64::new(1), || false).unwrap();
        let recording = Recording::open(&path).unwrap();
        let changes = recording.changes();
        if count > 256 {
            assert_eq!(changes[0].kind, ChangeKind::Missed { count: 2 });
        }
        assert_eq!(changes.last().unwrap().sequence, count - 1);
        for change in changes {
            if let ChangeKind::Write(w) = &change.kind {
                assert_eq!(w.value, gains(1., change.sequence as f32));
            }
        }
    }
}

#[test]
fn an_overrun_journal_records_its_loss_before_the_retained_writes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("burst.mcap");
    let mut bench = bench();
    let session = bench.target.open().unwrap();
    let capture = Capture::subscribe(&session, [ticks()]).unwrap();
    for n in 0..266 {
        session.write(&gains_id(), gains(1., n as f32)).unwrap();
    }
    sample(&mut bench, 1);
    capture.write(&path, NonZeroU64::new(1), || false).unwrap();
    let recording = Recording::open(&path).unwrap();
    let changes = recording.changes();
    assert_eq!(changes.len(), 257);
    assert_eq!(
        (changes[0].sequence, &changes[0].kind),
        (0, &ChangeKind::Missed { count: 10 })
    );
    for (n, change) in (10..).zip(&changes[1..]) {
        let ChangeKind::Write(write) = &change.kind else {
            panic!()
        };
        assert_eq!(change.sequence, n);
        assert_eq!(write.value, gains(1., n as f32));
    }
}

#[test]
fn recordings_without_writes_keep_the_v1_layout() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("plain.mcap");
    let mut bench = bench();
    let session = bench.target.open().unwrap();
    // Reads are not writes.
    session.read(&gains_id()).unwrap();
    let capture = Capture::subscribe(&session, [ticks()]).unwrap();
    session.read(&gains_id()).unwrap();
    sample(&mut bench, 2);
    capture.write(&path, NonZeroU64::new(2), || false).unwrap();
    assert_eq!(
        channels(&path),
        [("/verlet/ticks/1".into(), "verlet.v1.Frame".into())]
    );
    let recording = Recording::open(&path).unwrap();
    assert!(recording.changes().is_empty());
    assert_eq!(recording.seek(0).len(), 2);
}

/// Written by the recorder at 39359e3, before the events channel existed.
#[test]
fn a_recording_from_before_the_events_channel_reads_the_same() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v1-39359e3.mcap");
    let recording = Recording::open(&path).unwrap();
    assert!(recording.changes().is_empty());
    assert_eq!(recording.unrecognized(), 0);
    let streams = recording.streams();
    assert_eq!(streams.len(), 2);
    assert_eq!(streams[0].id.as_str(), "motor.state");
    assert_eq!(
        (streams[0].clock, streams[1].clock),
        (ClockSource::Host, ClockSource::Target)
    );
    assert!(streams.iter().all(|s| s.failure.is_none()));
    let events = recording.seek(0);
    assert_eq!(events.len(), 12);
    for (i, event) in events.iter().enumerate() {
        let WatchEvent::Sample(sample) = &event.observation else {
            panic!()
        };
        assert_eq!(event.stream, i % 2);
        assert_eq!(
            (sample.sequence, sample.time_us),
            (i as u64 / 2, i as u64 / 2 * 10_000)
        );
    }
    let WatchEvent::Sample(last) = &events[11].observation else {
        panic!()
    };
    assert_eq!(last.value, Value::F32(8.2));
    assert_eq!(recording.seek(55_045).len(), 2);
}
