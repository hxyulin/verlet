//! The Browser over a board that declares every kind of value. Its sources
//! count their calls, so a test can tell navigation from a request.
use super::browse::open;
use super::*;
use crate::browse::Filter;
use crate::docking::Panel;
use rxui::{KeyboardKey, SemanticRole, TestUi, TextInputEvent};
use std::sync::atomic::{AtomicUsize, Ordering};
use verlet_core::{
    Availability, Capability, Descriptor, Field, Limits, MockHandlers, MockSignal, MockTarget,
    Operation, Role, ScalarType, Signature, Unit, tree::NodeRef,
};

#[derive(Clone, Default)]
pub(super) struct Calls {
    samples: Arc<AtomicUsize>,
    writes: Arc<AtomicUsize>,
    invocations: Arc<AtomicUsize>,
}

impl Calls {
    pub(super) fn all(&self) -> [usize; 3] {
        [&self.samples, &self.writes, &self.invocations].map(|n| n.load(Ordering::Relaxed))
    }
}

fn at(id: &str) -> NodeRef {
    NodeRef::capability(id.parse().unwrap())
}

fn real() -> Descriptor {
    Descriptor::scalar(ScalarType::F32)
}

/// `motor.kp` is a writable scalar and `motor.limit` has no write binding.
/// Both voltages display one path. `imu.temp` is blocked.
pub(super) fn board(calls: &Calls) -> MockTarget {
    let mut target = MockTarget::new("bench".parse().unwrap());
    let sampled = |value: Value| {
        let samples = calls.samples.clone();
        move |_| {
            samples.fetch_add(1, Ordering::Relaxed);
            Ok(value.clone())
        }
    };
    for (id, path) in [
        ("motor.speed", "motor.speed"),
        ("adc.voltage", "bus.voltage"),
        ("est.voltage", "bus.voltage"),
        ("imu.temp", "imu.temp"),
    ] {
        let descriptor = real().with_unit(Unit::RadiansPerSecond);
        let mut signal =
            MockSignal::structured(id.parse().unwrap(), descriptor, sampled(Value::F32(1.)))
                .with_path(path);
        if id == "imu.temp" {
            for op in [Operation::Read, Operation::Subscribe] {
                signal = signal.with_status(op, Availability::Blocked("Calibrating".into()));
            }
        }
        target.add_signal(signal).unwrap();
    }
    let record = Descriptor::record("Gains", vec![Field::new("kp", real())]);
    for (id, ty, value, exposed) in [
        (
            "motor.kp",
            real().with_limits(Limits::F32(0., 5.)),
            Value::F32(0.5),
            &[Operation::Read, Operation::Write][..],
        ),
        (
            "motor.config",
            record,
            Value::Record([("kp".into(), Value::F32(2.))].into()),
            &[Operation::Read, Operation::Write],
        ),
        ("motor.limit", real(), Value::F32(9.), &[Operation::Read]),
    ] {
        let writes = calls.writes.clone();
        target
            .add_capability(
                Capability::new(
                    id.parse().unwrap(),
                    vec![Role::Parameter],
                    vec![Signature::Read(ty.clone()), Signature::Write(ty)],
                ),
                exposed,
                MockHandlers::default()
                    .sample(sampled(value))
                    .write(move |_| {
                        writes.fetch_add(1, Ordering::Relaxed);
                        Ok(())
                    }),
            )
            .unwrap();
    }
    let invocations = calls.invocations.clone();
    target
        .add_capability(
            Capability::new(
                "motor.home".parse().unwrap(),
                vec![Role::Procedure],
                vec![Signature::Invoke {
                    input: Descriptor::record("HomeRequest", vec![Field::new("offset", real())]),
                    output: Descriptor::invocation_id(),
                }],
            ),
            &[Operation::Invoke],
            MockHandlers::default().invoke(move |input| {
                invocations.fetch_add(1, Ordering::Relaxed);
                Ok(input)
            }),
        )
        .unwrap();
    target
}

fn listed(tab: &Tab) -> Vec<String> {
    (0..tab.browse.state.rows().len())
        .map(|i| tab.browse.state.node(i).label.clone())
        .collect()
}

#[test]
fn each_filter_lists_its_kind_and_all_keeps_what_has_no_value() {
    let calls = Calls::default();
    let runtime = Runtime::new();
    let session = open(&runtime, board(&calls));
    let mut tab = Tab::from_workspace(Workspace::empty(session).unwrap());
    let mut rows = |filter| {
        tab.narrow(String::new(), filter);
        listed(&tab)
    };
    let all = rows(Filter::All);
    for label in ["speed", "kp", "config", "limit", "home", "temp"] {
        assert!(all.iter().any(|l| l == label), "{label} in {all:?}");
    }
    let signals = rows(Filter::Signals);
    assert!(!signals.contains(&"home".into()));
    // A parameter with a read is a signal too.
    assert!(signals.contains(&"config".into()) && signals.contains(&"temp".into()));
    // Groups that lead to no parameter go away with their rows.
    assert_eq!(
        rows(Filter::Parameters),
        ["motor", "kp", "config", "kp", "limit"]
    );
    assert!(!rows(Filter::Session).iter().any(|l| l == "motor"));

    tab.narrow("home".into(), Filter::Signals);
    assert!(listed(&tab).is_empty() && tab.selected.is_none());
    tab.narrow("home".into(), Filter::All);
    assert_eq!(tab.browse.selected(), Some(&at("motor.home")));
    assert_eq!(calls.all(), [0; 3]);
}

#[test]
fn a_hidden_choice_returns_unless_the_user_makes_another() {
    let calls = Calls::default();
    let runtime = Runtime::new();
    let session = open(&runtime, board(&calls));
    let mut tab = Tab::from_workspace(Workspace::empty(session).unwrap());
    let home = at("motor.home");
    tab.show(&home);
    // The filter and the search each preview another row.
    tab.narrow(String::new(), Filter::Parameters);
    assert_ne!(tab.browse.selected(), Some(&home));
    tab.narrow("voltage".into(), Filter::All);
    assert!(tab.selected.is_some());
    tab.narrow(String::new(), Filter::All);
    assert_eq!(tab.browse.selected(), Some(&home));
    assert_eq!(tab.selected, None);

    // Using the previewed row makes it the choice.
    tab.narrow("voltage".into(), Filter::All);
    let preview = tab.browse.selected().cloned().unwrap();
    tab.browse.choose();
    tab.narrow(String::new(), Filter::All);
    assert_eq!(tab.browse.selected(), Some(&preview));
    assert_eq!(calls.all(), [0; 3]);
}

pub(super) fn window(desk: Desk) -> TestUi<Desk> {
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut ui = TestUi::new(&graphics, [1180, 780], desk).unwrap();
    ui.runtime()
        .configure_tasks(
            Arc::new(rxui::ThreadPoolExecutor::new(1, 1).unwrap()),
            || {},
        )
        .unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.parts().1.set_theme(crate::view::themes().dark).unwrap();
    ui.render().unwrap();
    ui
}

fn press(ui: &mut TestUi<Desk>, name: KeyboardKey) {
    key(ui, name);
    ui.render().unwrap();
}

/// Cmd+F on macOS and Ctrl+F elsewhere.
fn find(ui: &mut TestUi<Desk>) {
    ui.key(rxui::KeyEvent {
        key: KeyboardKey::Character("f".into()),
        physical_key: Default::default(),
        pressed: true,
        repeat: false,
        modifiers: rxui::Modifiers {
            meta: cfg!(target_os = "macos"),
            control: !cfg!(target_os = "macos"),
            ..Default::default()
        },
    })
    .unwrap();
    ui.render().unwrap();
}

fn retype(ui: &mut TestUi<Desk>, text: &str) {
    ui.text_input(TextInputEvent::SelectAll).unwrap();
    ui.text_input(TextInputEvent::Insert(text.into())).unwrap();
    ui.render().unwrap();
}

/// Whether focus is on an element or inside it.
pub(super) fn focused_in(ui: &mut TestUi<Desk>, name: &'static str) -> bool {
    let Some(area) = ui.element(name).unwrap().map(|e| e.id) else {
        return false;
    };
    let mut at = ui.ui().focused_element();
    while let Some(id) = at {
        if id == area {
            return true;
        }
        at = ui.ui().semantic_node(id).and_then(|n| n.parent);
    }
    false
}

fn selected(ui: &mut TestUi<Desk>) -> Option<NodeRef> {
    ui.read(|d| d.tabs[d.current].browse.selected().cloned())
}

fn pick(ui: &mut TestUi<Desk>, row: &NodeRef) {
    assert!(ui.click(crate::browse::key(row)).unwrap());
    ui.render().unwrap();
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_browser_requests_only_what_a_control_asks_for() {
    let calls = Calls::default();
    let runtime = Arc::new(Runtime::new());
    let session = open(&runtime, board(&calls));
    let mut desk = Desk::new(runtime, Pump::new(|| true).unwrap(), None).unwrap();
    desk.tabs
        .push(Tab::from_workspace(Workspace::empty(session).unwrap()));
    let mut ui = window(desk);

    let motor = crate::browse::key(&NodeRef::Group("motor".into()));
    assert!(
        ui.element(crate::browse::key(&at("motor.kp")))
            .unwrap()
            .is_some()
    );
    assert!(ui.click(motor.clone()).unwrap());
    assert!(
        ui.element(crate::browse::key(&at("motor.kp")))
            .unwrap()
            .is_none()
    );
    assert!(ui.click(motor).unwrap());
    assert!(
        ui.element(crate::browse::key(&at("motor.kp")))
            .unwrap()
            .is_some()
    );
    // Every row, by pointer and then by arrow key and type-ahead.
    for id in [
        "motor.kp",
        "motor.config",
        "motor.limit",
        "motor.home",
        "imu.temp",
    ] {
        pick(&mut ui, &at(id));
        assert_eq!(selected(&mut ui), Some(at(id)));
        // A lone parameter waits for Edit, like any other.
        assert!(ui.element("param-0-0").unwrap().is_none());
    }
    press(&mut ui, KeyboardKey::Home);
    for _ in 0..20 {
        press(&mut ui, KeyboardKey::ArrowDown);
    }
    press(&mut ui, KeyboardKey::Home);
    press(&mut ui, KeyboardKey::Character("k".into()));
    assert_eq!(selected(&mut ui), Some(at("motor.kp")));
    press(&mut ui, KeyboardKey::Enter);
    assert!(focused_in(&mut ui, "details"));
    assert_eq!(calls.all(), [0; 3]);
    assert!(ui.read(|d| d.tabs[0].work.rows.is_empty()));

    // A reference names each of two rows that share a path.
    let names: Vec<_> = ui
        .ui()
        .semantics()
        .filter(|n| n.role == SemanticRole::TreeItem)
        .filter_map(|n| n.label.map(str::to_owned))
        .collect();
    for label in ["voltage · adc.voltage", "voltage · est.voltage"] {
        assert!(names.iter().any(|n| n == label), "{label} in {names:?}");
    }

    // No write binding leaves a read. Tuning can show the value, not edit it.
    pick(&mut ui, &at("motor.limit"));
    let read_only = ui.read(|d| {
        let rows = &d.tabs[0].parameters.rows;
        let limit = rows.iter().find(|r| r.spec.info.id == "motor.limit");
        limit.unwrap().spec.info.read_only.is_some()
    });
    assert!(read_only && ui.element("param-edit").unwrap().is_some());
    assert!(!ui.semantics("read").unwrap().unwrap().disabled);
    // Ordinary actions stay quiet. The information icon explains the routes.
    for (key, show) in [("param-edit", false), ("signal-info", true)] {
        let b = ui.element(key).unwrap().unwrap().bounds;
        ui.pointer(rxui::PointerEvent::Moved([b.x + 10., b.y + 10.]))
            .unwrap();
        for ms in [5, 30, 750] {
            ui.runtime()
                .begin_frame(std::time::Duration::from_millis(ms));
            ui.render().unwrap();
        }
        assert_eq!(ui.element("tooltip").unwrap().is_some(), show, "{key}");
    }
    assert!(ui.click("signal-info").unwrap());
    assert!(ui.element("signal-routes").unwrap().is_some());
    press(&mut ui, KeyboardKey::Escape);
    assert!(ui.read(|d| d.tabs[0].routes_for.is_none()));
    // RXUI may still draw the exit animation after releasing the controls.
    assert!(ui.semantics("close-routes").unwrap().is_none());
    // A procedure and a blocked signal offer nothing to start.
    pick(&mut ui, &at("motor.home"));
    for control in ["read", "watch", "param-edit"] {
        assert!(ui.element(control).unwrap().is_none(), "{control}");
    }
    let details = ui.element("details").unwrap().unwrap().id;
    let text = row_texts(&mut ui, details).join("\n");
    assert!(text.contains("HomeRequest { offset: f32 }"), "{text}");
    pick(&mut ui, &at("imu.temp"));
    for control in ["read", "watch", "plot"] {
        let node = ui.semantics(control).unwrap();
        assert!(node.is_none_or(|n| n.disabled), "{control}");
    }
    let details = ui.element("details").unwrap().unwrap().id;
    let text = row_texts(&mut ui, details).join("\n");
    assert!(text.contains("Calibrating"), "{text}");
    assert_eq!(calls.all(), [0; 3]);

    // Edit reads one baseline. Reopening a draft reads nothing.
    pick(&mut ui, &at("motor.kp"));
    assert!(ui.click("param-edit").unwrap());
    finish(&mut ui);
    assert_eq!(calls.all(), [1, 0, 0]);
    assert!(ui.click("param-0-0").unwrap());
    retype(&mut ui, "9");
    assert!(ui.semantics("param-apply").unwrap().unwrap().disabled);
    retype(&mut ui, "1.5");
    assert!(!ui.semantics("param-apply").unwrap().unwrap().disabled);
    // Another selection in the Browser keeps the draft and its card.
    panel(&mut ui, Panel::Browser);
    pick(&mut ui, &at("motor.home"));
    panel(&mut ui, Panel::Tuning);
    assert_eq!(
        ui.read(|d| d.tabs[0].parameters.rows[0].draft[0].clone()),
        "1.5"
    );
    // Closing the card keeps the draft. Only Discard clears it.
    assert!(ui.click("param-close").unwrap());
    assert!(ui.element("param-card").unwrap().is_none());
    assert!(ui.click("tune-0").unwrap());
    assert!(ui.read(|d| d.tabs[0].parameters.rows[0].open));
    assert!(ui.read(|d| d.tabs[0].parameters.rows[0].draft[0] == "1.5"));
    assert!(ui.click("param-discard").unwrap());
    assert!(focused_in(&mut ui, "param-card"));
    assert!(ui.element("param-discard").unwrap().is_none());
    assert!(ui.click("param-close").unwrap());
    assert!(ui.element("param-0-0").unwrap().is_none());
    panel(&mut ui, Panel::Browser);
    assert_eq!(calls.all(), [1, 0, 0]);

    // A disconnected tab stays readable and starts nothing.
    let root = ui.entity().clone();
    ui.runtime().update(|cx| {
        root.update(cx, |desk, _| {
            let id = desk.active().work.id;
            desk.disconnect(id);
        })
    });
    ui.render().unwrap();
    pick(&mut ui, &at("motor.speed"));
    for control in ["read", "watch", "plot"] {
        assert!(
            ui.semantics(control).unwrap().unwrap().disabled,
            "{control}"
        );
    }
    for (theme, name) in [
        (crate::view::themes().dark, "browser-dark"),
        (crate::view::themes().light, "browser-light"),
    ] {
        ui.parts().1.set_theme(theme).unwrap();
        frame(&mut ui, name, [1180, 780]);
    }
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_browser_walkthrough_finds_and_edits_a_gain_beside_a_watch() {
    let mut ui = window(demo_desk());
    assert!(ui.click("open-menu").unwrap());
    assert!(ui.click("new-tuning").unwrap());
    finish(&mut ui);
    ui.render().unwrap();
    let config = at("motor.config");
    assert_eq!(selected(&mut ui), Some(config.clone()));
    let gains = |ui: &mut TestUi<Desk>| {
        ui.read(|d| {
            let session = d.tabs[d.current].work.session.local();
            let id = "motor.config".parse().unwrap();
            session.read_fresh(&id).unwrap().value
        })
    };
    let before = gains(&mut ui);
    let watches = |ui: &mut TestUi<Desk>| ui.read(|d| d.tabs[d.current].work.rows.len());
    let watched = watches(&mut ui);

    // Search, step into the results, open the details and edit.
    find(&mut ui);
    assert!(focused_in(&mut ui, "search"));
    retype(&mut ui, "config kp");
    press(&mut ui, KeyboardKey::ArrowDown);
    let kp = selected(&mut ui).unwrap();
    assert_eq!(
        kp,
        crate::tests::browse::value(
            "motor.config",
            vec![verlet_core::Selector::Field("kp".into())]
        )
    );
    assert!(!focused_in(&mut ui, "search"));
    press(&mut ui, KeyboardKey::Enter);
    assert!(focused_in(&mut ui, "details"));
    // The field offers its whole record.
    assert!(ui.click("param-edit").unwrap());
    finish(&mut ui);
    ui.render().unwrap();
    assert!(ui.click("param-0-0").unwrap());
    for invalid in ["fast", "-1"] {
        retype(&mut ui, invalid);
        assert!(ui.semantics("param-apply").unwrap().unwrap().disabled);
    }
    retype(&mut ui, "1.8");
    frame(&mut ui, "browser-edit", [1180, 780]);

    // Leaving by Escape and clearing the search keeps the draft.
    press(&mut ui, KeyboardKey::Escape);
    assert!(focused_in(&mut ui, "tuning-search"));
    // Find brings the Browser back in front of Tuning.
    find(&mut ui);
    ui.render().unwrap();
    assert!(focused_in(&mut ui, "search"));
    press(&mut ui, KeyboardKey::ArrowDown);
    press(&mut ui, KeyboardKey::Escape);
    assert!(ui.read(|d| d.tabs[d.current].search.is_empty()));
    assert_eq!(selected(&mut ui), Some(kp));
    let draft =
        |ui: &mut TestUi<Desk>| ui.read(|d| d.tabs[d.current].parameters.rows[0].draft[0].clone());
    assert_eq!(draft(&mut ui), "1.8");
    assert_eq!(gains(&mut ui), before);
    assert_eq!(watches(&mut ui), watched);

    panel(&mut ui, Panel::Tuning);
    assert!(ui.click("param-apply").unwrap());
    finish(&mut ui);
    assert_ne!(gains(&mut ui), before);
    assert_eq!(watches(&mut ui), watched);
}
