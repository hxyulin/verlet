use super::*;
use crate::{ClockSource, Descriptor, MemoryType, Role, Source, Unit, WatchEvent, WatchOptions};
use probe_rs::probe::fake_probe::FakeProbe;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

const CHIP: &str = "STM32H723VG";
const RAM: u64 = 0x2400_0000;

fn selector(serial: &str) -> ProbeSelector {
    ProbeSelector {
        vendor_id: 0,
        product_id: 0,
        serial_number: Some(serial.into()),
        interface: None,
    }
}

// Older builds name the shared probe lock with the driver's spelling.
#[test]
fn a_selector_reads_and_prints_like_the_driver() {
    for text in [
        "1366:0101",
        "1366:0101:",
        "1366:0101:  ",
        "1366:0101:000A",
        "0d28:0204-3:ab:cd-ef",
        "D28:204-",
        "d28:204-:x",
        "+1:2",
        "1:2-+3",
        "1:2-256",
        "1:2--1",
        "1:2-3-4",
        "10000:1",
        "1:10000",
        "-1:2",
        " 1:2",
        "0x1:2",
        "g:1",
        "1:",
        ":1",
        "1",
        "",
    ] {
        let ours = text.parse::<ProbeSelector>().ok();
        let driver = text.parse::<DebugProbeSelector>().ok();
        assert_eq!(
            ours.as_ref().map(ToString::to_string),
            driver.as_ref().map(ToString::to_string),
            "{text:?}"
        );
        assert_eq!(ours.as_ref().map(ProbeSelector::driver), driver, "{text:?}");
        assert_eq!(ours, driver.map(ProbeSelector::from), "{text:?}");
    }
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
        let second = session.watch(&id, 1).unwrap();
        let before = session.probe_diagnostics().unwrap();
        assert_eq!(before.mode, mode);
        assert_eq!(before.speed_khz, 10000);
        assert_eq!(
            before.requested,
            SwdSpeed::Khz(NonZeroU32::new(10000).unwrap())
        );
        assert!(!before.batch_active);
        assert_eq!(before.sources.len(), 1);
        assert_eq!(before.sources[0].samples, 0);
        assert_eq!(watch.clock_source(), ClockSource::Host);
        assert_eq!(target.next_poll_in(), Some(Duration::ZERO));
        target.sample_due();
        let Some(WatchEvent::Sample(sample)) = watch.poll().unwrap() else {
            panic!("missing first poll")
        };
        assert_eq!(sample.value, reading.value);
        let stats = session.probe_diagnostics().unwrap();
        assert_eq!(stats.sources.len(), 1);
        assert_eq!(stats.sources[0].capability, id);
        assert_eq!(stats.sources[0].samples, 1);
        assert_eq!(stats.sources[0].missed, 0);
        drop(second);
        assert!(sample.time_us >= reading.time_us);
        assert!(fake("shared", mode, vec![signal(RAM)]).is_err());
        drop(target);
        assert!(session.probe_diagnostics().is_none());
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
        let mut memory = link.open().unwrap();
        assert_eq!(memory.read_word(0xe000_edf0).unwrap() & 1, enabled);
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
    MemorySignal::from(counter)
        .register(&mut target.owner.session, move |_| {
            match count.fetch_add(1, Relaxed) {
                0 => Ok(0x8000_0000),
                1 => Ok(0x7fc0_0123),
                2 => Ok(2.5f32.to_bits()),
                3 => Ok(3.5f32.to_bits()),
                _ => Err(SourceError::Disconnected),
            }
            .map(|bits| Value::F32(f32::from_bits(bits)))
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
    MemorySignal::from(loss)
        .register(&mut device.owner.session, |_| {
            Err(SourceError::Disconnected)
        })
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
        MemorySignal::from(item)
            .register(&mut device.owner.session, move |_| {
                tx.send((name, thread::current().id())).unwrap();
                rx.lock().unwrap().recv_timeout(WAIT).unwrap();
                Ok(Value::F32(42.0))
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

#[cfg(feature = "elf")]
#[test]
fn elf_words_use_the_manual_reader_and_shared_polling_in_both_modes() {
    use crate::elf::{ElfIndex, SymbolQuery};
    let index = ElfIndex::from_bytes(include_bytes!("../../tests/fixtures/elf/app.elf")).unwrap();
    let root = index
        .resolve(SymbolQuery::Qualified("app::control::GIMBAL"))
        .unwrap();
    let leaf = index
        .resolve_leaf(
            root.id,
            &[
                Selector::Field("motors".into()),
                Selector::Index(1),
                Selector::Field("current".into()),
            ],
        )
        .unwrap();
    let id = signal(RAM).id;
    let runtime = Runtime::new();
    for mode in [AttachMode::MemAp, AttachMode::Debug] {
        let manual = fake("manual-reference", mode, vec![signal(RAM + 12)]).unwrap();
        let expected = manual.open().unwrap().read(&id).unwrap().value;
        let layout = ProbeMemory::new(CHIP)
            .unwrap()
            .bind_elf(
                "board".parse().unwrap(),
                id.clone(),
                &leaf,
                None,
                None,
                Some(10),
            )
            .unwrap();
        let session = managed(&runtime, layout, "elf-derived", mode).unwrap();
        let client = runtime.client();
        let reader = client.open(session).unwrap();
        let result = reader.read(&id).unwrap();
        assert_eq!(result.descriptor.unit, None);
        let (Value::F32(actual), Value::F32(expected)) = (&result.value, expected) else {
            panic!()
        };
        assert_eq!(actual.to_bits(), expected.to_bits());
        let mut first = reader.watch(&id, 10).unwrap();
        let second = client.open(session).unwrap().watch(&id, 10).unwrap();
        assert_eq!(first.subscription, second.subscription);
        assert!(
            matches!(first.recv_timeout(WAIT).unwrap(),Receive::Event(WatchEvent::Sample(s)) if s.value==result.value)
        );
        runtime.detach(session).unwrap();
    }
    runtime.shutdown().unwrap();
}

#[cfg(feature = "elf")]
#[test]
fn elf_preflight_rejects_invalid_words_and_mismatches_before_open() {
    use crate::elf::{ElfIndex, SymbolQuery};
    let index = ElfIndex::from_bytes(include_bytes!("../../tests/fixtures/elf/app.elf")).unwrap();
    let id = signal(RAM).id;
    let plan = |name, build: Option<&[u8]>, rate| {
        let root = index.resolve(SymbolQuery::Qualified(name)).unwrap();
        let leaf = index.resolve_leaf(root.id, &[])?;
        ProbeMemory::new(CHIP).unwrap().bind_elf(
            "board".parse().unwrap(),
            id.clone(),
            &leaf,
            build,
            Some(Unit::Count),
            rate,
        )
    };
    for (name, build, rate, code) in [
        ("reading", Some(&b"wrong"[..]), None, "artifact_mismatch"),
        ("calibration", None, None, "outside_ram"),
        ("alias", None, None, "missing_debug_info"),
        ("reading", None, Some(1001), "invalid_rate"),
    ] {
        assert_eq!(plan(name, build, rate).unwrap_err().code(), code);
    }
    let layout = plan("reading", index.artifact().build_id.as_deref(), None).unwrap();
    layout.validate_request(&id, &[], None).unwrap();
    assert!(
        layout
            .validate_request(&id, &[], Some(WatchOptions::new(1)))
            .is_err()
    );
    let runtime = Runtime::new();
    let session = managed(&runtime, layout, "elf-unit", AttachMode::MemAp).unwrap();
    assert_eq!(
        runtime
            .client()
            .open(session)
            .unwrap()
            .read(&id)
            .unwrap()
            .descriptor
            .unit,
        Some(Unit::Count)
    );
    runtime.shutdown().unwrap();
}

#[test]
fn subword_reads_decode_only_the_selected_little_endian_lanes() {
    let ram = ProbeMemory::new(CHIP).unwrap().ram;
    for (offset, ty, expected) in [
        (0, MemoryType::U8, Value::U8(1)),
        (1, MemoryType::I8, Value::I8(-1)),
        (2, MemoryType::U16, Value::U16(0x8002)),
        (0, MemoryType::I16, Value::I16(-255)),
        (0, MemoryType::U32, Value::U32(0x8002_ff01)),
        (0, MemoryType::I32, Value::I32(0x8002_ff01u32 as i32)),
        (0, MemoryType::Bool, Value::Bool(true)),
        (0, MemoryType::F32, Value::F32(f32::from_bits(0x8002_ff01))),
    ] {
        let read = MemoryRead::at(RAM + offset, ty);
        let actual = ram
            .sample(&read, |address| {
                assert_eq!(address, RAM);
                Ok(0x8002_ff01)
            })
            .unwrap();
        assert_eq!(actual, expected);
        assert!(Descriptor::scalar(ty.into()).accepts(&actual));
        assert!(!Descriptor::scalar(crate::ScalarType::U64).accepts(&actual));
    }
    let end = MemoryRead::at(0x2404_ffff, MemoryType::Bool);
    assert_eq!(
        ram.sample(&end, |address| {
            assert_eq!(address, 0x2404_fffc);
            Ok(0)
        }),
        Ok(Value::Bool(false))
    );
    assert_eq!(
        ram.sample(&end, |_| Ok(2 << 24)),
        Err(SourceError::Gap("invalid_bool".into()))
    );
}

#[test]
fn pointer_chains_are_fresh_and_invalid_addresses_never_reach_the_port() {
    let ram = ProbeMemory::new(CHIP).unwrap().ram;
    let read = MemoryRead::at(RAM + 4, MemoryType::I16)
        .offset(-4)
        .unwrap()
        .dereference(4)
        .dereference(-2);
    for destination in [RAM + 32, RAM + 80] {
        let mut calls = Vec::new();
        let result = ram.sample(&read, |address| {
            calls.push(address);
            Ok(match calls.len() {
                1 => RAM as u32 + 4,
                2 => destination as u32,
                3 => 0xfffe_0000,
                _ => panic!("unexpected transfer"),
            })
        });
        assert_eq!(calls, [RAM, RAM + 8, destination - 4]);
        assert_eq!(result, Ok(Value::I16(-2)));
    }
    for (value, reason) in [
        (0, "null_pointer"),
        (u32::MAX, "address_overflow"),
        (0x0800_0000, "invalid_pointer_address"),
        (RAM as u32 + 1, "invalid_pointer_address"),
    ] {
        let mut calls = 0;
        assert_eq!(
            ram.sample(&read, |_| {
                calls += 1;
                Ok(value)
            }),
            Err(SourceError::Gap(reason.into()))
        );
        assert_eq!(calls, 1);
    }
    for (value, reason) in [
        (1, "address_overflow"),
        (0xe000_edf0, "invalid_scalar_address"),
        (RAM as u32 + 3, "invalid_scalar_address"),
    ] {
        let mut values = [RAM as u32, value].into_iter();
        assert_eq!(
            ram.sample(&read, |_| Ok(values.next().unwrap())),
            Err(SourceError::Gap(reason.into()))
        );
    }
    assert!(MemoryRead::at(0, MemoryType::I8).offset(-1).is_err());
    assert!(
        MemoryRead::at(u32::MAX.into(), MemoryType::Bool)
            .offset(1)
            .is_err()
    );
}

#[cfg(feature = "elf")]
#[test]
fn one_owned_session_mixes_elf_manual_atomic_and_dynamic_reads() {
    use crate::elf::{ElfIndex, SymbolQuery};
    let index = ElfIndex::from_bytes(include_bytes!("../../tests/fixtures/elf/app.elf")).unwrap();
    let resolve = |name: &[u8], ty| {
        let root = index.resolve(SymbolQuery::Linkage(name)).unwrap();
        index.resolve_read(root.id, &[], None, ty).unwrap()
    };
    let runtime = Runtime::new();
    for mode in [AttachMode::MemAp, AttachMode::Debug] {
        let signals = [
            ("counter", resolve(b"C_COUNTER", None)),
            ("delta", resolve(b"delta", None)),
            ("ready", resolve(b"ready", None)),
            (
                "mirror",
                resolve(b"verlet.yaw.error", Some(MemoryType::F32)),
            ),
            ("manual", MemoryRead::at(RAM + 3, MemoryType::U8)),
            ("ptr", MemoryRead::at(RAM, MemoryType::I32).dereference(4)),
        ]
        .into_iter()
        .map(|(name, read)| MemorySignal {
            id: name.parse().unwrap(),
            read,
            unit: None,
            max_rate_hz: Some(10),
        })
        .collect();
        let layout = ProbeMemory::new(CHIP)
            .unwrap()
            .layout("board".parse().unwrap(), signals)
            .unwrap();
        let id = managed(&runtime, layout, "mixed", mode).unwrap();
        let session = runtime.client().open(id).unwrap();
        let second = runtime.client().open(id).unwrap();
        let mut ptr = session.watch(&"ptr".parse().unwrap(), 10).unwrap();
        let mut counter = second.watch(&"counter".parse().unwrap(), 10).unwrap();
        assert!(
            matches!(ptr.recv_timeout(WAIT).unwrap(), Receive::Event(WatchEvent::Gap{reason:crate::GapReason::Source(s),..}) if s == "null_pointer")
        );
        assert!(
            matches!(counter.recv_timeout(WAIT).unwrap(), Receive::Event(WatchEvent::Sample(s)) if s.value == Value::U32(0))
        );
        for (name, expected) in [
            ("delta", Value::I16(0)),
            ("ready", Value::Bool(false)),
            ("mirror", Value::F32(0.0)),
            ("manual", Value::U8(0)),
        ] {
            assert_eq!(
                session.read(&name.parse().unwrap()).unwrap().value,
                expected
            );
        }
        runtime.detach(id).unwrap();
    }
    runtime.shutdown().unwrap();
}

#[test]
fn automatic_speed_only_retries_unsupported_clocks() {
    assert_eq!(AttachMode::default(), AttachMode::MemAp);
    for max in [10_000, 4_000, 2_000, 1_000, 400] {
        let mut tried = Vec::new();
        let actual = SwdSpeed::Auto
            .configure(|k| {
                tried.push(k);
                if k <= max {
                    Ok(k)
                } else {
                    Err(DebugProbeError::UnsupportedSpeed(k))
                }
            })
            .unwrap();
        assert_eq!(actual, max.min(4000));
        assert_eq!(
            tried,
            [4000, 2000, 1000, 400]
                .into_iter()
                .filter(|k| *k >= actual)
                .collect::<Vec<_>>()
        );
        let requested = SwdSpeed::Khz(NonZeroU32::new(max).unwrap());
        let mut calls = 0;
        assert!(
            requested
                .configure(|k| {
                    calls += 1;
                    assert_eq!(k, max);
                    Err(DebugProbeError::UnsupportedSpeed(k))
                })
                .is_err()
        );
        assert_eq!(calls, 1);
        assert_eq!(requested.configure(|k| Ok(k - 1)).unwrap(), max - 1);
    }
    let mut attempts = 0;
    assert!(
        SwdSpeed::Auto
            .configure(|_| {
                attempts += 1;
                Err(DebugProbeError::NotAttached)
            })
            .is_err()
    );
    assert_eq!(attempts, 1);
    assert!(matches!(
        layout().connect(
            &selector("overflow"),
            NonZeroU32::MAX,
            AttachMode::MemAp,
            || panic!("invalid speed must not open the probe"),
            &|| false
        ),
        Err(Error::InvalidMetadata(_))
    ));
}

#[test]
fn appending_to_a_managed_probe_keeps_old_readers_and_snapshots() {
    for mode in [AttachMode::MemAp, AttachMode::Debug] {
        let runtime = Runtime::new();
        let id = runtime
            .attach_with(layout(), selector("publish"), SwdSpeed::Auto, mode, |_| {
                Ok(FakeProbe::with_mocked_core().into_probe())
            })
            .unwrap();
        let old = runtime.client().open(id).unwrap();
        assert_eq!(old.probe_speed_khz(), Some(4000));
        let mut watch = old.watch(&signal(RAM).id, 50).unwrap();
        // The worker reports missed host deadlines before the next sample.
        // Every sequence number must still be accounted for across the append.
        let next = |watch: &mut crate::Watch, mut expected| {
            let mut event = watch.recv_timeout(WAIT).unwrap();
            if let Receive::Event(WatchEvent::Gap {
                sequence,
                count,
                reason: crate::GapReason::LatePoll,
                ..
            }) = event
            {
                assert_eq!(sequence, expected);
                expected += count;
                event = watch.recv_timeout(WAIT).unwrap();
            }
            let Receive::Event(WatchEvent::Sample(sample)) = event else {
                panic!("{event:?}");
            };
            assert_eq!(sample.sequence, expected);
            sample.sequence
        };
        let seq = next(&mut watch, 0);
        let mut extra = MemorySignal::from(signal(RAM + 4));
        extra.id = "new".parse().unwrap();
        let mut bad = extra.clone();
        bad.id = "bad".parse().unwrap();
        bad.max_rate_hz = Some(0);
        assert!(
            runtime
                .add_probe_signals(id, vec![extra.clone(), bad])
                .is_err()
        );
        assert!(
            runtime
                .add_probe_signals(id, vec![extra.clone(), extra.clone()])
                .is_err()
        );
        assert_eq!(runtime.client().open(id).unwrap().capabilities().count(), 1);
        let new = runtime.add_probe_signal(id, extra.clone()).unwrap();
        assert_eq!(new.id(), old.id());
        assert_eq!(new.read(&extra.id).unwrap().value, Value::F32(0.0));
        assert!(matches!(
            old.read(&extra.id),
            Err(Error::UnknownCapability(_))
        ));
        assert_eq!(
            runtime
                .add_probe_signal(id, extra.clone())
                .unwrap()
                .capabilities()
                .count(),
            2
        );
        extra.read.address += 4;
        assert!(matches!(
            runtime.add_probe_signal(id, extra.clone()),
            Err(RuntimeError::Target(Error::DuplicateCapability(_)))
        ));
        extra.id = "invalid".parse().unwrap();
        extra.read.address += 1;
        assert!(runtime.add_probe_signal(id, extra.clone()).is_err());
        assert_eq!(runtime.client().open(id).unwrap().capabilities().count(), 2);
        next(&mut watch, seq + 1);
        runtime.detach(id).unwrap();
        assert!(runtime.add_probe_signal(id, extra).is_err());
        runtime.shutdown().unwrap();
    }
}

#[test]
fn concurrent_probe_additions_publish_both_routes() {
    let runtime = Runtime::new();
    let id = managed(&runtime, layout(), "concurrent", AttachMode::MemAp).unwrap();
    let add = |name: &str| {
        let mut extra = MemorySignal::from(signal(RAM + 4));
        extra.id = name.parse().unwrap();
        runtime.add_probe_signal(id, extra).unwrap();
    };
    std::thread::scope(|scope| {
        scope.spawn(|| add("left"));
        scope.spawn(|| add("right"));
    });
    let session = runtime.client().open(id).unwrap();
    assert_eq!(session.capabilities().count(), 3);
    for name in ["left", "right"] {
        assert_eq!(
            session.read(&name.parse().unwrap()).unwrap().value,
            Value::F32(0.0)
        );
    }
    runtime.shutdown().unwrap();
}

#[cfg(feature = "elf")]
#[test]
fn sdk_mirrors_expose_only_the_declared_runtime_subset() {
    let elf = crate::elf::ElfIndex::from_bytes(include_bytes!(
        "../../../verlet-firmware/tests/fixtures/motor.elf"
    ))
    .unwrap();
    let entries = elf.firmware().unwrap();
    assert_eq!(entries.len(), 5);
    let kp = &entries[1];
    assert!(kp.declaration().signature(Operation::Write).is_some());
    let mirror = kp.mirror().unwrap();
    assert!(elf.resolve_edit(mirror.symbol, &mirror.path).is_err());
    let layout = ProbeMemory::new(CHIP)
        .unwrap()
        .layout_entries(
            "board".parse().unwrap(),
            entries.iter().filter_map(|e| e.probe_entry()).collect(),
        )
        .unwrap();
    assert_eq!(layout.discovery().count(), 3);
    let (cap, routes) = layout.discovery().next().unwrap();
    assert_eq!(cap.id, kp.declaration().id);
    assert_eq!(cap.roles, [Role::Parameter, Role::Signal]);
    assert!(cap.signature(Operation::Write).is_none());
    assert_eq!(routes.len(), 1);
    assert!(layout.validate_request(&cap.id, &[], None).is_ok());
    assert!(
        layout
            .validate_request(&cap.id, &[], Some(WatchOptions::new(10)))
            .is_err()
    );
    let (speed, _) = layout.discovery().last().unwrap();
    assert_eq!(
        speed
            .signature(Operation::Subscribe)
            .unwrap()
            .output()
            .unwrap()
            .unit,
        Some(Unit::RadiansPerSecond)
    );
}

#[test]
fn debug_ram_requires_direct_disjoint_writable_scalars() {
    let edit = |name: &str, read| {
        MemorySignal {
            id: name.parse().unwrap(),
            read,
            unit: None,
            max_rate_hz: None,
        }
        .into_debug_parameter()
    };
    let layout = |entries| {
        ProbeMemory::new(CHIP)
            .unwrap()
            .layout_entries("board".parse().unwrap(), entries)
    };
    for address in [0x0800_0000, 0x4000_0000, RAM + 1] {
        assert!(layout(vec![edit("bad", MemoryRead::at(address, MemoryType::U32))]).is_err());
    }
    let word = MemoryRead::at(RAM, MemoryType::F32);
    assert!(layout(vec![edit("chain", word.clone().dereference(0))]).is_err());
    assert!(
        layout(vec![
            edit("gain", word),
            edit("alias", MemoryRead::at(RAM + 1, MemoryType::I8))
        ])
        .is_err()
    );
}

#[cfg(feature = "mock")]
#[test]
fn debug_ram_edits_preserve_neighbors_and_journal_real_readback() {
    use crate::{CheckedWrite, WriteEvent};
    for mode in [AttachMode::MemAp, AttachMode::Debug] {
        let runtime = Runtime::new();
        let fields = [
            (
                "lo",
                RAM,
                MemoryType::Bool,
                Value::Bool(false),
                Value::Bool(true),
            ),
            ("mid", RAM + 1, MemoryType::I8, Value::I8(0), Value::I8(-2)),
            (
                "hi",
                RAM + 2,
                MemoryType::U16,
                Value::U16(0),
                Value::U16(0x1234),
            ),
            (
                "gain",
                RAM + 4,
                MemoryType::F32,
                Value::F32(0.),
                Value::F32(-1.5),
            ),
            (
                "small",
                RAM + 8,
                MemoryType::U8,
                Value::U8(0),
                Value::U8(255),
            ),
            (
                "signed",
                RAM + 10,
                MemoryType::I16,
                Value::I16(0),
                Value::I16(-32768),
            ),
            (
                "count",
                RAM + 12,
                MemoryType::U32,
                Value::U32(0),
                Value::U32(u32::MAX),
            ),
            (
                "delta",
                RAM + 16,
                MemoryType::I32,
                Value::I32(0),
                Value::I32(i32::MIN),
            ),
        ];
        let mut entries: Vec<_> = fields
            .iter()
            .map(|(name, address, ty, _, _)| {
                MemorySignal {
                    id: name.parse().unwrap(),
                    read: MemoryRead::at(*address, *ty),
                    unit: None,
                    max_rate_hz: Some(100),
                }
                .into_debug_parameter()
            })
            .collect();
        entries.push(
            MemorySignal {
                id: "word".parse().unwrap(),
                read: MemoryRead::at(RAM, MemoryType::U32),
                unit: None,
                max_rate_hz: None,
            }
            .into(),
        );
        let layout = ProbeMemory::new(CHIP)
            .unwrap()
            .layout_entries("board".parse().unwrap(), entries)
            .unwrap();
        let sid = runtime
            .attach_mock_probe(layout, selector("ram-edits"), SwdSpeed::Auto, mode)
            .unwrap();
        let session = runtime.client().open(sid).unwrap();
        let mut log = session.write_journal();
        for (name, _, _, before, after) in fields {
            let id = name.parse().unwrap();
            assert!(session.write(&id, after.clone()).is_err());
            assert!(
                matches!(session.write_checked(&id, &before, after.clone()), Ok(CheckedWrite::Applied {readback: Ok(v)}) if v == after)
            );
            assert_eq!(
                session.write_checked(&id, &before, after.clone()).unwrap(),
                CheckedWrite::Conflict(after.clone())
            );
            assert_eq!(
                session.write_checked(&id, &after, after.clone()).unwrap(),
                CheckedWrite::Unchanged
            );
            let Some(WriteEvent::Write { observation, .. }) = log.poll() else {
                panic!()
            };
            assert_eq!(observation.binding.as_str(), "debug-ram");
            let evidence = observation.checked.as_ref().unwrap();
            assert_eq!(evidence.before.value, before);
            assert_eq!(
                evidence.readback.as_ref().unwrap().as_ref().unwrap().value,
                after
            );
            assert!(log.poll().is_none());
        }
        let word = "word".parse().unwrap();
        assert_eq!(session.read(&word).unwrap().value, Value::U32(0x1234_fe01));
        assert!(
            session
                .write_checked(&word, &Value::U32(0), Value::U32(1))
                .is_err()
        );
        assert!(
            session
                .write_checked(
                    &"gain".parse().unwrap(),
                    &Value::F32(-1.5),
                    Value::F32(f32::NAN)
                )
                .is_err()
        );
        runtime.shutdown().unwrap();
    }
}

#[test]
fn guarded_layout_checks_every_tag_and_forbids_pointer_and_write_routes() {
    use crate::Tag;
    let read = |address, ty, tag| {
        MemoryRead::at(RAM, MemoryType::F32).guarded_by(MemoryGuard { address, ty, tag })
    };
    assert!(read(RAM + 1, MemoryType::U16, Tag::Is(1)).is_err());
    assert!(read(RAM, MemoryType::I8, Tag::Is(255)).is_err());
    assert!(read(RAM, MemoryType::F32, Tag::Except(vec![])).is_err());
    let chip = ProbeMemory::new(CHIP).unwrap();
    assert!(!chip.accepts(&read(0x0800_0000, MemoryType::U8, Tag::Is(1)).unwrap()));
    let read = read(RAM + 4, MemoryType::U32, Tag::Is(1)).unwrap();
    assert!(chip.accepts(&read));
    assert!(!chip.accepts(&read.clone().dereference(0)));
    let entry = MemorySignal {
        id: "payload".parse().unwrap(),
        read,
        unit: None,
        max_rate_hz: None,
    }
    .into_debug_parameter();
    assert!(
        chip.layout_entries("board".parse().unwrap(), vec![entry])
            .is_err()
    );
}

mod recovery;
