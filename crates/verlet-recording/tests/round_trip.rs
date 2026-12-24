use std::{fs, num::NonZeroU64};
use verlet_core::{
    Capability, ClockSource, Descriptor, Field, GapReason, Length, Limits, MockHandlers,
    MockTarget, Operation, ScalarType, Selector, Signature, SourceError, Value, WatchEvent,
    WatchOptions, demo,
};
use verlet_recording::{Capture, Recording, Request};

fn request(id: &str) -> Request {
    Request {
        id: id.parse().unwrap(),
        selection: vec![],
        options: WatchOptions::new(100),
        origin_json: None,
    }
}

#[test]
fn mixed_clocks_exact_values_schema_seek_and_corruption() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mixed.mcap");
    let mut board = demo::target().unwrap();
    let session = board.open().unwrap();
    let mut speed = request("motor.state");
    speed.selection = vec![Selector::Field("speed".into())];
    speed.options = speed.options.binding("telemetry".parse().unwrap());
    let capture = Capture::subscribe(
        &session,
        [speed, request("motor.state"), request("sim.counter")],
    )
    .unwrap();
    for _ in 0..3 {
        board.sample_due();
        board.advance_us(10_000).unwrap();
    }
    let stats = capture.write(&path, NonZeroU64::new(3), || false).unwrap();
    assert_eq!((stats.streams, stats.samples, stats.missing), (3, 9, 0));
    drop(session);
    drop(board);
    let recording = Recording::open(&path).unwrap();
    assert_eq!(recording.streams()[0].clock, ClockSource::Target);
    assert_eq!(recording.streams()[1].clock, ClockSource::Host);
    assert_eq!(
        recording.streams()[0]
            .descriptor
            .unit
            .as_ref()
            .unwrap()
            .to_string(),
        "rad/s"
    );
    let events = recording.seek(0);
    assert_eq!(events.len(), 9);
    assert!(
        matches!(&events[2].observation,WatchEvent::Sample(s) if s.value==Value::U64(9_007_199_254_740_993))
    );
    assert!(
        matches!(&events[7].observation,WatchEvent::Sample(s) if s.time_us==20_000 && matches!(&s.value,Value::Record(f) if f["current"]==Value::F32(1.5)))
    );
    assert!(
        recording
            .seek(events[4].elapsed_us)
            .iter()
            .all(|e| e.elapsed_us >= events[4].elapsed_us)
    );
    assert!(recording.seek(u64::MAX).is_empty());
    let mut bytes = fs::read(&path).unwrap();
    let summary = mcap::Summary::read(&bytes).unwrap().unwrap();
    assert_eq!(summary.channels.len(), 3);
    assert!(!summary.chunk_indexes.is_empty());
    let channel = summary.channels.values().next().unwrap();
    assert_eq!(channel.message_encoding, "protobuf");
    assert_eq!(channel.schema.as_ref().unwrap().name, "verlet.v1.Frame");
    bytes.pop();
    fs::write(&path, &bytes).unwrap();
    assert!(Recording::open(&path).is_err());
    bytes.truncate(bytes.len() / 2);
    fs::write(&path, &bytes).unwrap();
    assert!(Recording::open(&path).is_err());
}

fn board(
    desc: Descriptor,
    sample: impl Fn(u64) -> Result<Value, SourceError> + Send + Sync + 'static,
) -> MockTarget {
    let mut board = MockTarget::new("bench".parse().unwrap());
    board
        .add_capability(
            Capability::new(
                "test".parse().unwrap(),
                vec![],
                vec![Signature::Subscribe(desc)],
            ),
            &[Operation::Subscribe],
            MockHandlers::default().sample(sample),
        )
        .unwrap();
    board
}

#[test]
fn failure_preserves_the_other_readers_buffered_samples() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fault.mcap");
    let mut target = board(Descriptor::scalar(ScalarType::U64), |_| {
        Err(SourceError::Failed("fault".into()))
    });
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
    let session = target.open().unwrap();
    let capture = Capture::subscribe(&session, [request("test"), request("ticks")]).unwrap();
    for _ in 0..5 {
        target.sample_due();
        target.advance_us(10_000).unwrap();
    }
    let mut reported = None;
    assert!(matches!(
        capture.write_with_progress(&path, None, |stats| {
            reported = Some(stats);
            false
        }),
        Err(verlet_recording::Error::Live(_))
    ));
    assert_eq!(reported.unwrap().samples, 5);
    let file = Recording::open(&path).unwrap();
    assert_eq!(
        file.streams()[0].failure.as_ref().unwrap().0,
        "source_failed"
    );
    assert!(file.streams()[1].failure.is_none());
    assert_eq!(file.seek(0).len(), 5);
}

#[test]
fn stop_preserves_pending_samples_and_respects_each_stream_limit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stop.mcap");
    let mut target = demo::target().unwrap();
    let session = target.open().unwrap();
    let capture =
        Capture::subscribe(&session, [request("sim.speed"), request("sim.counter")]).unwrap();
    for _ in 0..4 {
        target.sample_due();
        target.advance_us(10_000).unwrap();
    }
    let stats = capture.write(&path, NonZeroU64::new(3), || true).unwrap();
    assert_eq!(stats.samples, 6);
    assert_eq!(Recording::open(&path).unwrap().seek(0).len(), 6);
}

#[test]
fn arrays_nonfinite_floats_and_terminal_failure_survive() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("failure.mcap");
    let desc = Descriptor::record(
        "Reading",
        vec![
            Field::new(
                "raw",
                Descriptor::array(Descriptor::scalar(ScalarType::F32), Length::AtMost(4)),
            ),
            Field::new(
                "counter",
                Descriptor::scalar(ScalarType::U64).with_limits(Limits::U64(0, u64::MAX)),
            ),
            Field::new("flag", Descriptor::scalar(ScalarType::Bool)),
            Field::new("min", Descriptor::scalar(ScalarType::I16)),
        ],
    );
    let mut board = board(desc.clone(), |us| match us {
        10_000 => Err(SourceError::Gap("lost".into())),
        30_000 => Err(SourceError::Failed("failure".into())),
        _ => Ok(Value::Record(
            [
                (
                    "raw".into(),
                    Value::Array(vec![
                        Value::F32(f32::from_bits(0x7fc00123)),
                        Value::F32(f32::NEG_INFINITY),
                    ]),
                ),
                ("counter".into(), Value::U64(u64::MAX)),
                ("flag".into(), Value::Bool(false)),
                ("min".into(), Value::I16(i16::MIN)),
            ]
            .into(),
        )),
    });
    let capture = Capture::subscribe(&board.open().unwrap(), [request("test")]).unwrap();
    for _ in 0..4 {
        board.sample_due();
        board.advance_us(10_000).unwrap();
    }
    assert!(capture.write(&path, None, || false).is_err());
    let replay = Recording::open(&path).unwrap();
    assert_eq!(replay.streams()[0].descriptor, desc);
    assert_eq!(
        replay.streams()[0].failure.as_ref().unwrap().0,
        "source_failed"
    );
    assert_eq!(replay.seek(0).len(), 3);
    assert!(
        matches!(&replay.seek(0)[1].observation,WatchEvent::Gap{sequence:1,count:1,reason:GapReason::Source(s),..} if s=="lost")
    );
    let WatchEvent::Sample(s) = &replay.seek(0)[2].observation else {
        panic!()
    };
    let Value::Record(fields) = &s.value else {
        panic!()
    };
    let Value::Array(raw) = &fields["raw"] else {
        panic!()
    };
    assert!(matches!(raw[0],Value::F32(n) if n.to_bits()==0x7fc00123));
    assert_eq!(raw[1], Value::F32(f32::NEG_INFINITY));
    assert_eq!(fields["counter"], Value::U64(u64::MAX));
    assert_eq!(fields["min"], Value::I16(i16::MIN));
}

#[test]
fn a_gap_can_start_at_the_preceding_sample_time() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tied.mcap");
    let mut target = MockTarget::new("bench".parse().unwrap());
    let signal = request("ticks");
    let binding = verlet_core::Binding::stream("frames".parse().unwrap(), 100, ClockSource::Host);
    target
        .add_capability(
            Capability::new(
                signal.id.clone(),
                vec![],
                vec![Signature::Subscribe(Descriptor::scalar(ScalarType::U64))],
            ),
            &[Operation::Subscribe],
            MockHandlers::default().subscriptions([binding]),
        )
        .unwrap();
    let session = target.open().unwrap();
    let watch = session.watch(&signal.id, 100).unwrap();
    let producer = target.stream(&watch).unwrap();
    let capture = Capture::subscribe(&session, [signal]).unwrap();
    producer.push(2550, Value::U64(1)).unwrap();
    producer.gap(2550, 2, "lost").unwrap();
    producer.push(3300, Value::U64(4)).unwrap();
    let stats = capture.write(&path, NonZeroU64::new(3), || false).unwrap();
    assert_eq!((stats.samples, stats.missing), (2, 2));
    let file = Recording::open(&path).unwrap();
    let events = file.seek(0);
    assert!(matches!(&events[0].observation, WatchEvent::Sample(s) if s.time_us == 2550));
    assert!(matches!(
        events[1].observation,
        WatchEvent::Gap {
            sequence: 1,
            time_us: 2550,
            count: 2,
            ..
        }
    ));
    assert!(
        matches!(&events[2].observation, WatchEvent::Sample(s) if s.sequence == 3 && s.time_us == 3300)
    );
}

#[test]
fn refuses_overwrite_and_preserves_reader_overrun() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("slow.mcap");
    let mut board = demo::target().unwrap();
    let session = board.open().unwrap();
    let capture = Capture::subscribe(&session, [request("sim.counter")]).unwrap();
    for _ in 0..80 {
        board.sample_due();
        board.advance_us(10_000).unwrap();
    }
    let stats = capture.write(&path, NonZeroU64::new(2), || false).unwrap();
    assert!(stats.missing > 0);
    let recording = Recording::open(&path).unwrap();
    assert!(matches!(
        recording.seek(0)[0].observation,
        WatchEvent::Gap {
            reason: GapReason::BufferOverrun,
            ..
        }
    ));
    let capture = Capture::subscribe(&session, [request("sim.counter")]).unwrap();
    assert!(capture.write(&path, None, || true).is_err());
    assert_eq!(Recording::open(&path).unwrap().seek(0).len(), 2);
}

#[test]
fn replay_preserves_enum_policy_aliases_and_unlisted_integers() {
    use verlet_core::{VariantPolicy, VariantTable};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("states.mcap");
    let table = VariantTable::new(
        ScalarType::I8,
        VariantPolicy::Open,
        vec![(-1, "Fault".into()), (-1, "Error".into())],
    )
    .unwrap();
    let desc = Descriptor::scalar(ScalarType::I8)
        .with_variants(table)
        .unwrap();
    let mut board = board(desc.clone(), |t| Ok(Value::I8(if t == 0 { -1 } else { 7 })));
    let session = board.open().unwrap();
    let capture = Capture::subscribe(&session, [request("test")]).unwrap();
    board.sample_due();
    board.advance_us(10_000).unwrap();
    board.sample_due();
    capture.write(&path, NonZeroU64::new(2), || false).unwrap();
    let replay = Recording::open(&path).unwrap();
    let stored = &replay.streams()[0].descriptor;
    assert_eq!(stored, &desc);
    let events = replay.seek(0);
    assert_eq!(events.len(), 2);
    for (event, (tag, text)) in events.iter().zip([(-1, "Fault (-1)"), (7, "Unknown (7)")]) {
        let WatchEvent::Sample(s) = &event.observation else {
            panic!()
        };
        assert_eq!(s.value, Value::I8(tag));
        assert_eq!(stored.display_value(&s.value), text);
    }
}
