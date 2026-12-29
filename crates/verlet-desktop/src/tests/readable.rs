//! Long names, wide values and long errors in the narrowest Browser.
use super::browser::window;
use super::*;
use crate::docking::Panel;

const LEFT: &str = "chassis.front_left_steering_module.wheel_velocity_controller";
const RIGHT: &str = "chassis.front_right_steering_module.wheel_velocity_controller";

fn target() -> verlet_core::MockTarget {
    verlet_core::mock_profile::target(&format!(
        r#"
        [target]
        id = "chassis"
        [[signals]]
        id = "big.counter"
        type = "u64"
        source = {{ constant = "18446744073709551615" }}
        [[signals]]
        id = "{LEFT}.measured_velocity"
        type = "f32"
        source = {{ constant = 1 }}
        [[signals]]
        id = "{RIGHT}.measured_velocity"
        type = "f32"
        source = {{ constant = 1 }}
        [[parameters]]
        id = "{LEFT}.gains"
        record = "WheelVelocityControllerGains"
        fields = [
          {{ name = "proportional_gain", type = "f32", default = 1234.5678, min = 0, max = 100000 }},
          {{ name = "proportional_gain_reverse", type = "u64", default = "18446744073709551615" }},
        ]
        "#
    ))
    .unwrap()
}

fn wide_desk() -> Desk {
    let runtime = Arc::new(Runtime::new());
    let session = super::browse::open(&runtime, target());
    let mut desk = Desk::new(runtime, Pump::new(|| true).unwrap(), None).unwrap();
    desk.tabs
        .push(Tab::from_workspace(Workspace::empty(session).unwrap()));
    desk
}

fn show(desk: &mut Desk, id: &str) {
    desk.active()
        .show(&NodeRef::capability(id.parse().unwrap()));
}

#[test]
fn a_new_request_replaces_an_old_error_and_dismissing_reveals_the_next() {
    let mut desk = wide_desk();
    show(&mut desk, "big.counter");
    let index = desk.active().selected.unwrap();
    desk.error = Some("could not open old.mcap".into());
    desk.active().rate = "fast".into();
    desk.watch(index, false);
    assert_eq!(desk.error, None);
    assert!(desk.active().error.as_ref().unwrap().contains("rate"));
    desk.error = Some("could not open old.mcap".into());
    desk.dismiss_error();
    assert!(desk.error.is_none() && desk.active().error.is_some());
    desk.dismiss_error();
    assert_eq!(desk.active().error, None);
}

#[test]
fn a_tree_row_knows_the_start_it_shares_with_a_sibling() {
    let mut desk = wide_desk();
    show(&mut desk, &format!("{LEFT}.gains"));
    let browse = &desk.active().browse;
    let shared: Vec<_> = (0..browse.state.rows().len())
        .map(|i| browse.state.rows().get_at(i).unwrap())
        .filter(|n| n.label.starts_with("proportional"))
        .map(|n| match browse.item(&n.key) {
            Some(crate::browse::Item::Node { shared, .. }) => *shared,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(shared, ["proportional_gain".len(); 2]);
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_narrow_browser_keeps_names_values_and_errors_readable() {
    let mut desk = wide_desk();
    show(&mut desk, "big.counter");
    let counter = desk.active().selected.unwrap();
    desk.watch(counter, false);
    until(&mut desk, |w| !w.rows[0].live.events.is_empty());
    show(&mut desk, &format!("{LEFT}.gains"));
    desk.error = Some("could not rebuild the chunk index of the recording. ".repeat(8));
    let mut ui = window(desk);
    let size = [960, 660];
    ui.resize(size.map(|v| v as f32));
    ui.settle();
    // Drag the divider past the minimum width of the Browser.
    let pane = ui.find(Find::key("details")).rect;
    let start = [pane[0] + pane[2] + 2.5, 300.];
    ui.window().pointer_moved(start);
    ui.settle();
    ui.window().pointer_pressed(rxui::PointerButton::Primary);
    ui.settle();
    ui.window().pointer_moved([100., 300.]);
    ui.settle();
    ui.window().pointer_moved([100., 300.]);
    ui.settle();
    ui.window().pointer_released(rxui::PointerButton::Primary);
    ui.settle();
    frame(&mut ui, "readable-narrow", size);
    let pane = ui.find(Find::key("details")).rect;
    assert!(pane[2] < 220., "{pane:?}");

    // Names wrap in full. One line of the title is about 18 points high.
    let title = ui.find(Find::key("details-title")).rect;
    assert!(title[3] > 30., "{title:?}");
    assert!(title[0] + title[2] <= pane[0] + pane[2], "{title:?}");
    ui.click(Find::key("param-edit"));
    finish(&mut ui);
    frame(&mut ui, "readable-tuning", size);
    for key in ["tuning-title", "param-name-0-0", "param-name-0-1"] {
        let b = ui.find(Find::key(key)).rect;
        assert!(b[0] + b[2] <= pane[0] + pane[2], "{key}: {b:?}");
    }
    let name = ui.find(Find::key("param-name-0-1"));
    assert_eq!(name.name, "proportional_gain_reverse");

    // A value that does not fit ends in an ellipsis and has a tooltip.
    let max = u64::MAX.to_string();
    for key in ["param-active-0-1".into(), format!("latest-{counter}")] {
        let node = ui.find(Find::key(key.clone()));
        assert_eq!(node.description, max, "{key}");
    }
    let short = ui.find(Find::key("param-active-0-0"));
    assert_eq!(short.description, "");

    // The error keeps to one line of the session bar.
    let error = ui.find(Find::key("error")).rect;
    assert!(error[1] < 76. && error[3] < 26., "{error:?}");
    assert!(error[0] + error[2] <= 960., "{error:?}");
    ui.click(Find::key("dismiss-error"));
    assert!(!ui.has(Find::key("error")));
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_keyboard_apply_and_refresh_stay_beside_the_drafts() {
    let mut desk = wide_desk();
    show(&mut desk, &format!("{LEFT}.gains"));
    let mut ui = window(desk);
    ui.click(Find::key("param-edit"));
    finish(&mut ui);
    ui.settle();
    let tab_to = |ui: &mut TestUi<Desk, rxui::render::engine::Engine>, key: &'static str| {
        for _ in 0..8 {
            assert!(ui.key(Key::Tab));
            ui.settle();
            if ui.find(Find::key(key)).has_focus {
                return;
            }
        }
        panic!("Tab does not reach {key}");
    };
    // Edit hands focus to the first draft when its value arrives.
    assert!(ui.find(Find::key("param-0-0")).has_focus);
    for (value, button) in [("2.5", "param-apply"), ("", "param-refresh")] {
        if !value.is_empty() {
            ui.key(rxui::Key::Char('a').with_command());
            ui.write(value);
            ui.settle();
        }
        tab_to(&mut ui, button);

        assert!(ui.key(Key::Enter));
        // The button is disabled in this frame.
        ui.settle();
        assert!(ui.find(Find::key(button)).is_disabled);
        finish(&mut ui);
        ui.settle();
        assert!(
            super::browser::focused_in(&mut ui, "param-card"),
            "{button}"
        );
        // The next edit is one Tab away.
        assert!(ui.key(Key::Tab));
        ui.settle();
        assert!(ui.find(Find::key("param-0-0")).has_focus, "{button}");
    }
    assert_eq!(ui.read(|d| d.tabs[0].parameters.rows[0].active(0)), "2.5");
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_edit_focuses_a_draft_unless_the_user_moves_on() {
    let mut desk = wide_desk();
    show(&mut desk, &format!("{LEFT}.gains"));
    let mut ui = window(desk);
    let focus = |ui: &mut TestUi<Desk, rxui::render::engine::Engine>, key: &'static str| {
        ui.settle();
        ui.find_all(Find::key(key)).iter().any(|n| n.has_focus)
    };
    // Tab during the read wins over its result.
    ui.click(Find::key("param-edit"));
    assert!(focus(&mut ui, "param-draft-0"));
    assert!(ui.key(Key::Tab));
    ui.settle();
    let moved = ui.focused().map(|e| (e.role, e.name, e.rect));
    finish(&mut ui);
    assert!(!focus(&mut ui, "param-0-0"));
    assert!(moved.is_some() && ui.focused().map(|e| (e.role, e.name, e.rect)) == moved);
    // An existing draft needs no read.
    ui.click(Find::key("param-0-0"));
    ui.write("1");
    ui.update(|d, cx| {
        d.active().parameters.rows[0].open = false;
        cx.notify();
    });
    super::panel(&mut ui, Panel::Browser);
    ui.click(Find::key("param-edit"));
    ui.settle();
    assert!(focus(&mut ui, "param-0-0"));
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_a_lone_legend_name_uses_the_free_header() {
    let mut desk = wide_desk();
    show(&mut desk, &format!("{LEFT}.measured_velocity"));
    let index = desk.active().selected.unwrap();
    desk.watch(index, true);
    until(&mut desk, |w| !w.rows[0].live.events.is_empty());
    show(&mut desk, "big.counter");
    let other = desk.active().selected.unwrap();
    let mut ui = window(desk);
    for size in [[1180, 780], [960, 660]] {
        ui.resize(size.map(|v| v as f32));
        frame(&mut ui, "legend", size);
        let name = ui.find(Find::key(format!("trace-1-{index}"))).rect;
        let add = ui.find(Find::key("add-trace-1")).rect;
        assert!(name[2] > 230., "{name:?}");
        assert!(name[0] + name[2] <= add[0], "{name:?} {add:?}");
    }
    // A second trace brings back the cap.
    ui.update(|d, cx| {
        cx.notify();
        d.watch(other, false);
        let work = &d.active().work;
        let source = work.source(work.row(other).unwrap());
        let chart = work.charts.list()[0].id;
        let place = charts::Edit::Place(source, Some(chart));
        d.active().work.charts.edit(place).unwrap();
    });
    ui.settle();
    let name = ui.find(Find::key(format!("trace-1-{index}"))).rect;
    assert!(name[2] <= 196., "{name:?}");
}

#[test]
fn a_float_loses_digits_before_its_meaning() {
    use crate::view::rounded;
    let f = |n: f32, unit: &str, fits| rounded(&Value::F32(n), unit, fits);
    assert_eq!(f(2.9e-15, " rad/s", 17).unwrap(), "2.90000e-15 rad/s");
    assert_eq!(f(-4.966_733_5, " rad/s", 12).unwrap(), "-4.967 rad/s");
    // The cell cuts the unit, never the exponent.
    assert_eq!(f(2.9e-15, " rad/s", 11).unwrap(), "2.9000e-15 rad/s");
    // One decimal would read as zero.
    assert_eq!(f(0.012_345_67, "", 6).unwrap(), "0.0123");
    assert_eq!(f(0.012_345_67, "", 3), None);
    assert_eq!(f(0., "", 3).unwrap(), "0.0");
    assert_eq!(f(1e30, "", 6).unwrap(), "1.0e30");
    // An integer is exact or cut with an ellipsis, never rounded.
    assert_eq!(rounded(&Value::U64(u64::MAX), "", 8), None);
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_empty_watches_show_only_the_hint() {
    let mut ui = window(wide_desk());
    let headings = |ui: &mut TestUi<Desk, rxui::render::engine::Engine>| {
        ui.find_all("Latest").len() + ui.find_all("Trend").len()
    };
    frame(&mut ui, "watches-empty", [1180, 780]);
    assert_eq!(headings(&mut ui), 0);
    ui.update(|d, cx| {
        cx.notify();
        show(d, "big.counter");
        let index = d.active().selected.unwrap();
        d.watch(index, false);
    });
    ui.settle();
    assert_eq!(headings(&mut ui), 2);
}
