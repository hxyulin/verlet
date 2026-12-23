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
