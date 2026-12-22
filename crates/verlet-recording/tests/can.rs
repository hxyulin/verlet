use std::{fs, num::NonZeroU64, num::NonZeroUsize};
use verlet_can::{
    Body, BusErrorKind, BusEvent, CanId, Clock, ControllerState, Decoded, Decoder, Description,
    ErrorLevel, Filter, Frame, FrameKind, FrameReceive, Frames, LossReport, Mode, Report, Ring,
    Stage, Value, VirtualAdapter, VirtualBus, VirtualOptions,
};
use verlet_recording::{BusCapture, BusStats, Error, Recording};

const FEEDBACK: &str = r#"
[[message]]
capability = "bus.motor_a.feedback"
id = 0x123
length = 8
fields = [
  { name = "angle",   byte = 0, type = "u16", endian = "big", scale = 0.000767, unit = "rad" },
  { name = "speed",   byte = 2, type = "i16", endian = "big", unit = "rpm" },
  { name = "current", byte = 4, type = "i16", endian = "big", scale = 0.001, unit = "A" },
]
"#;

fn ring(capacity: usize) -> Ring {
    Ring::new(NonZeroUsize::new(capacity).unwrap())
}

fn pump(adapter: &mut VirtualAdapter, ring: &mut Ring) {
    while let Some(report) = adapter.poll() {
        ring.ingest(report);
    }
}

fn drain(frames: &mut Frames) -> Vec<BusEvent> {
    let mut events = vec![];
    while let FrameReceive::Event(event) = frames.try_recv() {
        events.push(event);
    }
    events
}

fn feedback(speed: i16) -> Frame {
    let mut data = [0x1f, 0x40, 0, 0, 0xff, 0xf6, 0x2a, 0x00];
    data[2..4].copy_from_slice(&speed.to_be_bytes());
    Frame::classic(CanId::Standard(0x123), &data).unwrap()
}

/// Decodes every received frame of a capture.
fn decoded(events: &[BusEvent], descriptions: &[Description]) -> Vec<Decoded> {
    let mut decoder = Decoder::new(descriptions).unwrap();
    events
        .iter()
        .filter_map(|event| match &event.body {
            Body::Rx(frame) => decoder.decode(frame),
            _ => None,
        })
        .collect()
}

#[test]
fn replay_equals_capture_byte_for_byte() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bus.mcap");
    let bus = VirtualBus::new("chassis", 1_000_000);
    // The adapter's 32-bit counter wraps during the capture.
    let mut adapter = bus.attach(VirtualOptions {
        queue: 8,
        counter: Some(u32::MAX - 2_000),
        loss: LossReport::AdapterFlag,
    });
    // A second adapter on the same bus reports loss the way a kernel queue
    // does. Feeding both into one ring puts every loss stage into one capture.
    let mut counted = bus.attach(VirtualOptions {
        queue: 4,
        counter: None,
        loss: LossReport::KernelCount,
    });
    let mut ring = ring(64);
    let recorder = ring.frames(Filter::all());
    let mut witness = ring.frames(Filter::all());

    // More frames than the ring holds: the recorder, which reads nothing
    // until the bus closes, loses the oldest ones itself.
    for n in 0..100u8 {
        bus.transmit(Frame::classic(CanId::Standard(0x200), &[n]).unwrap());
        bus.advance_us(135);
        pump(&mut adapter, &mut ring);
    }
    let id = CanId::Extended(0x1ABC_DEF0);
    let bytes: Vec<u8> = (0..64).collect();
    let classic = FrameKind::Classic { remote: false };
    let frames = [
        feedback(288),
        Frame::classic(CanId::Standard(0), &[]).unwrap(),
        // A Classic code above 8 stays beside its 8 bytes. So does an unknown code.
        Frame::new(id, classic, Some(15), &bytes[..8]).unwrap(),
        Frame::new(id, classic, None, &bytes[..8]).unwrap(),
        Frame::remote(CanId::Standard(0x7FF), 12).unwrap(),
        Frame::fd(id, &bytes, true, true).unwrap(),
        Frame::fd(CanId::Standard(0x123), &bytes[..12], false, true).unwrap(),
        feedback(-1),
        // The adapter queue holds 8 reports. The next three frames are lost there.
        feedback(1),
        feedback(2),
        feedback(3),
    ];
    for frame in frames {
        bus.transmit(frame);
        bus.advance_us(700);
    }
    pump(&mut adapter, &mut ring);
    bus.report_state(ControllerState {
        level: ErrorLevel::Passive,
        tx_errors: None,
        rx_errors: Some(135),
    });
    bus.report_bus_error(BusErrorKind::Stuff);
    bus.transmit(feedback(4));
    pump(&mut adapter, &mut ring);
    // The second adapter kept the first four frames and lost the 110 reports
    // since. It reports the loss with the next frame it can hold.
    pump(&mut counted, &mut ring);
    bus.transmit(feedback(6));
    pump(&mut adapter, &mut ring);
    pump(&mut counted, &mut ring);
    ring.ingest(Report {
        host_us: bus.now_us(),
        adapter: None,
        body: Body::TxEcho(feedback(5)),
    });
    let stats = ring.stats();
    drop(ring);

    let description = Description::parse(FEEDBACK).unwrap();
    let capture =
        BusCapture::new(adapter.info(), std::slice::from_ref(&description), recorder).unwrap();
    let written = capture.write(&path, None, |_| false).unwrap();

    let expected = drain(&mut witness);
    assert_eq!(stats.events, 120);
    let skipped = stats.events - 64;
    assert_eq!(
        expected[0].body,
        Body::Dropped {
            stage: Stage::Reader,
            count: Some(skipped)
        }
    );
    let stages: Vec<_> = expected
        .iter()
        .filter_map(|e| match e.body {
            Body::Dropped { stage, count } => Some((stage, count)),
            _ => None,
        })
        .collect();
    assert_eq!(
        stages,
        [
            (Stage::Reader, Some(skipped)),
            (Stage::Adapter, None),
            (Stage::Kernel, Some(110)),
        ]
    );
    assert_eq!(expected.len(), 65);
    assert_eq!(
        written,
        BusStats {
            events: 65,
            frames: 60,
            loss_reports: 3
        }
    );
    // The unwrapped adapter time passed 2^32.
    assert!(expected.iter().any(|e| e.adapter_us > Some(1 << 32)));

    let recording = Recording::open_buses(&path).unwrap();
    assert!(recording.streams().is_empty() && recording.seek(0).is_empty());
    let [recorded] = recording.buses() else {
        panic!("one bus");
    };
    assert_eq!(recorded.events(), expected);
    assert_eq!(recorded.info(), adapter.info());
    assert_eq!(
        (recorded.info().mode, recorded.info().clock),
        (Mode::ListenOnly, Clock::Adapter)
    );
    assert_eq!(recorded.descriptions(), [description]);
    assert_eq!(recorded.failure(), None);
    assert_eq!(recorded.seek(0), expected);
    assert!(recorded.seek(u64::MAX).is_empty());

    let bytes = fs::read(&path).unwrap();
    let summary = mcap::Summary::read(&bytes).unwrap().unwrap();
    let channel = summary.channels.values().next().unwrap();
    assert_eq!(summary.channels.len(), 1);
    assert_eq!(channel.topic, "/verlet/can/chassis");
    assert_eq!(channel.message_encoding, "protobuf");
    assert_eq!(channel.schema.as_ref().unwrap().name, "verlet.v1.CanBatch");
    assert_eq!(channel.metadata["mode"], "listen_only");

    // A reader for watch streams reports that this file has none.
    assert!(matches!(
        Recording::open(&path),
        Err(Error::Invalid("no Verlet streams"))
    ));
    // A capture never replaces a file, and a damaged file does not open.
    let again = BusCapture::new(adapter.info(), &[], ring_reader()).unwrap();
    assert!(matches!(
        again.write(&path, None, |_| false),
        Err(Error::Io(_))
    ));
    fs::write(&path, &bytes[..bytes.len() - 1]).unwrap();
    assert!(Recording::open_buses(&path).is_err());
}

/// A reader of a ring that has already closed.
fn ring_reader() -> Frames {
    ring(1).frames(Filter::all())
}

#[test]
fn replay_rebuilds_signals_with_the_stored_or_another_description() {
    let dir = tempfile::tempdir().unwrap();
    let bus = VirtualBus::new("bench", 500_000);
    let mut adapter = bus.attach(VirtualOptions::default());
    let record = |name: &str, descriptions: &[Description], adapter: &mut VirtualAdapter| {
        let mut ring = ring(64);
        let frames = ring.frames(Filter::all());
        for speed in [288, -1200, 0] {
            bus.transmit(feedback(speed));
            bus.advance_us(1_000);
        }
        bus.transmit(Frame::classic(CanId::Standard(0x123), &[1, 2]).unwrap());
        bus.transmit(Frame::classic(CanId::Standard(0x77), &[9]).unwrap());
        pump(adapter, &mut ring);
        drop(ring);
        let path = dir.path().join(name);
        let capture = BusCapture::new(adapter.info(), descriptions, frames).unwrap();
        assert_eq!(capture.write(&path, None, |_| false).unwrap().frames, 5);
        Recording::open_buses(&path).unwrap()
    };
    let description = Description::parse(FEEDBACK).unwrap();
    let speeds = |decoded: &[Decoded]| -> Vec<Value> {
        decoded
            .iter()
            .filter_map(|d| match d {
                Decoded::Record { values, .. } => Some(values[1]),
                Decoded::LengthMismatch { .. } => None,
            })
            .collect()
    };

    // The file alone reproduces the interpretation used at capture.
    let recording = record(
        "described.mcap",
        std::slice::from_ref(&description),
        &mut adapter,
    );
    let recorded = &recording.buses()[0];
    let stored = decoded(recorded.events(), recorded.descriptions());
    assert_eq!(
        speeds(&stored),
        [Value::I16(288), Value::I16(-1200), Value::I16(0)]
    );
    assert_eq!(
        stored[3],
        Decoded::LengthMismatch {
            signals: 0..1,
            actual: 2
        }
    );
    assert_eq!(stored.len(), 4);

    // Another description reads the same frames differently.
    let other = Description::parse(
        r#"
        [[message]]
        capability = "bus.motor_a.raw"
        id = 0x123
        length = 8
        fields = [
          { name = "angle", byte = 0, type = "u16", endian = "little" },
          { name = "speed", byte = 2, type = "u16", endian = "big" },
        ]
        "#,
    )
    .unwrap();
    let reread = decoded(recorded.events(), std::slice::from_ref(&other));
    assert_eq!(
        speeds(&reread),
        [Value::U16(288), Value::U16(-1200i16 as u16), Value::U16(0)]
    );

    // A capture made before the description existed becomes readable later.
    let recording = record("raw.mcap", &[], &mut adapter);
    let recorded = &recording.buses()[0];
    assert!(recorded.descriptions().is_empty());
    assert!(decoded(recorded.events(), &[]).is_empty());
    assert_eq!(decoded(recorded.events(), &[description]), stored);
}

#[test]
fn a_capture_stops_at_its_event_count_or_when_told() {
    let dir = tempfile::tempdir().unwrap();
    let bus = VirtualBus::new("bench", 500_000);
    let mut adapter = bus.attach(VirtualOptions::default());
    let mut ring = ring(1024);
    let counted = ring.frames(Filter::all());
    let stopped = ring.frames(Filter::id_mask(CanId::Standard(0x100), 0x7FF));
    for n in 0..600u16 {
        let id = CanId::Standard(0x100 + (n % 2));
        bus.transmit(Frame::classic(id, &n.to_be_bytes()).unwrap());
        bus.advance_us(200);
    }
    pump(&mut adapter, &mut ring);

    // The ring stays open. The count ends the capture.
    let path = dir.path().join("counted.mcap");
    let capture = BusCapture::new(adapter.info(), &[], counted).unwrap();
    let stats = capture
        .write(&path, NonZeroU64::new(300), |_| false)
        .unwrap();
    assert_eq!(stats.events, 300);
    let recording = Recording::open_buses(&path).unwrap();
    let events = recording.buses()[0].events();
    assert_eq!(events.len(), 300);
    assert!(
        events
            .iter()
            .enumerate()
            .all(|(n, e)| e.sequence == n as u64)
    );

    // A filtered recorder keeps the original sequences, with steps of two.
    let path = dir.path().join("stopped.mcap");
    let capture = BusCapture::new(adapter.info(), &[], stopped).unwrap();
    let stats = capture
        .write(&path, None, |stats| stats.events >= 256)
        .unwrap();
    assert_eq!(stats.events, 256);
    let recording = Recording::open_buses(&path).unwrap();
    let events = recording.buses()[0].events();
    assert!(
        events
            .iter()
            .enumerate()
            .all(|(n, e)| e.sequence == 2 * n as u64)
    );
    assert_eq!(events.len(), 256);
}
