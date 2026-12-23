//! Runs host writes through the firmware exchange behind a mock target, and
//! checks that each firmware outcome arrives as the host's matching result.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU32, Ordering::Relaxed},
};

use verlet_core::{
    CallError, Capability, CapabilityId, CheckedWrite, Descriptor, MockHandlers, MockTarget,
    Operation, Role, ScalarType, Session, Signature, Value, WriteEvent,
};
use verlet_firmware::{
    Parameter, Reader,
    exchange::{Client, Control, Exchange, Reply, Request},
};

/// The transport and control halves, called from the mock's write handler.
struct Firmware {
    client: Client<'static, 2>,
    control: Control<'static, 1, 2>,
    next_id: u32,
    last: Option<Reply>,
}

struct Bench {
    target: MockTarget,
    session: Session,
    id: CapabilityId,
    firmware: Arc<Mutex<Firmware>>,
    kp: Reader<'static, f32>,
    /// How far behind the active revision the next request's expectation is.
    lag: Arc<AtomicU32>,
}

fn bench() -> Bench {
    // Leaked boxes stand in for the firmware's statically allocated storage.
    let kp = Box::leak(Box::new(Parameter::new(0.5_f32).limits(0.0, 10.0)));
    let exchange = Box::leak(Box::new(Exchange::<2>::new()));
    let (writer, kp) = kp.split();
    let (client, control) = exchange.split([writer]);
    let firmware = Arc::new(Mutex::new(Firmware {
        client,
        control,
        next_id: 0,
        last: None,
    }));
    let lag = Arc::new(AtomicU32::new(0));

    let (handler, handler_lag) = (firmware.clone(), lag.clone());
    let id: CapabilityId = "motor.kp".parse().unwrap();
    // The host declares no limits, so every value reaches the firmware.
    let gain = Descriptor::scalar(ScalarType::F32);
    let mut target = MockTarget::new("bench".parse().unwrap());
    target
        .add_capability(
            Capability::new(
                id.clone(),
                vec![Role::Parameter],
                vec![Signature::Read(gain.clone()), Signature::Write(gain)],
            ),
            &[Operation::Read, Operation::Write],
            MockHandlers::default()
                .sample(move |_| Ok(Value::F32(kp.get())))
                .write_at(move |us, value| {
                    let Value::F32(value) = value else {
                        unreachable!()
                    };
                    let mut firmware = handler.lock().unwrap();
                    let revision = kp.state().unwrap().revision;
                    let expect = revision.wrapping_sub(handler_lag.load(Relaxed));
                    firmware.next_id += 1;
                    let request = Request::new(firmware.next_id, 0, value, expect);
                    // A refused submit never reached the control tick.
                    firmware
                        .client
                        .submit(request)
                        .map_err(|refused| CallError::Rejected(refused.to_string()))?;
                    let reply = firmware.control.service((us / 1000) as u32).unwrap();
                    assert_eq!(firmware.client.take(), Some(reply));
                    firmware.last = Some(reply);
                    reply
                        .result
                        .map_err(|reason| CallError::Rejected(reason.to_string()))
                }),
        )
        .unwrap();
    let session = target.open().unwrap();
    Bench {
        target,
        session,
        id,
        firmware,
        kp,
        lag,
    }
}

#[test]
fn a_checked_host_write_is_applied_on_a_tick_and_verified() {
    let bench = bench();
    let mut journal = bench.session.write_journal();
    bench.target.advance_us(42_000).unwrap();
    let outcome = bench
        .session
        .write_checked(&bench.id, &Value::F32(0.5), Value::F32(1.8))
        .unwrap();
    assert_eq!(
        outcome,
        CheckedWrite::Applied {
            readback: Ok(Value::F32(1.8))
        }
    );
    let reply = bench.firmware.lock().unwrap().last.unwrap();
    assert_eq!((reply.result, reply.revision, reply.tick), (Ok(()), 1, 42));
    let state = bench.kp.state().unwrap();
    assert_eq!((state.value, state.revision, state.tick), (1.8, 1, 42));
    // The mock reports microseconds to the host. Only the firmware knows the tick.
    let Some(WriteEvent::Write { observation, .. }) = journal.poll() else {
        panic!("missing checked write")
    };
    assert_eq!(observation.dispatched_us, 42_000);
    assert_eq!(observation.reply, Ok(()));
    let checked = observation.checked.as_ref().unwrap();
    assert_eq!(checked.before.value, Value::F32(0.5));
    let readback = checked.readback.as_ref().unwrap().as_ref().unwrap();
    assert_eq!(readback.value, Value::F32(state.value));
    assert_eq!(journal.poll(), None);
}

#[test]
fn every_firmware_rejection_is_a_host_rejection_that_changed_nothing() {
    let bench = bench();
    bench.session.write(&bench.id, Value::F32(2.0)).unwrap();
    for (value, lag, reason) in [
        (50.0, 0, "out of range"),
        (f32::NAN, 0, "invalid value"),
        (f32::INFINITY, 0, "invalid value"),
        (3.0, 1, "stale revision"),
    ] {
        bench.lag.store(lag, Relaxed);
        let error = bench
            .session
            .write(&bench.id, Value::F32(value))
            .unwrap_err();
        assert_eq!(error.code(), "rejected", "{value}");
        assert!(error.to_string().ends_with(reason), "{error}");
        assert_eq!(
            bench.session.read(&bench.id).unwrap().value,
            Value::F32(2.0)
        );
        assert_eq!(bench.kp.state().unwrap().revision, 1);
    }
    // The exchange is empty again, so the next valid write goes through.
    bench.lag.store(0, Relaxed);
    bench.session.write(&bench.id, Value::F32(3.0)).unwrap();
    assert_eq!(bench.kp.get(), 3.0);
}

#[cfg(feature = "derive")]
#[test]
fn enum_derive_uses_compiler_discriminants_and_exhaustiveness() {
    use sdk::Variants;
    use verlet_firmware as sdk;
    #[derive(Variants)]
    #[repr(i16)]
    #[non_exhaustive]
    #[verlet(crate = sdk)]
    enum Status {
        Fault = -2,
        Busy,
        Ready = 1 << 10,
    }
    #[derive(Variants)]
    #[repr(u8)]
    #[non_exhaustive]
    #[verlet(closed)]
    enum Local {
        Idle,
    }
    #[derive(Variants)]
    #[repr(u32)]
    #[verlet(open)]
    enum Protocol {
        Error = u32::MAX,
    }
    assert_eq!(
        Status::TAGS,
        &[(-2, "Fault"), (-1, "Busy"), (1024, "Ready")]
    );
    assert_eq!(Protocol::TAGS, &[(4294967295, "Error")]);
    const { assert!(Status::OPEN && !Local::OPEN && Protocol::OPEN) };
}
