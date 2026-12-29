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

fn attach_ring(host: &Host, owner: &Client, access: Access) -> verlet_daemon::Attached {
    host.server.use_fake_probes_with_ram(ram());
    let probe = format!("1209:4853:{}", verlet_daemon::Uuid::new_v4());
    owner
        .attach(
            board(&probe, vec![], vec![observer("bus.ring", 8, 8, RING)]),
            access,
            access == Access::User,
        )
        .unwrap()
}

fn recorded_frames(file: &std::path::Path) -> Vec<Event> {
    let recording =
        verlet_recording::Recording::any_from_reader(std::fs::File::open(file).unwrap()).unwrap();
    std::fs::remove_file(file).unwrap();
    let log = recording.observer().unwrap();
    assert_eq!(log.failure, None);
    log.pages()
        .iter()
        .flat_map(|(_, page)| page.events.iter().copied())
        .collect()
}

#[test]
fn kept_recording_outlives_its_client_and_stop_seals_every_frame() {
    use verlet_daemon::RecordingState;
    let host = Host::new(Limits::default());
    let owner = host.client();
    let attached = attach_ring(&host, &owner, Access::User);
    let file = recording_path();
    let ring = id("bus.ring");
    let job = owner
        .open(attached.id)
        .unwrap()
        .start_can_recording(&file, &ring)
        .unwrap();
    drop(owner);
    let reader = host.client().open(attached.id).unwrap();
    let expected = reader.read_can(&ring, None, 256).unwrap();
    assert_eq!(sequences(&expected), (2..10).collect::<Vec<_>>());
    let listed = reader.recordings().unwrap();
    assert_eq!(
        (listed[0].id, &listed[0].observer),
        (job.id, &Some(ring.clone()))
    );
    assert_eq!(
        reader.recording(job.id).unwrap().state,
        RecordingState::Running
    );
    let done = reader.stop_recording(job.id).unwrap();
    assert_eq!(done.state, RecordingState::Complete);
    assert_eq!(
        (done.stats.streams, done.stats.samples, done.stats.missing),
        (1, 8, 0)
    );
    assert_eq!(reader.stop_recording(job.id).unwrap(), done);
    assert_eq!(recorded_frames(&file), expected.events);
}

#[test]
fn an_idle_bus_adds_nothing_to_the_file() {
    let host = Host::new(Limits::default());
    let owner = host.client();
    let attached = attach_ring(&host, &owner, Access::User);
    let session = owner.open(attached.id).unwrap();
    let file = recording_path();
    let job = session.start_can_recording(&file, &id("bus.ring")).unwrap();
    // Long enough for many polls of the unchanged ring.
    std::thread::sleep(std::time::Duration::from_millis(200));
    session.stop_recording(job.id).unwrap();
    let recording =
        verlet_recording::Recording::any_from_reader(std::fs::File::open(&file).unwrap()).unwrap();
    std::fs::remove_file(file).unwrap();
    assert_eq!(recording.observer().unwrap().pages().len(), 1);
}

#[test]
fn recording_reserves_a_new_file_before_replying() {
    let host = Host::new(Limits::default());
    let owner = host.client();
    let attached = attach_ring(&host, &owner, Access::User);
    let session = owner.open(attached.id).unwrap();
    let file = recording_path();
    std::fs::write(&file, b"existing").unwrap();
    for path in [&file, &recording_path().join("missing.mcap")] {
        assert_eq!(
            code(session.start_can_recording(path, &id("bus.ring"))),
            "io_error"
        );
    }
    assert_eq!(std::fs::read(&file).unwrap(), b"existing");
    std::fs::remove_file(file).unwrap();
    assert!(session.recordings().unwrap().is_empty());
}

#[test]
fn linked_recording_ends_with_its_connection() {
    use verlet_daemon::RecordingState;
    let host = Host::new(Limits::default());
    let owner = host.client();
    let attached = attach_ring(&host, &owner, Access::User);
    let file = recording_path();
    let job = host
        .client()
        .open(attached.id)
        .unwrap()
        .record_can_connected(&file, &id("bus.ring"))
        .unwrap();
    let reader = owner.open(attached.id).unwrap();
    let deadline = Instant::now() + WAIT;
    while reader.recording(job.id).unwrap().state == RecordingState::Running {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        reader.recording(job.id).unwrap().state,
        RecordingState::Complete
    );
    assert_eq!(recorded_frames(&file).len(), 8);
}

#[test]
fn private_recording_requires_the_token_on_another_connection() {
    let host = Host::new(Limits::default());
    let (owner, other) = (host.client(), host.client());
    let attached = attach_ring(&host, &owner, Access::Private);
    let file = recording_path();
    let session = owner.open(attached.id).unwrap();
    let job = session.start_can_recording(&file, &id("bus.ring")).unwrap();
    assert_eq!(code(other.open(attached.id)), "unknown_session");
    assert!(other.sessions().unwrap().is_empty());
    let denied = recording_path();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    runtime.block_on(async {
        // The owner's first handle has no authority on this connection.
        for request in [
            pb::request::Body::StartCanRecording(pb::StartCanRecording {
                handle: 1,
                file: denied.display().to_string(),
                observer: "bus.ring".into(),
                linked: false,
            }),
            pb::request::Body::Recordings(pb::GetRecordings {
                handle: 1,
                job: None,
            }),
        ] {
            assert_eq!(code(other.forward(request).await), "invalid_request");
        }
    });
    assert!(!denied.exists());
    let reader = other.open_with(attached.id, attached.token).unwrap();
    assert_eq!(reader.recordings().unwrap()[0].id, job.id);
    reader.stop_recording(job.id).unwrap();
    assert_eq!(recorded_frames(&file).len(), 8);
}

#[test]
fn recording_counts_lost_frames_and_keeps_the_loss_event() {
    use verlet_firmware::can::wire;
    let host = Host::new(Limits::default());
    let mut words = ram();
    // Slot zero holds sequence eight. Its odd guard marks an unfinished copy.
    words[wire::HEADER_WORDS + wire::SLOT_GUARD].1 |= 1;
    host.server.use_fake_probes_with_ram(words);
    let owner = host.client();
    let attached = owner
        .attach(
            board(
                "1209:4853:can-invalid",
                vec![],
                vec![observer("bus.ring", 8, 8, RING)],
            ),
            Access::User,
            false,
        )
        .unwrap();
    let session = owner.open(attached.id).unwrap();
    let file = recording_path();
    let job = session.start_can_recording(&file, &id("bus.ring")).unwrap();
    let done = session.stop_recording(job.id).unwrap();
    assert_eq!((done.stats.samples, done.stats.missing), (7, 1));
    assert!(matches!(
        recorded_frames(&file)[6],
        Event::Lost {
            first: 8,
            count: 1,
            ..
        }
    ));
}
