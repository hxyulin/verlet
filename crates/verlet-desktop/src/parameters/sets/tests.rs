use super::*;
use rxui::Find;
use std::sync::atomic::{AtomicUsize, Ordering};
use verlet_client::wait;
use verlet_core::CallError;
use verlet_core::{Capability, MockHandlers, MockTarget, ScalarType, SourceError};

const EXAMPLE: &str = include_str!("../../../../../docs/examples/chassis.verlet-params.toml");
const RECORD: &str = r#"
version = 1
name = "PI"
[[parameters]]
id = "motor.config"
fields = [
    {name="kp", type="f32", value="1.8", min="0", max="100"},
    {name="ki", type="f32", value="8", min="0", max="10"},
]
"#;

#[test]
fn all_widths_and_records_round_trip_and_save_as_never_overwrites() {
    let mut text = RECORD.to_string();
    for (ty, value) in [
        ("bool", "false"),
        ("u8", "255"),
        ("u16", "65535"),
        ("u32", "4294967295"),
        ("u64", "18446744073709551615"),
        ("i8", "-128"),
        ("i16", "-32768"),
        ("i32", "-2147483648"),
        ("f32", "-0"),
    ] {
        text.push_str(&format!(
            "\n[[parameters]]\nid='{ty}'\ntype='{ty}'\nvalue='{value}'\n"
        ));
    }
    let doc = Document::parse(&text).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("set.verlet-params.toml");
    save_as(&doc, &path).unwrap();
    assert!(save_as(&Document::parse(EXAMPLE).unwrap(), &path).is_err());
    let loaded = Document::open(&path).unwrap();
    assert_eq!(loaded.parameters[0].id, "motor.config");
    assert_eq!(loaded.find("u64").unwrap().value(), Value::U64(u64::MAX));
    assert!(
        loaded
            .find("f32")
            .unwrap()
            .value()
            .identical(&Value::F32(-0.0))
    );
    assert!(
        doc.compare(Some(&Observations::offline(loaded)))
            .iter()
            .all(Diff::unchanged)
    );
}

#[test]
fn rejects_unknown_keys_mixed_forms_bad_limits_and_oversize() {
    for text in [
        EXAMPLE.replace("version = 1", "version = 2"),
        EXAMPLE.replace("version = 1", "version = 1\nunknown = 2"),
        EXAMPLE.replace("[source]", "[source]\nunknown=1"),
        EXAMPLE.replace("[source]", "[source]\nbuild_id='ABC'"),
        EXAMPLE.replace("max = \"6\"", "extra = 1\nmax = \"6\""),
        EXAMPLE.replace("max = \"6\"", "fields = []\nmax = \"6\""),
        EXAMPLE.replace("max = \"6\"", "max = \"-1\""),
        EXAMPLE.replace("max = \"6\"", ""),
        EXAMPLE.replace("choices = ", "min='0'\nmax='1'\nchoices = "),
        EXAMPLE.replace("value = \"5\"", "value = 5"),
        EXAMPLE.replace("value = \"5\"", "value = 'NaN'"),
        EXAMPLE.replace("value = \"5\"", "value = '1e100'"),
        EXAMPLE.replace("tuning.drive.limit", "tuning.drive.kp"),
        RECORD.replace("ki", "kp"),
        RECORD.replace("name=\"ki\"", "hidden=1,name=\"ki\""),
        RECORD.replace("fields =", "unit='A'\nfields ="),
        RECORD
            .replace("value=\"8\"", "value='256'")
            .replace("f32", "u8"),
        format!("{EXAMPLE}#{}", "x".repeat(65536)),
    ] {
        assert!(
            Document::parse(&text).is_err(),
            "accepted {}",
            &text[..text.len().min(500)]
        );
    }
    let mut too_many = RECORD.to_string();
    for i in 0..MAX_ROWS {
        too_many.push_str(&format!(
            "\n[[parameters]]\nid='p{i}'\ntype='bool'\nvalue='true'\n"
        ));
    }
    assert!(Document::parse(&too_many).is_err());
}

#[test]
fn offline_diff_pairs_fields_by_name_and_includes_both_sides() {
    let left = Document::parse(RECORD).unwrap();
    let mut other = Observations::offline(left.clone());
    let Content::Record { fields } = &mut other.doc.parameters[0].content else {
        panic!()
    };
    fields.reverse();
    assert!(left.compare(Some(&other))[0].unchanged());
    let mut right =
        Observations::offline(Document::parse(&RECORD.replace("max=\"10\"", "max=\"4\"")).unwrap());
    assert!(left.compare(Some(&right))[0].bounds_changed);
    right
        .doc
        .parameters
        .extend(Document::parse(EXAMPLE).unwrap().parameters);
    assert_eq!(left.compare(Some(&right)).len(), 4);
    assert_eq!(
        right.doc.compare(Some(&other))[1].decision,
        Decision::Missing
    );
    for (text, reason) in [
        (RECORD.replace("ki", "kd"), Decision::Incompatible),
        (
            RECORD.replace("name=\"ki\"", "unit='A',name=\"ki\""),
            Decision::UnitChanged,
        ),
        (
            RECORD.replace("value=\"8\"", "value='7'"),
            Decision::Changed,
        ),
    ] {
        let other = Observations::offline(Document::parse(&text).unwrap());
        assert_eq!(left.compare(Some(&other))[0].decision, reason);
    }
}

#[test]
fn capture_ignores_stored_limits_for_observations_but_checks_proposals_and_never_writes() {
    let mut target = MockTarget::new("test".parse().unwrap());
    let reads = Arc::new(AtomicUsize::new(0));
    for (id, fail) in [("tuning.drive.fl.sign", false), ("failed", true)] {
        let count = reads.clone();
        let d = Descriptor::scalar(ScalarType::F32).with_limits(Limits::F32Either(-1., 1.));
        target
            .add_capability(
                Capability::new(
                    id.parse().unwrap(),
                    vec![],
                    vec![Signature::Read(d.clone()), Signature::Write(d)],
                ),
                &[Operation::Read, Operation::Write],
                MockHandlers::default()
                    .sample(move |_| {
                        count.fetch_add(1, Ordering::SeqCst);
                        if fail {
                            Err(SourceError::Gap("no data".into()))
                        } else {
                            Ok(Value::F32(0.))
                        }
                    })
                    .write(|_| panic!("capture or comparison wrote a parameter")),
            )
            .unwrap();
    }
    let session = Session::Local(target.open().unwrap());
    let ids = ["tuning.drive.fl.sign".to_owned()];
    let proposals = Document::parse(&EXAMPLE.replace("value = \"-1\"", "value = \"-0\"")).unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 0);
    let snapshot = wait(observe(
        &session,
        None,
        "Active".into(),
        &ids,
        Some(&proposals),
    ))
    .unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    assert_eq!(
        proposals.compare(Some(&snapshot))[2].decision,
        Decision::OutsideLimits
    );
    assert!(snapshot.doc.source.as_ref().unwrap().build_id.is_none());
    let mut sets = Sets::default();
    sets.captured(snapshot);
    let partial = wait(observe(
        &session,
        None,
        "New".into(),
        &["failed".into(), ids[0].clone()],
        None,
    ))
    .unwrap();
    sets.captured(partial);
    assert_eq!(sets.current().unwrap().name, "Active");
    let partial = sets.partial.unwrap();
    assert_eq!(partial.errors.len(), 1);
    assert_eq!(partial.doc.parameters.len(), 1);
    let wire = toml::to_string(&partial.doc).unwrap();
    assert!(Document::parse(&wire).is_ok());
    let mut spec = discover(&session).remove(0);
    spec.info.write_binding = Some("debug-ram".into());
    assert!(spec.set_problem().is_some());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_capture_and_compare_leave_unsent_drafts_intact() {
    use crate::tests::{demo_desk, finish};
    let mut ui = crate::tests::rendered(demo_desk(), [1180, 780].map(|n| n as f32));

    ui.settle();
    ui.click(Find::key("open-menu"));
    ui.click(Find::key("new-tuning"));
    finish(&mut ui);
    ui.settle();
    ui.click(Find::key("param-edit"));
    finish(&mut ui);
    ui.settle();
    ui.click(Find::key("param-0-0"));
    ui.key(rxui::Key::Char('a').with_command());
    ui.write("1.8");
    for key in [
        "parameter-sets",
        "sets-capture",
        "set-pick-motor.config",
        "sets-confirm",
    ] {
        ui.click(Find::key(key));
    }
    finish(&mut ui);
    ui.settle();
    ui.click(Find::key("sets-read"));
    finish(&mut ui);
    crate::tests::frame(&mut ui, "sets-compare", [1180, 780]);
    ui.click(Find::key("set-row-0"));
    ui.click(Find::key("sets-changed"));
    ui.click(Find::key("sets-close"));
    // Global Open always inspects a set offline, even with a live editor.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.toml");
    std::fs::write(&path, RECORD).unwrap();

    ui.update(|d, cx| {
        d.open_path(path, cx);
        cx.notify();
    });
    finish(&mut ui);
    assert!(ui.read(|d| d.offline_sets.show && d.control_dialog_open()));
    assert!(!ui.has(Find::key("sets-read")));
    ui.click(Find::key("sets-close"));
    assert!(ui.read(|d| !d.control_dialog_open()));
    ui.read(|d| {
        let panel = &d.tabs[d.current].parameters;
        assert_eq!(panel.rows[0].draft[0], "1.8");
        let baseline = panel.sets.baseline.as_ref().unwrap();
        assert_eq!(baseline.parameters[0].fields()[0].value, Value::F32(0.5));
        assert!(baseline.compare(panel.sets.comparison.as_ref())[0].unchanged());
    });
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}

#[test]
fn a_disconnect_after_a_success_discards_the_whole_read() {
    let mut target = MockTarget::new("target".parse().unwrap());
    for id in ["a", "b"] {
        let d = Descriptor::scalar(ScalarType::Bool);
        target
            .add_capability(
                Capability::new(
                    id.parse().unwrap(),
                    vec![],
                    vec![Signature::Read(d.clone()), Signature::Write(d)],
                ),
                &[Operation::Read, Operation::Write],
                MockHandlers::default()
                    .sample(move |_| {
                        if id == "a" {
                            Ok(Value::Bool(true))
                        } else {
                            Err(SourceError::Disconnected)
                        }
                    })
                    .write(|_| panic!("capture wrote a parameter")),
            )
            .unwrap();
    }
    let session = Session::Local(target.open().unwrap());
    assert!(
        wait(observe(
            &session,
            None,
            "capture".into(),
            &["a".into(), "b".into()],
            None
        ))
        .is_err()
    );
}

#[test]
fn tighter_bounds_and_signed_zero_are_separate_differences() {
    let scalar = |value: &str, max: &str| {
        Document::parse(&format!(
        "version=1\nname='set'\n[[parameters]]\nid='sign'\ntype='f32'\nvalue='{value}'\nmin='-1'\nmax='{max}'"
    )).unwrap()
    };
    let a = scalar("-0", "1");
    let other = Observations::offline(scalar("0", "1"));
    let row = &a.compare(Some(&other))[0];
    assert_eq!(row.decision, Decision::Changed);
    assert!(!row.bounds_changed);
    let other = Observations::offline(scalar("-0", "0.5"));
    let row = &a.compare(Some(&other))[0];
    assert_eq!(row.decision, Decision::Unchanged);
    assert!(row.bounds_changed);
    assert!(!row.unchanged());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_offline_review_without_sessions_has_no_capture_or_live_read() {
    use crate::reader::Pump;
    let mut desk = Desk::new(
        Arc::new(verlet_core::Runtime::new()),
        Pump::new(|| true).unwrap(),
        None,
    )
    .unwrap();
    desk.offline_sets
        .choose(Some(Document::parse(RECORD).unwrap()));
    desk.offline_sets.comparison = Some(Observations::offline(Document::parse(EXAMPLE).unwrap()));
    let mut ui = crate::tests::rendered(desk, [1180, 780].map(|n| n as f32));

    ui.settle();
    ui.click(Find::key("open-menu"));
    ui.click(Find::key("compare-runs"));
    ui.click(Find::key("close-experiment"));
    ui.click(Find::key("open-menu"));
    ui.click(Find::key("offline-sets"));
    ui.settle();
    assert!(!ui.has(Find::key("sets-read")));
    assert!(!ui.has(Find::key("sets-capture")));
    ui.click(Find::key("sets-changed"));
    ui.click(Find::key("set-row-0"));
    ui.click(Find::key("sets-close"));
    assert!(ui.read(|desk| desk.tabs.is_empty() && !desk.offline_sets.show));
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}

#[derive(Clone, Copy)]
enum Fault {
    None,
    Reject,
    LoseReply,
    BadReadback,
    ChangeNext,
}

struct Bench {
    _runtime: verlet_core::Runtime,
    lifetime: Arc<()>,
    endpoint: Endpoint,
    values: Arc<Mutex<[u64; 3]>>,
    writes: Arc<Mutex<Vec<usize>>>,
}

impl Bench {
    fn new(fault: Fault) -> Self {
        let mut target = MockTarget::new("bench".parse().unwrap());
        let values = Arc::new(Mutex::new([1, 2, 3]));
        let writes = Arc::new(Mutex::new(Vec::new()));
        for (i, name) in ["z", "a", "m"].into_iter().enumerate() {
            let read = values.clone();
            let update = values.clone();
            let log = writes.clone();
            let d = Descriptor::scalar(ScalarType::U64);
            target
                .add_capability(
                    Capability::new(
                        name.parse().unwrap(),
                        vec![Role::Parameter],
                        vec![Signature::Read(d.clone()), Signature::Write(d)],
                    ),
                    &[Operation::Read, Operation::Write],
                    MockHandlers::default()
                        .sample(move |_| Ok(Value::U64(read.lock().unwrap()[i])))
                        .write(move |v| {
                            let Value::U64(value) = v else { panic!() };
                            log.lock().unwrap().push(i);
                            let mut state = update.lock().unwrap();
                            if i == 1 {
                                match fault {
                                    Fault::Reject => {
                                        return Err(CallError::Rejected("busy".into()));
                                    }
                                    Fault::LoseReply => {
                                        state[i] = value;
                                        return Err(CallError::Failed("timeout".into()));
                                    }
                                    Fault::BadReadback => return Ok(()),
                                    _ => (),
                                }
                            }
                            if i == 0 && matches!(fault, Fault::ChangeNext) {
                                state[1] = 99;
                            }
                            state[i] = value;
                            Ok(())
                        }),
                )
                .unwrap();
        }
        let runtime = verlet_core::Runtime::new();
        let session = runtime
            .client()
            .open(runtime.attach_mock(target).unwrap())
            .unwrap();
        let lifetime = Arc::new(());
        let endpoint = Endpoint {
            session: session.into(),
            lifetime: Arc::downgrade(&lifetime),
            tuning: Tuning::default(),
            remote: None,
            wake: None,
        };
        Self {
            _runtime: runtime,
            lifetime,
            endpoint,
            values,
            writes,
        }
    }

    fn review(&self, desired: Document, purpose: Purpose, report: Option<&Report>) -> Review {
        let ids = desired
            .parameters
            .iter()
            .map(|p| p.id.clone())
            .collect::<Vec<_>>();
        let session = &self.endpoint.session;
        let active = wait(observe(
            session,
            None,
            "current".into(),
            &ids,
            Some(&desired),
        ))
        .unwrap();
        Review::new(session, purpose, desired, active, report).unwrap()
    }

    fn selected(&self) -> Review {
        let mut text = String::from("version=1\nname='Drive'\n");
        for (id, n) in [("z", 11), ("a", 22), ("m", 33)] {
            text.push_str(&format!(
                "[[parameters]]\nid='{id}'\ntype='u64'\nvalue='{n}'\n"
            ));
        }
        let mut review = self.review(Document::parse(&text).unwrap(), Purpose::Apply, None);
        assert!(review.selected.is_empty());
        review.select_compatible("");
        assert!(review.selected.is_empty(), "no build ID");
        review.selected.extend(["a".into(), "m".into(), "z".into()]);
        review
    }

    fn run(&self, review: Review) -> Report {
        let plan = review.plan(&self.endpoint.session).unwrap();
        let progress = plan.progress();
        wait(plan.run(&self.endpoint, &progress))
    }
}

#[test]
fn compatible_selection_respects_search_and_keeps_manual_choices() {
    let b = Bench::new(Fault::None);
    let mut review = b.selected();
    review.selected.clear();
    review.same_build = true;
    let Content::Scalar(field) = &mut review.desired.parameters[0].content else {
        panic!()
    };
    field.limits = Some(Limits::U64(0, 100));
    review.select_compatible("z");
    assert!(
        review.selected.is_empty(),
        "changed limits require manual selection"
    );
    review.selected.insert("z".into());
    review.select_compatible("a");
    assert_eq!(review.selected, BTreeSet::from(["z".into(), "a".into()]));
    review.target_changed = true;
    review.select_compatible("");
    assert!(!review.selected.contains("m"));
}

#[test]
fn preflight_checks_the_last_row_before_the_first_store_and_never_rebases() {
    let b = Bench::new(Fault::None);
    let review = b.selected();
    b.values.lock().unwrap()[2] = 42;
    let result = b.run(review);
    assert!(b.writes.lock().unwrap().is_empty());
    assert_eq!(result.rows[0].outcome, Outcome::NotSent);
    assert_eq!(result.rows[2].outcome, Outcome::Conflict);
    assert_eq!(result.rows[2].observed, Some(encode(&Value::U64(42))));
    assert_eq!(result.rows[2].before.value(), Value::U64(3));
}

#[test]
fn only_selected_rows_are_sent_in_file_order_and_undo_checks_post_write_values() {
    let b = Bench::new(Fault::None);
    let mut journal = b.endpoint.session.local().write_journal();
    let mut review = b.selected();
    review.selected.remove("a");
    let report = b.run(review);
    assert_eq!(report.verified(), 2);
    assert_eq!(*b.writes.lock().unwrap(), [0, 2]);
    assert_eq!(*b.values.lock().unwrap(), [11, 2, 33]);
    let events = journal.drain();
    assert_eq!(events.len(), 2);
    for (event, id) in events.iter().zip(["z", "m"]) {
        let verlet_core::WriteEvent::Write { observation, .. } = event else {
            panic!()
        };
        assert_eq!(observation.id.as_str(), id);
        assert!(
            observation
                .checked
                .as_ref()
                .unwrap()
                .readback
                .as_ref()
                .unwrap()
                .is_ok()
        );
    }
    b.values.lock().unwrap()[2] = 77;
    let mut undo = b.review(report.undo(), Purpose::Undo, Some(&report));
    assert_eq!(
        undo.desired.compare(Some(&undo.active))[1].decision,
        Decision::Unavailable("Changed since Apply")
    );
    assert!(undo.selected.is_empty());
    undo.selected.insert("z".into());
    assert_eq!(b.run(undo).verified(), 1);
    assert_eq!(*b.values.lock().unwrap(), [1, 2, 77]);
    assert_eq!(journal.drain().len(), 1);
}

#[test]
fn stop_at_first_unverified_change_and_never_infer_a_missing_acknowledgement() {
    for (fault, outcome) in [
        (Fault::Reject, Outcome::Rejected),
        (Fault::LoseReply, Outcome::Unknown),
        (Fault::BadReadback, Outcome::Applied),
        (Fault::ChangeNext, Outcome::Conflict),
    ] {
        let b = Bench::new(fault);
        let mut journal = b.endpoint.session.local().write_journal();
        let report = b.run(b.selected());
        assert_eq!(report.rows[0].outcome, Outcome::Verified);
        assert_eq!(report.rows[1].outcome, outcome);
        assert_eq!(report.rows[2].outcome, Outcome::NotSent);
        assert_eq!(report.undo().parameters.len(), 1);
        assert_eq!(
            journal.drain().len(),
            if outcome == Outcome::Conflict { 1 } else { 2 }
        );
        let remaining = b.review(report.remaining(), Purpose::Remaining, None);
        assert!(remaining.selected.is_empty());
        assert_eq!(remaining.desired.parameters.len(), 2);
        assert_eq!(b.values.lock().unwrap()[2], 3);
        if outcome == Outcome::Unknown {
            assert_eq!(
                remaining.desired.compare(Some(&remaining.active))[0].decision,
                Decision::Unchanged
            );
            assert_eq!(report.rows[1].outcome, Outcome::Unknown);
        }
        assert!(journal.drain().is_empty());
    }
}

#[test]
fn cancel_before_dispatch_between_rows_or_on_tab_close() {
    let mut b = Bench::new(Fault::None);
    let plan = b.selected().plan(&b.endpoint.session).unwrap();
    let p = plan.progress();
    let stop = p.clone();
    b.endpoint.wake = Some(Arc::new(move || stop.cancel()));
    assert_eq!(wait(plan.run(&b.endpoint, &p)).verified(), 0);
    assert!(b.writes.lock().unwrap().is_empty());

    let plan = b.selected().plan(&b.endpoint.session).unwrap();
    let p = plan.progress();
    let stop = p.clone();
    b.endpoint.wake = Some(Arc::new(move || {
        if stop.completed() == 1 {
            stop.cancel()
        }
    }));
    let result = wait(plan.run(&b.endpoint, &p));
    assert_eq!(result.verified(), 1);
    assert_eq!(result.rows[1].outcome, Outcome::NotSent);
    let mut review = b.selected();
    review.selected.remove("z");
    let plan = review.plan(&b.endpoint.session).unwrap();
    let p = plan.progress();
    drop(b.lifetime);
    assert_eq!(wait(plan.run(&b.endpoint, &p)).verified(), 0);
    assert_eq!(*b.writes.lock().unwrap(), [0]);
}

#[test]
fn a_review_cannot_cross_sessions_or_silently_drop_a_blocked_selection() {
    let b = Bench::new(Fault::None);
    let other = Bench::new(Fault::None);
    assert!(b.selected().plan(&other.endpoint.session).is_err());
    let mut review = b.selected();
    review.selected.insert("extra".into());
    assert!(review.plan(&b.endpoint.session).is_err());
    let mut review = b.selected();
    review.active.outside.insert("m".into());
    assert!(review.plan(&b.endpoint.session).is_err());
    assert!(b.writes.lock().unwrap().is_empty());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_restore_and_undo_each_require_selection_and_apply() {
    use crate::tests::{demo_desk, finish};
    let mut ui = crate::tests::rendered(demo_desk(), [1180, 780].map(|n| n as f32));

    let click = |ui: &mut rxui::TestUi<Desk, rxui::render::engine::Engine>, key: &str| {
        ui.settle();
        ui.click(Find::key(key));
        finish(ui);
    };
    click(&mut ui, "open-menu");
    click(&mut ui, "new-tuning");
    crate::tests::panel(&mut ui, crate::docking::Panel::Tuning);
    for key in [
        "parameter-sets",
        "sets-capture",
        "set-pick-motor.config",
        "sets-confirm",
        "sets-close",
        "tune-0",
        "param-0-0",
    ] {
        click(&mut ui, key);
    }
    ui.key(rxui::Key::Char('a').with_command());
    ui.write("1.8");
    click(&mut ui, "param-apply");
    let session = ui.read(|d| d.tabs[d.current].work.session.clone());
    let session = session.local();
    let mut journal = session.write_journal();
    let value = || {
        session
            .read_fresh(&"motor.config".parse().unwrap())
            .unwrap()
            .value
    };
    let tuned = value();
    click(&mut ui, "parameter-sets");
    click(&mut ui, "set-restore");
    // Probe and build facts open on request and never write.
    click(&mut ui, "set-details");
    assert!(ui.read(|d| d.tabs[d.current].parameters.sets.details));
    click(&mut ui, "set-select-0");
    crate::tests::frame(&mut ui, "sets-review", [1180, 780]);
    click(&mut ui, "set-row-0");
    crate::tests::frame(&mut ui, "sets-review-details", [1180, 780]);
    click(&mut ui, "set-row-0");
    assert_eq!(value(), tuned);
    assert!(journal.drain().is_empty());
    click(&mut ui, "set-apply");
    crate::tests::frame(&mut ui, "sets-results", [1180, 780]);
    let restored = value();
    assert_ne!(restored, tuned);
    assert_eq!(journal.drain().len(), 1);
    click(&mut ui, "set-undo");
    assert_eq!(value(), restored);
    click(&mut ui, "set-select-0");
    click(&mut ui, "set-apply");
    assert_eq!(value(), tuned);
    assert_eq!(journal.drain().len(), 1);
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}

fn shared(b: &mut Bench) -> (ShareId, EditId) {
    let share = "12345678-1111-4111-8111-111111111111".parse().unwrap();
    b.endpoint.remote = Some(share);
    b.endpoint.tuning.0.lock().unwrap().allowed = Some(share);
    let desired = b.selected().desired;
    let ParameterResult::SetPreview(p) =
        wait(b.endpoint.preview_set(share, desired, None, None)).unwrap()
    else {
        panic!()
    };
    assert!(p.rows.iter().all(|row| row.blocked.is_none()));
    assert!(b.writes.lock().unwrap().is_empty());
    (share, p.plan_id)
}

fn finished(b: &Bench, share: ShareId, id: EditId) -> verlet_inspect::sets::Status {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let ParameterResult::SetStatus(s) = b.endpoint.set_status(share, id, false).unwrap() else {
            panic!()
        };
        if s.rows.is_some() {
            return s;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn remote_submission_is_exactly_once_and_restores_only_verified_rows() {
    let mut b = Bench::new(Fault::LoseReply);
    let (share, id) = shared(&mut b);
    let submit = |ids: &[&str]| {
        b.endpoint
            .submit_set(share, id, ids.iter().map(|s| s.to_string()).collect())
    };
    for invalid in [&[][..], &["z", "z"], &["z", "bad"]] {
        assert!(submit(invalid).is_err());
    }
    assert!(b.writes.lock().unwrap().is_empty());
    submit(&["m", "a", "z"]).unwrap();
    let report = finished(&b, share, id);
    assert!(report.stopped.is_some());
    assert_eq!(report.completed, 1);
    assert_eq!(
        report
            .rows
            .as_ref()
            .unwrap()
            .iter()
            .map(|r| r.outcome)
            .collect::<Vec<_>>(),
        [Outcome::Verified, Outcome::Unknown, Outcome::NotSent]
    );
    assert_eq!(
        submit(&["z", "a", "m"]).unwrap(),
        ParameterResult::SetStatus(report)
    );
    assert!(submit(&["m"]).is_err());
    assert_eq!(*b.writes.lock().unwrap(), [0, 1]);
    let ParameterResult::SetPreview(p) = wait(b.endpoint.restore_set(share, id, None)).unwrap()
    else {
        panic!()
    };
    assert_eq!(p.rows.len(), 1);
    assert_eq!(p.rows[0].proposed.id, "z");
    assert_eq!(p.rows[0].proposed.value(), Value::U64(1));
    assert_eq!(*b.writes.lock().unwrap(), [0, 1]);
    b.values.lock().unwrap()[0] = 50;
    b.endpoint
        .submit_set(share, p.plan_id, vec!["z".into()])
        .unwrap();
    let attempt = finished(&b, share, p.plan_id);
    assert_eq!(attempt.rows.unwrap()[0].outcome, Outcome::Conflict);
    assert_eq!(*b.writes.lock().unwrap(), [0, 1]);
}

#[test]
fn remote_cancel_and_revocation_stop_work_between_rows() {
    use std::sync::mpsc;
    for revoke in [false, true] {
        let mut b = Bench::new(Fault::None);
        let (share, id) = shared(&mut b);
        let (notify, pause) = mpsc::channel();
        let (resume, wait) = mpsc::channel();
        let wait = Mutex::new(wait);
        let writes = b.writes.clone();
        let once = AtomicUsize::new(0);
        b.endpoint.wake = Some(Arc::new(move || {
            if writes.lock().unwrap().len() == 1 && once.fetch_add(1, Ordering::SeqCst) == 0 {
                notify.send(()).unwrap();
                wait.lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(3))
                    .unwrap();
            }
        }));
        let submit = || {
            b.endpoint
                .submit_set(share, id, vec!["z".into(), "m".into()])
                .unwrap()
        };
        submit();
        pause.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(matches!(submit(), ParameterResult::SetStatus(s) if s.rows.is_none()));
        if revoke {
            let book = b.endpoint.tuning.0.lock().unwrap();
            book.batches.revoke_except(None);
            book.batches.revoke_except(Some(share));
        } else {
            assert!(
                matches!(b.endpoint.set_status(share,id,true).unwrap(), ParameterResult::SetStatus(s) if s.cancelling)
            );
        }
        resume.send(()).unwrap();
        let end = finished(&b, share, id);
        assert!(end.stopped.is_some());
        assert_eq!(end.rows.unwrap()[1].outcome, Outcome::NotSent);
        assert_eq!(*b.writes.lock().unwrap(), [0]);
    }
}

#[test]
fn stale_or_revoked_remote_reviews_never_dispatch() {
    for revoke in [false, true] {
        let mut b = Bench::new(Fault::None);
        let (share, id) = shared(&mut b);
        {
            let mut book = b.endpoint.tuning.0.lock().unwrap();
            if revoke {
                book.batches = Batches::default();
            } else {
                book.batches.expire(id);
            }
        }
        assert_eq!(
            b.endpoint
                .submit_set(share, id, vec!["z".into()])
                .unwrap_err()
                .code,
            Code::EditExpired
        );
        assert!(b.writes.lock().unwrap().is_empty());
    }
}

/// A review of three changed parameters in the file order z, a and m.
fn reviewing(b: &Bench) -> rxui::TestUi<Desk> {
    showing(b.selected())
}

fn showing(review: Review) -> rxui::TestUi<Desk> {
    let mut desk = crate::tests::demo_desk();
    let sets = desk.sets_mut(false);
    sets.show = true;
    sets.review = Some(review);
    desk.change_panels(|dock| dock.show(crate::docking::Panel::Tuning));
    let mut ui = rxui::TestUi::new(desk, [1180., 780.]);
    ui.settle();
    ui
}

fn nodes(ui: &mut rxui::TestUi<Desk>, role: rxui::Role) -> Vec<(String, [f32; 4])> {
    ui.settle();
    ui.find_all(role)
        .into_iter()
        .map(|n| {
            let mut text = n.name;
            if text.is_empty() {
                text = ui
                    .find_all(rxui::Role::Label)
                    .into_iter()
                    .find(|label| {
                        let [x, y] = label.center();
                        x >= n.rect[0]
                            && x < n.rect[0] + n.rect[2]
                            && y >= n.rect[1]
                            && y < n.rect[1] + n.rect[3]
                    })
                    .map_or(n.text, |label| label.text);
            }
            (text, n.rect)
        })
        .collect()
}
#[test]
fn review_rows_keep_their_order_selection_and_details_behind_a_filter() {
    use rxui::Role;
    let b = Bench::new(Fault::None);
    let mut ui = reviewing(&b);
    let heads = nodes(&mut ui, Role::ColumnHeader);
    let titles: Vec<_> = heads.iter().map(|h| h.0.as_str()).collect();
    assert_eq!(
        titles,
        [
            "Select",
            "Parameter",
            "Active",
            "New",
            "Unit",
            "Limits",
            "Status"
        ]
    );
    let cells = nodes(&mut ui, Role::TableCell);
    let news: Vec<_> = cells.chunks(7).map(|r| r[3].0.as_str()).collect();
    assert_eq!(news, ["11", "22", "33"]);
    for row in cells.chunks(7) {
        for (cell, head) in row.iter().zip(&heads) {
            let (cell, head) = (cell.1, head.1);
            let middle = |b: [f32; 4]| b[0] + b[2] / 2.;
            assert!((middle(cell) - middle(head)).abs() < 0.1);
        }
    }

    ui.click(Find::key("set-select-1"));
    ui.click(Find::key("set-row-2"));
    assert_eq!(nodes(&mut ui, Role::TableCell).len(), 4 * 7);
    let filter = |ui: &mut rxui::TestUi<Desk>, text: &str| {
        let text = text.to_owned();
        ui.update(|d, cx| {
            d.sets_mut(false).search = text;
            cx.notify();
        });
    };
    let row = ui.find(Find::key("set-row-2"));
    assert!(row.has_focus);
    filter(&mut ui, "m");
    // Its details stay open, and the row is still the same element.
    assert_eq!(nodes(&mut ui, Role::TableCell).len(), 2 * 7);
    let filtered = ui.find(Find::key("set-row-2"));
    assert_eq!(filtered.name, row.name);
    assert!(filtered.has_focus);
    ui.click(Find::key("set-select-2"));
    filter(&mut ui, "");
    assert_eq!(nodes(&mut ui, Role::TableCell).len(), 4 * 7);
    ui.read(|d| {
        let sets = &d.tabs[d.current].parameters.sets;
        assert_eq!(sets.expanded.as_deref(), Some("m"));
        let review = sets.review.as_ref().unwrap();
        assert_eq!(review.selected, BTreeSet::from(["z".into()]));
    });
    assert!(b.writes.lock().unwrap().is_empty());
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}

#[test]
fn review_columns_keep_the_width_that_the_user_sets() {
    use rxui::Role;
    let b = Bench::new(Fault::None);
    let mut ui = reviewing(&b);
    let before = nodes(&mut ui, Role::ColumnHeader);
    ui.click((Role::ColumnHeader, "Status"));
    ui.key(rxui::Key::Right.with_shift());
    let after = nodes(&mut ui, Role::ColumnHeader);
    assert_eq!(after[6].1[2], before[6].1[2] + 8.);
    // The parameter column gives way, so the table still fits its dialog.
    assert_eq!(after[1].1[2], before[1].1[2] - 8.);

    ui.update(|d, cx| {
        d.sets_mut(false).leave_review();
        cx.notify();
    });
    ui.settle();
    ui.read(|d| assert_eq!(d.tabs[d.current].parameters.sets.widths.len(), 1));
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}

#[test]
fn tab_reaches_review_rows_that_start_out_of_view() {
    let b = Bench::new(Fault::None);
    let mut review = b.selected();
    let last = review.desired.parameters[2].clone();
    for n in 3..40 {
        let mut entry = last.clone();
        entry.id = format!("extra-{n}");
        review.desired.parameters.push(entry);
    }
    let mut ui = showing(review);
    assert!(ui.has(Find::key("set-row-0")));
    assert!(!ui.has(Find::key("set-row-39")));
    let mut reached = 0;
    for _ in 0..80 {
        ui.key(rxui::Key::Tab);
        ui.settle();
        if ui
            .find_all(Find::key(format!("set-row-{reached}")))
            .iter()
            .any(|e| e.has_focus)
        {
            reached += 1;
        }
    }
    assert_eq!(reached, 40);
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}

#[test]
fn dismissal_during_a_set_write_keeps_progress_and_never_dispatches() {
    let b = Bench::new(Fault::None);
    let plan = b.selected().plan(&b.endpoint.session).unwrap();
    let progress = plan.progress();
    let mut ui = reviewing(&b);
    ui.update(|desk, cx| {
        let sets = desk.sets_mut(false);
        sets.review = None;
        sets.progress = Some(progress.clone());
        cx.notify();
    });
    assert!(ui.find(Find::key("sets-close")).is_disabled);
    ui.key(rxui::Key::Escape);
    ui.click_at([1., 1.]);
    assert!(ui.has(Find::key("set-cancel")));
    assert!(!progress.cancelled());
    ui.click(Find::key("set-cancel"));
    assert!(progress.cancelled());
    assert!(ui.find(Find::key("set-cancel")).is_disabled);
    assert!(b.writes.lock().unwrap().is_empty());
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}

#[test]
fn escaping_a_set_review_does_not_write() {
    let b = Bench::new(Fault::None);
    let mut ui = reviewing(&b);
    ui.key(rxui::Key::Escape);
    assert!(!ui.has(Find::key("sets-review")));
    assert!(ui.read(|d| d.tabs[d.current].parameters.sets.review.is_none()));
    assert!(b.writes.lock().unwrap().is_empty());
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}

#[test]
fn rejected_draft_survives_leaving_the_editor_and_a_changed_target() {
    use crate::{Tab, Workspace, docking::Panel, reader::Pump, tests::panel};
    use rxui::{Key, TestUi};
    let b = Bench::new(Fault::Reject);
    let mut desk = Desk::new(Arc::new(b._runtime), Pump::new(|| true).unwrap(), None).unwrap();
    desk.tabs.push(Tab::from_workspace(
        Workspace::empty(b.endpoint.session).unwrap(),
    ));
    let i = desk.tabs[0]
        .parameters
        .rows
        .iter()
        .position(|r| r.spec.info.id == "a")
        .unwrap();
    let mut ui = TestUi::new(desk, [1440., 900.]);
    panel(&mut ui, Panel::Tuning);
    ui.click(Find::key(format!("tune-{i}")));
    ui.finish_tasks();
    ui.click(Find::key(format!("param-{i}-0")));
    ui.key(Key::Char('a').with_command());
    ui.write("22");
    assert!(b.writes.lock().unwrap().is_empty());
    ui.click(Find::key("param-apply"));
    ui.finish_tasks();
    assert_eq!(*b.writes.lock().unwrap(), [1]);
    assert_eq!(b.values.lock().unwrap()[1], 2);
    ui.click(Find::key("param-close"));
    ui.click(Find::key(format!("tune-{i}")));
    assert_eq!(ui.find(Find::key(format!("param-{i}-0"))).text, "22");
    b.values.lock().unwrap()[1] = 99;
    ui.click(Find::key("param-refresh"));
    ui.finish_tasks();
    ui.read(|d| {
        let row = &d.tabs[0].parameters.rows[i];
        assert_eq!(row.draft, ["22"]);
        assert!(row.conflict() && row.overlapping(0) && !row.can_apply());
    });
    assert!(ui.find(Find::key("param-rebase")).is_disabled);
    assert_eq!(*b.writes.lock().unwrap(), [1]);
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}
