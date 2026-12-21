use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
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
    doc.save_as(&path).unwrap();
    assert!(Document::parse(EXAMPLE).unwrap().save_as(&path).is_err());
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
    let session = target.open().unwrap();
    let ids = ["tuning.drive.fl.sign".to_owned()];
    let proposals = Document::parse(&EXAMPLE.replace("value = \"-1\"", "value = \"-0\"")).unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 0);
    let snapshot = observe(&session, None, "Active".into(), &ids, Some(&proposals)).unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    assert_eq!(
        proposals.compare(Some(&snapshot))[2].decision,
        Decision::OutsideLimits
    );
    assert!(snapshot.doc.source.as_ref().unwrap().build_id.is_none());
    let mut sets = Sets::default();
    sets.captured(snapshot);
    let partial = observe(
        &session,
        None,
        "New".into(),
        &["failed".into(), ids[0].clone()],
        None,
    )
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
    use rxui::{
        TestUi,
        TextInputEvent::{Insert, SelectAll},
        drawing::GraphicsContext,
    };
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut ui = TestUi::new(&graphics, [1180, 780], demo_desk()).unwrap();
    ui.runtime()
        .configure_tasks(
            Arc::new(rxui::ThreadPoolExecutor::new(1, 1).unwrap()),
            || {},
        )
        .unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.render().unwrap();
    assert!(ui.click("new-tuning").unwrap());
    finish(&mut ui);
    ui.render().unwrap();
    assert!(ui.click("param-0-0").unwrap());
    ui.text_input(SelectAll).unwrap();
    ui.text_input(Insert("1.8".into())).unwrap();
    for key in [
        "parameter-sets",
        "sets-capture",
        "set-pick-motor.config",
        "sets-confirm",
    ] {
        assert!(ui.click(key).unwrap(), "{key}");
    }
    finish(&mut ui);
    ui.render().unwrap();
    assert!(ui.click("sets-read").unwrap());
    finish(&mut ui);
    ui.render().unwrap();
    assert!(ui.click("set-row-0").unwrap());
    assert!(ui.click("sets-changed").unwrap());
    assert!(ui.click("sets-close").unwrap());
    ui.read(|d| {
        let panel = &d.tabs[d.current].parameters;
        assert_eq!(panel.rows[0].draft[0], "1.8");
        let baseline = panel.sets.baseline.as_ref().unwrap();
        assert_eq!(baseline.parameters[0].fields()[0].value, Value::F32(0.5));
        assert!(baseline.compare(panel.sets.comparison.as_ref())[0].unchanged());
    });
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
    let session = target.open().unwrap();
    assert!(
        observe(
            &session,
            None,
            "capture".into(),
            &["a".into(), "b".into()],
            None
        )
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
    use rxui::{TestUi, drawing::GraphicsContext};
    let mut desk = Desk::new(
        Arc::new(verlet_core::Runtime::new()),
        Pump::new(|| true).unwrap(),
        None,
    )
    .unwrap();
    desk.offline_sets
        .choose(Some(Document::parse(RECORD).unwrap()));
    desk.offline_sets.comparison = Some(Observations::offline(Document::parse(EXAMPLE).unwrap()));
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut ui = TestUi::new(&graphics, [1180, 780], desk).unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.render().unwrap();
    assert!(ui.click("offline-sets").unwrap());
    ui.render().unwrap();
    assert!(ui.semantics("sets-read").unwrap().is_none());
    assert!(ui.semantics("sets-capture").unwrap().is_none());
    assert!(ui.click("sets-changed").unwrap());
    assert!(ui.click("set-row-0").unwrap());
    assert!(ui.click("sets-close").unwrap());
    assert!(ui.read(|desk| desk.tabs.is_empty() && !desk.offline_sets.show));
}
