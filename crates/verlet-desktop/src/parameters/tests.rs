use super::*;
use crate::{Tab, reader::Pump};
use verlet_core::CallError;
use verlet_core::{Capability, MockHandlers, MockTarget, Runtime, ScalarType, Unit};

fn change(key: &str, value: &str) -> Change {
    Change {
        field: Some(key.into()),
        value: value.into(),
    }
}

#[test]
fn role_does_not_grant_access_and_scalar_edits_keep_their_width() {
    let target = verlet_core::demo::target().unwrap();
    let original = discover(&target.open().unwrap().into());
    assert_eq!(original.len(), 1);
    assert!(original[0].info.read_only.is_some());

    let mut target = MockTarget::new("test".parse().unwrap());
    let ty = Descriptor::scalar(ScalarType::U64);
    for (name, input) in [
        ("count", ty.clone()),
        ("units", ty.clone().with_unit(Unit::Count)),
    ] {
        target
            .add_capability(
                Capability::new(
                    name.parse().unwrap(),
                    vec![],
                    vec![Signature::Read(ty.clone()), Signature::Write(input)],
                ),
                &[Operation::Read, Operation::Write],
                MockHandlers::default()
                    .sample(|_| Ok(Value::U64(0)))
                    .write(|_| Ok(())),
            )
            .unwrap();
    }
    let specs = discover(&target.open().unwrap().into());
    let count = specs.iter().find(|s| s.info.id == "count").unwrap();
    assert!(
        specs
            .iter()
            .find(|s| s.info.id == "units")
            .unwrap()
            .info
            .read_only
            .is_some()
    );
    let apply = |v: &str| {
        count.replace(
            &Value::U64(0),
            &[Change {
                field: None,
                value: v.to_owned(),
            }],
        )
    };
    assert_eq!(apply("18446744073709551615").unwrap(), Value::U64(u64::MAX));
    assert!(apply("18446744073709551616").is_err());
    assert!(apply("-1").is_err());
    assert!(
        count
            .replace(&Value::U64(0), &[change("value", "2")])
            .is_err()
    );
    assert!(parse(&Descriptor::scalar(ScalarType::F32), "NaN").is_none());
    assert!(parse(&Descriptor::scalar(ScalarType::F32), "1e99").is_none());
    assert_eq!(
        parse(&Descriptor::scalar(ScalarType::I8), "-128"),
        Some(Value::I8(-128))
    );
    assert_eq!(
        parse(&Descriptor::scalar(ScalarType::Bool), "false"),
        Some(Value::Bool(false))
    );
}

#[test]
fn tabs_keep_private_drafts_and_rebase_only_edited_fields() {
    let runtime = Arc::new(Runtime::new());
    let sid = runtime
        .attach_mock(verlet_core::demo::tuning_target().unwrap())
        .unwrap();
    let session = runtime.client().open(sid).unwrap();
    let pump = Pump::new(|| true).unwrap();
    let mut desk = Desk::new(runtime, pump, Some(session.clone())).unwrap();
    desk.tabs
        .push(Tab::new(session.clone(), &desk.pump).unwrap());
    let ep = Endpoint {
        session: session.into(),
        lifetime: Arc::downgrade(&desk.tabs[0].parameters.lifetime),
        tuning: desk.tuning.clone(),
        remote: None,
        wake: None,
    };
    let spec = desk.tabs[0].parameters.rows[0].spec.clone();
    ep.read(&spec).unwrap();
    desk.sync_parameters();
    desk.tabs[1].parameters.rows[0].draft[0] = "1.8".into();
    let baseline = ep.session.local().read(&spec.id).unwrap().value;
    let apply = |changes, base| {
        ep.apply(
            &spec,
            EditId::default(),
            changes,
            Some(Baseline {
                value: base,
                checked: None,
            }),
        )
    };
    assert!(apply(vec![change("ki", "2"), change("ki", "3")], baseline.clone()).is_err());
    assert!(apply(vec![change("unknown", "2")], baseline.clone()).is_err());
    assert_eq!(
        apply(vec![change("ki", "8")], baseline).unwrap().outcome,
        Outcome::Verified
    );
    desk.sync_parameters();
    assert_eq!(desk.tabs[0].parameters.rows[0].draft, ["0.5", "8"]);
    let row = &mut desk.tabs[1].parameters.rows[0];
    assert_eq!(row.draft, ["1.8", "10"]);
    assert!(row.conflict() && !row.can_apply());
    row.rebase();
    assert_eq!(row.draft, ["1.8", "8"]);
    assert!(row.can_apply());
    let baseline = ep.session.local().read(&spec.id).unwrap().value;
    apply(vec![change("kp", "2")], baseline).unwrap();
    desk.sync_parameters();
    let row = &mut desk.tabs[1].parameters.rows[0];
    assert!(row.overlapping(0));
    row.resolve(0, true);
    assert!(row.can_apply());
    row.discard();
    assert_eq!(row.draft, ["2", "8"]);
    row.restore();
    assert_eq!(row.draft, ["0.5", "8"]);
    assert_eq!(row.active(0), "2");
}

#[test]
fn a_lost_acknowledgement_blocks_new_submissions_until_a_fresh_read() {
    let mut target = MockTarget::new("lost".parse().unwrap());
    let ty = Descriptor::scalar(ScalarType::Bool);
    target
        .add_capability(
            Capability::new(
                "enabled".parse().unwrap(),
                vec![],
                vec![Signature::Read(ty.clone()), Signature::Write(ty)],
            ),
            &[Operation::Read, Operation::Write],
            MockHandlers::default()
                .sample(|_| Ok(Value::Bool(false)))
                .write(|_| Err(CallError::Failed("lost reply".into()))),
        )
        .unwrap();
    let runtime = Runtime::new();
    let session = runtime
        .client()
        .open(runtime.attach_mock(target).unwrap())
        .unwrap();
    let spec = discover(&session.clone().into()).remove(0);
    let lifetime = Arc::new(());
    let ep = Endpoint {
        session: session.into(),
        lifetime: Arc::downgrade(&lifetime),
        tuning: Tuning::default(),
        remote: None,
        wake: None,
    };
    let apply = || {
        ep.apply(
            &spec,
            EditId::default(),
            vec![Change {
                field: None,
                value: "true".into(),
            }],
            Some(Baseline {
                value: Value::Bool(false),
                checked: None,
            }),
        )
    };
    let unknown = apply().unwrap();
    assert_eq!(unknown.outcome, Outcome::Unknown);
    assert_eq!(unknown.code.as_deref(), Some("outcome_unknown"));
    assert!(apply().is_err());
    ep.read(&spec).unwrap();
    drop(lifetime);
    assert_eq!(apply().unwrap().outcome, Outcome::NotSent);
}

#[test]
fn pending_remote_edit_is_claimed_once_and_rechecks_access_before_dispatch() {
    let runtime = Runtime::new();
    let sid = runtime
        .attach_mock(verlet_core::demo::tuning_target().unwrap())
        .unwrap();
    let session = runtime.client().open(sid).unwrap();
    let spec = discover(&session.clone().into()).remove(0);
    let share: ShareId = "11111111-1111-4111-8111-111111111111".parse().unwrap();
    let lifetime = Arc::new(());
    let mut endpoint = Endpoint {
        session: session.into(),
        lifetime: Arc::downgrade(&lifetime),
        tuning: Tuning::default(),
        remote: Some(share),
        wake: None,
    };
    endpoint.tuning.0.lock().unwrap().allowed = Some(share);
    let ParameterResult::Read {
        edit_id: Some(edit),
        active,
        ..
    } = endpoint.read(&spec).unwrap()
    else {
        panic!()
    };
    let submit = ParameterAction::Apply {
        id: spec.info.id.clone(),
        edit_id: edit,
        changes: vec![change("kp", "2")],
    };
    // Interleave a duplicate submission and revocation at the pending notification.
    let duplicate = submit.clone();
    let other = endpoint.clone();
    endpoint.wake = Some(Arc::new(move || {
        let result = other
            .remote_request(share, duplicate.clone(), None)
            .unwrap();
        assert!(
            matches!(result.parameter, ParameterResult::Status(a) if a.outcome==Outcome::Pending)
        );
        other.tuning.0.lock().unwrap().allowed = None;
    }));
    let result = endpoint
        .remote_request(share, submit.clone(), None)
        .unwrap();
    assert!(
        matches!(result.parameter,ParameterResult::Status(a) if a.code.as_deref()==Some("write_cancelled"))
    );
    assert_eq!(
        encode(&endpoint.session.local().read(&spec.id).unwrap().value),
        active
    );
    let mut book = endpoint.tuning.0.lock().unwrap();
    book.allowed = Some(share);
    book.edits.get_mut(&edit).unwrap().at -= EDIT_TTL;
    drop(book);
    assert_eq!(
        endpoint
            .remote_request(share, submit, None)
            .unwrap_err()
            .code,
        Code::EditExpired
    );
}

#[test]
fn shared_apply_uses_only_the_opted_in_ram_binding_and_consumes_the_edit_once() {
    use verlet_core::{
        MemoryRead, MemoryType,
        probe::{AttachMode, MemorySignal, ProbeMemory, SwdSpeed},
    };
    let runtime = Runtime::new();
    let field = MemorySignal {
        id: "gain".parse().unwrap(),
        read: MemoryRead::at(0x2400_0000, MemoryType::F32),
        unit: None,
        max_rate_hz: Some(50),
    };
    let layout = ProbeMemory::new("STM32H723VG")
        .unwrap()
        .layout_entries(
            "board".parse().unwrap(),
            vec![field.clone().into_debug_parameter()],
        )
        .unwrap();
    let sid = runtime
        .attach_mock_probe(
            layout,
            "1234:5678:share-ram".parse().unwrap(),
            SwdSpeed::Auto,
            AttachMode::MemAp,
        )
        .unwrap();
    let session = runtime.add_probe_signal(sid, field).unwrap();
    let share: ShareId = "11111111-1111-4111-8111-111111111111".parse().unwrap();
    let lifetime = Arc::new(());
    let mut journal = session.write_journal();
    let endpoint = Endpoint {
        session: session.into(),
        lifetime: Arc::downgrade(&lifetime),
        tuning: Tuning::default(),
        remote: Some(share),
        wake: None,
    };
    endpoint.tuning.0.lock().unwrap().allowed = Some(share);
    let ParameterResult::Read {
        descriptor,
        edit_id: Some(edit_id),
        ..
    } = endpoint
        .remote_request(share, ParameterAction::Read { id: "gain".into() }, None)
        .unwrap()
        .parameter
    else {
        panic!()
    };
    assert_eq!(descriptor.write_binding.as_deref(), Some("debug-ram"));
    let submit = ParameterAction::Apply {
        id: "gain".into(),
        edit_id,
        changes: vec![Change {
            field: None,
            value: "1.25".into(),
        }],
    };
    for _ in 0..2 {
        let reply = endpoint
            .remote_request(share, submit.clone(), None)
            .unwrap();
        assert!(
            matches!(reply.parameter, ParameterResult::Status(a) if a.outcome == Outcome::Verified)
        );
    }
    assert_eq!(journal.drain().len(), 1);
    assert_eq!(
        endpoint
            .session
            .local()
            .read(&"gain".parse().unwrap())
            .unwrap()
            .value,
        Value::F32(1.25)
    );
    runtime.shutdown().unwrap();
}
