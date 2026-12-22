use std::{num::NonZeroUsize, time::Duration};
use verlet_can::{
    Body, BusErrorKind, BusEvent, CanId, Clock, ControllerState, Direction, ErrorLevel, Filter,
    Format, Frame, FrameReceive, Frames, Loss, LossReport, Mode, Report, Ring, Stage, Stamp,
    Unwrapper, VirtualAdapter, VirtualBus, VirtualOptions,
};

fn ring(capacity: usize) -> Ring {
    Ring::new(NonZeroUsize::new(capacity).unwrap())
}

fn frame(id: u16, byte: u8) -> Frame {
    Frame::classic(CanId::Standard(id), &[byte]).unwrap()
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

fn dropped(stage: Stage, count: Option<u64>) -> Body {
    Body::Dropped { stage, count }
}

#[test]
fn timestamps_unwrap_across_two_to_the_32() {
    let mut clock = Unwrapper::new();
    assert_eq!(clock.unwrap(0xFFFF_FF00), 0xFFFF_FF00);
    assert_eq!(clock.unwrap(0xFFFF_FFFF), 0xFFFF_FFFF);
    assert_eq!(clock.unwrap(0x0000_0010), 0x1_0000_0010);
    // A reading from before the wrap that arrives late keeps its own lap.
    assert_eq!(clock.unwrap(0xFFFF_FFF0), 0xFFFF_FFF0);
    assert_eq!(clock.unwrap(0x0000_0020), 0x1_0000_0020);
    // A quiet bus stays on the right lap through periodic counter reads.
    for quarter in 1..=8u64 {
        clock.sync((0x20 + quarter * 0x4000_0000) as u32);
    }
    assert_eq!(clock.unwrap(0x0000_0030), 0x3_0000_0030);
    // Nothing precedes time zero.
    assert_eq!(Unwrapper::new().unwrap(5), 5);
    let mut early = Unwrapper::new();
    early.unwrap(5);
    assert_eq!(early.unwrap(0xFFFF_FFFF), 0);
}

#[test]
fn a_virtual_adapter_counter_wraps_and_the_ring_unwraps_it() {
    let bus = VirtualBus::new("bench", 1_000_000);
    let start = u32::MAX - 150;
    let mut adapter = bus.attach(VirtualOptions {
        counter: Some(start),
        ..VirtualOptions::default()
    });
    assert_eq!(adapter.info().clock, Clock::Adapter);
    assert_eq!(adapter.info().mode, Mode::ListenOnly);
    let mut ring = ring(16);
    let mut frames = ring.frames(Filter::all());
    for n in 0..4 {
        bus.transmit(frame(0x100, n));
        bus.advance_us(100);
    }
    // The raw counter passes its maximum between the second and third frame.
    let raw: Vec<_> = (0..4u32).map(|n| start.wrapping_add(n * 100)).collect();
    assert!(raw[2] < raw[1]);
    pump(&mut adapter, &mut ring);
    let events = drain(&mut frames);
    let base = u64::from(start);
    for (n, event) in events.iter().enumerate() {
        let n = n as u64;
        assert_eq!(event.sequence, n);
        assert_eq!(event.host_us, n * 100);
        assert_eq!(event.adapter_us, Some(base + n * 100));
    }
    assert_eq!(events.len(), 4);

    // An adapter without a clock reports host time only.
    let mut plain = bus.attach(VirtualOptions {
        counter: None,
        ..VirtualOptions::default()
    });
    assert_eq!(plain.info().clock, Clock::Host);
    bus.transmit(frame(0x100, 9));
    assert_eq!(plain.poll().unwrap().adapter, None);
}

#[test]
fn adapter_and_kernel_loss_are_reported_in_order_and_counted_apart() {
    let bus = VirtualBus::new("bench", 1_000_000);
    let mut flagged = bus.attach(VirtualOptions {
        queue: 2,
        ..VirtualOptions::default()
    });
    let mut counted = bus.attach(VirtualOptions {
        queue: 2,
        loss: LossReport::KernelCount,
        ..VirtualOptions::default()
    });
    let (mut a, mut b) = (ring(16), ring(16));
    let (mut from_a, mut from_b) = (a.frames(Filter::all()), b.frames(Filter::all()));
    // Each queue holds frames 0 and 1 and loses 2, 3 and 4.
    for n in 0..5 {
        bus.transmit(frame(0x100, n));
    }
    pump(&mut flagged, &mut a);
    pump(&mut counted, &mut b);
    bus.transmit(frame(0x100, 5));
    pump(&mut flagged, &mut a);
    pump(&mut counted, &mut b);

    let bodies = |frames: &mut Frames| drain(frames).into_iter().map(|e| e.body).collect();
    let expect = |loss| {
        vec![
            Body::Rx(frame(0x100, 0)),
            Body::Rx(frame(0x100, 1)),
            loss,
            Body::Rx(frame(0x100, 5)),
        ]
    };
    let got: Vec<Body> = bodies(&mut from_a);
    assert_eq!(got, expect(dropped(Stage::Adapter, None)));
    let got: Vec<Body> = bodies(&mut from_b);
    assert_eq!(got, expect(dropped(Stage::Kernel, Some(3))));

    let once = Loss {
        reports: 1,
        frames: 0,
        uncounted: 1,
    };
    let stats = a.stats();
    assert_eq!((stats.events, stats.rx), (4, 3));
    assert_eq!((stats.adapter, stats.kernel), (once, Loss::default()));
    let three = Loss {
        reports: 1,
        frames: 3,
        uncounted: 0,
    };
    assert_eq!(
        (b.stats().adapter, b.stats().kernel),
        (Loss::default(), three)
    );
}

#[test]
fn a_slow_reader_loses_only_its_own_events() {
    let mut ring = ring(4);
    let mut slow = ring.frames(Filter::all());
    let mut fast = ring.frames(Filter::all());
    let mut seen = vec![];
    for n in 0..10u8 {
        ring.ingest(Report {
            host_us: u64::from(n) * 10,
            adapter: None,
            body: Body::Rx(frame(0x100, n)),
        });
        seen.extend(drain(&mut fast));
    }
    assert_eq!(seen.len(), 10);
    assert!(seen.iter().enumerate().all(|(n, e)| e.sequence == n as u64));
    assert_eq!(fast.skipped(), 0);

    // The ring kept sequences 6 to 9. The slow reader skipped 0 to 5.
    let events = drain(&mut slow);
    assert_eq!(
        events[0],
        BusEvent {
            sequence: 0,
            host_us: 50,
            adapter_us: None,
            body: dropped(Stage::Reader, Some(6)),
        }
    );
    assert_eq!(events[1..], seen[6..]);
    assert_eq!(slow.skipped(), 6);

    // The loss belongs to that reader. The bus totals do not contain it.
    let stats = ring.stats();
    assert_eq!((stats.events, stats.rx), (10, 10));
    assert_eq!(
        (stats.adapter, stats.kernel),
        (Loss::default(), Loss::default())
    );

    // A reader that keeps up afterwards sees no further loss.
    ring.ingest(Report {
        host_us: 100,
        adapter: None,
        body: Body::Rx(frame(0x100, 10)),
    });
    assert_eq!(drain(&mut slow).len(), 1);
    assert_eq!(slow.skipped(), 6);
}

#[test]
fn sequences_are_never_reused_and_host_time_never_moves_back() {
    let mut ring = ring(8);
    let mut frames = ring.frames(Filter::all());
    let times = [100, 90, 250, 250, 10];
    for (n, host_us) in times.into_iter().enumerate() {
        let sequence = ring.ingest(Report {
            host_us,
            adapter: Some(Stamp::Micros(host_us + 7)),
            body: Body::Rx(frame(0x100, n as u8)),
        });
        assert_eq!(sequence, n as u64);
    }
    // A reader that attaches now starts after everything already ingested.
    let mut late = ring.frames(Filter::all());
    assert_eq!(late.try_recv(), FrameReceive::TimedOut);
    let error = Report {
        host_us: 300,
        adapter: None,
        body: Body::BusError(BusErrorKind::Stuff),
    };
    assert_eq!(ring.ingest(error), 5);
    let events = drain(&mut frames);
    let host: Vec<_> = events.iter().map(|e| e.host_us).collect();
    assert_eq!(host, [100, 100, 250, 250, 250, 300]);
    // The adapter time is stored as reported.
    assert_eq!(events[1].adapter_us, Some(97));
    assert_eq!(drain(&mut late).len(), 1);
}

#[test]
fn a_filter_selects_frames_and_always_passes_loss_and_state() {
    let standard = frame(0x123, 1);
    let extended = Frame::classic(CanId::Extended(0x123), &[2]).unwrap();
    let other = frame(0x12F, 3);
    let far = frame(0x223, 4);
    let fd = Frame::fd(CanId::Standard(0x123), &[5], false, false).unwrap();
    let state = Body::State(ControllerState {
        level: ErrorLevel::Passive,
        tx_errors: Some(0),
        rx_errors: Some(130),
    });
    let bodies = [
        Body::Rx(standard),
        Body::Rx(extended),
        Body::Rx(other),
        Body::Rx(far),
        Body::Rx(fd),
        Body::TxEcho(standard),
        dropped(Stage::Adapter, None),
        state,
        Body::BusError(BusErrorKind::Crc),
    ];
    let always = [
        dropped(Stage::Adapter, None),
        state,
        Body::BusError(BusErrorKind::Crc),
    ];
    let pass = |filter: Filter| -> Vec<Body> {
        bodies.into_iter().filter(|b| filter.accepts(b)).collect()
    };
    let with = |frames: &[Body]| [frames, &always[..]].concat();

    assert_eq!(pass(Filter::all()), bodies);
    // The width is part of the pattern: extended 0x123 does not match.
    assert_eq!(
        pass(Filter::id_mask(CanId::Standard(0x120), 0x7F0)),
        with(&[
            Body::Rx(standard),
            Body::Rx(other),
            Body::Rx(fd),
            Body::TxEcho(standard)
        ])
    );
    assert_eq!(
        pass(Filter::id_mask(CanId::Extended(0x123), 0x1FFF_FFFF)),
        with(&[Body::Rx(extended)])
    );
    let either = Filter::id_mask(CanId::Standard(0x223), 0x7FF)
        .or_id_mask(CanId::Extended(0x123), 0x1FFF_FFFF)
        .unwrap();
    assert_eq!(pass(either), with(&[Body::Rx(extended), Body::Rx(far)]));
    assert_eq!(
        pass(Filter::all().direction(Direction::Tx)),
        with(&[Body::TxEcho(standard)])
    );
    assert_eq!(
        pass(Filter::all().format(Format::Fd).direction(Direction::Rx)),
        with(&[Body::Rx(fd)])
    );

    let mut full = Filter::all();
    for n in 0..Filter::MAX_IDS {
        full = full.or_id_mask(CanId::Standard(n as u16), 0x7FF).unwrap();
    }
    assert!(full.or_id_mask(CanId::Standard(0), 0).is_none());

    // One reader's filter leaves the other reader's view complete.
    let mut ring = ring(16);
    let mut narrow = ring.frames(Filter::id_mask(CanId::Standard(0x223), 0x7FF));
    let mut wide = ring.frames(Filter::all());
    for body in bodies {
        ring.ingest(Report {
            host_us: 0,
            adapter: None,
            body,
        });
    }
    let narrow: Vec<_> = drain(&mut narrow).into_iter().map(|e| e.sequence).collect();
    assert_eq!(narrow, [3, 6, 7, 8]);
    assert_eq!(drain(&mut wide).len(), bodies.len());
    assert_eq!(ring.stats().state.unwrap().level, ErrorLevel::Passive);
    assert_eq!((ring.stats().tx_echoes, ring.stats().bus_errors), (1, 1));
}

#[test]
fn a_reader_drains_a_closed_ring_and_wakes_across_threads() {
    let bus = VirtualBus::new("bench", 500_000);
    let mut adapter = bus.attach(VirtualOptions::default());
    let mut ring = ring(8);
    let mut frames = ring.frames(Filter::all());
    assert_eq!(
        frames.recv_timeout(Duration::from_millis(1)),
        FrameReceive::TimedOut
    );
    let reader = std::thread::spawn(move || {
        let mut events = vec![];
        loop {
            match frames.recv_timeout(Duration::from_secs(10)) {
                FrameReceive::Event(event) => events.push(event),
                FrameReceive::TimedOut => panic!("the owner is still writing"),
                FrameReceive::Closed => return events,
            }
        }
    });
    bus.report_state(ControllerState {
        level: ErrorLevel::Warning,
        tx_errors: None,
        rx_errors: Some(96),
    });
    bus.transmit(frame(0x100, 1));
    bus.report_bus_error(BusErrorKind::Form);
    pump(&mut adapter, &mut ring);
    drop(ring);
    let events = reader.join().unwrap();
    assert!(matches!(events[0].body, Body::State(s) if s.rx_errors == Some(96)));
    assert_eq!(events[1].body, Body::Rx(frame(0x100, 1)));
    assert_eq!(events[2].body, Body::BusError(BusErrorKind::Form));
    assert_eq!(events.len(), 3);

    // A dropped adapter stops receiving. The bus keeps running.
    drop(adapter);
    bus.transmit(frame(0x100, 2));
}
