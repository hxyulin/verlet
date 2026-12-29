//! What a client may rely on when it gives a device up or loses its daemon
//! connection partway through a tuning step.
use super::*;
use std::sync::{Mutex, mpsc as channel};
use verlet_core::{Capability, Descriptor, MockHandlers, Operation, Role, ScalarType, Signature};
use verlet_recording::{ChangeKind, Outcome};

#[test]
fn detach_answers_once_the_probe_can_be_attached_again() {
    let host = Host::new(Limits::default());
    host.server.use_fake_probes();
    let client = host.client();
    let mut last = None;
    for round in 0..20 {
        let attached = client
            .attach(
                swd("1209:4853:daemon-handoff", "STM32H723VG"),
                Access::User,
                true,
            )
            .unwrap_or_else(|e| panic!("round {round}: {e}"));
        assert_ne!(last, Some(attached.id));
        let session = client.open(attached.id).unwrap();
        let mut watch = session
            .watch_with(&id("drive.speed"), &[], WatchOptions::new(100))
            .unwrap();
        sample(&mut watch);
        client.detach(attached.id).unwrap();
        last = Some(attached.id);
    }
}

#[test]
fn detach_waits_for_a_transfer_in_progress() {
    let host = Host::new(Limits::default());
    let (entered, sampling) = channel::channel();
    let (release, resume) = channel::channel();
    let resume = Mutex::new(resume);
    let mut target = MockTarget::new("bench".parse().unwrap());
    target
        .add_signal(MockSignal::u64(id("ticks"), Unit::Count, move |us| {
            entered.send(()).unwrap();
            resume.lock().unwrap().recv_timeout(WAIT).unwrap();
            us
        }))
        .unwrap();
    let sid = host.server.attach_mock(target, Access::User).unwrap().0;
    let client = host.client();
    let session = client.open(sid).unwrap();
    let mut watch = session
        .watch_with(&id("ticks"), &[], WatchOptions::new(10))
        .unwrap();
    sampling.recv_timeout(WAIT).unwrap();

    let (send, detached) = channel::channel();
    let admin = client.clone();
    let pending = thread::spawn(move || send.send(admin.detach(sid)).unwrap());
    // Readers hear at once. Only the administrator waits for the device.
    assert_eq!(code(watch.recv_timeout(WAIT)), "disconnected");
    assert_eq!(
        detached.recv_timeout(Duration::from_millis(100)).err(),
        Some(channel::RecvTimeoutError::Timeout)
    );
    assert_eq!(code(client.open(sid)), "unknown_session");
    release.send(()).unwrap();
    detached.recv_timeout(WAIT).unwrap().unwrap();
    pending.join().unwrap();
}

#[test]
fn a_write_outlives_the_client_that_sent_it_and_happens_once() {
    let host = Host::new(Limits::default());
    let gain = Arc::new(AtomicU64::new(1));
    let calls = Arc::new(AtomicUsize::new(0));
    let (entered, writing) = channel::channel();
    let (release, resume) = channel::channel();
    let resume = Mutex::new(resume);
    let scalar = Descriptor::scalar(ScalarType::U64);
    let mut target = MockTarget::new("bench".parse().unwrap());
    let (read, stored, count) = (gain.clone(), gain.clone(), calls.clone());
    target
        .add_capability(
            Capability::new(
                id("gain"),
                vec![Role::Parameter],
                vec![Signature::Read(scalar.clone()), Signature::Write(scalar)],
            ),
            &[Operation::Read, Operation::Write],
            MockHandlers::default()
                .sample(move |_| Ok(Value::U64(read.load(Ordering::SeqCst))))
                .write(move |value| {
                    count.fetch_add(1, Ordering::SeqCst);
                    entered.send(()).unwrap();
                    resume.lock().unwrap().recv_timeout(WAIT).unwrap();
                    let Value::U64(n) = value else { panic!() };
                    stored.store(n, Ordering::SeqCst);
                    Ok(())
                }),
        )
        .unwrap();
    let sid = host.server.attach_mock(target, Access::User).unwrap().0;
    let peer = host.client().open(sid).unwrap();
    let mut journal = peer.write_journal().unwrap();

    let tuner = host.client();
    let session = tuner.open(sid).unwrap();
    let edit =
        thread::spawn(move || session.write_checked(&id("gain"), &Value::U64(1), Value::U64(2)));
    writing.recv_timeout(WAIT).unwrap();
    tuner.disconnect();
    // The sender cannot know the result, so it must not be told "disconnected".
    assert_eq!(code(edit.join().unwrap()), "outcome_unknown");
    assert_eq!(journal.poll().unwrap(), None);
    release.send(()).unwrap();

    let deadline = Instant::now() + WAIT;
    let entry = loop {
        if let Some(entry) = journal.poll().unwrap() {
            break entry;
        }
        assert!(Instant::now() < deadline, "the write was never recorded");
        thread::sleep(Duration::from_millis(5));
    };
    let ChangeKind::Write(write) = entry.kind else {
        panic!("{entry:?}")
    };
    assert_eq!(write.outcome, Outcome::Acknowledged);
    let checked = write.checked.unwrap();
    assert_eq!(checked.before.value, Value::U64(1));
    assert_eq!(checked.readback.unwrap().unwrap().value, Value::U64(2));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // The documented recovery: read again, then edit from what is there.
    let again = peer
        .write_checked(&id("gain"), &Value::U64(1), Value::U64(2))
        .unwrap();
    assert_eq!(again, verlet_daemon::CheckedWrite::Conflict(Value::U64(2)));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn another_recording_survives_repeated_detach_and_device_loss() {
    use verlet_daemon::RecordingState;
    let endpoint = endpoint();
    let stop = Stop::default();
    let server = Server::new(Limits {
        idle: Duration::from_millis(100),
        ..Limits::default()
    });
    let (listener, address, shutdown) = (server.clone(), endpoint.clone(), stop.clone());
    let worker = thread::spawn(move || listener.run(&address, &shutdown));
    let client = connect(&endpoint);
    assert_eq!(client.instance(), server.instance());
    let kept = client.attach(Attach::Demo, Access::User, true).unwrap().id;
    let file = recording_path();
    let job = client
        .open(kept)
        .unwrap()
        .start_recording(&file, [record_stream("sim.counter")], None)
        .unwrap();
    drop(client);

    let attach = |loss: bool| {
        if !loss {
            return connect(&endpoint)
                .attach(Attach::Demo, Access::User, true)
                .unwrap()
                .id;
        }
        let mut target = verlet_core::demo::target().unwrap();
        target
            .add_signal(MockSignal::try_u64(id("unplug"), Unit::Count, |_| {
                Err(verlet_core::SourceError::Disconnected)
            }))
            .unwrap();
        server.attach_mock(target, Access::User).unwrap().0
    };
    for (loss, stop_first) in [(false, false), (false, true), (true, false)] {
        let mut current = attach(loss);
        for _ in 0..24 {
            let path = recording_path();
            let session = connect(&endpoint).open(current).unwrap();
            let other = session
                .start_recording(&path, [record_stream("sim.counter")], None)
                .unwrap();
            assert_eq!(other.state, RecordingState::Running);
            let before = connect(&endpoint)
                .open(kept)
                .unwrap()
                .recording(job.id)
                .unwrap();
            if loss {
                assert_eq!(code(session.read(&id("unplug"))), "disconnected");
                let deadline = Instant::now() + WAIT;
                while connect(&endpoint)
                    .sessions()
                    .unwrap()
                    .iter()
                    .any(|s| s.id == current)
                {
                    assert!(Instant::now() < deadline);
                    thread::sleep(Duration::from_millis(2));
                }
            } else {
                if stop_first {
                    assert_eq!(
                        session.stop_recording(other.id).unwrap().state,
                        RecordingState::Complete
                    );
                }
                connect(&endpoint).detach(current).unwrap();
            }
            let next = attach(loss);
            assert_ne!(current, next);
            current = next;
            let observer = connect(&endpoint);
            assert_eq!(observer.instance(), server.instance());
            let survivor = observer.open(kept).unwrap();
            let deadline = Instant::now() + WAIT;
            loop {
                let after = survivor.recording(job.id).unwrap();
                assert_eq!(after.id, job.id);
                assert_eq!(after.state, RecordingState::Running);
                assert!(after.stats.samples >= before.stats.samples);
                if after.stats.samples > before.stats.samples {
                    break;
                }
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(2));
            }
            if loss {
                while session.recording(other.id).unwrap().state == RecordingState::Running {
                    assert!(Instant::now() < deadline);
                    thread::sleep(Duration::from_millis(2));
                }
                assert!(matches!(
                    session.recording(other.id).unwrap().state,
                    RecordingState::Failed(_)
                ));
            }
            std::fs::remove_file(path).unwrap();
        }
        connect(&endpoint).detach(current).unwrap();
    }
    let client = connect(&endpoint);
    client.open(kept).unwrap().stop_recording(job.id).unwrap();
    client.detach(kept).unwrap();
    stop.request();
    worker.join().unwrap().unwrap();
    std::fs::remove_file(file).unwrap();
}

#[test]
fn a_panicking_sampler_retires_only_its_session() {
    let host = Host::new(Limits::default());
    let client = host.client();
    let kept = client.attach(Attach::Demo, Access::User, true).unwrap().id;
    let mut bad = MockTarget::new("broken".parse().unwrap());
    bad.add_signal(MockSignal::u64(id("ticks"), Unit::Count, |_| {
        panic!("sampler failed")
    }))
    .unwrap();
    let lost = host.server.attach_mock(bad, Access::User).unwrap().0;
    let _watch = client
        .open(lost)
        .unwrap()
        .watch_with(&id("ticks"), &[], WatchOptions::new(100))
        .unwrap();
    let deadline = Instant::now() + WAIT;
    while client.sessions().unwrap().iter().any(|s| s.id == lost) {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(2));
    }
    client.open(kept).unwrap().read(&id("sim.counter")).unwrap();
}
