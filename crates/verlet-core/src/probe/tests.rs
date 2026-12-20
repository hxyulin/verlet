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
