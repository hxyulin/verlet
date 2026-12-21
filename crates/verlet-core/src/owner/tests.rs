use super::*;
use crate::provider::Start;
use crate::{
    Availability, BindingId, ClockSource, Connection, Descriptor, Device, Interface, ScalarType,
    Signature, Source, Transport, WatchEvent,
};
use std::sync::{
    atomic::{AtomicUsize, Ordering::SeqCst},
    mpsc,
};
use std::thread;
use std::time::{Duration, Instant};

fn id() -> CapabilityId {
    "motor.state".parse().unwrap()
}

fn target() -> Target {
    Target {
        id: "bench".parse().unwrap(),
        connection: Connection {
            device: Device::Mock,
            interface: Interface::Virtual,
            transport: Transport::InProcess,
        },
    }
}

#[derive(Default)]
struct Counts {
    opens: AtomicUsize,
    reads: AtomicUsize,
    starts: AtomicUsize,
    stops: AtomicUsize,
    closes: AtomicUsize,
}

/// Both providers use the same open device. Only in-flight work can extend its lifetime.
struct DeviceHandle(Arc<Counts>);

impl DeviceHandle {
    fn open(counts: &Arc<Counts>) -> Arc<Self> {
        counts.opens.fetch_add(1, SeqCst);
        Arc::new(Self(Arc::clone(counts)))
    }
}

impl Drop for DeviceHandle {
    fn drop(&mut self) {
        self.0.closes.fetch_add(1, SeqCst);
    }
}

fn memory_provider(device: Arc<DeviceHandle>) -> (Binding, Plan) {
    let binding = Binding {
        id: "memory".parse::<BindingId>().unwrap(),
        operation: Operation::Read,
        source: Source::Mock,
        status: Availability::Available,
        subscription: None,
    };
    (
        binding,
        Plan::Read {
            clock: ClockSource::Host,
            sample: Arc::new(move |_| {
                device.0.reads.fetch_add(1, SeqCst);
                Ok(Value::U64(42))
            }),
        },
    )
}

fn telemetry_provider(device: Arc<DeviceHandle>, out: mpsc::Sender<Producer>) -> (Binding, Plan) {
    let route = Binding::stream("telemetry".parse().unwrap(), 100, ClockSource::Target);
    let start: Start = Arc::new(move |producer, schedule| {
        assert_eq!(schedule.rate_hz, 100);
        device.0.starts.fetch_add(1, SeqCst);
        out.send(producer).unwrap();
        let device = Arc::clone(&device);
        Ok(StreamHandle::from(move || {
            device.0.stops.fetch_add(1, SeqCst);
        }))
    });
    (route, Plan::Stream(start))
}

fn open_device(counts: &Arc<Counts>) -> (SessionOwner, mpsc::Receiver<Producer>) {
    let device = DeviceHandle::open(counts);
    let (tx, rx) = mpsc::channel();
    let routes = vec![
        memory_provider(Arc::clone(&device)),
        telemetry_provider(device, tx),
    ];
    let mut owner = SessionOwner::new(target(), Driver::Uncached(Instant::now()));
    let ty = Descriptor::scalar(ScalarType::U64);
    owner
        .register(
            Capability::new(
                id(),
                vec![],
                vec![Signature::Read(ty.clone()), Signature::Subscribe(ty)],
            ),
            routes,
        )
        .unwrap();
    (owner, rx)
}

#[test]
fn two_providers_share_one_interface_and_reopen_is_a_new_instance() {
    let counts = Arc::new(Counts::default());
    let (owner, producers) = open_device(&counts);
    let session = owner.open().unwrap();
    let mut plot = session.watch(&id(), 100).unwrap();
    let capture = owner.open().unwrap().watch(&id(), 100).unwrap();
    let tx = producers.try_recv().unwrap();
    tx.push(123, Value::U64(7)).unwrap();
    assert_eq!(session.read(&id()).unwrap().value, Value::U64(42));
    assert_eq!(counts.opens.load(SeqCst), 1);
    assert_eq!(counts.reads.load(SeqCst), 1);
    assert_eq!(counts.starts.load(SeqCst), 1);
    drop(capture);
    assert_eq!(counts.stops.load(SeqCst), 0);
    assert!(matches!(plot.poll(), Ok(Some(WatchEvent::Sample(_)))));
    drop(plot);
    assert_eq!(counts.stops.load(SeqCst), 1);
    assert_eq!(counts.closes.load(SeqCst), 0);
    assert_eq!(tx.push(124, Value::U64(8)), Err(Error::StreamClosed));

    let mut old = session.watch(&id(), 100).unwrap();
    let old_tx = producers.try_recv().unwrap();
    old_tx.push(77, Value::U64(9)).unwrap();
    drop(owner);
    assert_eq!(counts.stops.load(SeqCst), 2);
    assert_eq!(counts.closes.load(SeqCst), 1);
    let (new_owner, producers) = open_device(&counts);
    let mut new = new_owner.open().unwrap().watch(&id(), 100).unwrap();
    assert_eq!(tx.push(1, Value::U64(5)), Err(disconnected()));
    assert_eq!(old_tx.push(78, Value::U64(0)), Err(disconnected()));
    assert_eq!(session.read(&id()).unwrap_err(), disconnected());
    assert_eq!(new.poll(), Ok(None));
    assert!(matches!(old.poll(), Ok(Some(WatchEvent::Sample(_)))));
    assert_eq!(old.poll(), Err(disconnected()));
    drop(old);
    assert_eq!(counts.stops.load(SeqCst), 2);
    producers
        .try_recv()
        .unwrap()
        .fail("source stopped".into())
        .unwrap();
    assert_eq!(counts.stops.load(SeqCst), 3);
    drop(new);
    drop(new_owner);
    assert_eq!(counts.stops.load(SeqCst), 3);
    assert_eq!(counts.closes.load(SeqCst), 2);
}

fn stream_owner(start: Start) -> SessionOwner {
    let mut owner = SessionOwner::new(target(), Driver::Uncached(Instant::now()));
    let ty = Descriptor::scalar(ScalarType::U64);
    let route = Binding::stream("frames".parse().unwrap(), 100, ClockSource::Target);
    owner
        .register(
            Capability::new(id(), vec![], vec![Signature::Subscribe(ty)]),
            vec![(route, Plan::Stream(start))],
        )
        .unwrap();
    owner
}

#[test]
fn concurrent_joiners_share_setup_and_shutdown_wakes_waiters() {
    for shutdown in [false, true] {
        let (entered, running) = mpsc::channel();
        let (resume, paused) = mpsc::channel();
        let paused = Mutex::new(paused);
        let (stopped, stops) = mpsc::channel();
        let owner = stream_owner(Arc::new(move |producer, _| {
            entered.send(producer).unwrap();
            paused.lock().unwrap().recv().unwrap();
            let stopped = stopped.clone();
            Ok(StreamHandle::from(move || stopped.send(()).unwrap()))
        }));
        let session = owner.open().unwrap();
        let launch = || {
            let session = session.clone();
            thread::spawn(move || session.watch(&id(), 100))
        };
        let a = launch();
        let producer = running.recv_timeout(Duration::from_secs(3)).unwrap();
        let b = launch();
        let deadline = Instant::now() + Duration::from_secs(3);
        while session
            .shared
            .lock()
            .subscriptions
            .values()
            .next()
            .unwrap()
            .history
            .readers
            != 2
        {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        if shutdown {
            drop(owner);
            assert_eq!(b.join().unwrap().unwrap_err(), disconnected());
            assert_eq!(producer.push(1, Value::U64(7)), Err(disconnected()));
            resume.send(()).unwrap();
            assert_eq!(a.join().unwrap().unwrap_err(), disconnected());
        } else {
            producer.push(1, Value::U64(7)).unwrap();
            resume.send(()).unwrap();
            let mut first = a.join().unwrap().unwrap();
            let mut second = b.join().unwrap().unwrap();
            let frame = first.poll().unwrap().unwrap();
            assert_eq!(second.poll(), Ok(Some(frame)));
            drop(first);
            assert!(stops.try_recv().is_err());
            drop(second);
        }
        assert!(running.try_recv().is_err());
        stops.try_recv().unwrap();
        assert!(stops.try_recv().is_err());
        assert_eq!(session.shared.registry_len(), 0);
    }
}

#[test]
fn failed_start_removes_the_reservation_and_a_retry_gets_a_fresh_producer() {
    let (tx, rx) = mpsc::channel();
    let attempts = AtomicUsize::new(0);
    let owner = stream_owner(Arc::new(move |producer, _| {
        tx.send(producer).unwrap();
        if attempts.fetch_add(1, SeqCst) == 0 {
            Err(Error::Source(SourceError::Failed("setup".into())))
        } else {
            Ok(StreamHandle::from(|| {}))
        }
    }));
    let session = owner.open().unwrap();
    assert_eq!(
        session.watch(&id(), 100).unwrap_err().code(),
        "source_failed"
    );
    assert_eq!(session.shared.registry_len(), 0);
    let mut watch = session.watch(&id(), 100).unwrap();
    assert_eq!(
        rx.try_recv().unwrap().push(1, Value::U64(5)),
        Err(Error::StreamClosed)
    );
    assert_eq!(watch.poll(), Ok(None));
    rx.try_recv().unwrap().push(1, Value::U64(9)).unwrap();
    assert!(watch.poll().unwrap().is_some());
}

#[test]
fn setup_and_stop_callbacks_can_reenter_the_session() {
    let client = Arc::new(std::sync::OnceLock::<Session>::new());
    let session = Arc::clone(&client);
    let owner = stream_owner(Arc::new(move |_, _| {
        let handle = session.get().unwrap().clone();
        assert_eq!(
            handle.watch(&id(), 100).unwrap_err().code(),
            "source_failed"
        );
        Ok(StreamHandle::from(move || {
            assert_eq!(handle.shared.registry_len(), 0);
            handle.shared.check_open().unwrap();
        }))
    }));
    client.set(owner.open().unwrap()).unwrap();
    drop(owner.open().unwrap().watch(&id(), 100).unwrap());
    assert_eq!(owner.session.shared.registry_len(), 0);
}

#[test]
fn a_disconnected_start_shuts_down_the_whole_connection() {
    let owner = stream_owner(Arc::new(|_, _| Err(disconnected())));
    let session = owner.open().unwrap();
    assert_eq!(session.watch(&id(), 100).unwrap_err(), disconnected());
    assert_eq!(owner.open().unwrap_err(), disconnected());
    assert_eq!(session.shared.registry_len(), 0);
}

#[test]
fn invalid_routes_never_publish_partial_metadata_or_keep_live_plans() {
    let mut owner = SessionOwner::new(target(), Driver::Uncached(Instant::now()));
    let ty = Descriptor::scalar(ScalarType::U64);
    let capability = Capability::new(id(), vec![], vec![Signature::Read(ty)]);
    let counts = Arc::new(Counts::default());
    let route = memory_provider(DeviceHandle::open(&counts));
    let duplicate = route.clone();
    let error = owner
        .register(capability.clone(), vec![route, duplicate])
        .unwrap_err();
    assert!(matches!(error, Error::InvalidMetadata(_)));
    assert_eq!(counts.closes.load(SeqCst), 1);
    let (binding, _) = memory_provider(DeviceHandle::open(&counts));
    let wrong = Plan::Write(Arc::new(|_| Ok(())));
    assert!(owner.register(capability, vec![(binding, wrong)]).is_err());
    assert_eq!(owner.open().unwrap().capabilities().count(), 0);
}

fn polling_owner() -> SessionOwner {
    let mut board = crate::MockTarget::new("board".parse().unwrap());
    board
        .add_signal(crate::MockSignal::u64(id(), crate::Unit::Count, |us| us))
        .unwrap();
    board.into_owner()
}

fn step(owner: &SessionOwner, elapsed_ms: u64) -> MockStep {
    owner
        .session
        .shared
        .lock()
        .mock_step(Duration::from_millis(elapsed_ms))
}

fn acquire_one(owner: &SessionOwner, elapsed_ms: u64, advanced: bool) {
    let MockStep::Sample {
        claims,
        advanced: actual,
    } = step(owner, elapsed_ms)
    else {
        panic!("expected due polls after {elapsed_ms} ms");
    };
    assert_eq!(advanced, actual);
    assert_eq!(claims.len(), 1, "expected exactly one acquisition");
    owner.execute(&claims);
}

#[test]
fn virtual_deadlines_react_to_joins_removals_and_host_stalls() {
    let owner = polling_owner();
    let session = owner.open().unwrap();
    assert!(matches!(step(&owner, 500), MockStep::Idle));
    let _slow = session.watch(&id(), 10).unwrap();
    acquire_one(&owner, 0, false);
    assert!(matches!(step(&owner, 5), MockStep::Wait(t) if t == Duration::from_millis(95)));
    let mut fast = session.watch(&id(), 100).unwrap();
    acquire_one(&owner, 5, false);
    assert!(matches!(step(&owner, 5), MockStep::Wait(t) if t == Duration::from_millis(5)));
    acquire_one(&owner, 700, true);
    assert_eq!(session.read(&id()).unwrap().time_us, 10_000);
    assert!(matches!(step(&owner, 0), MockStep::Wait(t) if t == Duration::from_millis(10)));
    assert!(matches!(fast.poll(), Ok(Some(WatchEvent::Sample(s))) if s.time_us == 0));
    assert!(matches!(fast.poll(), Ok(Some(WatchEvent::Sample(s))) if s.time_us == 10_000));
    drop(fast);
    assert!(matches!(step(&owner, 0), MockStep::Wait(t) if t == Duration::from_millis(90)));
    session.shared.disconnect();
    assert!(matches!(step(&owner, 100), MockStep::Closed));
}

#[test]
fn polls_finishing_after_the_next_deadline_keep_each_reader_monotonic() {
    let owner = polling_owner();
    owner.session.shared.set_history_capacity(2);
    let session = owner.open().unwrap();
    let mut fast = session.watch(&id(), 1000).unwrap();
    let mut slow = session.watch(&id(), 1000).unwrap();
    let mut unread = session.watch(&id(), 1000).unwrap();
    let key = fast.subscription;
    // Reserve at the scheduled time and publish at a later completion time,
    // just like a blocking probe read. Keep the test independent of wall time.
    let read = |start, completion| {
        let mut state = session.shared.lock();
        let history = &mut state.subscriptions.get_mut(&key).unwrap().history;
        let slot = history.claim(start).unwrap();
        history.publish(
            slot,
            Ok(Record::Observed {
                time_us: completion,
                value: Arc::new(Value::U64(slot)),
            }),
        );
    };
    read(0, 2550);
    for watch in [&mut fast, &mut slow] {
        assert!(matches!(watch.poll(), Ok(Some(WatchEvent::Sample(s))) if s.time_us == 2550));
        assert_eq!(watch.next_due_us(), Some(1000));
    }
    read(2600, 2800);
    assert_eq!(
        fast.poll().unwrap(),
        Some(WatchEvent::Gap {
            sequence: 1,
            time_us: 2550,
            count: 1,
            reason: GapReason::LatePoll,
        })
    );
    // Evict the gap. The two lagging readers have different time bounds.
    read(3000, 3200);
    for (watch, sequence, count, time_us) in [(&mut slow, 1, 1, 2550), (&mut unread, 0, 2, 0)] {
        assert_eq!(
            watch.poll().unwrap(),
            Some(WatchEvent::Gap {
                sequence,
                time_us,
                count,
                reason: GapReason::BufferOverrun,
            })
        );
    }
    for watch in [&mut fast, &mut slow, &mut unread] {
        assert!(
            matches!(watch.poll(), Ok(Some(WatchEvent::Sample(s))) if s.sequence == 2 && s.time_us == 2800)
        );
        assert!(
            matches!(watch.poll(), Ok(Some(WatchEvent::Sample(s))) if s.sequence == 3 && s.time_us == 3200)
        );
    }
}

#[test]
fn one_claim_per_step_and_only_the_lagging_reader_overruns() {
    let owner = polling_owner();
    owner.session.shared.set_history_capacity(2);
    let mut fast = owner.open().unwrap().watch(&id(), 100).unwrap();
    let mut slow = owner.open().unwrap().watch(&id(), 100).unwrap();
    for sequence in 0..5 {
        acquire_one(&owner, 10, sequence != 0);
        assert!(matches!(fast.recv_timeout(Duration::ZERO),
            Ok(crate::Receive::Event(WatchEvent::Sample(s))) if s.sequence == sequence));
    }
    assert!(matches!(
        slow.recv_timeout(Duration::ZERO),
        Ok(crate::Receive::Event(WatchEvent::Gap {
            count: 3,
            reason: GapReason::BufferOverrun,
            ..
        }))
    ));
    drop(fast);
    drop(slow);
    assert!(matches!(step(&owner, 1000), MockStep::Idle));
    assert_eq!(owner.open().unwrap().read(&id()).unwrap().time_us, 40_000);
}

#[test]
fn scheduled_frames_share_a_clock_with_polls_and_stop_on_last_detach() {
    let mut board = crate::MockTarget::new("board".parse().unwrap());
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let ty = Descriptor::scalar(ScalarType::U64);
    board
        .add_capability(
            Capability::new(
                id(),
                vec![],
                vec![Signature::Read(ty.clone()), Signature::Subscribe(ty)],
            ),
            &[Operation::Read, Operation::Subscribe],
            crate::MockHandlers::default()
                .subscriptions([
                    Binding::poll("poll".parse().unwrap(), 100, ClockSource::Host),
                    Binding::stream("frames".parse().unwrap(), 1000, ClockSource::Target),
                ])
                .scheduled_stream("frames".parse().unwrap())
                .sample(move |us| {
                    counter.fetch_add(1, SeqCst);
                    Ok(Value::U64(us))
                }),
        )
        .unwrap();
    let owner = board.into_owner();
    let session = owner.open().unwrap();
    let frames = || {
        session
            .watch_with(
                &id(),
                &[],
                crate::WatchOptions::new(3).clock(ClockSource::Target),
            )
            .unwrap()
    };
    let mut poll = session.watch(&id(), 1).unwrap();
    let mut first = frames();
    assert_eq!(first.next_due_us(), None);
    let MockStep::Sample { claims, .. } = step(&owner, 0) else {
        panic!("expected initial samples")
    };
    assert_eq!(claims.len(), 2);
    owner.execute(&claims);
    assert_eq!(poll.poll(), first.poll());
    assert_eq!(session.read(&id()).unwrap().time_us, 0);
    assert_eq!(calls.load(SeqCst), 1);

    let mut late = frames();
    assert_eq!(session.shared.counts(), (2, 2));
    assert_eq!(late.poll(), Ok(None));
    acquire_one(&owner, 5000, true);
    assert!(
        matches!(first.poll(), Ok(Some(WatchEvent::Sample(s))) if (s.time_us, s.sequence) == (333_333, 1))
    );
    assert!(
        matches!(late.poll(), Ok(Some(WatchEvent::Sample(s))) if (s.time_us, s.sequence) == (333_333, 0))
    );
    drop(first);
    acquire_one(&owner, 334, true);
    assert!(matches!(late.poll(), Ok(Some(WatchEvent::Sample(s))) if s.time_us == 666_666));
    assert_eq!(owner.next_due_us(), Some(1_000_000));
    drop(poll);
    assert_eq!(owner.next_due_us(), Some(1_000_000));
    drop(late);
    assert!(matches!(step(&owner, 5000), MockStep::Idle));
    assert_eq!(calls.load(SeqCst), 3);
    let mut replacement = frames();
    acquire_one(&owner, 0, false);
    assert!(
        matches!(replacement.poll(), Ok(Some(WatchEvent::Sample(s))) if (s.time_us, s.sequence) == (666_666, 0))
    );
    assert_eq!(owner.next_due_us(), Some(999_999));
}
