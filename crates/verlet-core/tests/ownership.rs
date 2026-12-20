use std::sync::{Arc, OnceLock};

use verlet_core::{
    CapabilityId, Error, MockSignal, MockTarget, Session, SourceError, Unit, Value, WatchEvent,
};

#[test]
fn disconnect_releases_callbacks_even_when_they_capture_a_session() {
    let mut target = MockTarget::new("board".parse().unwrap());
    let id: CapabilityId = "adc.raw".parse().unwrap();
    let captured = Arc::new(OnceLock::<Session>::new());
    let weak = Arc::downgrade(&captured);
    let callback = Arc::clone(&captured);
    target
        .add_signal(MockSignal::u64(id.clone(), Unit::Count, move |_| {
            assert!(callback.get().is_some());
            42
        }))
        .unwrap();
    let session = target.open().unwrap();
    captured.set(session.clone()).unwrap();
    drop(captured);
    let mut watch = session.watch(&id, 10).unwrap();
    target.sample_due();
    target.disconnect();
    target.disconnect();
    assert!(
        weak.upgrade().is_none(),
        "closed routes still own their callbacks"
    );
    assert_eq!(session.capabilities().count(), 1);
    assert_eq!(
        session.read(&id).unwrap_err(),
        Error::Source(SourceError::Disconnected)
    );
    let Some(WatchEvent::Sample(point)) = watch.poll().unwrap() else {
        panic!("lost history")
    };
    assert_eq!(point.value, Value::U64(42));
    assert_eq!(watch.poll(), Err(Error::Source(SourceError::Disconnected)));
    assert_eq!(watch.poll(), Ok(None));
}

#[test]
fn a_blocked_read_does_not_prevent_detach_or_shutdown() {
    use std::sync::{Mutex, mpsc};
    use std::thread;
    use std::time::Duration;

    let (entered, running) = mpsc::channel();
    let (resume, paused) = mpsc::channel();
    let paused = Mutex::new(paused);
    let mut target = MockTarget::new("board".parse().unwrap());
    let id: CapabilityId = "adc.raw".parse().unwrap();
    target
        .add_signal(MockSignal::u64(id.clone(), Unit::Count, move |_| {
            entered.send(()).unwrap();
            paused.lock().unwrap().recv().unwrap();
            17
        }))
        .unwrap();
    let session = target.open().unwrap();
    let watch = session.watch(&id, 100).unwrap();
    let client = session.clone();
    let reader = thread::spawn(move || client.read(&id).unwrap().value);
    running.recv_timeout(Duration::from_secs(3)).unwrap();

    let (done, finished) = mpsc::channel();
    let cleanup = thread::spawn(move || {
        drop(watch);
        assert_eq!(target.next_due_us(), None);
        drop(target);
        done.send(()).unwrap();
    });
    finished.recv_timeout(Duration::from_secs(3)).unwrap();
    resume.send(()).unwrap();
    cleanup.join().unwrap();
    assert_eq!(reader.join().unwrap(), Value::U64(17));
    assert_eq!(
        session
            .read(&"adc.raw".parse().unwrap())
            .unwrap_err()
            .code(),
        "disconnected"
    );
}

#[test]
fn opening_a_new_snapshot_preserves_existing_routes() {
    let mut target = MockTarget::new("board".parse().unwrap());
    let first = "a".parse::<CapabilityId>().unwrap();
    let second = "b".parse::<CapabilityId>().unwrap();
    target
        .add_signal(MockSignal::u64(first.clone(), Unit::Count, |_| 11))
        .unwrap();
    let old = target.open().unwrap();
    let mut a = old.watch(&first, 10).unwrap();
    target
        .add_signal(MockSignal::u64(second.clone(), Unit::Count, |_| 22))
        .unwrap();
    let new = target.open().unwrap();
    let mut b = new.watch(&first, 10).unwrap();
    assert_eq!(
        old.read(&second).unwrap_err(),
        Error::UnknownCapability(second.clone())
    );
    assert_eq!(new.read(&second).unwrap().value, Value::U64(22));
    target.sample_due();
    let frame = a.poll().unwrap().unwrap();
    assert_eq!(b.poll().unwrap(), Some(frame));
}
