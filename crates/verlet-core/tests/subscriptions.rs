//! Shared subscriptions as seen by independent clients of one target.

use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicUsize, Ordering},
    mpsc,
};
use std::thread;
use std::time::Duration;

use verlet_core::{
    CapabilityId, Descriptor, Error, GapReason, Length, MockSignal, MockTarget, Operation, Sample,
    ScalarType, Selector, Session, SourceError, Unit, Value, Watch, WatchEvent,
};

fn id() -> CapabilityId {
    "sensor.raw".parse().unwrap()
}

fn board(signals: impl IntoIterator<Item = MockSignal>) -> MockTarget {
    let mut target = MockTarget::new("bench".parse().unwrap());
    for signal in signals {
        target.add_signal(signal).unwrap();
    }
    target
}

fn clock_signal() -> MockSignal {
    MockSignal::u64(id(), Unit::Count, |us| us)
}

fn sample(sequence: u64, time_us: u64) -> Result<Option<WatchEvent>, Error> {
    Ok(Some(WatchEvent::Sample(Sample {
        sequence,
        time_us,
        value: Value::U64(time_us),
    })))
}

fn gap(
    sequence: u64,
    time_us: u64,
    count: u64,
    reason: GapReason,
) -> Result<Option<WatchEvent>, Error> {
    Ok(Some(WatchEvent::Gap {
        sequence,
        time_us,
        count,
        reason,
    }))
}

/// Fails instead of hanging if a callback waits on a lock held by its caller.
fn within_deadline(test: impl FnOnce() + Send + 'static) {
    let (done, finished) = mpsc::channel();
    let worker = thread::spawn(move || {
        test();
        let _ = done.send(());
    });
    if finished.recv_timeout(Duration::from_secs(10)) == Err(mpsc::RecvTimeoutError::Timeout) {
        panic!("the test deadlocked");
    }
    worker.join().unwrap();
}

#[test]
fn acquisition_runs_while_neither_client_polls() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&calls);
    let mut target = board([MockSignal::u64(id(), Unit::Count, move |us| {
        count.fetch_add(1, Ordering::Relaxed);
        us
    })]);
    let mut a = target.open().unwrap().watch(&id(), 100).unwrap();
    let mut b = target.open().unwrap().watch(&id(), 100).unwrap();
    assert_eq!(a.poll(), Ok(None), "a poll must not sample");
    for _ in 0..3 {
        target.sample_due();
        target.sample_due();
        target.advance_us(10_000).unwrap();
        target.set_value(&id(), Value::U64(99)).unwrap();
        target.clear_override(&id()).unwrap();
    }
    assert_eq!(calls.load(Ordering::Relaxed), 3);
    for watch in [&mut a, &mut b] {
        for n in 0..3 {
            assert_eq!(watch.next_due_us(), Some(n * 10_000));
            assert_eq!(watch.poll(), sample(n, n * 10_000));
        }
        assert_eq!(watch.poll(), Ok(None));
    }
    assert_eq!(calls.load(Ordering::Relaxed), 3);
}

#[test]
fn late_joiners_receive_only_their_part_of_a_late_gap() {
    let mut target = board([clock_signal()]);
    let session = target.open().unwrap();
    let mut first = session.watch(&id(), 100).unwrap();
    target.sample_due();
    let mut same_instant = session.watch(&id(), 100).unwrap();
    assert_eq!(same_instant.next_due_us(), Some(10_000));
    target.advance_us(25_000).unwrap();
    let mut joined = session.watch(&id(), 100).unwrap();
    assert_eq!(joined.next_due_us(), Some(30_000));
    assert_eq!(target.next_due_us(), Some(10_000), "overdue deadline");
    target.advance_us(30_000).unwrap();
    target.sample_due();

    assert_eq!(first.poll(), sample(0, 0));
    assert_eq!(first.poll(), gap(1, 10_000, 4, GapReason::LatePoll));
    assert_eq!(first.poll(), sample(5, 55_000));
    assert_eq!(same_instant.poll(), gap(0, 10_000, 4, GapReason::LatePoll));
    assert_eq!(same_instant.poll(), sample(4, 55_000));
    assert_eq!(joined.poll(), gap(0, 30_000, 2, GapReason::LatePoll));
    assert_eq!(joined.poll(), sample(2, 55_000));
    assert_eq!(joined.poll(), Ok(None));
    assert_eq!(target.next_due_us(), Some(60_000));
}

#[test]
fn a_late_source_gap_uses_its_deadline() {
    let mut target = board([MockSignal::try_u64(id(), Unit::Count, |_| {
        Err(SourceError::Gap("no frame".into()))
    })]);
    let mut watch = target.open().unwrap().watch(&id(), 100).unwrap();
    target.advance_us(15_000).unwrap();
    target.sample_due();
    assert_eq!(watch.poll(), gap(0, 0, 1, GapReason::LatePoll));
    let source = GapReason::Source("no frame".into());
    assert_eq!(watch.poll(), gap(1, 10_000, 1, source));
}

#[test]
fn a_completed_schedule_drains_and_a_new_request_starts_another() {
    let mut target = board([clock_signal()]);
    let session = target.open().unwrap();
    target.advance_us(u64::MAX - 1_500).unwrap();
    let mut old = session.watch(&id(), 1000).unwrap();
    target.sample_due();
    target.advance_us(1_500).unwrap();
    // Slot 1 is still due, but nothing on this schedule lands at or after now.
    let mut fresh = session.watch(&id(), 1000).unwrap();
    target.sample_due();
    assert_eq!(target.next_due_us(), None);
    assert_eq!(fresh.poll(), sample(0, u64::MAX));
    assert_eq!(fresh.poll(), Ok(None));
    assert_eq!(fresh.next_due_us(), None);

    let mut again = session.watch(&id(), 1000).unwrap();
    target.sample_due();
    assert_eq!(again.poll(), sample(0, u64::MAX));
    // Completion is not a disconnect, and history outlives the driver.
    drop(target);
    assert_eq!(old.poll(), sample(0, u64::MAX - 1_500));
    assert_eq!(old.poll(), sample(1, u64::MAX));
    assert_eq!(old.poll(), Ok(None));
}

#[test]
fn a_jump_across_the_whole_clock_is_one_gap_and_one_sample() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&calls);
    let mut target = board([MockSignal::u64(id(), Unit::Count, move |us| {
        count.fetch_add(1, Ordering::Relaxed);
        us
    })]);
    let mut watch = target.open().unwrap().watch(&id(), 1000).unwrap();
    target.advance_us(u64::MAX).unwrap();
    target.sample_due();
    let last = u64::MAX / 1000;
    assert_eq!(watch.poll(), gap(0, 0, last, GapReason::LatePoll));
    assert_eq!(watch.poll(), sample(last, u64::MAX));
    assert_eq!(watch.poll(), Ok(None));
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[test]
fn an_absent_element_affects_one_reader_but_a_malformed_parent_ends_them_all() {
    let array = Descriptor::array(Descriptor::scalar(ScalarType::U64), Length::AtMost(2));
    let mut target = board([
        MockSignal::structured(id(), array, |us| {
            Ok(match us {
                0 => Value::Array(vec![Value::U64(0)]),
                2000 => Value::U64(0),
                _ => Value::Array(vec![Value::U64(us); 2]),
            })
        }),
        MockSignal::u64("sensor.other".parse().unwrap(), Unit::Count, |us| us),
    ]);
    let session = target.open().unwrap();
    let mut first = session
        .watch_selected(&id(), &[Selector::Index(0)], 1000)
        .unwrap();
    let mut second = session
        .watch_selected(&id(), &[Selector::Index(1)], 1000)
        .unwrap();
    let mut other = session
        .watch(&"sensor.other".parse().unwrap(), 1000)
        .unwrap();
    for _ in 0..3 {
        target.sample_due();
        target.advance_us(1000).unwrap();
    }
    // The failed source no longer accepts readers, so this one starts over.
    let mut retry = session
        .watch_selected(&id(), &[Selector::Index(1)], 1000)
        .unwrap();
    target.sample_due();
    assert_eq!(retry.poll(), sample(0, 3000));

    assert_eq!(first.poll(), sample(0, 0));
    let absent = GapReason::ElementAbsent { index: 1, len: 1 };
    assert_eq!(second.poll(), gap(0, 0, 1, absent));
    for watch in [&mut first, &mut second] {
        assert_eq!(watch.poll(), sample(1, 1000));
        assert_eq!(
            watch.poll(),
            Err(Error::InvalidResult(id(), Operation::Subscribe))
        );
        assert_eq!(watch.poll(), Ok(None));
        assert_eq!(watch.next_due_us(), None);
    }
    for n in 0..4 {
        assert_eq!(other.poll(), sample(n, n * 1000));
    }
}

#[test]
fn dropping_the_driver_disconnects_after_buffered_history() {
    let mut target = board([clock_signal()]);
    let session = target.open().unwrap();
    let mut watch = session.watch(&id(), 10).unwrap();
    target.sample_due();
    drop(target);
    assert_eq!(watch.poll(), sample(0, 0));
    assert_eq!(watch.poll(), Err(Error::Source(SourceError::Disconnected)));
    assert_eq!(watch.poll(), Ok(None));
    assert_eq!(
        session.watch(&id(), 10).unwrap_err(),
        Error::Source(SourceError::Disconnected)
    );
}

#[test]
fn targets_with_the_same_id_have_independent_subscriptions() {
    let mut a = board([clock_signal()]);
    let b = board([clock_signal()]);
    let mut watch_a = a.open().unwrap().watch(&id(), 10).unwrap();
    let mut watch_b = b.open().unwrap().watch(&id(), 10).unwrap();
    a.sample_due();
    assert_eq!(watch_a.poll(), sample(0, 0));
    assert_eq!(watch_b.poll(), Ok(None));
    drop(a);
    assert_eq!(watch_b.poll(), Ok(None));
    assert_eq!(b.next_due_us(), Some(0));
}

#[test]
fn a_callback_can_use_every_session_operation() {
    within_deadline(|| {
        let handle = Arc::new(OnceLock::<Session>::new());
        let joined = Arc::new(Mutex::new(Vec::<Watch>::new()));
        let (opener, watches) = (Arc::clone(&handle), Arc::clone(&joined));
        let other: CapabilityId = "sensor.other".parse().unwrap();
        let key = other.clone();
        let mut target = board([
            MockSignal::u64(id(), Unit::Count, move |us| {
                let session = opener.get().unwrap();
                assert_eq!(session.read(&key).unwrap().value, Value::U64(us));
                drop(session.watch(&key, 7).unwrap());
                let mut watch = session.watch(&id(), 100).unwrap();
                assert_eq!(watch.poll(), Ok(None));
                watches.lock().unwrap().push(watch);
                us
            }),
            MockSignal::u64(other, Unit::Count, |us| us),
        ]);
        assert!(handle.set(target.open().unwrap()).is_ok());
        let mut first = target.open().unwrap().watch(&id(), 100).unwrap();
        target.sample_due();
        target.advance_us(10_000).unwrap();
        target.sample_due();
        assert_eq!(first.poll(), sample(0, 0));
        assert_eq!(first.poll(), sample(1, 10_000));
        // Each callback ran after its own slot was claimed.
        let mut joined = joined.lock().unwrap();
        assert_eq!(joined[0].poll(), sample(0, 10_000));
        assert_eq!(joined[1].poll(), Ok(None));
        assert_eq!(joined[1].next_due_us(), Some(20_000));
    });
}

#[test]
fn other_threads_can_join_drain_and_leave_during_a_generator_call() {
    within_deadline(|| {
        let (entered, running) = mpsc::channel();
        let (resume, paused) = mpsc::channel::<()>();
        let paused = Mutex::new(paused);
        let mut target = board([MockSignal::u64(id(), Unit::Count, move |us| {
            if us == 10_000 {
                entered.send(()).unwrap();
                paused.lock().unwrap().recv().unwrap();
            }
            us
        })]);
        let session = target.open().unwrap();
        let mut capture = session.watch(&id(), 100).unwrap();
        let plot = session.watch(&id(), 100).unwrap();
        target.sample_due();
        target.advance_us(10_000).unwrap();
        let driver = thread::spawn(move || {
            target.sample_due();
            target
        });
        running.recv().unwrap();
        assert_eq!(capture.poll(), sample(0, 0));
        assert_eq!(capture.poll(), Ok(None));
        drop(plot);
        let late = session.watch(&id(), 100).unwrap();
        assert_eq!(late.next_due_us(), Some(20_000));
        resume.send(()).unwrap();
        let target = driver.join().unwrap();
        assert_eq!(capture.poll(), sample(1, 10_000));
        assert_eq!(target.next_due_us(), Some(20_000));
    });
}

#[test]
fn removing_the_last_reader_can_destroy_a_callback_that_owns_a_watch() {
    within_deadline(|| {
        let slot = Arc::new(Mutex::new(None::<Watch>));
        let owned = Arc::clone(&slot);
        let other: CapabilityId = "sensor.other".parse().unwrap();
        let mut target = board([MockSignal::u64(other.clone(), Unit::Count, |us| us)]);
        let early = target.open().unwrap();
        target
            .add_signal(MockSignal::u64(id(), Unit::Count, move |us| {
                let _ = &owned;
                us
            }))
            .unwrap();
        *slot.lock().unwrap() = Some(early.watch(&other, 10).unwrap());
        drop(slot);
        let watch = target.open().unwrap().watch(&id(), 10).unwrap();
        drop(target);
        // Last reference to the entry, whose destructor detaches the owned watch.
        drop(watch);
        assert!(early.read(&other).is_err());
    });
}

#[test]
fn interrupted_acquisitions_are_source_gaps_even_for_caught_up_readers() {
    let other: CapabilityId = "sensor.other".parse().unwrap();
    let mut target = board([
        MockSignal::u64(id(), Unit::Count, |us| {
            assert_ne!(us, 1000, "generator failure");
            us
        }),
        MockSignal::u64(other.clone(), Unit::Count, |us| us),
    ]);
    let session = target.open().unwrap();
    let mut watches = [
        session.watch(&id(), 1000).unwrap(),
        session.watch(&other, 1000).unwrap(),
    ];
    target.sample_due();
    for watch in &mut watches {
        assert_eq!(watch.poll(), sample(0, 0));
    }
    target.advance_us(1000).unwrap();
    let pass = std::panic::AssertUnwindSafe(|| target.sample_due());
    assert!(std::panic::catch_unwind(pass).is_err());
    for watch in &mut watches {
        assert_eq!(
            watch.poll(),
            gap(
                1,
                1000,
                1,
                GapReason::Source("acquisition interrupted".into())
            )
        );
        assert_eq!(watch.poll(), Ok(None));
    }
    target.advance_us(1000).unwrap();
    target.sample_due();
    for watch in &mut watches {
        assert_eq!(watch.poll(), sample(2, 2000));
    }
}
