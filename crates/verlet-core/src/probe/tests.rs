use super::*;
use crate::{WatchEvent, WatchOptions};
use probe_rs::probe::fake_probe::FakeProbe;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

const CHIP: &str = "STM32H723VG";
const RAM: u64 = 0x2400_0000;

fn selector(serial: &str) -> ProbeSelector {
    ProbeSelector(DebugProbeSelector {
        vendor_id: 0,
        product_id: 0,
        serial_number: Some(serial.into()),
        interface: None,
    })
}

fn signal(address: u64) -> F32Signal {
    F32Signal {
        id: "encoder.speed".parse().unwrap(),
        address,
        unit: Unit::RadiansPerSecond,
        max_rate_hz: Some(100),
    }
}

fn fake(name: &str, mode: AttachMode, signals: Vec<F32Signal>) -> Result<ProbeTarget, Error> {
    ProbeTarget::connect(
        "board".parse().unwrap(),
        &selector(name),
        CHIP,
        NonZeroU32::new(10000).unwrap(),
        mode,
        signals,
        || Ok(FakeProbe::with_mocked_core().into_probe()),
    )
}

#[test]
fn both_modes_supply_the_same_typed_reads_and_polls() {
    for mode in [AttachMode::MemAp, AttachMode::Debug] {
        let mut temperature = signal(RAM + 4);
        temperature.id = "board.temperature".parse().unwrap();
        temperature.max_rate_hz = None;
        let read_only = temperature.id.clone();
        let id = signal(RAM).id;
        let mut target = fake("shared", mode, vec![signal(RAM), temperature]).unwrap();
        assert_eq!(target.speed_khz(), 10000);
        let session = target.open().unwrap();
        assert_eq!(session.target().connection.transport, Transport::Swd);
        assert_eq!(session.read(&read_only).unwrap().value, Value::F32(0.0));
        assert!(matches!(
            session.watch(&read_only, 10),
            Err(Error::UnsupportedOperation(_, Operation::Subscribe))
        ));
        let reading = session.read(&id).unwrap();
        assert_eq!(reading.source, Source::Memory);
        assert_eq!(reading.clock, ClockSource::Host);
        assert_eq!(reading.descriptor.unit, Some(Unit::RadiansPerSecond));
        assert_eq!(reading.value, Value::F32(0.0));
        assert!(matches!(
            session.watch(&id, 101),
            Err(Error::InvalidRate(101))
        ));
        assert!(matches!(
            session.watch_with(&id, &[], WatchOptions::new(10).clock(ClockSource::Target)),
            Err(Error::ClockMismatch(_))
        ));
        let mut watch = target.open().unwrap().watch(&id, 1).unwrap();
        assert_eq!(watch.clock_source(), ClockSource::Host);
        assert_eq!(target.next_poll_in(), Some(Duration::ZERO));
        target.sample_due();
        let Some(WatchEvent::Sample(sample)) = watch.poll().unwrap() else {
            panic!("missing first poll")
        };
        assert_eq!(sample.value, reading.value);
        assert!(sample.time_us >= reading.time_us);
        assert!(fake("shared", mode, vec![signal(RAM)]).is_err());
        drop(target);
        assert_eq!(
            session.read(&id).unwrap_err(),
            Error::Source(SourceError::Disconnected)
        );
        assert_eq!(
            watch.poll().unwrap_err(),
            Error::Source(SourceError::Disconnected)
        );
        assert_eq!(watch.poll().unwrap(), None);
        // Both stale handles remain alive during the next open.
        drop(fake("shared", mode, vec![signal(RAM)]).unwrap());
    }
}

#[test]
fn mem_ap_skips_the_core_debug_setup_done_by_a_full_session() {
    // Only the fake is inspected here. The public RAM layout rejects DHCSR.
    for (mode, enabled) in [(AttachMode::MemAp, 0), (AttachMode::Debug, 1)] {
        let target = Registry::from_builtin_families()
            .get_target_by_name(CHIP)
            .unwrap();
        let mut link = Link::attach(
            link::Lease::reserve(&selector("control")).unwrap(),
            FakeProbe::with_mocked_core().into_probe(),
            target,
            0,
            mode,
        )
        .unwrap();
        assert_eq!(link.read_word(0xe000_edf0).unwrap() & 1, enabled);
    }
}

#[test]
fn bad_layouts_fail_before_open_and_never_fall_back() {
    let mut bad_rate = signal(RAM);
    bad_rate.max_rate_hz = Some(0);
    for layout in [
        vec![],
        vec![signal(RAM + 2)],
        vec![signal(0x0800_0000)],
        vec![signal(0x4000_0000)],
        vec![signal(0x2405_0000)],
        vec![signal(u64::MAX - 3)],
        vec![bad_rate],
        vec![signal(RAM), signal(RAM + 4)],
    ] {
        let error = ProbeTarget::connect(
            "board".parse().unwrap(),
            &selector("invalid"),
            CHIP,
            NonZeroU32::new(1000).unwrap(),
            AttachMode::Debug,
            layout,
            || panic!("invalid layout must not open the probe"),
        )
        .unwrap_err();
        assert!(matches!(
            error,
            Error::InvalidMetadata(_) | Error::DuplicateCapability(_)
        ));
    }
    let error = ProbeTarget::connect(
        "board".parse().unwrap(),
        &selector("retry"),
        CHIP,
        NonZeroU32::new(1000).unwrap(),
        AttachMode::MemAp,
        vec![signal(RAM)],
        || Err(failed("cannot open")),
    )
    .unwrap_err();
    assert_eq!(error, failed("cannot open"));
    drop(fake("retry", AttachMode::MemAp, vec![signal(0x2404_fffc)]).unwrap());
}

#[test]
fn each_read_is_fresh_and_each_shared_deadline_transfers_once() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&calls);
    let mut target = fake("counts", AttachMode::MemAp, vec![signal(RAM)]).unwrap();
    let mut counter = signal(RAM + 4);
    counter.id = "instrumented".parse().unwrap();
    let id = counter.id.clone();
    counter
        .register(&mut target.owner, move || {
            match count.fetch_add(1, Relaxed) {
                0 => Ok(0x8000_0000),
                1 => Ok(0x7fc0_0123),
                2 => Ok(2.5f32.to_bits()),
                3 => Ok(3.5f32.to_bits()),
                _ => Err(SourceError::Disconnected),
            }
        })
        .unwrap();
    let session = target.open().unwrap();
    for expected in [0x8000_0000, 0x7fc0_0123] {
        let Value::F32(value) = session.read(&id).unwrap().value else {
            panic!("expected f32")
        };
        assert_eq!(value.to_bits(), expected);
    }
    let mut first = session.watch(&id, 1).unwrap();
    target.sample_due();
    let mut second = target.open().unwrap().watch(&id, 1).unwrap();
    assert_eq!(session.shared.counts().1, 1);
    assert!(
        matches!(first.poll().unwrap(), Some(WatchEvent::Sample(s)) if s.value == Value::F32(2.5))
    );
    assert_eq!(second.poll().unwrap(), None);
    // Move the origin back one period instead of sleeping.
    session
        .shared
        .with_driver(|driver| {
            let Driver::Uncached(origin) = driver else {
                panic!("expected a host clock")
            };
            *origin -= Duration::from_secs(1);
            Ok(())
        })
        .unwrap();
    target.sample_due();
    for watch in [&mut first, &mut second] {
        assert!(
            matches!(watch.poll().unwrap(), Some(WatchEvent::Sample(s)) if s.value == Value::F32(3.5))
        );
    }
    assert_eq!(calls.load(Relaxed), 4);
    assert_eq!(
        session.read(&id).unwrap_err(),
        Error::Source(SourceError::Disconnected)
    );
    assert_eq!(
        target.open().unwrap_err(),
        Error::Source(SourceError::Disconnected)
    );
    assert_eq!(target.next_poll_in(), None);
    drop(fake("counts", AttachMode::MemAp, vec![signal(RAM)]).unwrap());
}

use crate::Receive;
use std::sync::mpsc;
use std::thread;

const WAIT: Duration = Duration::from_secs(5);

fn layout() -> ProbeLayout {
    ProbeLayout::new("board".parse().unwrap(), CHIP, vec![signal(RAM)]).unwrap()
}

fn managed(
    runtime: &Runtime,
    layout: ProbeLayout,
    serial: &str,
    mode: AttachMode,
) -> Result<SessionId, RuntimeError> {
    runtime.attach_with(
        layout,
        selector(serial),
        NonZeroU32::new(1000).unwrap(),
        mode,
        |_| Ok(FakeProbe::with_mocked_core().into_probe()),
    )
}

fn wait_for(condition: impl Fn() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(
            start.elapsed() < WAIT,
            "worker did not reach expected state"
        );
        thread::yield_now();
    }
}

#[test]
fn managed_modes_share_one_lease_with_direct_owners_and_reopen_with_new_identity() {
    let runtime = Runtime::new();
    let other = Runtime::new();
    let client = runtime.client();
    let mut previous = None;
    for mode in [AttachMode::MemAp, AttachMode::Debug] {
        let id = managed(&runtime, layout(), "managed", mode).unwrap();
        assert_ne!(previous, Some(id));
        previous = Some(id);
        let session = client.open(id).unwrap();
        let speed = signal(RAM).id;
        assert_eq!(session.read(&speed).unwrap().value, Value::F32(0.0));
        let mut reader = client.open(id).unwrap().watch(&speed, 1).unwrap();
        assert!(
            matches!(reader.recv_timeout(WAIT), Ok(Receive::Event(WatchEvent::Sample(s))) if s.value == Value::F32(0.0))
        );
        assert_eq!(
            managed(&other, layout(), "managed", mode),
            Err(RuntimeError::Target(Error::ProbeBusy))
        );
        assert_eq!(
            fake("managed", mode, vec![signal(RAM)]).unwrap_err(),
            Error::ProbeBusy
        );
        runtime.detach(id).unwrap();
        assert_eq!(
            session.read(&speed).unwrap_err(),
            Error::Source(SourceError::Disconnected)
        );
        wait_for(|| client.sessions().unwrap().is_empty());
        assert_eq!(
            client.open(id).unwrap_err(),
            RuntimeError::UnknownSession(id)
        );
        drop(fake("managed", mode, vec![signal(RAM)]).unwrap());
    }
    runtime.shutdown().unwrap();
}

#[test]
fn shutdown_during_setup_cancels_publication_and_keeps_the_lease_until_return() {
    let runtime = Runtime::new();
    let (started, entered) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    thread::scope(|scope| {
        let start = scope.spawn(|| {
            runtime.attach_with(
                layout(),
                selector("opening"),
                NonZeroU32::new(1000).unwrap(),
                AttachMode::Debug,
                move |_| {
                    started.send(()).unwrap();
                    resume.recv_timeout(WAIT).unwrap();
                    Ok(FakeProbe::with_mocked_core().into_probe())
                },
            )
        });
        entered.recv_timeout(WAIT).unwrap();
        assert!(runtime.client().sessions().unwrap().is_empty());
        let stop = scope.spawn(|| runtime.shutdown());
        assert_eq!(start.join().unwrap(), Err(RuntimeError::Stopped));
        assert_eq!(
            fake("opening", AttachMode::Debug, vec![signal(RAM)]).unwrap_err(),
            Error::ProbeBusy
        );
        release.send(()).unwrap();
        stop.join().unwrap().unwrap();
    });
    assert_eq!(
        managed(&runtime, layout(), "opening", AttachMode::Debug),
        Err(RuntimeError::Stopped)
    );
    drop(fake("opening", AttachMode::MemAp, vec![signal(RAM)]).unwrap());
}

#[test]
fn failed_setup_and_transport_loss_release_the_interface_and_require_reopening() {
    let runtime = Runtime::new();
    let speed = signal(RAM).id;
    let serial = "recover";
    let result = runtime.attach_with(
        layout(),
        selector(serial),
        NonZeroU32::new(1000).unwrap(),
        AttachMode::MemAp,
        |_| Err(failed("open failed")),
    );
    assert_eq!(result, Err(RuntimeError::Target(failed("open failed"))));
    assert!(runtime.client().sessions().unwrap().is_empty());
    let mut device = layout();
    let mut loss = signal(RAM + 4);
    loss.id = "loss".parse().unwrap();
    loss.register(&mut device.owner, || Err(SourceError::Disconnected))
        .unwrap();
    let first = managed(&runtime, device, serial, AttachMode::MemAp).unwrap();
    let old = runtime.client().open(first).unwrap();
    let mut watch = old.watch(&speed, 1).unwrap();
    assert!(matches!(
        watch.recv_timeout(WAIT),
        Ok(Receive::Event(WatchEvent::Sample(_)))
    ));
    let disconnected = Error::Source(SourceError::Disconnected);
    assert_eq!(
        old.read(&"loss".parse().unwrap()).unwrap_err(),
        disconnected
    );
    assert_eq!(watch.recv_timeout(WAIT), Err(disconnected.clone()));
    assert_eq!(watch.recv_timeout(WAIT), Ok(Receive::Closed));
    wait_for(|| runtime.client().sessions().unwrap().is_empty());
    let second = managed(&runtime, layout(), serial, AttachMode::MemAp).unwrap();
    assert_ne!(first, second);
    assert_eq!(old.read(&speed).unwrap_err(), disconnected);
    assert_eq!(
        runtime
            .client()
            .open(second)
            .unwrap()
            .read(&speed)
            .unwrap()
            .value,
        Value::F32(0.0)
    );
    runtime.shutdown().unwrap();
}

// Instrument real managed plans. The worker must release the session lock while
// a transfer is blocked so tests can enqueue, subscribe, advance or disconnect.
struct Gate {
    started: mpsc::Receiver<(&'static str, thread::ThreadId)>,
    release: mpsc::Sender<()>,
}

fn gated(runtime: &Runtime, serial: &str) -> (Session, Gate) {
    let (tx, started) = mpsc::channel();
    let (release, rx) = mpsc::channel();
    let rx = Arc::new(Mutex::new(rx));
    let mut device = layout();
    for name in ["read", "left", "right"] {
        let mut item = signal(RAM);
        item.id = name.parse().unwrap();
        let tx = tx.clone();
        let rx = Arc::clone(&rx);
        item.register(&mut device.owner, move || {
            tx.send((name, thread::current().id())).unwrap();
            rx.lock().unwrap().recv_timeout(WAIT).unwrap();
            Ok(42f32.to_bits())
        })
        .unwrap();
    }
    let id = runtime
        .attach_with(
            device,
            selector(serial),
            NonZeroU32::new(1000).unwrap(),
            AttachMode::MemAp,
            move |_| {
                tx.send(("open", thread::current().id())).unwrap();
                Ok(FakeProbe::with_mocked_core().into_probe())
            },
        )
        .unwrap();
    (
        runtime.client().open(id).unwrap(),
        Gate { started, release },
    )
}

#[test]
fn bounded_admission_and_shutdown_wake_queued_and_in_flight_callers() {
    let runtime = Runtime::new();
    let (session, gate) = gated(&runtime, "pressure");
    let read = || session.read(&"read".parse().unwrap()).map(|r| r.value);
    thread::scope(|scope| {
        let active = scope.spawn(read);
        let (_, worker) = gate.started.recv_timeout(WAIT).unwrap();
        assert_eq!(gate.started.recv_timeout(WAIT).unwrap(), ("read", worker));
        let pending: Vec<_> = (0..32).map(|_| scope.spawn(read)).collect();
        wait_for(|| session.shared.queued_reads() == 32);
        assert_eq!(read(), Err(Error::QueueFull));
        let stop = scope.spawn(|| runtime.shutdown());
        for request in pending.into_iter().chain([active]) {
            assert_eq!(
                request.join().unwrap(),
                Err(Error::Source(SourceError::Disconnected))
            );
        }
        assert!(gate.started.try_recv().is_err());
        assert_eq!(
            fake("pressure", AttachMode::MemAp, vec![signal(RAM)]).unwrap_err(),
            Error::ProbeBusy
        );
        gate.release.send(()).unwrap();
        stop.join().unwrap().unwrap();
    });
    drop(fake("pressure", AttachMode::MemAp, vec![signal(RAM)]).unwrap());
}

#[test]
fn worker_alternates_reads_and_due_polls_and_rotates_across_subscriptions() {
    let runtime = Runtime::new();
    let (session, gate) = gated(&runtime, "fairness");
    let (opened, worker) = gate.started.recv_timeout(WAIT).unwrap();
    assert_eq!(opened, "open");
    assert_ne!(worker, thread::current().id());
    let read = || session.read(&"read".parse().unwrap()).map(|r| r.value);
    thread::scope(|scope| {
        let reads: Vec<_> = (0..3).map(|_| scope.spawn(read)).collect();
        assert_eq!(gate.started.recv_timeout(WAIT).unwrap(), ("read", worker));
        wait_for(|| session.shared.queued_reads() == 2);
        let mut left = session.watch(&"left".parse().unwrap(), 1).unwrap();
        let right = session.watch(&"right".parse().unwrap(), 1).unwrap();
        for expected in ["left", "read", "right", "read", "left"] {
            session
                .shared
                .with_driver(|driver| {
                    let Driver::Uncached(origin) = driver else {
                        panic!("expected host clock")
                    };
                    *origin -= Duration::from_secs(2);
                    Ok(())
                })
                .unwrap();
            gate.release.send(()).unwrap();
            assert_eq!(gate.started.recv_timeout(WAIT).unwrap(), (expected, worker));
        }
        assert!(matches!(
            left.poll(),
            Ok(Some(WatchEvent::Gap {
                reason: crate::GapReason::LatePoll,
                ..
            }))
        ));
        assert!(matches!(left.poll(), Ok(Some(WatchEvent::Sample(s))) if s.time_us >= 2_000_000));
        for read in reads {
            assert_eq!(read.join().unwrap(), Ok(Value::F32(42.0)));
        }
        drop((left, right));
        gate.release.send(()).unwrap();
    });
    runtime.shutdown().unwrap();
}
