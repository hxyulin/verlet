use super::*;
use verlet_core::{
    Capability, Descriptor, MockHandlers, Operation, Role, ScalarType, Signature, SourceError,
};
use verlet_daemon::CheckedWrite;
use verlet_recording::{ChangeKind, Outcome};

fn gains(kp: f32) -> Value {
    Value::Record(
        [
            ("kp".into(), Value::F32(kp)),
            ("ki".into(), Value::F32(10.)),
        ]
        .into(),
    )
}

#[test]
fn snapshots_and_permits_are_local_but_writes_are_shared() {
    let host = Host::new(Limits::default());
    let a = host.client();
    let b = host.client();
    let attached = a.attach(Attach::Tuning, Access::Private, false).unwrap();
    let x = a.open(attached.id).unwrap();
    let y = b.open_with(attached.id, attached.token).unwrap();
    let permit = a.write_permit().unwrap();
    let key = id("motor.config");
    let mut observer = y.write_journal().unwrap();
    let base = x.read_parameter(&key).unwrap();
    assert_eq!(base.value(), &gains(0.5));
    assert_eq!(base.revision(), None);
    assert_eq!(
        code(y.write_parameter_if(&base, gains(1.), None)),
        "invalid_request"
    );
    assert_eq!(
        code(y.write_checked_if(&key, &gains(0.5), gains(1.), Some(&permit))),
        "invalid_request"
    );
    assert_eq!(code(x.write(&key, gains(101.))), "type_mismatch");
    assert_eq!(code(x.write(&key, Value::Bool(false))), "type_mismatch");
    assert_eq!(
        x.write_parameter_if(&base, gains(0.5), Some(&permit))
            .unwrap(),
        CheckedWrite::Unchanged
    );
    assert_eq!(observer.poll().unwrap(), None);
    assert_eq!(
        x.write_parameter_if(&base, gains(1.), Some(&permit))
            .unwrap(),
        CheckedWrite::Applied {
            readback: Ok(gains(1.))
        }
    );
    assert_eq!(
        x.write_parameter_if(&base, gains(2.), None).unwrap(),
        CheckedWrite::Conflict(gains(1.))
    );
    permit.revoke().unwrap();
    assert_eq!(
        code(x.write_checked_if(&key, &gains(1.), gains(2.), Some(&permit))),
        "write_cancelled"
    );
    let event = observer.poll().unwrap().unwrap();
    assert_eq!(event.sequence, 0);
    let ChangeKind::Write(w) = event.kind else {
        panic!()
    };
    assert_eq!(w.outcome, Outcome::Acknowledged);
    let checked = w.checked.unwrap();
    assert_eq!(checked.before.value, gains(0.5));
    assert_eq!(checked.readback.unwrap().unwrap().value, gains(1.));
    assert_eq!(observer.poll().unwrap(), None);
    a.detach(attached.id).unwrap();
    assert_eq!(code(observer.poll()), "disconnected");
}

#[test]
fn slow_journal_readers_get_exact_loss_reports_and_return_quota() {
    let host = Host::new(Limits::default());
    let client = host.client();
    let sid = client
        .attach(Attach::Tuning, Access::User, true)
        .unwrap()
        .id;
    let session = client.open(sid).unwrap();
    let mut slow = session.write_journal().unwrap();
    let mut fast = session.write_journal().unwrap();
    let key = id("motor.config");
    for index in 0..260 {
        let _transient = session.read_parameter(&key).unwrap();
        session.write(&key, gains(1.)).unwrap();
        let event = fast.poll().unwrap().unwrap();
        assert_eq!(event.sequence, index);
        assert!(matches!(event.kind,ChangeKind::Write(w) if w.checked.is_none()));
    }
    assert_eq!(
        slow.poll().unwrap().unwrap().kind,
        ChangeKind::Missed { count: 4 }
    );
    assert_eq!(slow.poll().unwrap().unwrap().sequence, 4);
}

fn scalar_target(handlers: MockHandlers) -> MockTarget {
    let mut t = MockTarget::new("test".parse().unwrap());
    let scalar = Descriptor::scalar(ScalarType::U64);
    t.add_capability(
        Capability::new(
            id("gain"),
            vec![Role::Parameter],
            vec![Signature::Read(scalar.clone()), Signature::Write(scalar)],
        ),
        &[Operation::Read, Operation::Write],
        handlers,
    )
    .unwrap();
    t
}

#[test]
fn revoke_during_fresh_read_stops_dispatch_and_reservation_spans_clients() {
    let host = Host::new(Limits::default());
    let (started, wait) = std::sync::mpsc::channel();
    let (resume, rx) = std::sync::mpsc::channel();
    let rx = std::sync::Mutex::new(rx);
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let t = scalar_target(
        MockHandlers::default()
            .sample(move |_| {
                started.send(()).unwrap();
                rx.lock().unwrap().recv_timeout(WAIT).unwrap();
                Ok(Value::U64(1))
            })
            .write(move |_| {
                seen.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }),
    );
    let sid = host.server.attach_mock(t, Access::User).unwrap().0;
    let client = host.client();
    let session = client.open(sid).unwrap();
    let peer = host.client().open(sid).unwrap();
    let gate = client.write_permit().unwrap();
    thread::scope(|scope| {
        let pending = scope.spawn(|| {
            session.write_checked_if(&id("gain"), &Value::U64(1), Value::U64(2), Some(&gate))
        });
        wait.recv_timeout(WAIT).unwrap();
        assert_eq!(code(peer.write(&id("gain"), Value::U64(3))), "write_busy");
        gate.revoke().unwrap();
        resume.send(()).unwrap();
        assert_eq!(code(pending.join().unwrap()), "write_cancelled");
    });
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

#[test]
fn readback_failure_is_distinct_from_dispatch_failure_and_invocations_are_exact() {
    let host = Host::new(Limits::default());
    let read = AtomicUsize::new(0);
    let mut target = scalar_target(
        MockHandlers::default()
            .sample(move |_| {
                if read.fetch_add(1, Ordering::Relaxed) == 0 {
                    Ok(Value::U64(7))
                } else {
                    Err(SourceError::Gap("lost readback".into()))
                }
            })
            .write(|_| Ok(())),
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    target
        .add_capability(
            Capability::new(
                id("start"),
                vec![Role::Procedure],
                vec![Signature::Invoke {
                    input: Descriptor::scalar(ScalarType::U64),
                    output: Descriptor::invocation_id(),
                }],
            ),
            &[Operation::Invoke],
            MockHandlers::default().invoke(move |value| {
                seen.fetch_add(1, Ordering::Relaxed);
                assert_eq!(value, Value::U64(u64::MAX));
                Ok(Value::InvocationId(u64::MAX - 1))
            }),
        )
        .unwrap();
    let sid = host.server.attach_mock(target, Access::User).unwrap().0;
    let session = host.client().open(sid).unwrap();
    let mut journal = session.write_journal().unwrap();
    let result = session
        .write_checked(&id("gain"), &Value::U64(7), Value::U64(8))
        .unwrap();
    assert!(matches!(result,CheckedWrite::Applied{readback:Err(e)} if e.code()=="sample_gap"));
    let ChangeKind::Write(w) = journal.poll().unwrap().unwrap().kind else {
        panic!()
    };
    assert_eq!(
        w.checked.unwrap().readback.unwrap().unwrap_err().0,
        "sample_gap"
    );
    assert_eq!(
        code(session.invoke(&id("start"), Value::U32(0))),
        "type_mismatch"
    );
    assert_eq!(
        session.invoke(&id("start"), Value::U64(u64::MAX)).unwrap(),
        Value::InvocationId(u64::MAX - 1)
    );
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}
