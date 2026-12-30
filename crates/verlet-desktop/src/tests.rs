use super::*;
use crate::shell;
use rxui::{Find, Key, Role, TestUi};
use verlet_core::{ClockSource, Receive, Value, WatchEvent};
use web_time::{Duration, Instant};

pub(crate) fn key(ui: &mut TestUi<Desk, impl rxui::render::text::TextEngine>, key: Key) {
    ui.key(key);
}
pub(crate) fn open_more(
    ui: &mut TestUi<Desk, impl rxui::render::text::TextEngine>,
    page: &'static str,
) {
    ui.click(Find::key("more-menu"));
    ui.click(Find::key(page));
}

pub(crate) fn tool(
    ui: &mut TestUi<Desk, impl rxui::render::text::TextEngine>,
    key: &'static str,
    name: &str,
) -> Option<rxui::TestElement> {
    ui.find_all(Find::from((Role::Button, name)).inside(Find::key(key)))
        .into_iter()
        .find(|e| e.visible[2] > 0.)
}
pub(crate) fn press_tool(
    ui: &mut TestUi<Desk, impl rxui::render::text::TextEngine>,
    key: &'static str,
    name: &str,
) {
    let at = tool(ui, key, name)
        .unwrap_or_else(|| panic!("no {name}"))
        .center();
    ui.click_at(at);
}
pub(crate) fn menu_items(
    ui: &mut TestUi<Desk, impl rxui::render::text::TextEngine>,
) -> Vec<(String, Option<rxui::Checked>)> {
    ui.find_all(Role::MenuItem)
        .into_iter()
        .map(|e| (e.name, e.checked))
        .collect()
}
pub(crate) fn press_item(ui: &mut TestUi<Desk, impl rxui::render::text::TextEngine>, name: &str) {
    ui.click((Role::MenuItem, name));
}

pub(crate) fn demo_desk() -> Desk {
    let runtime = Arc::new(Runtime::new());
    let session = open_demo(&runtime).unwrap();
    let pump = Pump::new(|| true).unwrap();
    Desk::new(runtime, pump, Some(session)).unwrap()
}

pub(crate) fn until(desk: &mut Desk, condition: impl Fn(&Workspace) -> bool) {
    let start = Instant::now();
    loop {
        desk.refresh();
        if condition(&desk.active().work) {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "reader timeout");
        std::thread::sleep(Duration::from_millis(4));
    }
}

pub(crate) fn row_texts(
    ui: &mut TestUi<Desk, impl rxui::render::text::TextEngine>,
    root: Find,
) -> Vec<String> {
    ui.find_all(Find::role(Role::Label).inside(root))
        .into_iter()
        .map(|e| e.text)
        .collect()
}
pub(crate) fn panel(
    ui: &mut TestUi<Desk, impl rxui::render::text::TextEngine>,
    panel: crate::docking::Panel,
) {
    ui.update(|d, cx| {
        d.change_panels(|dock| dock.show(panel));
        cx.notify();
    });
}
pub(crate) fn finish(ui: &mut TestUi<Desk, impl rxui::render::text::TextEngine>) {
    ui.finish_tasks();
}
pub(crate) fn rendered(desk: Desk, size: [f32; 2]) -> TestUi<Desk, rxui::render::engine::Engine> {
    let mut engine = rxui::render::engine::Engine::new();
    engine.load_system_fonts();
    let mut ui = TestUi::with_engine(&rxui::Entity::new(desk), size, engine);
    // A theme of a window brings only its colors. The sizes and shadows come from here.
    ui.update(|_, cx| cx.set_themes(crate::view::themes()));
    ui
}
#[path = "../../../tools/rxui_picture.rs"]
pub(crate) mod picture;
/// Capture RGBA pixels at one physical pixel per logical pixel.
pub(crate) fn frame(
    ui: &mut TestUi<Desk, impl rxui::render::text::TextEngine>,
    name: &str,
    size: [u32; 2],
) {
    let picture = ui.picture(1.);
    assert_eq!(picture.size, size);
    let pixels = picture.pixels;
    assert_eq!(pixels.len(), (size[0] * size[1] * 4) as usize);
    picture::capture(ui, name, size);
    if let Some(dir) = std::env::var_os("VERLET_UI_FRAMES") {
        let file = format!("{name}-{}x{}.rgba", size[0], size[1]);
        std::fs::write(std::path::Path::new(&dir).join(file), pixels).unwrap();
    }
}

#[test]
fn the_close_key_closes_a_tab_and_never_the_window() {
    let mut desk = demo_desk();
    until(&mut desk, |w| {
        w.rows.iter().all(|r| r.live.events.len() > 10)
    });
    let mut ui = TestUi::new(desk, [1280., 820.]);
    ui.update(|_, cx| Desk::guard_close(cx));
    let close = rxui::Key::Char('w').with_command();
    ui.key(rxui::Key::Char(',').with_command());
    assert!(ui.read(|d| d.dashboard.open));
    ui.key(close);
    assert!(!ui.has_quit());
    assert!(ui.read(|d| d.dashboard.open && d.tabs.len() == 1));
    ui.key(rxui::Key::Escape);
    ui.click(rxui::Find::key("open-menu"));
    ui.key(close);
    assert!(!ui.has_quit() && ui.read(|d| d.tabs.len() == 1));
    ui.key(rxui::Key::Escape);
    ui.click(rxui::Find::key("measure"));
    ui.click(rxui::Find::key("measure-more"));
    ui.key(close);
    assert!(!ui.has_quit() && ui.read(|d| d.tabs.len() == 1));
    ui.key(rxui::Key::Escape);
    // Without a dialog it closes the tab. Home has none, so the key does nothing there.
    ui.key(close);
    assert!(ui.read(|d| d.tabs.is_empty()));
    ui.key(close);
    assert!(!ui.has_quit());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_narrow_window_keeps_watch_actions_and_demos_reachable() {
    let mut desk = demo_desk();
    until(&mut desk, |w| {
        w.rows.iter().all(|r| r.live.events.len() > 100)
    });
    let node = desk.active().work.rows[0].node;
    let size = [760, 560];
    let mut ui = rendered(desk, size.map(|n| n as f32));

    ui.window().set_theme(crate::view::themes().dark().clone());
    ui.settle();
    frame(&mut ui, "live", size);
    let strip = ui.find(rxui::Find::key("session-tabs")).rect;
    let tab = ui.find(rxui::Find::key("live-0")).rect;
    assert!(
        tab[0] + tab[2] <= strip[0] + strip[2],
        "{tab:?} in {strip:?}"
    );
    // Every watch action stays inside the window without horizontal scrolling.
    for key in ["inspect", "state", "visible", "stop", "remove"] {
        let b = ui.find(Find::key(format!("{key}-{node}"))).rect;
        assert!(b[0] >= 0. && b[0] + b[2] <= 760., "{key}: {b:?}");
    }
    // An open session keeps the demos in a menu.
    assert!(!ui.has(rxui::Find::key("new")));
    ui.click(rxui::Find::key("open-menu"));
    assert!(ui.find(rxui::Find::key("open-menu")).expanded == Some(true));
    frame(&mut ui, "demo-menu", size);
    ui.click(rxui::Find::key("new-tuning"));
    finish(&mut ui);
    assert!(ui.read(|d| d.tabs.len() == 2 && d.current == 1));
    frame(&mut ui, "tuning", size);
    // Closing every session returns to Home.
    ui.click(rxui::Find::key("close"));
    ui.click(rxui::Find::key("close"));
    assert!(ui.read(|d| d.tabs.is_empty()));
    frame(&mut ui, "empty", size);
    ui.click(rxui::Find::key("welcome-demo"));
    finish(&mut ui);
    assert_eq!(ui.read(|d| d.tabs.len()), 1);
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_parameter_edits_are_local_until_apply() {
    let mut ui = rendered(demo_desk(), [1180, 780].map(|n| n as f32));

    ui.picture(1.);
    ui.click(rxui::Find::key("open-menu"));
    ui.click(rxui::Find::key("new-tuning"));
    finish(&mut ui);
    ui.picture(1.);
    let gains = |d: &Desk| {
        d.tabs[d.current]
            .work
            .session
            .local()
            .read_fresh(&"motor.config".parse().unwrap())
            .unwrap()
            .value
    };
    let before = ui.read(gains);
    // The demo opens on the record. Only Edit reads its baseline.
    assert!(!ui.has(rxui::Find::key("param-0-0")));
    ui.click(rxui::Find::key("param-edit"));
    finish(&mut ui);
    ui.picture(1.);
    ui.click(rxui::Find::key("param-0-0"));
    ui.key(Key::Char('a').with_command());
    ui.write("1.8");
    ui.key(Key::Char('z').with_command());
    assert_eq!(ui.read(gains), before);
    assert_eq!(
        ui.read(|d| d.tabs[d.current].parameters.rows[0].draft[0].clone()),
        "0.5"
    );
    ui.key(Key::Char('a').with_command());
    ui.write("1.8");
    assert_eq!(ui.read(gains), before);
    ui.click(rxui::Find::key("param-apply"));
    finish(&mut ui);
    let after = ui.read(gains);
    assert_ne!(after, before);
    ui.click(rxui::Find::key("param-restore"));
    assert_eq!(ui.read(gains), after);
    ui.click(rxui::Find::key("param-apply"));
    finish(&mut ui);
    assert_eq!(ui.read(gains), before);
    assert!(!ui.has(rxui::Find::key("param-discard")));
    ui.click(rxui::Find::key("param-close"));
    assert!(!ui.has(rxui::Find::key("param-0-0")));
    panel(&mut ui, crate::docking::Panel::Browser);
    assert!(ui.has(rxui::Find::key("param-edit")));
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_controls_and_charts() {
    let mut desk = demo_desk();
    until(&mut desk, |w| {
        w.rows.iter().all(|r| r.live.events.len() > 100)
    });
    let node = desk.active().work.rows[0].node;
    let current = desk.active().work.rows[1].node;
    let mut ui = rendered(desk, [1180, 780].map(|n| n as f32));

    let themes = crate::view::themes();
    ui.window().set_theme(themes.dark().clone());
    ui.settle();
    let frame = ui.picture(1.);
    assert_eq!(frame.pixels.len(), 1180 * 780 * 4);
    ui.window().set_theme(themes.light().clone());
    ui.settle();
    ui.click(rxui::Find::key("add-trace-1"));
    ui.click(rxui::Find::key("new-formula"));
    ui.click(rxui::Find::key("cancel-formula"));
    ui.click(rxui::Find::key("measure"));
    assert!(ui.read(|d| d.tabs[0].work.frozen));
    let snapshot = ui.read(|d| d.desktop_snapshot(d.selected_view_id().unwrap()).unwrap());
    assert_eq!(
        snapshot.selection.unwrap().cursors_us.map(|t| t.0),
        ui.read(|d| d.tabs[0].work.charts.selection.as_ref().unwrap().at)
    );
    ui.click(rxui::Find::key("handle-A"));
    let before = ui.read(|d| d.tabs[0].work.charts.selection.as_ref().unwrap().at);
    key(&mut ui, Key::Right);
    assert_eq!(
        ui.read(|d| d.tabs[0].work.charts.selection.as_ref().unwrap().at),
        [before[0] + 10_000, before[1]]
    );
    ui.click(rxui::Find::key("measure"));
    assert!(ui.read(|d| d.tabs[0].work.frozen));
    ui.click(rxui::Find::key("freeze"));
    ui.click(rxui::Find::key("freeze"));
    assert!(ui.read(|d| d.tabs[0].work.frozen));
    ui.resize([960, 660].map(|n| n as f32));
    let single = ui.find(rxui::Find::key("chart-1")).rect;
    ui.click(rxui::Find::key("add-trace-1"));
    ui.write("current");
    // The native host handles Tab and Enter after routing key listeners.
    ui.settle();
    assert!(ui.key(Key::Tab));
    assert!(ui.key(Key::Enter));
    assert_eq!(ui.read(|d| d.tabs[0].work.charts.list()[0].traces.len()), 2);
    let rect = ui.find(rxui::Find::key("chart-1")).rect;
    assert_eq!(rect[3], single[3], "the overlay should share the header");
    let pos = |x: f32| [rect[0] + rect[2] * x, rect[1] + rect[3] * 0.5];
    let modifiers = rxui::Modifiers {
        shift: true,
        ..Default::default()
    };
    ui.window().set_modifiers(modifiers);
    ui.window().pointer_moved(pos(0.04));
    ui.window().pointer_pressed(rxui::PointerButton::Primary);
    ui.window().pointer_moved(pos(0.14));
    ui.window().pointer_released(rxui::PointerButton::Primary);
    ui.window().set_modifiers(Default::default());
    ui.settle();
    let range = ui.read(|d| d.tabs[0].work.charts.selection.as_ref().unwrap().at);
    assert!(range[1] > range[0], "{range:?} rect {rect:?}");
    key(&mut ui, Key::Left);
    let adjusted = ui.read(|d| d.tabs[0].work.charts.selection.as_ref().unwrap().at);
    assert_eq!(adjusted, [range[0], range[1] - 10_000]);
    ui.click(rxui::Find::key(format!("trace-1-{current}")));
    assert_eq!(
        ui.read(|d| d.tabs[0].work.charts.selection.as_ref().unwrap().at),
        adjusted
    );
    ui.click(rxui::Find::key("maximum"));
    ui.picture(1.);
    ui.click(rxui::Find::key("measure-more"));
    ui.picture(1.);
    ui.click(rxui::Find::key(format!("pin-1-{current}-Mean")));
    ui.click(rxui::Find::key("marker-name"));
    ui.write("start");
    ui.click(rxui::Find::key("mark-point"));
    ui.click(rxui::Find::key("measure-more"));
    ui.click(rxui::Find::key("reference-value"));
    ui.write("1.6");
    ui.click(rxui::Find::key("add-reference"));
    assert!(ui.read(|d| {
        d.tabs[0]
            .work
            .charts
            .selection
            .as_ref()
            .unwrap()
            .notes
            .len()
            == 2
    }));
    ui.picture(1.);
    ui.click(rxui::Find::key("measure-more"));
    ui.click(rxui::Find::key("close-measures"));
    assert_eq!(
        ui.read(|d| d.tabs[0].work.charts.list()[0].traces[1].pins.clone()),
        [measure::Metric::Mean]
    );
    ui.click(rxui::Find::key("measure"));
    ui.click(Find::key("undo-chart"));
    ui.click(rxui::Find::key(format!("trace-1-{current}")));
    ui.click(rxui::Find::key("trace-destinations"));
    ui.click(rxui::Find::key("move-0"));
    assert_eq!(ui.read(|d| d.tabs[0].work.charts.list().len()), 3);
    ui.click(Find::key("undo-chart"));
    ui.click(rxui::Find::key("menu-1"));
    key(&mut ui, Key::Escape);
    assert!(ui.read(|d| d.tabs[0].work.charts.menu.is_none()));
    ui.click(Find::key("undo-chart"));
    ui.click(Find::key(format!("visible-{node}")));
    assert!(ui.read(|d| !d.tabs[0].work.charts.visible(charts::SignalId::Raw(node))));
    ui.click(Find::key(format!("stop-{node}")));
    assert!(ui.read(|d| !d.tabs[0].work.rows[0].running()));
    ui.click(Find::key(format!("remove-{node}")));
    assert_eq!(ui.read(|d| d.tabs[0].work.rows.len()), 1);
    ui.resize([960, 660].map(|n| n as f32));
    let frame = ui.picture(1.);
    assert_eq!(frame.pixels.len(), 960 * 660 * 4);
    ui.click(Find::key("plot"));
    assert_eq!(ui.read(|d| d.tabs[0].work.rows.len()), 2);
    ui.click(Find::key("search"));
    ui.write("config.kp");
    assert!(!ui.find(rxui::Find::key("watch")).is_disabled);
    assert!(!ui.find(rxui::Find::key("plot")).is_disabled);
    ui.click(Find::key("read"));
    finish(&mut ui);
    assert!(ui.read(|d| d.tabs[0].reading.as_ref().unwrap().starts_with("2 ")));
    ui.click(rxui::Find::key("open-menu"));
    ui.click(rxui::Find::key("new"));
    finish(&mut ui);
    assert_eq!(ui.read(|d| d.current), 1);
    ui.click(Find::key("close"));
    assert_eq!(ui.read(|d| d.tabs[0].search.clone()), "config.kp");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("controls.mcap");

    ui.update(|desk, cx| {
        cx.notify();
        desk.start_capture(
            desk.tabs[0].work.charts.document.token.clone(),
            path.clone(),
            cx,
        )
    });
    ui.picture(1.);
    std::thread::sleep(Duration::from_millis(60));
    ui.click(Find::key("stop-record"));
    // The recorder thread finishes on its own time. A timer asks for its result.
    let start = Instant::now();
    while ui.read(|d| d.media.saved.is_none()) {
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(5));
        ui.advance(Duration::from_millis(100));
    }
    ui.update(|desk, cx| {
        cx.notify();
        desk.open_path(path, cx)
    });
    finish(&mut ui);
    assert!(ui.read(|d| d.media.selected == Some(0) && d.tabs[0].connected));
    ui.click(Find::key("close-file"));
    ui.click(Find::key("board-menu"));
    ui.click(Find::key("disconnect"));
    assert!(ui.read(|d| !d.tabs[0].connected));
    ui.click(Find::key("close"));
    assert!(ui.read(|d| d.tabs.is_empty()));
    ui.picture(1.);
}

#[test]
fn shared_parent_survives_removing_both_desktop_rows() {
    use std::sync::Mutex;
    use verlet_core::{
        Binding, Capability, Descriptor, Field, MockHandlers, MockTarget, Operation, ScalarType,
        Signature,
    };
    let times = Arc::new(Mutex::new(Vec::new()));
    let observed = times.clone();
    let mut board = MockTarget::new("motor".parse().unwrap());
    let desc = Descriptor::scalar(ScalarType::U64).with_unit(verlet_core::Unit::Count);
    let record = Descriptor::record(
        "State",
        vec![
            Field::new("speed", desc.clone()),
            Field::new("current", desc),
        ],
    );
    let id: verlet_core::CapabilityId = "motor.state".parse().unwrap();
    let stream: BindingId = "telemetry".parse().unwrap();
    board
        .add_capability(
            Capability::new(id.clone(), vec![], vec![Signature::Subscribe(record)]),
            &[Operation::Subscribe],
            MockHandlers::default()
                .sample(move |us| {
                    observed.lock().unwrap().push(us);
                    Ok(Value::Record(
                        [
                            ("speed".into(), Value::U64(us)),
                            ("current".into(), Value::U64(us + 1)),
                        ]
                        .into(),
                    ))
                })
                .subscriptions([Binding::stream(stream.clone(), 100, ClockSource::Target)])
                .scheduled_stream(stream.clone()),
        )
        .unwrap();
    let runtime = Arc::new(Runtime::new());
    let sid = runtime.attach_mock(board).unwrap();
    let session = runtime.client().open(sid).unwrap();
    let mut desk = Desk::new(runtime.clone(), Pump::new(|| true).unwrap(), Some(session)).unwrap();
    let mut other = runtime
        .client()
        .open(sid)
        .unwrap()
        .watch_with(&id, &[], WatchOptions::new(100).binding(stream))
        .unwrap();
    until(&mut desk, |w| {
        w.rows.iter().all(|r| r.live.events.len() >= 4)
    });
    let w = &mut desk.active().work;
    let first = w.charts.list()[0].id;
    let second = w.charts.list()[1].id;
    let signal = charts::SignalId::Raw(w.rows[1].node);
    let before = w.rows[1].live.clone();
    w.charts
        .edit(charts::Edit::Move(second, signal, Some(first)))
        .unwrap();
    assert_eq!(w.charts.list()[0].traces[1].side, charts::Side::Left);
    w.charts
        .edit(charts::Edit::Copy(first, signal, None))
        .unwrap();
    w.charts.undo();
    assert_eq!(w.rows.len(), 2);
    assert!(Arc::ptr_eq(&before.events, &w.rows[1].live.events));
    until(&mut desk, |w| w.rows[1].live.latest() > before.latest());
    let rows = &mut desk.active().work.rows;
    let time = rows[1]
        .live
        .latest()
        .unwrap()
        .min(rows[0].live.latest().unwrap());
    for (i, row) in rows.iter().enumerate() {
        assert!(
            matches!(plot::nearest(history::Events::Raw(&row.live.events),time),Some(history::Event::Sample(s)) if s.time_us==time && s.value.integer()==Some(i128::from(time+i as u64)))
        );
    }
    rows.clear();
    let last = *times.lock().unwrap().last().unwrap();
    loop {
        let Receive::Event(WatchEvent::Sample(sample)) =
            other.recv_timeout(Duration::from_secs(2)).unwrap()
        else {
            panic!("independent reader stopped")
        };
        if sample.time_us > last {
            break;
        }
    }
    assert!(
        times
            .lock()
            .unwrap()
            .windows(2)
            .all(|t| t[1] == t[0] + 10_000)
    );
}

#[test]
fn frozen_plot_keeps_its_snapshot_while_latest_advances() {
    let mut desk = demo_desk();
    until(&mut desk, |w| w.rows[0].live.latest().is_some());
    let w = &mut desk.active().work;
    w.freeze();
    let snapshot = w.rows[0].visible().clone();
    until(&mut desk, |w| w.rows[0].live.latest() > snapshot.latest());
    let w = &mut desk.active().work;
    assert!(Arc::ptr_eq(&w.rows[0].visible().events, &snapshot.events));
    w.follow();
    assert!(w.rows[0].visible().latest() > snapshot.latest());
    w.rows[0].stop();
    let stopped = w.rows[0].visible().latest();
    until(&mut desk, |w| w.rows[1].live.latest() > stopped);
    assert_eq!(desk.active().work.rows[0].live.latest(), stopped);
}

#[test]
fn failed_rate_change_keeps_reader_and_a_valid_change_replaces_it() {
    let mut desk = demo_desk();
    until(&mut desk, |w| w.rows[0].live.latest().is_some());
    let tab = desk.active();
    let idx = tab.selected.unwrap();
    let last = tab.work.rows[0].live.latest();
    tab.route = Some("mock".parse().unwrap());
    tab.rate = "101".into();
    desk.watch(idx, false);
    assert!(desk.active().error.is_some());
    assert_eq!(desk.active().work.rows[0].binding.as_str(), "telemetry");
    until(&mut desk, |w| w.rows[0].live.latest() > last);
    desk.active().rate = "50".into();
    desk.watch(idx, false);
    let tab = desk.active();
    assert!(tab.error.is_none());
    let row = &tab.work.rows[0];
    assert_eq!(row.binding.as_str(), "mock");
    assert_eq!(row.clock, ClockSource::Host);
    assert!(tab.work.charts.visible(charts::SignalId::Raw(idx)) && row.live.events.is_empty());
    until(&mut desk, |w| w.rows[0].live.latest().is_some());
}

#[test]
fn search_preserves_selectors_and_exact_counter_values() {
    let mut desk = demo_desk();
    let tab = desk.active();
    tab.narrow("CONFIG.KP".into(), Filter::All);
    let gain = tab.work.nodes[tab.selected.unwrap()]
        .signal
        .as_ref()
        .unwrap();
    assert!(gain.readable);
    assert_eq!(gain.routes, ["mock".parse::<BindingId>().unwrap()]);
    assert_eq!(
        verlet_client::wait(tab.work.session.read_selected(&gain.id, &gain.selection))
            .unwrap()
            .value,
        Value::F32(2.)
    );
    tab.narrow("missing".into(), Filter::All);
    assert!(tab.selected.is_none());
    tab.narrow("sim.counter".into(), Filter::All);
    let idx = tab.selected.unwrap();
    desk.watch(idx, true);
    until(&mut desk, |w| w.row(idx).unwrap().live.latest().is_some());
    let row = desk.active().work.row(idx).unwrap();
    let Some(WatchEvent::Sample(s)) = row.live.events.last() else {
        panic!("counter sample")
    };
    assert_eq!(
        s.value,
        Value::U64(9_007_199_254_740_993 + s.time_us / 1000)
    );
}

#[test]
fn disconnect_drains_one_tab_and_leaves_the_other_running() {
    let mut desk = demo_desk();
    until(&mut desk, |w| {
        w.rows.iter().all(|r| r.live.latest().is_some())
    });
    let first = desk.active().work.id;
    let next = Tab::new(open_demo(&desk.runtime).unwrap(), &desk.pump).unwrap();
    assert_ne!(next.work.id, first);
    desk.tabs.push(next);
    desk.disconnect(first);
    until(&mut desk, |w| w.rows.iter().all(|r| !r.running()));
    assert!(
        desk.active()
            .work
            .rows
            .iter()
            .all(|r| r.failure.is_some() && !r.live.events.is_empty())
    );
    desk.close();
    until(&mut desk, |w| w.rows[0].live.latest().is_some());
    assert!(desk.active().connected);
}

#[test]
fn zoom_anchors_the_cursor_and_pan_is_bounded_by_available_history() {
    let mut desk = demo_desk();
    let w = &mut desk.active().work;
    let clock = ClockSource::Target;
    w.zoom(clock, 3_000_000, 0.25, 1_000_000);
    let window = plot::Window::new(3_000_000, w.span, w.offset(clock));
    assert_eq!(window.at(0.25), 1_250_000);
    w.pan(clock, 3_000_000, u64::MAX);
    assert_eq!(w.offset(clock), 2_000_000);
    assert_eq!(w.offset(ClockSource::Host), 0);
    w.follow();
    assert_eq!(w.offset(clock), 0);
}

pub(crate) fn sample_file(path: &std::path::Path) {
    use verlet_recording::{Capture, Request};
    let mut desk = demo_desk();
    let capture = Capture::subscribe(
        desk.active().work.session.local(),
        [Request {
            id: "motor.state".parse().unwrap(),
            selection: vec![],
            options: WatchOptions::new(100).binding("telemetry".parse().unwrap()),
            origin_json: None,
        }],
    )
    .unwrap();
    capture
        .write(path, std::num::NonZeroU64::new(16), || false)
        .unwrap();
}

#[test]
fn playback_projects_record_fields_and_seeks_on_a_separate_clock() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("capture.mcap");
    sample_file(&path);
    let mut p = media::Playback::open(&path).unwrap();
    assert_eq!(p.tracks[1].name, "motor.state.current");
    let (window, _) = p.window(ClockSource::Target, 0);
    let data = p.history(&p.tracks[1], window);
    assert!(matches!(&data.events[0],WatchEvent::Sample(s) if s.value==Value::F32(1.5)));
    let first = p.charts.list()[0].id;
    p.charts
        .edit(charts::Edit::Place(p.source(1), Some(first)))
        .unwrap();
    assert!(Arc::ptr_eq(
        &data.events,
        &p.history(&p.tracks[1], window).events
    ));
    let shifted = plot::Window {
        start: window.start + 1,
        ..window
    };
    assert!(!Arc::ptr_eq(
        &data.events,
        &p.history(&p.tracks[1], shifted).events
    ));
    let now = Instant::now();
    p.seek(0);
    p.step(crate::media::Step::Next, now);
    let next = p.position(now);
    assert!(next > 0);
    p.step(crate::media::Step::Previous, now);
    assert_eq!(p.position(now), 0);
    p.change_speed(2., now);
    p.toggle(now);
    assert_eq!(p.position(now + Duration::from_millis(20)), 40_000);
    p.begin = 10_000;
    p.end = 30_000;
    p.looping = true;
    assert_eq!(p.position(now + Duration::from_millis(20)), 20_000);
    p.seek(100);
    assert!(!p.playing(now));
}

#[test]
fn quitting_finalizes_a_recording_before_releasing_the_session() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.mcap");
    let mut desk = demo_desk();
    desk.media.job = Some(media::Job::start(desk.active(), path.clone()).unwrap());
    let deadline = Instant::now() + Duration::from_secs(5);
    while desk.media.job.as_ref().unwrap().started.get().is_none() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(matches!(
        desk.prepare_close(),
        shell::CloseResponse::KeepOpen
    ));
    let mut job = desk.media.job.take().unwrap();
    assert!(job.stopping() && desk.media.quit_after_save);
    let stats = job.join().unwrap();
    assert_eq!(
        verlet_recording::Recording::open(path)
            .unwrap()
            .streams()
            .len(),
        stats.streams
    );
    assert!(matches!(desk.prepare_close(), shell::CloseResponse::Close));
}

#[test]
fn a_running_capture_names_the_watches_that_it_misses() {
    let dir = tempfile::tempdir().unwrap();
    let mut desk = demo_desk();
    let mut job = media::Job::start(desk.active(), dir.path().join("set.mcap")).unwrap();
    let paths: Vec<_> = job.paths().map(str::to_owned).collect();
    assert_eq!(paths.len(), 2);
    let work = &desk.tabs[0].work;
    assert_eq!(job.changes(work), media::Changes::default());
    assert!(work.rows.iter().all(|r| job.holds(work, r)));

    // One watch leaves, one gets another rate and one is new.
    let work = &mut desk.active().work;
    work.rows.remove(0);
    let changed = work.rows[0].node;
    work.rows[0].options.rate_hz += 1;
    let status = NodeRef::Value {
        capability: "drive.status".parse().unwrap(),
        select: vec![verlet_core::Selector::Field("mode".into())],
    };
    desk.active().show(&status);
    let added = desk.active().selected.unwrap();
    desk.watch(added, false);
    let work = &desk.tabs[0].work;
    assert_eq!(
        job.changes(work),
        media::Changes {
            missing: vec![work.nodes[added].path.clone()],
            changed: vec![work.nodes[changed].path.clone()],
            extra: vec![paths[0].clone()],
        }
    );
    assert!(work.rows.iter().all(|r| !job.holds(work, r)));
    let other = demo_desk();
    if other.tabs[0].work.id != work.id {
        assert_eq!(job.changes(&other.tabs[0].work), media::Changes::default());
    }
    // The file keeps the list from the start.
    job.wait_for_samples(4);
    job.stop();
    assert_eq!(job.join().unwrap().streams, 2);
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_the_bar_and_the_rows_show_what_a_capture_holds() {
    let dir = tempfile::tempdir().unwrap();
    let mut desk = demo_desk();
    let job = media::Job::start(desk.active(), dir.path().join("set.mcap")).unwrap();
    desk.media.job = Some(job);
    let kept = desk.tabs[0].work.rows[1].node;
    let size = [960, 660];
    let mut ui = rendered(desk, size.map(|n| n as f32));

    ui.window().set_theme(crate::view::themes().dark().clone());
    ui.settle();
    ui.picture(1.);
    assert!(!ui.has(rxui::Find::key("recording-changes")));
    let dot = format!("recorded-{kept}");
    assert!(ui.has(rxui::Find::key(dot.clone())));

    ui.update(|d, cx| {
        cx.notify();
        d.tabs[0].work.rows[1].options.rate_hz += 1;
    });
    ui.picture(1.);
    frame(&mut ui, "capture-changes", size);
    assert!(!ui.has(rxui::Find::key(dot)));
    let bounds = ui.find(rxui::Find::key("recording-changes")).rect;
    assert!(bounds[0] + bounds[2] <= 960.);
    let mut job = ui.update(|d, cx| {
        cx.notify();
        d.media.job.take().unwrap()
    });
    job.stop();
    job.join().unwrap();
}

#[test]
fn capture_survives_removing_all_display_readers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.mcap");
    let mut desk = demo_desk();
    let mut job = media::Job::start(desk.active(), path.clone()).unwrap();
    desk.active().work.rows.clear();
    job.wait_for_samples(4);
    job.stop();
    let stats = job.join().unwrap();
    assert!(stats.samples >= 4);
    let replay = media::Playback::open(&path).unwrap();
    assert_eq!(replay.tracks.len(), 2);
    assert_eq!(replay.tracks[0].name, "motor.state.speed");
    assert_eq!(replay.recording.seek(0).len(), stats.samples as usize);
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_controls_for_offline_replay() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("capture.mcap");
    sample_file(&path);
    let mut desk = Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap();
    desk.media.files.push(media::Playback::open(&path).unwrap());
    desk.media.selected = Some(0);
    let mut ui = rendered(desk, [1180, 780].map(|n| n as f32));

    let themes = crate::view::themes();
    ui.window().set_theme(themes.dark().clone());
    ui.settle();
    let frame = ui.picture(1.);
    assert_eq!(frame.pixels.len(), 1180 * 780 * 4);
    ui.window().set_theme(themes.light().clone());
    ui.settle();
    ui.click(rxui::Find::key("add-trace-1"));
    ui.click(rxui::Find::key("new-formula"));
    ui.click(rxui::Find::key("cancel-formula"));
    assert!(!ui.has(rxui::Find::key("record")));
    ui.click(Find::key("next"));
    ui.click(Find::key("loop-in"));
    ui.click(Find::key("loop"));
    assert!(ui.read(|d| d.media.files[0].looping));
    ui.click(Find::key("timeline"));
    ui.click(Find::key("track-2"));
    assert!(ui.read(|d| d.media.files[0].charts.visible(charts::SignalId::Raw(2))));
    ui.resize([960, 660].map(|n| n as f32));
    ui.click(rxui::Find::key("add-trace-1"));
    ui.click(rxui::Find::key("place-1"));
    ui.click(rxui::Find::key("trace-1-1"));
    ui.click(rxui::Find::key("trace-destinations"));
    ui.click(rxui::Find::key("copy-0"));
    assert_eq!(ui.read(|d| d.media.files[0].charts.list().len()), 4);
    ui.click(Find::key("undo-chart"));
    assert_eq!(ui.read(|d| d.media.files[0].charts.list().len()), 3);
    ui.click(rxui::Find::key("menu-1"));
    ui.write("Motor");
    ui.click(rxui::Find::key("rename"));
    assert_eq!(
        ui.read(|d| d.media.files[0].charts.list()[0].name()),
        "Motor"
    );
    ui.click(Find::key("play"));
    ui.click(rxui::Find::key("measure"));
    assert!(ui.read(|d| !d.media.files[0].playing(Instant::now())
        && d.media.files[0].charts.selection.is_some()));
    ui.picture(1.);
    ui.click(rxui::Find::key("analyze-range"));
    finish(&mut ui);
    ui.click(rxui::Find::key("Spectrum"));
    ui.click(rxui::Find::key("choose-range"));
    assert!(ui.read(|d| d.media.files[0].charts.selection.is_some() && d.analysis.is_none()));
    ui.click(Find::key("next"));
    assert!(ui.read(|d| d.media.files[0].charts.selection.is_none()));
    ui.click(Find::key("close-file"));
    assert!(ui.read(|d| d.media.files.is_empty() && d.tabs.is_empty()));
    ui.picture(1.);
}

#[test]
fn changing_clocks_requires_splitting_the_overlay_first() {
    let mut desk = demo_desk();
    let tab = desk.active();
    let w = &mut tab.work;
    let first = w.charts.list()[0].id;
    let current = w.source(&w.rows[1]);
    w.charts
        .edit(charts::Edit::Place(current.clone(), Some(first)))
        .unwrap();
    let speed = tab.selected.unwrap();
    tab.route = Some("mock".parse().unwrap());
    tab.rate = "50".into();
    desk.watch(speed, false);
    let tab = desk.active();
    assert!(tab.error.as_ref().unwrap().contains("Split"));
    assert_eq!(tab.work.row(speed).unwrap().clock, ClockSource::Target);
    assert!(tab.work.row(speed).unwrap().running());
    tab.work
        .charts
        .edit(charts::Edit::Move(first, current.id, None))
        .unwrap();
    desk.watch(speed, false);
    let w = &desk.active().work;
    assert_eq!(w.charts.list()[0].clock, ClockSource::Host);
    assert!(!w.charts.can_undo());
    assert!(w.charts.list()[0].placement(&current).is_err());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_controls_for_analysis() {
    let mut desk = demo_desk();
    let w = &mut desk.active().work;
    w.span = 1_000_000;
    let row = &mut w.rows[0];
    let node = row.node;
    row.live = model::Snapshot::new(
        (0..1000)
            .map(|i| {
                let phase = std::f64::consts::TAU * i as f64 / 100.;
                let y = 10. + phase.sin() + 0.25 * (2. * phase).sin() + 0.1 * (3. * phase).sin();
                WatchEvent::Sample(verlet_core::Sample {
                    time_us: 1000 * i,
                    sequence: i,
                    value: Value::F32(y as f32),
                })
            })
            .collect(),
    );
    let mut ui = rendered(desk, [960, 660].map(|n| n as f32));

    ui.click(rxui::Find::key(format!("trace-1-{node}")));
    ui.click(rxui::Find::key("analyze-trace"));
    finish(&mut ui);
    assert!(ui.read(|d| d.tabs[0].work.frozen));
    ui.picture(1.);
    assert!(ui.has(rxui::Find::key("estimate")));
    ui.click(rxui::Find::key("Spectrum"));
    ui.click(rxui::Find::key("fit-peaks"));
    ui.picture(1.);
    ui.click(rxui::Find::key("fit-peaks"));
    assert!(ui.has(rxui::Find::key("spectrum-plot")));
    picture::capture(&mut ui, "spectrum", [960, 660]);
    ui.click(rxui::Find::key("Frequency"));
    ui.click(rxui::Find::key("setting-0"));
    ui.write("15");
    ui.click(rxui::Find::key("apply-settings"));
    finish(&mut ui);
    assert!(!ui.has(rxui::Find::key("estimate")));
    ui.click(rxui::Find::key("reset-settings"));
    finish(&mut ui);
    assert!(ui.has(rxui::Find::key("estimate")));
    ui.click(rxui::Find::key("close-analysis"));
    ui.click(rxui::Find::key("measure"));
    picture::capture(&mut ui, "measure", [960, 660]);
    let before = ui.read(|d| d.tabs[0].work.charts.selection.as_ref().unwrap().at);
    ui.click(rxui::Find::key("analyze-range"));
    finish(&mut ui);
    assert!(ui.has(rxui::Find::key("estimate")));
    ui.click(rxui::Find::key("close-analysis"));
    assert_eq!(
        ui.read(|d| d.tabs[0].work.charts.selection.as_ref().unwrap().at),
        before
    );
}

#[test]
fn derived_motor_trace_matches_projected_mcap_after_a_backward_seek() {
    use crate::derived::{Break, Number, Program};
    use verlet_core::Selector;
    use verlet_recording::{Capture, Request};

    let mut target = verlet_core::demo::target().unwrap();
    let session = target.open().unwrap();
    let id = "motor.state".parse().unwrap();
    let options = WatchOptions::new(100).binding("telemetry".parse().unwrap());
    let mut speed = session
        .watch_with(&id, &[Selector::Field("speed".into())], options.clone())
        .unwrap();
    let capture = Capture::subscribe(
        &session,
        [Request {
            id,
            selection: vec![],
            options,
            origin_json: None,
        }],
    )
    .unwrap();
    let mut events = Vec::new();
    for _ in 0..32 {
        target.sample_due();
        events.push(speed.poll().unwrap().expect("scheduled telemetry"));
        target.advance_us(10_000).unwrap();
    }
    let live = model::Snapshot::new(events.into());
    let fixture: toml::Table =
        toml::from_str(include_str!("../../../docs/examples/analysis.verlet.toml")).unwrap();
    let mut formulas: Vec<_> = fixture["derived"]
        .as_table()
        .unwrap()
        .iter()
        .map(|(key, definition)| (key.as_str(), definition["expression"].as_str().unwrap()))
        .collect();
    formulas.extend([
        ("level", "rms(speed, 100ms)"),
        ("rate", "derivative(speed)"),
    ]);
    let outputs = ["ripple", "level", "rate"];
    let program = Program::compile(&[("speed", speed.descriptor())], &formulas).unwrap();
    let reference = program
        .evaluate("speed", &live.events, 0..32, &outputs)
        .unwrap();
    assert_eq!(reference["ripple"][9].value, Err(Break::WarmingUp));
    assert!(matches!(reference["ripple"][10].value,Ok(Number::Float(x)) if (x-0.18).abs()<1e-5));

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("speed.mcap");
    let stats = capture
        .write(&path, std::num::NonZeroU64::new(32), || false)
        .unwrap();
    assert_eq!((stats.streams, stats.samples), (1, 32));
    let mut file = media::Playback::open(&path).unwrap();
    // A visible replay span shorter than the filter must still get its
    // preceding source history, including on a backwards seek.
    file.span = 40_000;
    let inputs = workspace::Active::Replay(&file).inputs();
    let mut ripple = file.charts.next_formula();
    for (key, expression) in [
        ("smooth", "moving_mean(speed,100ms)"),
        ("ripple", "speed - smooth"),
    ] {
        ripple = file.charts.next_formula();
        let plan = file
            .charts
            .propose(
                &inputs,
                charts::Definition {
                    sampling: None,
                    id: ripple,
                    key: key.into(),
                    expression: expression.into(),
                },
            )
            .unwrap();
        file.charts.apply_formula(plan, key, None).unwrap();
    }
    for at in [25, 12] {
        let receipt = file.recording.seek(0)[at].elapsed_us;
        file.seek(receipt);
        let track = &file.tracks[0];
        assert_eq!(track.descriptor, *speed.descriptor());
        let data = file.history(
            track,
            plot::Window {
                start: 0,
                span: at as u64 * 10_000,
            },
        );
        let replay = program
            .evaluate("speed", &data.events, at..at + 1, &outputs)
            .unwrap();
        for key in outputs {
            assert_eq!(replay[key][0], reference[key][at]);
        }
        let start = Instant::now();
        while file.charts.prepare(|raw| file.calculation(raw, receipt)) {
            assert!(start.elapsed() < Duration::from_secs(2));
            std::thread::yield_now();
        }
        let (window, _) = file.window(ClockSource::Target, receipt);
        let calculated = file.charts.calculated(ripple).unwrap();
        let events = plot::visible(&calculated, window);
        assert!(events.len() > 1);
        for event in events.iter() {
            assert_eq!(
                event,
                history::Event::from(&reference["ripple"][event.time() as usize / 10_000])
            );
        }
    }
    let mut desk = demo_desk();
    desk.media.files.push(file);
    desk.media.selected = Some(0);
    let snapshot = desk
        .desktop_snapshot(desk.selected_view_id().unwrap())
        .unwrap();
    assert_eq!(snapshot.formulas[1].expression, "speed - smooth");
    let trace = snapshot
        .charts
        .iter()
        .flat_map(|c| &c.traces)
        .find(|t| t.key == "ripple")
        .unwrap();
    let readout = trace.window.as_ref().unwrap().displayed.as_ref().unwrap();
    assert_eq!(readout.time_us, 120_000);
    assert!(
        matches!(readout.event, crate::snapshot::Event::Sample { value: crate::snapshot::Scalar::F64(v), .. } if Ok(Number::Float(v)) == reference["ripple"][12].value)
    );

    // Capture the published frame, then seek and drop the calculation cache
    // before the inspection worker has even summarized its inputs.
    let chart = snapshot
        .charts
        .iter()
        .find(|c| c.traces.iter().any(|t| t.key == "ripple"))
        .unwrap();
    let draft = desk
        .draft_snapshot(snapshot.view_id, Some(chart.id))
        .unwrap();
    desk.media.files[0].seek(0);
    desk.media.files[0].charts.invalidate();
    let mut data = verlet_inspect::ChartHistory::default();
    let saved = draft.summarize(Some(&mut data));
    assert_eq!(&saved.charts[0], chart);
    let mut server = verlet_inspect::Server::start(|| {}).unwrap();
    server.sync_views([saved.view_id]);
    let share_id = server.share_id(saved.view_id).unwrap();
    let store = server.history();
    let capture_id = store.retain(share_id, &saved.charts[0], data).unwrap();
    let q = verlet_inspect::HistoryQuery {
        share_id,
        capture_id,
        chart_id: chart.id,
        key: "ripple".into(),
        start_us: Some(crate::snapshot::Time(120_000)),
        end_us: Some(crate::snapshot::Time(120_000)),
        limit: 1,
    };
    assert_eq!(
        store.query(q.clone()).unwrap().events,
        std::slice::from_ref(readout)
    );
    drop(server);
    assert_eq!(
        store.query(q).unwrap_err().code,
        verlet_inspect::Code::ShareUnavailable
    );
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_controls_for_shared_transforms() {
    use charts::SignalId;
    let mut desk = demo_desk();
    until(&mut desk, |w| w.rows[0].live.events.len() >= 36);
    let raw = desk.active().work.rows[0].node;
    let mut ui = rendered(desk, [960, 660].map(|n| n as f32));

    ui.set_system(rxui::SystemState {
        reduce_motion: true,
        ..Default::default()
    });
    let origin = Instant::now();
    let wait_for = |ui: &mut TestUi<Desk, rxui::render::engine::Engine>, id| {
        let start = Instant::now();
        loop {
            ui.advance(origin.elapsed());
            ui.picture(1.);
            if ui.read(|d| d.board().unwrap().charts().calculated(id).is_some()) {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(3),
                "missing result for {id}"
            );
            std::thread::sleep(Duration::from_millis(3));
        }
    };
    ui.click(rxui::Find::key(format!("trace-1-{raw}")));
    ui.click(rxui::Find::key("transform"));
    picture::capture(&mut ui, "transform", [960, 660]);
    assert!(ui.has(rxui::Find::key("transform-rms")));
    assert!(ui.has(rxui::Find::key("transform-derivative")));
    ui.click(rxui::Find::key("transform-mean"));
    finish(&mut ui);
    assert!(ui.has(rxui::Find::key("formula-preview")));
    picture::capture(&mut ui, "formula", [960, 660]);
    ui.click(rxui::Find::key("apply-formula"));
    let mean = SignalId::Derived(0);
    wait_for(&mut ui, mean);
    assert_eq!(ui.read(|d| d.tabs[0].work.rows.len()), 2);
    ui.click(rxui::Find::key(format!("swatch-1-{raw}")));
    ui.click(rxui::Find::key("trace-1-d0"));
    ui.click(rxui::Find::key("measure-trace"));
    wait_for(&mut ui, mean);
    assert!(ui.read(|d| {
        let s = d.tabs[0].work.charts.selection.as_ref().unwrap();
        s.focus.signal == mean && s.stats(mean).unwrap().valid > 0
    }));
    ui.click(rxui::Find::key("measure-more"));
    ui.click(rxui::Find::key("pin-1-d0-Mean"));
    ui.click(rxui::Find::key("close-measures"));
    ui.click(rxui::Find::key("measure"));
    ui.click(rxui::Find::key("add-chart"));
    ui.write("smooth");
    assert!(ui.has(rxui::Find::key("place-d0")));
    assert!(ui.key(Key::Tab));
    assert!(ui.key(Key::Enter));
    assert_eq!(ui.read(|d| d.tabs[0].work.charts.list().len()), 3);
    ui.click(rxui::Find::key("trace-1-d0"));
    ui.click(rxui::Find::key("transform"));
    ui.click(rxui::Find::key("transform-invert"));
    ui.click(rxui::Find::key("apply-formula"));
    wait_for(&mut ui, SignalId::Derived(1));
    ui.click(rxui::Find::key("trace-1-d1"));
    ui.click(rxui::Find::key("analyze-trace"));
    finish(&mut ui);
    assert!(ui.has(rxui::Find::key("crossings")));
    ui.click(rxui::Find::key("close-analysis"));
    ui.click(rxui::Find::key("undo-chart"));
    assert_eq!(ui.read(|d| d.tabs[0].work.charts.derived_ids().count()), 1);

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("test.mcap");
    sample_file(&path);

    ui.update(|d, cx| {
        cx.notify();
        d.load_recording(path, cx)
    });
    finish(&mut ui);
    ui.click(rxui::Find::key("trace-1-0"));
    ui.click(rxui::Find::key("transform"));
    ui.click(rxui::Find::key("transform-convert"));
    ui.click(rxui::Find::key("apply-formula"));
    wait_for(&mut ui, mean);
    assert!(ui.read(|d| {
        let charts = &d.media.files[0].charts;
        let t = charts.list()[0].traces.last().unwrap();
        t.side == charts::Side::Right
            && t.unit.as_ref().unwrap().to_string() == "rpm"
            && t.signal == mean
    }));
    ui.click(rxui::Find::key("next"));
    wait_for(&mut ui, mean);
    ui.click(rxui::Find::key("trace-1-d0"));
    ui.click(rxui::Find::key("measure-trace"));
    assert!(ui.read(|d| {
        d.media.files[0]
            .charts
            .selection
            .as_ref()
            .unwrap()
            .focus
            .signal
            == mean
    }));
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_controls_for_formula_edits() {
    let mut desk = demo_desk();
    until(&mut desk, |w| w.rows[0].live.events.len() >= 36);
    let mut ui = rendered(desk, [960, 660].map(|n| n as f32));

    ui.set_system(rxui::SystemState {
        reduce_motion: true,
        ..Default::default()
    });
    ui.click(rxui::Find::key("add-trace-1"));
    ui.click(rxui::Find::key("new-formula"));
    ui.click(rxui::Find::key("formula-name"));
    ui.write("smooth");
    ui.click(rxui::Find::key("formula-expression"));
    ui.write("moving_mean(");
    ui.click(rxui::Find::key("insert-speed"));
    assert!(ui.has(rxui::Find::key("formula-error")));
    ui.write(", 50ms)");
    finish(&mut ui);
    ui.picture(1.);
    assert!(ui.has(rxui::Find::key("formula-preview")));
    ui.click(rxui::Find::key("apply-formula"));
    ui.click(rxui::Find::key("trace-1-d0"));
    ui.click(rxui::Find::key("edit-formula"));
    finish(&mut ui);
    ui.picture(1.);
    assert!(!ui.has(rxui::Find::key("formula-search")));
    ui.click(rxui::Find::key("formula-inputs"));
    assert!(ui.has(rxui::Find::key("formula-search")));
    ui.click(rxui::Find::key("formula-inputs"));
    ui.click(rxui::Find::key("formula-expression"));
    ui.key(Key::Char('a').with_command());
    ui.write("smooth + speed");
    ui.advance(Duration::from_millis(150));
    ui.picture(1.);
    assert!(ui.has(rxui::Find::key("formula-error")));
    assert!(ui.read(|d| {
        d.board()
            .unwrap()
            .charts()
            .definitions()
            .next()
            .unwrap()
            .expression
            .contains("50ms")
    }));
    ui.key(Key::Char('a').with_command());
    ui.write("moving_mean(speed, 75ms)");
    finish(&mut ui);
    ui.click(rxui::Find::key("apply-formula"));
    assert!(ui.read(|d| {
        d.board()
            .unwrap()
            .charts()
            .definitions()
            .next()
            .unwrap()
            .expression
            .contains("75ms")
    }));
    ui.click(rxui::Find::key("add-chart"));
    ui.click(rxui::Find::key("edit-d0"));
    ui.click(rxui::Find::key("duplicate-formula"));
    ui.click(rxui::Find::key("apply-formula"));
    assert!(ui.read(|d| d.board().unwrap().charts().definitions().count() == 2));
    ui.click(rxui::Find::key("undo-chart"));
    assert!(ui.read(|d| d.board().unwrap().charts().definitions().count() == 1));
    let raw = ui.read(|d| d.tabs[0].work.rows[0].node);
    ui.click(rxui::Find::key(format!("remove-{raw}")));
    ui.click(rxui::Find::key("cancel-watch-action"));
    ui.click(rxui::Find::key(format!("stop-{raw}")));
    ui.click(rxui::Find::key("confirm-watch-action"));
    assert!(!ui.read(|d| d.tabs[0].work.rows[0].running()));
    ui.click(rxui::Find::key("record"));
    ui.click(rxui::Find::key("cancel-watch-action"));
    ui.click(rxui::Find::key(format!("remove-{raw}")));
    ui.click(rxui::Find::key("confirm-watch-action"));
    assert!(ui.read(|d| d.tabs[0].work.charts.definitions().count() == 0));
}

mod aligned;
mod balanced;
mod bench;
pub(crate) mod browse;
mod browser;
mod mock_profile;
mod performance;
mod peripherals;
pub(crate) mod picker;
mod readable;
mod rows;

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_controls_for_alignment() {
    use crate::derived::Alignment;

    let mut desk = demo_desk();
    let w = &mut desk.tabs[0].work;
    let raw = w.slot_by_path("firmware.sim.speed").unwrap();
    w.watch(raw, WatchOptions::new(50), false, &desk.pump)
        .unwrap();
    until(&mut desk, |w| w.row(raw).unwrap().live.total >= 8);
    let mut ui = rendered(desk, [960, 660].map(|n| n as f32));

    ui.set_system(rxui::SystemState {
        reduce_motion: true,
        ..Default::default()
    });
    ui.click(rxui::Find::key("add-chart"));
    ui.click(rxui::Find::key("new-formula"));
    ui.click(rxui::Find::key("formula-name"));
    ui.write("error");
    ui.click(rxui::Find::key("formula-expression"));
    ui.write("speed_2 - speed");
    ui.advance(Duration::from_millis(150));
    assert!(ui.has(rxui::Find::key("formula-error")));
    ui.click(rxui::Find::key("driver-speed"));
    finish(&mut ui);
    ui.advance(Duration::from_millis(150));
    assert!(ui.has(rxui::Find::key("alignment-summary")));
    ui.click(rxui::Find::key("previous-speed_2"));
    ui.advance(Duration::from_millis(150));
    assert!(ui.has(rxui::Find::key("formula-error")));
    ui.click(rxui::Find::key("age-speed_2"));
    ui.write("0");
    ui.advance(Duration::from_millis(150));
    assert!(ui.has(rxui::Find::key("formula-error")));
    ui.key(Key::Char('a').with_command());
    ui.write("15.001ms");
    finish(&mut ui);
    ui.advance(Duration::from_millis(150));
    assert!(ui.has(rxui::Find::key("formula-preview")));
    ui.click(rxui::Find::key("apply-formula"));
    let check = |ui: &mut TestUi<Desk, rxui::render::engine::Engine>, count| {
        ui.read(|d| {
            let charts = d.board().unwrap().charts();
            assert_eq!(charts.definitions().count(), count);
            for def in charts.definitions() {
                let sampling = def.sampling.as_ref().unwrap();
                assert_eq!(sampling.driver, "speed");
                assert_eq!(
                    sampling.align,
                    [("speed_2".into(), Alignment::Previous { max_age_us: 15_001 })]
                );
            }
        });
    };
    check(&mut ui, 1);
    ui.click(rxui::Find::key("add-chart"));
    ui.click(rxui::Find::key("edit-d0"));
    ui.click(rxui::Find::key("duplicate-formula"));
    ui.click(rxui::Find::key("apply-formula"));
    check(&mut ui, 2);
    ui.click(rxui::Find::key("add-chart"));
    ui.click(rxui::Find::key("edit-d0"));
    ui.click(rxui::Find::key("formula-expression"));
    ui.key(Key::Char('a').with_command());
    ui.write("abs(speed)");
    ui.advance(Duration::from_millis(150));
    assert!(ui.has(rxui::Find::key("formula-error")));
    check(&mut ui, 2);
    ui.click(rxui::Find::key("reset-alignment"));
    finish(&mut ui);
    ui.click(rxui::Find::key("apply-formula"));
    assert!(ui.read(|d| {
        d.board()
            .unwrap()
            .charts()
            .definitions()
            .next()
            .unwrap()
            .sampling
            .is_none()
    }));
}

#[test]
fn watch_labels_use_the_whole_catalog_and_keep_original_names() {
    let mut desk = demo_desk();
    let tab = desk.active();
    tab.narrow("motor.state.speed".into(), Filter::All);
    for (name, short) in [
        ("motor.state.speed", "state.speed"),
        ("firmware.sim.speed", "sim.speed"),
        ("motor.state.current", "current"),
    ] {
        let slot = tab.work.slot_by_path(name).unwrap();
        let node = &tab.work.nodes[slot];
        assert_eq!(node.signal.as_ref().unwrap().label, short);
    }
}

#[test]
fn replay_search_matches_both_elf_paths_and_preserves_the_recorded_name() {
    use verlet_recording::{Capture, Request};
    let mut desk = demo_desk();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("angles.mcap");
    let capture = Capture::subscribe(desk.active().work.session.local(),
        [Request {
            id:"sim.speed".parse().unwrap(), selection:vec![], options:WatchOptions::new(10),
            origin_json: Some(r#"{"source":"elf","display_path":"MOUNT.yaw.angle","full_path":"app::MOUNT.val.value.yaw.angle.__0"}"#.into()),
        }]).unwrap();
    capture
        .write(&path, std::num::NonZeroU64::new(1), || false)
        .unwrap();
    let p = media::Playback::open(&path).unwrap();
    let track = &p.tracks[0];
    assert_eq!(track.name, "firmware.sim.speed");
    assert_eq!(track.label, "angle");
    for q in ["sim.speed", "mount.yaw", "val.value", "__0"] {
        assert!(track.matches(q), "{q}");
    }
    assert!(
        track
            .detail()
            .contains("app::MOUNT.val.value.yaw.angle.__0")
    );
}

pub(crate) mod service;

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_open_and_compare_recorded_trials_offline() {
    use crate::experiment::Metric;
    let saved = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/examples/pi-gain-step.verlet-experiment.toml");
    let desk = Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap();
    let size = [960, 660];
    let mut ui = rendered(desk, size.map(|n| n as f32));

    ui.update(|app, cx| {
        cx.notify();
        app.open_path(saved, cx)
    });
    finish(&mut ui);
    frame(&mut ui, "comparison", size);
    ui.read(|d| {
        assert!(d.tabs.is_empty() && d.media.files.is_empty() && d.experiment.show);
        let c = d.experiment.comparison().unwrap();
        assert_eq!(c.change(Metric::Settling), Some(-690_000.));
        assert!((c.change(Metric::Overshoot).unwrap() + 14.8465).abs() < 0.001);
    });
    ui.click(rxui::Find::key("experiment-details"));
    ui.scroll(rxui::Find::key("experiment"), [0., 2000.]);
    assert!(ui.has(rxui::Find::key("experiment-evidence")));
}

#[test]
fn custom_trace_colors_survive_moves_while_palette_colors_step_aside() {
    use charts::{Edit, TraceColor};
    let mut desk = demo_desk();
    let w = &mut desk.active().work;
    let first = w.charts.list()[0].id;
    let speed = w.charts.list()[0].traces[0].signal;
    let current = w.source(&w.rows[1]);
    w.charts
        .edit(Edit::Place(current.clone(), Some(first)))
        .unwrap();
    // Each move leaves and re-enters the overlay, so placement picks the color again.
    let round_trip = |charts: &mut charts::Charts, color: TraceColor| {
        for signal in [speed, current.id] {
            charts.edit(Edit::Color(first, signal, color)).unwrap();
        }
        charts.edit(Edit::Move(first, current.id, None)).unwrap();
        let split = charts.list().last().unwrap();
        assert_eq!(split.traces[0].color, color);
        let split = split.id;
        charts
            .edit(Edit::Move(split, current.id, Some(first)))
            .unwrap();
        charts.list()[0].traces[1].color
    };
    let custom: TraceColor = "hsl(210, 50%, 40%)".parse().unwrap();
    assert_eq!(round_trip(&mut w.charts, custom), custom);
    let blue = TraceColor::palette(0);
    assert_eq!(round_trip(&mut w.charts, blue), TraceColor::palette(1));
    w.charts.edit(Edit::Duplicate(first)).unwrap();
    w.charts.edit(Edit::Color(first, speed, custom)).unwrap();
    assert_eq!(w.charts.list().last().unwrap().traces[0].color, blue);
    w.charts.undo();
    assert_eq!(w.charts.list()[0].traces[0].color, blue);
    assert!(
        w.charts
            .edit(Edit::Color(
                first,
                charts::SignalId::Raw(usize::MAX),
                custom
            ))
            .is_err()
    );
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_trace_color_editor_validates_previews_and_applies() {
    use charts::TraceColor;

    let desk = demo_desk();
    let raw = desk.tabs[0].work.rows[0].node;
    let mut ui = rendered(desk, [960, 660].map(|n| n as f32));

    ui.window().set_theme(crate::view::themes().dark().clone());
    ui.settle();
    ui.picture(1.);
    let color = |d: &Desk| d.tabs[0].work.charts.list()[0].traces[0].color;
    let checked = |ui: &mut TestUi<Desk, rxui::render::engine::Engine>, name: &str| {
        ui.find(Find::key(format!("color-{name}"))).checked
    };
    let before = ui.read(color);
    ui.click(rxui::Find::key(format!("trace-1-{raw}")));
    assert!(!ui.has(rxui::Find::key("trace-color")));
    frame(&mut ui, "trace-menu", [960, 660]);
    ui.click(rxui::Find::key("trace-style"));
    assert_eq!(
        ui.read(|d| d.tabs[0].work.charts.color_input.clone()),
        before.to_string()
    );
    assert_eq!(
        checked(&mut ui, &before.to_string()),
        Some(rxui::Checked::Yes)
    );
    let note = |ui: &mut TestUi<Desk, rxui::render::engine::Engine>| {
        let note = ui.find(rxui::Find::key("trace-color-note"));
        note.text
    };
    assert_eq!(note(&mut ui), "");
    let back_button = ui.find(rxui::Find::key("trace-back")).rect;
    ui.click(rxui::Find::key("trace-color"));
    ui.key(Key::Char('a').with_command());
    ui.write("#12");
    assert_eq!(note(&mut ui), "Hex colors need 3 or 6 digits");
    let field = ui.find(rxui::Find::key("trace-color"));
    assert_eq!(field.description, "Hex colors need 3 or 6 digits");
    assert_eq!(ui.find(rxui::Find::key("trace-back")).rect, back_button);
    frame(&mut ui, "trace-color-rejected", [960, 660]);
    ui.key(Key::Enter);
    ui.click(Find::key("set-trace-color"));
    assert_eq!(ui.read(color), before);
    ui.click(rxui::Find::key("trace-color"));
    ui.key(Key::Char('a').with_command());
    ui.write("hsl(210, 50%, 40%)");
    assert_eq!(note(&mut ui), "#336699");
    frame(&mut ui, "trace-color-custom", [960, 660]);
    ui.key(Key::Enter);
    let custom = TraceColor::rgb([0x33, 0x66, 0x99]);
    assert_eq!(ui.read(color), custom);
    assert!(!ui.has(rxui::Find::key("trace-color")));
    ui.picture(1.);
    ui.click(rxui::Find::key(format!("trace-1-{raw}")));
    assert!(!ui.has(rxui::Find::key("trace-color")));
    ui.click(rxui::Find::key("trace-style"));
    assert_eq!(
        ui.read(|d| d.tabs[0].work.charts.color_input.clone()),
        "#336699"
    );
    assert_eq!(
        checked(&mut ui, &before.to_string()),
        Some(rxui::Checked::No)
    );
    ui.click(rxui::Find::key("trace-color"));
    ui.key(Key::Char('a').with_command());
    ui.write("rgb(255 136 0)");
    assert_eq!(note(&mut ui), "#ff8800");
    ui.click(rxui::Find::key("rename-input"));
    ui.write("Speed");
    ui.click(rxui::Find::key("set-trace-color"));
    assert_eq!(ui.read(color), TraceColor::rgb([255, 136, 0]));
    let title = |d: &Desk| d.tabs[0].work.charts.list()[0].traces[0].label.clone();
    assert_eq!(ui.read(title), "Speed");
    ui.click(rxui::Find::key("undo-chart"));
    assert_eq!(ui.read(color), custom);
    assert!(ui.read(title).is_empty());
    ui.click(rxui::Find::key(format!("trace-1-{raw}")));
    assert!(!ui.has(rxui::Find::key("trace-color")));
    ui.click(rxui::Find::key("trace-style"));
    ui.click(rxui::Find::key("color-pink"));
    assert_eq!(ui.read(color), TraceColor::palette(4));
    ui.picture(1.);
}

#[test]
fn sample_wake_updates_values_and_coalesced_worker_wake_refreshes_plain_controls() {
    // Observe the same Desk through independent retained parts. The first part
    // subscribes only to notify, the other follows only the sample revision.
    struct Observer(rxui::Entity<Desk>, rxui::Value<u64>);
    impl rxui::View for Observer {
        fn build(&self, ui: &mut rxui::Ui<'_, Self>) {
            ui.part(|observer, ui| {
                let name = observer.0.read(|d| d.tabs[d.current].connected.to_string());
                ui.label(name);
            });
            ui.part(|observer, ui| {
                ui.label(format!("Revision {}", observer.1.get()));
            });
        }
    }
    let mut desk = demo_desk();
    until(&mut desk, |w| {
        w.rows.iter().all(|r| !r.live.events.is_empty())
    });
    let readings = desk.readings.clone();
    let wake = desk.pump.worker_wake(|| {});
    let entity = rxui::Entity::new(desk);
    let mut ui = TestUi::new(Observer(entity.clone(), readings), [400., 300.]);
    ui.settle();
    let wait = || {
        let start = Instant::now();
        while !entity.read(|d| d.pump.pending()) {
            assert!(start.elapsed() < Duration::from_secs(10), "reader timeout");
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    wait();
    entity.update(Desk::woken);
    assert_eq!(ui.frame().parts, 1);
    assert!(ui.has("Revision 1"));
    wait();
    wake();
    entity.update(Desk::woken);
    assert_eq!(ui.frame().parts, 2);
    assert!(ui.has("Revision 2"));
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}
