//! CAN observers read through a daemon by several clients.

use super::*;
use verlet_core::can::{Batch, Event, Observer, Observers, Stats};
use verlet_core::probe::SdkSignal;
use verlet_core::{Capability, Descriptor, Role, ScalarType, Signature};
use verlet_firmware::can::{CanObserver, Frame, Id};

const RING: u64 = 0x2400_1000;
const COUNTERS: u64 = 0x2400_2000;

fn observer(name: &str, capacity: u32, payload: u32, address: u64) -> Observer {
    Observer {
        id: id(name),
        instance: Some("FDCAN1".into()),
        capacity,
        payload,
        address,
    }
}

/// The RAM of a target whose firmware recorded ten frames in each observer.
fn ram() -> Vec<(u64, u32)> {
    let (ring, counters) = (CanObserver::<8, 8>::new(), CanObserver::<0, 0>::new());
    for n in 0..10u8 {
        let data = [n; 8];
        let frame = Frame::classic(Id::Standard(n.into()), &data).unwrap();
        ring.record(n.into(), &frame);
        counters.record(n.into(), &frame);
    }
    counters.report_queue_drops(3);
    let words = |base: u64, words: &[std::sync::atomic::AtomicU32]| {
        let word = |(i, w): (usize, &std::sync::atomic::AtomicU32)| {
            (base + 4 * i as u64, w.load(Ordering::Relaxed))
        };
        words.iter().enumerate().map(word).collect::<Vec<_>>()
    };
    let mut ram = words(RING, ring.simulated_words());
    ram.extend(words(COUNTERS, counters.simulated_words()));
    ram
}

fn board(probe: &str, signals: Vec<SdkSignal>, observers: Vec<Observer>) -> Attach {
    let swd = Swd {
        target: "board".parse().unwrap(),
        chip: "STM32H723VG".into(),
        probe: probe.parse().unwrap(),
        speed: SwdSpeed::Auto,
        mode: AttachMode::MemAp,
        signals,
        can: Observers::new(None, observers, vec![]),
    };
    Attach::Sdk(swd, Default::default())
}

fn overruns() -> SdkSignal {
    let count = Descriptor::scalar(ScalarType::U32);
    SdkSignal {
        capability: Capability::new(
            id("rx.overruns"),
            vec![Role::Signal],
            vec![Signature::Read(count.clone()), Signature::Subscribe(count)],
        ),
        ty: MemoryType::U32,
        address: 0x2400_0000,
        direct: false,
        mailbox: None,
        identity: None,
    }
}

fn sequences(batch: &Batch) -> Vec<u64> {
    let events = batch.events.iter();
    events
        .map(|event| match event {
            Event::Frame(frame) => {
                assert_eq!(frame.data(), [frame.sequence() as u8; 8]);
                frame.sequence()
            }
            other => panic!("{other:?}"),
        })
        .collect()
}

/// Everything but the moment of the read.
fn counters(stats: Stats) -> Stats {
    Stats {
        time_us: 0,
        ..stats
    }
}

#[test]
fn clients_share_frames_and_keep_their_own_cursors() {
    let host = Host::new(Limits::default());
    host.server.use_fake_probes_with_ram(ram());
    let (owner, other) = (host.client(), host.client());
    let observers = vec![
        observer("bus.ring", 8, 8, RING),
        observer("bus.counters", 0, 0, COUNTERS),
        observer("bus.absent", 8, 8, 0x2400_3000),
        observer("bus.flash", 8, 8, 0x0800_0000),
    ];
    let attached = owner
        .attach(
            board("1209:4853:can", vec![overruns()], observers),
            Access::User,
            false,
        )
        .unwrap();
    let a = owner.open(attached.id).unwrap();
    let b = other.open(attached.id).unwrap();
    let can = a.can().unwrap();
    assert_eq!(b.can(), Some(can));
    let ids: Vec<_> = can.observers().iter().map(|o| o.id.as_str()).collect();
    assert_eq!(ids, ["bus.absent", "bus.counters", "bus.ring"]);
    assert_eq!(can.problems().len(), 1);
    // An observer is no capability of the catalog.
    assert_eq!(a.discovery().count(), 1);

    let mut watch = a
        .watch_with(&id("rx.overruns"), &[], WatchOptions::new(100))
        .unwrap();
    let ring = id("bus.ring");
    let first = a.read_can(&ring, None, 3).unwrap();
    assert_eq!(sequences(&first), [2, 3, 4]);
    assert_eq!((first.next(), first.missed, first.more), (3, 0, true));
    let all = b.read_can(&ring, None, 256).unwrap();
    assert_eq!(sequences(&all), (2..10).collect::<Vec<_>>());
    // One copy served both, and its counters came with it.
    assert_eq!(all.stats, first.stats);
    let rest = a.read_can(&ring, Some(first.next()), 256).unwrap();
    assert_eq!(rest.events, all.events[3..]);
    let end = a.read_can(&ring, Some(rest.next()), 256).unwrap();
    assert_eq!((end.events.len(), end.more), (0, false));

    let stats = b.read_can_stats(&ring).unwrap();
    assert_eq!(counters(stats), counters(first.stats));
    assert_eq!((stats.frames, stats.bytes, stats.overwrites), (10, 80, 2));
    assert_eq!((stats.coherent, stats.last_us), (true, Some(9)));
    let only = b.read_can(&id("bus.counters"), None, 1).unwrap();
    assert!(only.events.is_empty() && !only.more);
    assert_eq!((only.stats.frames, only.stats.queue_drops), (10, 3));

    // The firmware never initialized this one.
    let absent = id("bus.absent");
    assert_eq!(code(a.read_can_stats(&absent)), "sample_gap");
    assert_eq!(code(a.read_can(&absent, None, 1)), "sample_gap");
    assert_eq!(code(a.read_can(&ring, Some(9), 1)), "sample_gap");
    for limit in [0, 257, usize::MAX] {
        assert_eq!(code(a.read_can(&ring, None, limit)), "invalid_metadata");
    }
    for unknown in ["bus.flash", "rx.overruns"] {
        assert_eq!(code(a.read_can_stats(&id(unknown))), "unknown_capability");
    }
    assert!(matches!(
        watch.recv_timeout(WAIT).unwrap(),
        Receive::Event(WatchEvent::Sample(s)) if s.value == Value::U32(0)
    ));
    owner.detach(attached.id).unwrap();
    assert_eq!(code(b.read_can(&ring, None, 1)), "disconnected");
}

#[test]
fn an_observer_alone_is_enough_and_a_bad_one_never_costs_a_signal() {
    let host = Host::new(Limits::default());
    host.server.use_fake_probes_with_ram(ram());
    let client = host.client();
    let attach = |probe: &str, signals, observers| {
        client.attach(board(probe, signals, observers), Access::User, false)
    };
    let good = observer("bus.ring", 8, 8, RING);
    let flash = observer("bus.ring", 8, 8, 0x0800_0000);
    let alone = attach("1209:4853:can-alone", vec![], vec![good.clone()]).unwrap();
    let session = client.open(alone.id).unwrap();
    assert_eq!(session.discovery().count(), 0);
    let batch = session.read_can(&good.id, None, 8).unwrap();
    assert_eq!(sequences(&batch).len(), 8);

    let refused = attach("1209:4853:can-flash", vec![], vec![flash.clone()]);
    assert_eq!(code(refused), "invalid_metadata");
    let kept = attach("1209:4853:can-kept", vec![overruns()], vec![flash]).unwrap();
    let session = client.open(kept.id).unwrap();
    assert!(session.can().unwrap().observers().is_empty());
    assert_eq!(session.can().unwrap().problems().len(), 1);
    session.read(&id("rx.overruns")).unwrap();

    // Without a probe there is nothing to observe.
    let demo = client.attach(Attach::Demo, Access::User, false).unwrap();
    let demo = client.open(demo.id).unwrap();
    assert!(demo.can().is_none());
    assert_eq!(code(demo.read_can(&good.id, None, 8)), "unknown_capability");
}
