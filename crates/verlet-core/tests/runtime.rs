use std::sync::{Mutex, mpsc};
use std::thread;
use std::time::Duration;

use verlet_core::{
    Binding, Capability, CapabilityId, ClockSource, Descriptor, Error, GapReason, MockHandlers,
    MockSignal, MockTarget, Operation, Receive, Runtime, RuntimeError, Sample, ScalarType,
    SessionState, Signature, SourceError, Unit, Value, Watch, WatchEvent,
};

const WAIT: Duration = Duration::from_secs(3);

fn signal() -> CapabilityId {
    "clock.tick".parse().unwrap()
}

fn board() -> MockTarget {
    let mut board = MockTarget::new("bench".parse().unwrap());
    board
        .add_signal(MockSignal::u64(signal(), Unit::Count, |us| us))
        .unwrap();
    board
}

fn sample(watch: &mut Watch) -> Sample {
    match watch.recv_timeout(WAIT).unwrap() {
        Receive::Event(WatchEvent::Sample(sample)) => sample,
        other => panic!("expected a sample, got {other:?}"),
    }
}

fn disconnected() -> Error {
    Error::Source(SourceError::Disconnected)
}

#[test]
fn identity_is_per_attachment_and_clients_do_not_hold_the_runtime_open() {
    let runtime = Runtime::new();
    let a = runtime.attach_mock(board()).unwrap();
    let b = runtime.attach_mock(board()).unwrap();
    let client = runtime.client();
    let other = Runtime::new();
    let foreign = other.attach_mock(board()).unwrap();
    assert_ne!(a, b);
    assert_eq!(
        client.open(foreign).unwrap_err(),
        RuntimeError::UnknownSession(foreign)
    );
    assert_eq!(other.detach(a), Err(RuntimeError::UnknownSession(a)));
    let routes = client.targets().unwrap();
    assert_eq!(routes[0].1, routes[1].1);
    assert_eq!((routes[0].0, routes[1].0), (a, b));
    assert_eq!(client.devices().unwrap().len(), 2);
    let first = client.open(a).unwrap();
    assert_eq!(first.id(), Some(a));
    assert_eq!(client.clone().open(a).unwrap().id(), first.id());
    let mut reader = first.watch(&signal(), 100).unwrap();
    assert_eq!(sample(&mut reader).time_us, 0);
    drop(reader);
    drop(first);
    drop(client);
    let client = runtime.client();
    let again = client.open(a).unwrap();
    assert_eq!(again.id(), Some(a));
    runtime.detach(a).unwrap();
    assert_eq!(again.read(&signal()).unwrap_err(), disconnected());
    assert_eq!(client.targets().unwrap().len(), 1);
    let retained = client.open(b).unwrap();
    drop(runtime);
    assert_eq!(client.sessions(), Err(RuntimeError::Stopped));
    assert_eq!(client.open(b).unwrap_err(), RuntimeError::Stopped);
    assert_eq!(retained.read(&signal()).unwrap_err(), disconnected());
    other.shutdown().unwrap();
}

#[test]
fn independent_readers_share_exact_mock_steps_and_one_can_leave() {
    let runtime = Runtime::new();
    let board = board();
    let session = board.open().unwrap();
    assert!(session.id().is_none());
    // Arrange both readers before the first claim. No scheduling race or sleep.
    let mut first = session.watch(&signal(), 100).unwrap();
    let mut second = board.open().unwrap().watch(&signal(), 100).unwrap();
    let id = runtime.attach_mock(board).unwrap();
    assert_eq!(session.id(), Some(id));
    for us in [0, 10_000, 20_000] {
        let event = sample(&mut first);
        assert_eq!(event.time_us, us);
        assert_eq!(event.value, Value::U64(us));
        assert_eq!(second.poll().unwrap(), Some(WatchEvent::Sample(event)));
    }
    drop(first);
    assert_eq!(sample(&mut second).time_us, 30_000);
    runtime.shutdown().unwrap();
}

#[test]
fn detach_rejects_work_immediately_and_retires_after_the_callback_returns() {
    let (entered, blocked) = mpsc::channel();
    let (release, rx) = mpsc::channel();
    let rx = Mutex::new(rx);
    let mut slow = MockTarget::new("bench".parse().unwrap());
    slow.add_signal(MockSignal::u64(signal(), Unit::Count, move |_| {
        entered.send(()).unwrap();
        rx.lock().unwrap().recv_timeout(WAIT).unwrap();
        42
    }))
    .unwrap();
    let runtime = Runtime::new();
    let id = runtime.attach_mock(slow).unwrap();
    let client = runtime.client();
    let mut watch = client.open(id).unwrap().watch(&signal(), 100).unwrap();
    blocked.recv_timeout(WAIT).unwrap();
    assert_eq!(watch.recv_timeout(Duration::ZERO), Ok(Receive::TimedOut));
    let sibling = runtime.attach_mock(board()).unwrap();
    let mut sibling_watch = client.open(sibling).unwrap().watch(&signal(), 100).unwrap();
    assert_eq!(sample(&mut sibling_watch).time_us, 0);
    runtime.detach(id).unwrap();
    runtime.detach(id).unwrap();
    assert_eq!(client.sessions().unwrap()[0].state, SessionState::Closing);
    assert_eq!(client.open(id).unwrap_err(), RuntimeError::Closing(id));
    assert_eq!(watch.recv_timeout(WAIT), Err(disconnected()));
    // Waiting reports a device that is still in use, then its release.
    assert_eq!(
        runtime.detach_and_wait(id, Duration::from_millis(20)),
        Ok(false)
    );
    release.send(()).unwrap();
    // The worker may retire between the send and our next lookup.
    match runtime.detach_and_wait(id, WAIT) {
        Err(RuntimeError::UnknownSession(retired)) => assert_eq!(retired, id),
        result => assert_eq!(result, Ok(true)),
    }
    assert!(client.sessions().unwrap().iter().all(|s| s.id != id));
    assert_eq!(
        client.open(id).unwrap_err(),
        RuntimeError::UnknownSession(id)
    );
    assert_eq!(watch.recv_timeout(WAIT), Ok(Receive::Closed));
    assert_eq!(sample(&mut sibling_watch).time_us, 10_000);
    runtime.shutdown().unwrap();
}

#[test]
fn timed_receive_drains_buffered_events_then_delivers_one_error() {
    let mut board = board();
    let mut watch = board.open().unwrap().watch(&signal(), 100).unwrap();
    assert_eq!(
        watch.recv_timeout(Duration::from_millis(1)),
        Ok(Receive::TimedOut)
    );
    board.sample_due();
    board.advance_us(30_000).unwrap();
    board.sample_due();
    board.disconnect();
    assert_eq!(sample(&mut watch).sequence, 0);
    assert!(matches!(
        watch.poll(),
        Ok(Some(WatchEvent::Gap {
            count: 2,
            reason: GapReason::LatePoll,
            ..
        }))
    ));
    assert_eq!(sample(&mut watch).sequence, 3);
    assert_eq!(watch.recv_timeout(WAIT), Err(disconnected()));
    assert_eq!(watch.poll(), Ok(None));
    assert_eq!(watch.recv_timeout(WAIT), Ok(Receive::Closed));
}

#[test]
fn the_last_representable_poll_is_delivered_before_closed() {
    let board = board();
    board.advance_us(u64::MAX).unwrap();
    let runtime = Runtime::new();
    let id = runtime.attach_mock(board).unwrap();
    let mut watch = runtime
        .client()
        .open(id)
        .unwrap()
        .watch(&signal(), 1)
        .unwrap();
    assert_eq!(sample(&mut watch).time_us, u64::MAX);
    assert_eq!(watch.recv_timeout(Duration::ZERO), Ok(Receive::Closed));
    runtime.shutdown().unwrap();
}

#[test]
fn external_frames_wake_all_waiters_and_a_timeout_does_not_advance_a_cursor() {
    let mut board = board();
    let frames: CapabilityId = "stream.count".parse().unwrap();
    board
        .add_capability(
            Capability::new(
                frames.clone(),
                vec![],
                vec![Signature::Subscribe(Descriptor::scalar(ScalarType::U64))],
            ),
            &[Operation::Subscribe],
            MockHandlers::default().subscriptions([Binding::stream(
                "frames".parse().unwrap(),
                100,
                ClockSource::Target,
            )]),
        )
        .unwrap();
    let runtime = Runtime::new();
    let id = runtime.attach_mock(board).unwrap();
    let session = runtime.client().open(id).unwrap();
    let mut first = session.watch(&frames, 10).unwrap();
    let second = session.watch(&frames, 10).unwrap();
    assert_eq!(
        first.recv_timeout(Duration::from_millis(1)),
        Ok(Receive::TimedOut)
    );
    let stream = runtime.mock_stream(id, &first).unwrap();
    let waits = [first, second].map(|mut watch| {
        thread::spawn(move || {
            let event = sample(&mut watch);
            assert_eq!(
                watch.recv_timeout(WAIT),
                Err(Error::Source(SourceError::Failed("end".into())))
            );
            assert_eq!(watch.recv_timeout(WAIT), Ok(Receive::Closed));
            event
        })
    });
    stream.push(42, Value::U64(7)).unwrap();
    stream.fail("end").unwrap();
    for wait in waits {
        let event = wait.join().unwrap();
        assert_eq!((event.time_us, event.sequence), (42, 0));
    }
    assert_eq!(session.read(&signal()).unwrap().time_us, 0);
    runtime.shutdown().unwrap();
}

#[test]
fn a_panicking_worker_wakes_readers_and_is_reported_by_shutdown() {
    let mut bad = MockTarget::new("bad".parse().unwrap());
    bad.add_signal(MockSignal::u64(signal(), Unit::Count, |_| {
        panic!("broken sampler")
    }))
    .unwrap();
    let runtime = Runtime::new();
    let id = runtime.attach_mock(bad).unwrap();
    let mut watch = runtime
        .client()
        .open(id)
        .unwrap()
        .watch(&signal(), 1)
        .unwrap();
    assert!(matches!(
        watch.recv_timeout(WAIT),
        Ok(Receive::Event(WatchEvent::Gap { .. }))
    ));
    assert_eq!(watch.recv_timeout(WAIT), Err(disconnected()));
    assert_eq!(runtime.shutdown(), Err(RuntimeError::WorkerPanicked(id)));
}

#[test]
fn shutdown_closes_every_session_before_waiting_for_the_first_worker() {
    let runtime = Runtime::new();
    let (started, running) = mpsc::channel();
    let (release, pending) = mpsc::channel();
    let pending = Mutex::new(pending);
    let mut slow = MockTarget::new("slow".parse().unwrap());
    slow.add_signal(MockSignal::u64(signal(), Unit::Count, move |_| {
        started.send(()).unwrap();
        pending.lock().unwrap().recv_timeout(WAIT).unwrap();
        3
    }))
    .unwrap();
    let a = runtime.attach_mock(slow).unwrap();
    let b = runtime.attach_mock(board()).unwrap();
    let _hold = runtime
        .client()
        .open(a)
        .unwrap()
        .watch(&signal(), 1)
        .unwrap();
    running.recv_timeout(WAIT).unwrap();
    let mut watch = runtime
        .client()
        .open(b)
        .unwrap()
        .watch(&signal(), 1)
        .unwrap();
    sample(&mut watch);
    let close = thread::spawn(move || runtime.shutdown());
    assert_eq!(watch.recv_timeout(WAIT), Err(disconnected()));
    release.send(()).unwrap();
    close.join().unwrap().unwrap();
}

#[test]
fn a_managed_generator_can_read_another_signal() {
    let mut board = board();
    let session = board.open().unwrap();
    let id: CapabilityId = "derived".parse().unwrap();
    board
        .add_signal(MockSignal::u64(id.clone(), Unit::Count, move |_| {
            let Value::U64(us) = session.read(&signal()).unwrap().value else {
                panic!("wrong type")
            };
            us + 1
        }))
        .unwrap();
    let runtime = Runtime::new();
    let attached = runtime.attach_mock(board).unwrap();
    let mut watch = runtime
        .client()
        .open(attached)
        .unwrap()
        .watch(&id, 10)
        .unwrap();
    assert_eq!(sample(&mut watch).value, Value::U64(1));
    runtime.shutdown().unwrap();
}

fn scheduled_board(
    sample: impl Fn(u64) -> Result<Value, SourceError> + Send + Sync + 'static,
) -> MockTarget {
    let mut target = MockTarget::new("bench".parse().unwrap());
    target
        .add_capability(
            Capability::new(
                signal(),
                vec![],
                vec![Signature::Subscribe(Descriptor::scalar(ScalarType::U64))],
            ),
            &[Operation::Subscribe],
            MockHandlers::default()
                .sample(sample)
                .subscriptions([Binding::stream(
                    "frames".parse().unwrap(),
                    1000,
                    ClockSource::Target,
                )])
                .scheduled_stream("frames".parse().unwrap()),
        )
        .unwrap();
    target
}

#[test]
fn managed_frames_recover_from_gaps_and_drain_before_a_terminal_error() {
    let board = scheduled_board(|us| match us {
        1000 => Err(SourceError::Gap("missing".into())),
        3000 => Err(SourceError::Failed("end".into())),
        _ => Ok(Value::U64(us)),
    });
    let runtime = Runtime::new();
    let id = runtime.attach_mock(board).unwrap();
    let session = runtime.client().open(id).unwrap();
    let mut watch = session.watch(&signal(), 1000).unwrap();
    assert_eq!(watch.acquisition(), verlet_core::Acquisition::Stream);
    assert_eq!(sample(&mut watch).time_us, 0);
    assert_eq!(
        watch.recv_timeout(WAIT),
        Ok(Receive::Event(WatchEvent::Gap {
            time_us: 1000,
            sequence: 1,
            count: 1,
            reason: GapReason::Source("missing".into()),
        }))
    );
    let recovered = sample(&mut watch);
    assert_eq!((recovered.time_us, recovered.sequence), (2000, 2));
    assert_eq!(
        watch.recv_timeout(WAIT),
        Err(Error::Source(SourceError::Failed("end".into())))
    );
    assert_eq!(watch.recv_timeout(WAIT), Ok(Receive::Closed));
    assert!(runtime.client().open(id).is_ok());
    runtime.shutdown().unwrap();
}

#[test]
fn scheduled_streams_keep_their_phase_on_handoff_and_exclude_manual_producers() {
    let mut board = scheduled_board(|us| Ok(Value::U64(us)));
    board.advance_us(42).unwrap();
    let mut first = board.open().unwrap().watch(&signal(), 100).unwrap();
    assert!(board.stream(&first).is_err());
    board.set_value(&signal(), Value::U64(99)).unwrap();
    board.sample_due();
    assert_eq!(sample(&mut first).value, Value::U64(99));
    board.clear_override(&signal()).unwrap();
    board.advance_us(25_000).unwrap();
    board.sample_due();
    let late = sample(&mut first);
    assert_eq!((late.time_us, late.sequence), (25_042, 1));
    assert_eq!(board.next_due_us(), Some(30_042));
    let mut second = board.open().unwrap().watch(&signal(), 100).unwrap();
    let runtime = Runtime::new();
    let id = runtime.attach_mock(board).unwrap();
    assert!(matches!(
        runtime.mock_stream(id, &first),
        Err(RuntimeError::Target(Error::InvalidMetadata(_)))
    ));
    let a = sample(&mut first);
    let b = sample(&mut second);
    assert_eq!((a.time_us, a.sequence), (30_042, 2));
    assert_eq!((b.time_us, b.sequence), (30_042, 0));
    assert_eq!(a.value, b.value);
    drop(first);
    assert_eq!(sample(&mut second).time_us, 40_042);
    runtime.shutdown().unwrap();
}

#[test]
fn scheduled_streams_terminate_on_invalid_values_and_clock_exhaustion() {
    for (value, expected) in [
        (
            Value::F32(0.0),
            Error::InvalidResult(signal(), Operation::Subscribe),
        ),
        (Value::U64(0), Error::TimeOverflow),
    ] {
        let board = scheduled_board(move |_| Ok(value.clone()));
        board.advance_us(u64::MAX).unwrap();
        let runtime = Runtime::new();
        let id = runtime.attach_mock(board).unwrap();
        let mut watch = runtime
            .client()
            .open(id)
            .unwrap()
            .watch(&signal(), 1)
            .unwrap();
        if expected == Error::TimeOverflow {
            assert_eq!(sample(&mut watch).time_us, u64::MAX);
        }
        assert_eq!(watch.recv_timeout(WAIT), Err(expected));
        assert_eq!(watch.recv_timeout(WAIT), Ok(Receive::Closed));
        runtime.shutdown().unwrap();
    }
}
