//! The Browser over a board that declares every kind of value. Its sources
//! count their calls, so a test can tell navigation from a request.
use super::browse::open;
use super::*;
use crate::browse::Filter;
use crate::docking::Panel;
use rxui::{Key as KeyboardKey, Role as SemanticRole, TestUi};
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
        .map(|i| tab.browse.state.rows().get_at(i).unwrap().label.clone())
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

pub(super) fn window(desk: Desk) -> TestUi<Desk, rxui::render::engine::Engine> {
    let mut ui = crate::tests::rendered(desk, [1180., 780.]);

    ui.window().set_theme(crate::view::themes().dark().clone());
    ui.settle();
    ui.settle();
    ui
}

fn press(ui: &mut TestUi<Desk, rxui::render::engine::Engine>, name: KeyboardKey) {
    key(ui, name);
    ui.settle();
}

/// Cmd+F on macOS and Ctrl+F elsewhere.
fn find(ui: &mut TestUi<Desk, rxui::render::engine::Engine>) {
    ui.key(rxui::Key::Char('f').with_command());
}

fn retype(ui: &mut TestUi<Desk, rxui::render::engine::Engine>, text: &str) {
    ui.key(rxui::Key::Char('a').with_command());
    ui.write(text);
    ui.settle();
}

/// Whether focus is on an element or inside it.
pub(super) fn focused_in(
    ui: &mut TestUi<Desk, impl rxui::render::text::TextEngine>,
    name: &'static str,
) -> bool {
    ui.find_all(Find::key(name)).iter().any(|n| n.has_focus)
        || ui
            .find_all(Find::default().inside(Find::key(name)))
            .iter()
            .any(|n| n.has_focus)
}

fn selected(ui: &mut TestUi<Desk, rxui::render::engine::Engine>) -> Option<NodeRef> {
    ui.read(|d| d.tabs[d.current].browse.selected().cloned())
}

fn pick(ui: &mut TestUi<Desk, rxui::render::engine::Engine>, row: &NodeRef) {
    ui.click(Find::key(crate::browse::key(row)));
    ui.settle();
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
    assert!(ui.has(Find::key(crate::browse::key(&at("motor.kp")))));
    ui.click(Find::key(motor.clone()));
    assert!(!ui.has(Find::key(crate::browse::key(&at("motor.kp")))));
    ui.click(Find::key(motor));
    assert!(ui.has(Find::key(crate::browse::key(&at("motor.kp")))));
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
        assert!(!ui.has(Find::key("param-0-0")));
    }
    press(&mut ui, KeyboardKey::Home);
    for _ in 0..20 {
        press(&mut ui, KeyboardKey::Down);
    }
    press(&mut ui, KeyboardKey::Home);
    press(&mut ui, KeyboardKey::Char('k'));
    assert_eq!(selected(&mut ui), Some(at("motor.kp")));
    press(&mut ui, KeyboardKey::Enter);
    assert!(focused_in(&mut ui, "details"));
    assert_eq!(calls.all(), [0; 3]);
    assert!(ui.read(|d| d.tabs[0].work.rows.is_empty()));

    // A reference names each of two rows that share a path.
    let names: Vec<_> = ui
        .find_all(SemanticRole::TreeItem)
        .into_iter()
        .map(|n| n.name)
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
    assert!(read_only && ui.has(Find::key("param-edit")));
    assert!(!ui.find(Find::key("read")).is_disabled);
    // Ordinary actions stay quiet. The information icon explains the routes.
    for (key, show) in [("param-edit", false), ("signal-info", true)] {
        let b = ui.find(Find::key(key)).rect;
        ui.window().pointer_moved([b[0] + 10., b[1] + 10.]);
        ui.settle();
        for ms in [5, 30, 750] {
            ui.advance(web_time::Duration::from_millis(ms));
            ui.settle();
        }
        assert_eq!(
            ui.has("Show how Verlet reads this value, available rates and memory address."),
            show,
            "{key}"
        );
    }
    ui.click(Find::key("signal-info"));
    assert!(ui.has(Find::key("signal-routes")));
    press(&mut ui, KeyboardKey::Escape);
    assert!(ui.read(|d| d.tabs[0].routes_for.is_none()));
    // RXUI may still draw the exit animation after releasing the controls.
    assert!(!ui.has(Find::key("close-routes")));
    // A procedure and a blocked signal offer nothing to start.
    pick(&mut ui, &at("motor.home"));
    for control in ["read", "watch", "param-edit"] {
        assert!(!ui.has(Find::key(control)), "{control}");
    }
    let details = Find::key("details");
    let text = row_texts(&mut ui, details).join("\n");
    assert!(text.contains("HomeRequest { offset: f32 }"), "{text}");
    pick(&mut ui, &at("imu.temp"));
    for control in ["read", "watch", "plot"] {
        let node = ui.find_all(Find::key(control)).into_iter().next();
        assert!(node.is_none_or(|n| n.is_disabled), "{control}");
    }
    let details = Find::key("details");
    let text = row_texts(&mut ui, details).join("\n");
    assert!(text.contains("Calibrating"), "{text}");
    assert_eq!(calls.all(), [0; 3]);

    // Edit reads one baseline. Reopening a draft reads nothing.
    pick(&mut ui, &at("motor.kp"));
    ui.click(Find::key("param-edit"));
    finish(&mut ui);
    assert_eq!(calls.all(), [1, 0, 0]);
    ui.click(Find::key("param-0-0"));
    retype(&mut ui, "9");
    assert!(ui.find(Find::key("param-apply")).is_disabled);
    retype(&mut ui, "1.5");
    assert!(!ui.find(Find::key("param-apply")).is_disabled);
    // Another selection in the Browser keeps the draft and its card.
    panel(&mut ui, Panel::Browser);
    pick(&mut ui, &at("motor.home"));
    panel(&mut ui, Panel::Tuning);
    assert_eq!(
        ui.read(|d| d.tabs[0].parameters.rows[0].draft[0].clone()),
        "1.5"
    );
    // Closing the card keeps the draft. Only Discard clears it.
    ui.click(Find::key("param-close"));
    assert!(!ui.has(Find::key("param-card")));
    ui.click(Find::key("tune-0"));
    assert!(ui.read(|d| d.tabs[0].parameters.rows[0].open));
    assert!(ui.read(|d| d.tabs[0].parameters.rows[0].draft[0] == "1.5"));
    ui.click(Find::key("param-discard"));
    assert!(focused_in(&mut ui, "param-card"));
    assert!(!ui.has(Find::key("param-discard")));
    ui.click(Find::key("param-close"));
    assert!(!ui.has(Find::key("param-0-0")));
    panel(&mut ui, Panel::Browser);
    assert_eq!(calls.all(), [1, 0, 0]);

    // A disconnected tab stays readable and starts nothing.
    ui.update(|desk, cx| {
        cx.notify();
        let id = desk.active().work.id;
        desk.disconnect(id);
    });
    ui.settle();
    pick(&mut ui, &at("motor.speed"));
    for control in ["read", "watch", "plot"] {
        assert!(ui.find(Find::key(control)).is_disabled, "{control}");
    }
    for (theme, name) in [
        (crate::view::themes().dark().clone(), "browser-dark"),
        (crate::view::themes().light().clone(), "browser-light"),
    ] {
        ui.window().set_theme(theme);
        ui.settle();
        frame(&mut ui, name, [1180, 780]);
    }
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_browser_walkthrough_finds_and_edits_a_gain_beside_a_watch() {
    let mut ui = window(demo_desk());
    ui.click(Find::key("open-menu"));
    ui.click(Find::key("new-tuning"));
    finish(&mut ui);
    ui.settle();
    let config = at("motor.config");
    assert_eq!(selected(&mut ui), Some(config.clone()));
    let gains = |ui: &mut TestUi<Desk, rxui::render::engine::Engine>| {
        ui.read(|d| {
            let session = d.tabs[d.current].work.session.local();
            let id = "motor.config".parse().unwrap();
            session.read_fresh(&id).unwrap().value
        })
    };
    let before = gains(&mut ui);
    let watches = |ui: &mut TestUi<Desk, rxui::render::engine::Engine>| {
        ui.read(|d| d.tabs[d.current].work.rows.len())
    };
    let watched = watches(&mut ui);

    // Search, step into the results, open the details and edit.
    find(&mut ui);
    assert!(focused_in(&mut ui, "search"));
    retype(&mut ui, "config kp");
    press(&mut ui, KeyboardKey::Down);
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
    ui.click(Find::key("param-edit"));
    finish(&mut ui);
    ui.settle();
    ui.click(Find::key("param-0-0"));
    for invalid in ["fast", "-1"] {
        retype(&mut ui, invalid);
        assert!(ui.find(Find::key("param-apply")).is_disabled);
    }
    retype(&mut ui, "1.8");
    frame(&mut ui, "browser-edit", [1180, 780]);

    // Leaving by Escape and clearing the search keeps the draft.
    press(&mut ui, KeyboardKey::Escape);
    assert!(focused_in(&mut ui, "tuning-search"));
    // Find brings the Browser back in front of Tuning.
    find(&mut ui);
    ui.settle();
    assert!(focused_in(&mut ui, "search"));
    press(&mut ui, KeyboardKey::Down);
    press(&mut ui, KeyboardKey::Escape);
    assert!(ui.read(|d| d.tabs[d.current].search.is_empty()));
    assert_eq!(selected(&mut ui), Some(kp));
    let draft = |ui: &mut TestUi<Desk, rxui::render::engine::Engine>| {
        ui.read(|d| d.tabs[d.current].parameters.rows[0].draft[0].clone())
    };
    assert_eq!(draft(&mut ui), "1.8");
    assert_eq!(gains(&mut ui), before);
    assert_eq!(watches(&mut ui), watched);

    panel(&mut ui, Panel::Tuning);
    ui.click(Find::key("param-apply"));
    finish(&mut ui);
    assert_ne!(gains(&mut ui), before);
    assert_eq!(watches(&mut ui), watched);
}

#[test]
fn browser_filter_menu_tracks_the_selected_filter() {
    let mut ui = TestUi::new(demo_desk(), [1180., 780.]);
    for next in [
        Filter::Signals,
        Filter::Parameters,
        Filter::Session,
        Filter::All,
    ] {
        let current = ui.read(|d| d.tabs[d.current].browse.filter());
        ui.click(Find::key("browser-filter"));
        for filter in Filter::EACH {
            let item = ui.find(Find::key(format!(
                "filter-{}",
                filter.title().to_lowercase()
            )));
            assert_eq!(item.name, filter.title());
            assert_eq!(item.checked, Some((filter == current).into()));
        }
        ui.click(Find::key(format!("filter-{}", next.title().to_lowercase())));
        assert_eq!(ui.read(|d| d.tabs[d.current].browse.filter()), next);
    }
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}

#[test]
fn watch_values_advance_without_an_input_event() {
    let mut desk = demo_desk();
    until(&mut desk, |w| {
        w.rows.iter().all(|row| !row.live.events.is_empty())
    });
    desk.change_panels(|dock| dock.show(Panel::Watches));
    let idx = desk.active().work.rows[0].node;
    let entity = rxui::Entity::new(desk);
    let mut ui = TestUi::of(&entity, [1440., 900.]);
    ui.settle();
    let latest = Find::key(format!("latest-{idx}"));
    let before = ui.find(latest.clone()).text;
    let start = Instant::now();
    loop {
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "watch never advanced beyond {before}"
        );
        std::thread::sleep(Duration::from_millis(10));
        entity.update(Desk::woken);
        ui.settle();
        if ui.find(latest.clone()).text != before {
            break;
        }
    }
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_stream_panels_preserve_order_and_clear_the_display() {
    use crate::can::Item;
    use crate::console::{Console, Line};
    use verlet_core::can::{CapturedFrame, Event};
    let mut desk = demo_desk();
    let mut console = Console::new(0x20000000, None, None);
    console.lines.extend((0..1000).map(|i| Line {
        text: format!("Received frame {i}"),
        level: None,
    }));
    console.partial = "Pending".into();
    let copy = console.copy_text();
    desk.active().console = Some(console);
    desk.change_panels(|dock| dock.set_console(true, true));
    let mut ui = rendered(desk, [1180., 780.]);
    frame(&mut ui, "console-stream", [1180, 780]);
    assert!(
        ui.warnings().is_empty(),
        "initial console {:?}",
        ui.warnings()
    );
    assert!(ui.has("Pending") && ui.has("Received frame 999"));
    assert!(!ui.has("Received frame 0"));
    ui.click(Find::key("rtt-copy"));
    assert_eq!(ui.clipboard(), Some(copy));
    ui.click(Find::key("rtt-clear"));
    assert!(!ui.has("Pending") && !ui.has("Received frame 999"));
    ui.update(|d, cx| {
        d.active().can.window.items.extend((0..1000).map(|i| {
            let f = CapturedFrame::new(i, 1000 * (i + 1), 0x201, 2, &[1, i as u8]).unwrap();
            Item::Event(Event::Frame(f))
        }));
        d.change_panels(|dock| dock.set_can(true, true));
        cx.notify();
    });
    frame(&mut ui, "can-stream", [1180, 780]);
    assert!(ui.warnings().is_empty(), "initial CAN {:?}", ui.warnings());
    assert!(ui.has("1000000"));
    ui.click(Find::key("can-group"));
    frame(&mut ui, "can-by-id", [1180, 780]);
    assert_eq!(ui.find_all(SemanticRole::TableRow).len(), 1);
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}

#[test]
fn repeated_dialogs_leave_the_live_browser_unchanged() {
    let mut ui = TestUi::new(demo_desk(), [1180., 780.]);
    let selected = ui.read(|d| d.tabs[d.current].browse.selection.clone());
    for _ in 0..3 {
        ui.update(|d, cx| {
            d.show_page(crate::workspace::Page::Settings);
            cx.notify();
        });
        assert!(ui.read(|d| d.dashboard.open));
        ui.key(KeyboardKey::Escape);
        assert!(!ui.read(|d| d.dashboard.open));
        assert!(ui.has(Find::key("search")));
        assert_eq!(
            ui.read(|d| d.tabs[d.current].browse.selection.clone()),
            selected
        );
    }
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}

#[test]
fn search_focus_and_selection_return_with_the_browser() {
    let mut ui = TestUi::new(demo_desk(), [1180., 780.]);
    ui.click(Find::key("search"));
    ui.write("speed");
    let before = ui.read(|d| d.tabs[d.current].browse.selection.clone());
    assert!(before.is_some());
    ui.update(|d, cx| {
        d.change_panels(|dock| dock.toggle(Panel::Browser));
        cx.notify();
    });
    assert!(!ui.has(Find::key("search")));
    panel(&mut ui, Panel::Browser);
    assert!(focused_in(&mut ui, "search"));
    assert_eq!(
        ui.read(|d| d.tabs[d.current].browse.selection.clone()),
        before
    );
    ui.write("x");
    assert_eq!(ui.read(|d| d.tabs[d.current].search.clone()), "speedx");
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}

#[test]
fn browser_details_follow_the_default_and_compact_window_sizes() {
    let mut ui = TestUi::new(demo_desk(), [1280., 820.]);
    ui.settle();
    assert!(ui.has(Find::key("copy-reference")));
    ui.resize([760., 560.]);
    panel(&mut ui, Panel::Browser);
    assert!(!ui.has(Find::key("copy-reference")));
    ui.click(Find::key("details-toggle"));
    assert!(ui.has(Find::key("copy-reference")));
}
