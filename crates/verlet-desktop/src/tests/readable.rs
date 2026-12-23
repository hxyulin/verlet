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
        .map(|i| browse.state.node(i))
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
    ui.resize(size);
    ui.render().unwrap();
    // Drag the divider past the minimum width of the Browser.
    let pane = ui.element("details").unwrap().unwrap().bounds;
    let start = [pane.x + pane.width + 2.5, 300.];
    ui.pointer(rxui::PointerEvent::Pressed(start)).unwrap();
    ui.pointer(rxui::PointerEvent::Moved([100., 300.])).unwrap();
    ui.pointer(rxui::PointerEvent::Released([100., 300.]))
        .unwrap();
    frame(&mut ui, "readable-narrow", size);
    let pane = ui.element("details").unwrap().unwrap().bounds;
    assert!(pane.width < 220., "{pane:?}");

    // Names wrap in full. One line of the title is about 18 points high.
    let title = ui.element("details-title").unwrap().unwrap().bounds;
    assert!(title.height > 30., "{title:?}");
    assert!(title.x + title.width <= pane.x + pane.width, "{title:?}");
    assert!(ui.click("param-edit").unwrap());
    finish(&mut ui);
    frame(&mut ui, "readable-tuning", size);
    for key in ["tuning-title", "param-name-0-0", "param-name-0-1"] {
        let b = ui.element(key).unwrap().unwrap().bounds;
        assert!(b.x + b.width <= pane.x + pane.width, "{key}: {b:?}");
    }
    let name = ui.semantics("param-name-0-1").unwrap().unwrap();
    assert_eq!(name.label, Some("proportional_gain_reverse"));

    // A value that does not fit ends in an ellipsis and has a tooltip.
    let max = u64::MAX.to_string();
    for key in ["param-active-0-1".into(), format!("latest-{counter}")] {
        let node = ui.semantics(key.clone()).unwrap().unwrap();
        assert_eq!(node.description, Some(max.as_str()), "{key}");
    }
    let short = ui.semantics("param-active-0-0").unwrap().unwrap();
    assert_eq!(short.description, None);

    // The error keeps to one line of the session bar.
    let error = ui.element("error").unwrap().unwrap().bounds;
    assert!(error.y < 76. && error.height < 26., "{error:?}");
    assert!(error.x + error.width <= 960., "{error:?}");
    assert!(ui.click("dismiss-error").unwrap());
    assert!(ui.element("error").unwrap().is_none());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_keyboard_apply_and_refresh_stay_beside_the_drafts() {
    use rxui::TextInputEvent::{Insert, SelectAll};
    let mut desk = wide_desk();
    show(&mut desk, &format!("{LEFT}.gains"));
    let mut ui = window(desk);
    assert!(ui.click("param-edit").unwrap());
    finish(&mut ui);
    ui.render().unwrap();
    let tab_to = |ui: &mut TestUi<Desk>, key: &'static str| {
        for _ in 0..8 {
            assert!(ui.parts().1.focus_next(false));
            ui.render().unwrap();
            let id = ui.element(key).unwrap().unwrap().id;
            if ui.ui().focused_element() == Some(id) {
                return;
            }
        }
        panic!("Tab does not reach {key}");
    };
    // Edit hands focus to the first draft when its value arrives.
    let draft = ui.element("param-0-0").unwrap().unwrap().id;
    assert_eq!(ui.ui().focused_element(), Some(draft));
    for (value, button) in [("2.5", "param-apply"), ("", "param-refresh")] {
        if !value.is_empty() {
            ui.text_input(SelectAll).unwrap();
            ui.text_input(Insert(value.into())).unwrap();
            ui.render().unwrap();
        }
        tab_to(&mut ui, button);
        let (runtime, window, _) = ui.parts();
        assert!(window.activate_focused(runtime).unwrap());
        // The button is disabled in this frame.
        ui.render().unwrap();
        assert!(ui.semantics(button).unwrap().unwrap().disabled);
        finish(&mut ui);
        ui.render().unwrap();
        assert!(
            super::browser::focused_in(&mut ui, "param-card"),
            "{button}"
        );
        // The next edit is one Tab away.
        assert!(ui.parts().1.focus_next(false));
        ui.render().unwrap();
        let draft = ui.element("param-0-0").unwrap().unwrap().id;
        assert_eq!(ui.ui().focused_element(), Some(draft), "{button}");
    }
    assert_eq!(ui.read(|d| d.tabs[0].parameters.rows[0].active(0)), "2.5");
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_edit_focuses_a_draft_unless_the_user_moves_on() {
    let mut desk = wide_desk();
    show(&mut desk, &format!("{LEFT}.gains"));
    let mut ui = window(desk);
    let focus = |ui: &mut TestUi<Desk>, key: &'static str| {
        ui.render().unwrap();
        let id = ui.element(key).unwrap().map(|e| e.id);
        id.is_some() && ui.ui().focused_element() == id
    };
    // Tab during the read wins over its result.
    assert!(ui.click("param-edit").unwrap());
    assert!(focus(&mut ui, "param-draft-0"));
    assert!(ui.parts().1.focus_next(false));
    ui.render().unwrap();
    let moved = ui.ui().focused_element();
    finish(&mut ui);
    assert!(!focus(&mut ui, "param-0-0"));
    assert!(moved.is_some() && ui.ui().focused_element() == moved);
    // An existing draft needs no read.
    assert!(ui.click("param-0-0").unwrap());
    ui.text_input(rxui::TextInputEvent::Insert("1".into()))
        .unwrap();
    let root = ui.entity().clone();
    ui.runtime().update(|cx| {
        root.update(cx, |d, _| d.active().parameters.rows[0].open = false);
    });
    super::panel(&mut ui, Panel::Browser);
    assert!(ui.click("param-edit").unwrap());
    ui.render().unwrap();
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
        ui.resize(size);
        frame(&mut ui, "legend", size);
        let name = ui
            .element(format!("trace-1-{index}"))
            .unwrap()
            .unwrap()
            .bounds;
        let add = ui.element("add-trace-1").unwrap().unwrap().bounds;
        assert!(name.width > 230., "{name:?}");
        assert!(name.x + name.width <= add.x, "{name:?} {add:?}");
    }
    // A second trace brings back the cap.
    let root = ui.entity().clone();
    ui.runtime().update(|cx| {
        root.update(cx, |d, _| {
            d.watch(other, false);
            let work = &d.active().work;
            let source = work.source(work.row(other).unwrap());
            let chart = work.charts.list()[0].id;
            let place = charts::Edit::Place(source, Some(chart));
            d.active().work.charts.edit(place).unwrap();
        });
    });
    ui.render().unwrap();
    let name = ui
        .element(format!("trace-1-{index}"))
        .unwrap()
        .unwrap()
        .bounds;
    assert!(name.width <= 196., "{name:?}");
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
    let headings = |ui: &mut TestUi<Desk>| {
        let all = ui.ui().elements();
        all.filter(|e| matches!(e.text, Some("Latest" | "Trend")))
            .count()
    };
    frame(&mut ui, "watches-empty", [1180, 780]);
    assert_eq!(headings(&mut ui), 0);
    let root = ui.entity().clone();
    ui.runtime().update(|cx| {
        root.update(cx, |d, _| {
            show(d, "big.counter");
            let index = d.active().selected.unwrap();
            d.watch(index, false);
        });
    });
    ui.render().unwrap();
    assert_eq!(headings(&mut ui), 2);
}
