use crate::{
    CallError, Capability, CapabilityId, CheckedWrite, Descriptor, Error, MockHandlers, MockTarget,
    Operation, ScalarType, Signature, SourceError, Value,
};
use std::sync::{
    Arc,
    atomic::{AtomicU64, AtomicUsize, Ordering::SeqCst},
};

fn id() -> CapabilityId {
    "gains".parse().unwrap()
}
fn fixture(handlers: MockHandlers) -> MockTarget {
    let mut target = MockTarget::new("test".parse().unwrap());
    let d = Descriptor::scalar(ScalarType::U64);
    target
        .add_capability(
            Capability::new(
                id(),
                vec![],
                vec![Signature::Read(d.clone()), Signature::Write(d)],
            ),
            &[Operation::Read, Operation::Write],
            handlers,
        )
        .unwrap();
    target
}

#[test]
fn fresh_baseline_reservation_and_readback_cover_all_handles() {
    let cell = Arc::new(AtomicU64::new(0));
    let read = cell.clone();
    let write = cell.clone();
    let target = fixture(
        MockHandlers::default()
            .sample(move |_| Ok(Value::U64(read.load(SeqCst))))
            .write(move |v| {
                let Value::U64(n) = v else { panic!() };
                write.store(n, SeqCst);
                Ok(())
            }),
    );
    let a = target.open().unwrap();
    let b = target.open().unwrap();
    let zero = Value::U64(0);
    let one = Value::U64(1);
    let two = Value::U64(2);
    assert_eq!(a.read(&id()).unwrap().value, zero);
    cell.store(1, SeqCst);
    assert_eq!(
        a.write_checked(&id(), &zero, two.clone()),
        Ok(CheckedWrite::Conflict(one.clone()))
    );
    assert_eq!(
        a.write_checked(&id(), &one, one.clone()),
        Ok(CheckedWrite::Unchanged)
    );
    assert_eq!(
        a.write_checked_if(&id(), &one, two.clone(), || false),
        Err(Error::WriteCancelled(id()))
    );
    assert_eq!(cell.load(SeqCst), 1);
    assert_eq!(
        a.write_checked_if(&id(), &one, two.clone(), || {
            assert_eq!(b.write(&id(), zero.clone()), Err(Error::WriteBusy(id())));
            assert_eq!(
                b.write_checked(&id(), &one, zero.clone()),
                Err(Error::WriteBusy(id()))
            );
            assert_eq!(b.read(&id()).unwrap().value, one);
            true
        }),
        Ok(CheckedWrite::Applied { readback: Ok(two) })
    );
    b.write(&id(), zero).unwrap();
    assert_eq!(cell.load(SeqCst), 0);
    assert!(!Value::F32(-0.0).identical(&Value::F32(0.0)));
}

#[test]
fn no_retries_or_loss_of_acknowledgement_on_failed_verification() {
    for which in 0..5 {
        let count = Arc::new(AtomicUsize::new(0));
        let read = count.clone();
        let write = count.clone();
        let target = fixture(
            MockHandlers::default()
                .sample(move |_| {
                    if which == 3 && read.load(SeqCst) > 0 {
                        return Err(SourceError::Disconnected);
                    }
                    Ok(Value::U64(4))
                })
                .write(move |_| {
                    write.fetch_add(1, SeqCst);
                    match which {
                        0 => Err(CallError::Rejected("locked".into())),
                        1 => Err(CallError::Failed("lost reply".into())),
                        2 => Err(CallError::Disconnected),
                        _ => Ok(()),
                    }
                }),
        );
        let session = target.open().unwrap();
        let base = Value::U64(4);
        assert_eq!(
            session.write_checked(&id(), &base, Value::Bool(true)),
            Err(Error::TypeMismatch(id()))
        );
        assert_eq!(
            session.write_checked(&id(), &base, base.clone()),
            Ok(CheckedWrite::Unchanged)
        );
        assert_eq!(count.load(SeqCst), 0);
        let result = session.write_checked(&id(), &base, Value::U64(5));
        match which {
            0 => assert_eq!(result.unwrap_err().code(), "rejected"),
            1 | 2 => assert_eq!(result.unwrap_err().code(), "outcome_unknown"),
            3 => assert_eq!(
                result,
                Ok(CheckedWrite::Applied {
                    readback: Err(Error::Source(SourceError::Disconnected))
                })
            ),
            _ => assert_eq!(result, Ok(CheckedWrite::Applied { readback: Ok(base) })),
        }
        assert_eq!(count.load(SeqCst), 1);
    }
}
