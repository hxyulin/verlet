use super::*;
use crate::shell;
use rxui::{TestUi, drawing::GraphicsContext};
use verlet_core::{ClockSource, Receive, Value, WatchEvent};
use web_time::{Duration, Instant};

pub(crate) fn key(ui: &mut TestUi<Desk>, key: rxui::KeyboardKey) {
    ui.key(rxui::KeyEvent {
        key,
        physical_key: Default::default(),
        pressed: true,
        repeat: false,
        modifiers: Default::default(),
    })
    .unwrap();
}

/// Opens a page from the menu that holds it in a compact window.
pub(crate) fn open_more(ui: &mut TestUi<Desk>, page: &'static str) {
    assert!(ui.click("more-menu").unwrap());
    assert!(ui.click(page).unwrap(), "{page}");
}

/// The control with this name inside the toolbar `key`.
pub(crate) fn tool(ui: &mut TestUi<Desk>, key: &'static str, name: &str) -> Option<rxui::Bounds> {
    ui.render().unwrap();
    let bar = ui.element(key).unwrap()?.bounds;
    let found = ui
        .ui()
        .semantics()
        .filter(|n| n.role == rxui::SemanticRole::Button && n.label == Some(name))
        .map(|n| n.id)
        .collect::<Vec<_>>();
    found
        .into_iter()
        .filter_map(|id| ui.ui().element(id).map(|e| e.bounds))
        .find(|b| b.width > 0. && b.x >= bar.x && b.y >= bar.y && b.y < bar.y + bar.height)
}

/// Clicks a control in the toolbar `key`.
pub(crate) fn press_tool(ui: &mut TestUi<Desk>, key: &'static str, name: &str) {
    let b = tool(ui, key, name).unwrap_or_else(|| panic!("no {name}"));
    press(ui, b);
}

fn press(ui: &mut TestUi<Desk>, b: rxui::Bounds) {
    let at = [b.x + b.width / 2., b.y + b.height / 2.];
    ui.pointer(rxui::PointerEvent::Moved(at)).unwrap();
    ui.pointer(rxui::PointerEvent::Pressed(at)).unwrap();
    ui.pointer(rxui::PointerEvent::Released(at)).unwrap();
    ui.render().unwrap();
}

/// The name and check state of each item in the open menu.
pub(crate) fn menu_items(ui: &mut TestUi<Desk>) -> Vec<(String, Option<rxui::Checked>)> {
    use rxui::SemanticRole::{MenuItem, MenuItemCheckBox};
    ui.render().unwrap();
    let nodes = ui.ui().semantics();
    nodes
        .filter(|n| matches!(n.role, MenuItem | MenuItemCheckBox))
        .map(|n| (n.label.unwrap_or_default().to_owned(), n.checked))
        .collect()
}

pub(crate) fn press_item(ui: &mut TestUi<Desk>, name: &str) {
    use rxui::SemanticRole::{MenuItem, MenuItemCheckBox};
    let id = ui
        .ui()
        .semantics()
        .find(|n| matches!(n.role, MenuItem | MenuItemCheckBox) && n.label == Some(name))
        .unwrap_or_else(|| panic!("no {name}"))
        .id;
    let b = ui.ui().element(id).unwrap().bounds;
    press(ui, b);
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
        assert!(start.elapsed() < Duration::from_secs(3), "reader timeout");
        std::thread::sleep(Duration::from_millis(4));
    }
}

/// What a screen reader finds inside an element, in order.
pub(crate) fn row_texts(ui: &mut TestUi<Desk>, root: rxui::ElementId) -> Vec<String> {
    let nodes: Vec<_> = ui
        .ui()
        .semantics()
        .map(|n| {
            (
                n.id,
                n.parent,
                n.role,
                n.label.or(n.value).map(str::to_owned),
            )
        })
        .collect();
    let below = |mut id| {
        while let Some((_, parent, ..)) = nodes.iter().find(|n| n.0 == id) {
            match *parent {
                Some(p) if p == root => return true,
                Some(p) => id = p,
                None => return false,
            }
        }
        false
    };
    nodes
        .iter()
        .filter(|n| n.2 == rxui::SemanticRole::Label && below(n.0))
        .filter_map(|n| n.3.clone())
        .collect()
}

/// Brings a panel to the front, as its tab does.
pub(crate) fn panel(ui: &mut TestUi<Desk>, panel: crate::docking::Panel) {
    let root = ui.entity().clone();
    ui.runtime()
        .update(|cx| root.update(cx, |d, _| d.change_panels(|dock| dock.show(panel))));
    ui.render().unwrap();
}

pub(crate) fn finish(ui: &mut TestUi<Desk>) {
    let start = Instant::now();
    while ui.runtime().pending_tasks() > 0 {
        ui.runtime().poll_tasks();
        assert!(start.elapsed() < Duration::from_secs(2));
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Renders a frame. VERLET_UI_FRAMES names a directory that keeps it as raw
/// linear RGBA8. Convert RGB to sRGB for visual review.
pub(crate) fn frame(ui: &mut TestUi<Desk>, name: &str, size: [u32; 2]) {
    let pixels = ui.render().unwrap();
    assert_eq!(pixels.len(), (size[0] * size[1] * 4) as usize);
    if let Some(dir) = std::env::var_os("VERLET_UI_FRAMES") {
        let file = format!("{name}-{}x{}.rgba", size[0], size[1]);
        std::fs::write(std::path::Path::new(&dir).join(file), pixels).unwrap();
    }
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_narrow_window_keeps_watch_actions_and_demos_reachable() {
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut desk = demo_desk();
    until(&mut desk, |w| {
        w.rows.iter().all(|r| r.live.events.len() > 100)
    });
    let node = desk.active().work.rows[0].node;
    let size = [760, 560];
    let mut ui = TestUi::new(&graphics, size, desk).unwrap();
    ui.runtime()
        .configure_tasks(
            Arc::new(rxui::ThreadPoolExecutor::new(1, 1).unwrap()),
            || {},
        )
        .unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.parts().1.set_theme(crate::view::themes().dark).unwrap();
    frame(&mut ui, "live", size);
    let strip = ui.element("session-tabs").unwrap().unwrap().bounds;
    let tab = ui.element("live-0").unwrap().unwrap().bounds;
    assert!(
        tab.x + tab.width <= strip.x + strip.width,
        "{tab:?} in {strip:?}"
    );
    // Every watch action stays inside the window without horizontal scrolling.
    for key in ["inspect", "state", "visible", "stop", "remove"] {
        let b = ui
            .element(format!("{key}-{node}"))
            .unwrap()
            .unwrap_or_else(|| panic!("{key}"))
            .bounds;
        assert!(b.x >= 0. && b.x + b.width <= 760., "{key}: {b:?}");
    }
    // An open session keeps the demos in a menu.
    assert!(ui.element("new").unwrap().is_none());
    assert!(ui.click("open-menu").unwrap());
    assert!(ui.semantics("open-menu").unwrap().unwrap().expanded == Some(true));
    frame(&mut ui, "demo-menu", size);
    assert!(ui.click("new-tuning").unwrap());
    finish(&mut ui);
    assert!(ui.read(|d| d.tabs.len() == 2 && d.current == 1));
    frame(&mut ui, "tuning", size);
    // Closing every session returns to Home.
    assert!(ui.click("close").unwrap());
    assert!(ui.click("close").unwrap());
    assert!(ui.read(|d| d.tabs.is_empty()));
    frame(&mut ui, "empty", size);
    assert!(ui.click("welcome-demo").unwrap());
    finish(&mut ui);
    assert_eq!(ui.read(|d| d.tabs.len()), 1);
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_parameter_edits_are_local_until_apply() {
    use rxui::TextInputEvent::{Insert, SelectAll, Undo};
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
    assert!(ui.click("open-menu").unwrap());
    assert!(ui.click("new-tuning").unwrap());
    finish(&mut ui);
    ui.render().unwrap();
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
    assert!(ui.element("param-0-0").unwrap().is_none());
    assert!(ui.click("param-edit").unwrap());
    finish(&mut ui);
    ui.render().unwrap();
    assert!(ui.click("param-0-0").unwrap());
    ui.text_input(SelectAll).unwrap();
    ui.text_input(Insert("1.8".into())).unwrap();
    ui.text_input(Undo).unwrap();
    assert_eq!(ui.read(gains), before);
    assert_eq!(
        ui.read(|d| d.tabs[d.current].parameters.rows[0].draft[0].clone()),
        "0.5"
    );
    ui.text_input(SelectAll).unwrap();
    ui.text_input(Insert("1.8".into())).unwrap();
    assert_eq!(ui.read(gains), before);
    assert!(ui.click("param-apply").unwrap());
    finish(&mut ui);
    let after = ui.read(gains);
    assert_ne!(after, before);
    assert!(ui.click("param-restore").unwrap());
    assert_eq!(ui.read(gains), after);
    assert!(ui.click("param-apply").unwrap());
    finish(&mut ui);
    assert_eq!(ui.read(gains), before);
    assert!(ui.element("param-discard").unwrap().is_none());
    assert!(ui.click("param-close").unwrap());
    assert!(ui.element("param-0-0").unwrap().is_none());
    panel(&mut ui, crate::docking::Panel::Browser);
    assert!(ui.element("param-edit").unwrap().is_some());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_controls_and_charts() {
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut desk = demo_desk();
    until(&mut desk, |w| {
        w.rows.iter().all(|r| r.live.events.len() > 100)
    });
    let node = desk.active().work.rows[0].node;
    let current = desk.active().work.rows[1].node;
    let mut ui = TestUi::new(&graphics, [1180, 780], desk).unwrap();
    ui.runtime()
        .configure_tasks(
            Arc::new(rxui::ThreadPoolExecutor::new(1, 1).unwrap()),
            || {},
        )
        .unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    let themes = crate::view::themes();
    ui.parts().1.set_theme(themes.dark).unwrap();
    let frame = ui.render().unwrap();
    assert_eq!(frame.len(), 1180 * 780 * 4);
    ui.parts().1.set_theme(themes.light).unwrap();
    assert!(ui.click("add-trace-1").unwrap());
    assert!(ui.click("new-formula").unwrap());
    assert!(ui.click("cancel-formula").unwrap());
    assert!(ui.click("measure").unwrap());
    assert!(ui.read(|d| d.tabs[0].work.frozen));
    let snapshot = ui.read(|d| d.desktop_snapshot(d.selected_view_id().unwrap()).unwrap());
    assert_eq!(
        snapshot.selection.unwrap().cursors_us.map(|t| t.0),
        ui.read(|d| d.tabs[0].work.charts.selection.as_ref().unwrap().at)
    );
    assert!(ui.click("handle-A").unwrap());
    let before = ui.read(|d| d.tabs[0].work.charts.selection.as_ref().unwrap().at);
    key(&mut ui, rxui::KeyboardKey::ArrowRight);
    assert_eq!(
        ui.read(|d| d.tabs[0].work.charts.selection.as_ref().unwrap().at),
        [before[0] + 10_000, before[1]]
    );
    assert!(ui.click("measure").unwrap());
    assert!(ui.read(|d| d.tabs[0].work.frozen));
    assert!(ui.click("freeze").unwrap());
    assert!(ui.click("freeze").unwrap());
    assert!(ui.read(|d| d.tabs[0].work.frozen));
    ui.resize([960, 660]);
    let single = ui.element("chart-1").unwrap().unwrap().content_bounds;
    assert!(ui.click("add-trace-1").unwrap());
    ui.text_input(rxui::TextInputEvent::Insert("current".into()))
        .unwrap();
    // The native host handles Tab and Enter after routing key listeners.
    ui.prepare().unwrap();
    let (runtime, window, _) = ui.parts();
    assert!(window.focus_next(false));
    assert!(window.activate_focused(runtime).unwrap());
    assert_eq!(ui.read(|d| d.tabs[0].work.charts.list()[0].traces.len()), 2);
    let rect = ui.element("chart-1").unwrap().unwrap().content_bounds;
    assert_eq!(
        rect.height, single.height,
        "the overlay should share the header"
    );
    let pos = |x: f32| [rect.x + rect.width * x, rect.y + rect.height * 0.5];
    let modifiers = rxui::Modifiers {
        shift: true,
        ..Default::default()
    };
    ui.pointer(rxui::PointerEvent::Down {
        position: pos(0.04),
        button: rxui::PointerButton::Primary,
        modifiers,
    })
    .unwrap();
    ui.pointer(rxui::PointerEvent::Motion {
        position: pos(0.14),
        modifiers,
    })
    .unwrap();
    ui.pointer(rxui::PointerEvent::Up {
        position: pos(0.14),
        button: rxui::PointerButton::Primary,
        modifiers,
    })
    .unwrap();
    let range = ui.read(|d| d.tabs[0].work.charts.selection.as_ref().unwrap().at);
    assert!(range[1] > range[0], "{range:?} rect {rect:?}");
    key(&mut ui, rxui::KeyboardKey::ArrowLeft);
    let adjusted = ui.read(|d| d.tabs[0].work.charts.selection.as_ref().unwrap().at);
    assert_eq!(adjusted, [range[0], range[1] - 10_000]);
    assert!(ui.click(format!("trace-1-{current}")).unwrap());
    assert_eq!(
        ui.read(|d| d.tabs[0].work.charts.selection.as_ref().unwrap().at),
        adjusted
    );
    assert!(ui.click("maximum").unwrap());
    ui.render().unwrap();
    assert!(ui.click("measure-more").unwrap());
    ui.render().unwrap();
    assert!(ui.click(format!("pin-1-{current}-Mean")).unwrap());
    assert!(ui.click("marker-name").unwrap());
    ui.text_input(rxui::TextInputEvent::Insert("start".into()))
        .unwrap();
    assert!(ui.click("mark-point").unwrap());
    assert!(ui.click("measure-more").unwrap());
    assert!(ui.click("reference-value").unwrap());
    ui.text_input(rxui::TextInputEvent::Insert("1.6".into()))
        .unwrap();
    assert!(ui.click("add-reference").unwrap());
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
    ui.render().unwrap();
    assert!(ui.click("measure-more").unwrap());
    assert!(ui.click("close-measures").unwrap());
    assert_eq!(
        ui.read(|d| d.tabs[0].work.charts.list()[0].traces[1].pins.clone()),
        [measure::Metric::Mean]
    );
    assert!(ui.click("measure").unwrap());
    ui.click("undo-chart").unwrap();
    assert!(ui.click(format!("trace-1-{current}")).unwrap());
    assert!(ui.click("trace-destinations").unwrap());
    assert!(ui.click("move-0").unwrap());
    assert_eq!(ui.read(|d| d.tabs[0].work.charts.list().len()), 3);
    ui.click("undo-chart").unwrap();
    assert!(ui.click("menu-1").unwrap());
    key(&mut ui, rxui::KeyboardKey::Escape);
    assert!(ui.read(|d| d.tabs[0].work.charts.menu.is_none()));
    ui.click("undo-chart").unwrap();
    ui.click(format!("visible-{node}")).unwrap();
    assert!(ui.read(|d| !d.tabs[0].work.charts.visible(charts::SignalId::Raw(node))));
    ui.click(format!("stop-{node}")).unwrap();
    assert!(ui.read(|d| !d.tabs[0].work.rows[0].running()));
    ui.click(format!("remove-{node}")).unwrap();
    assert_eq!(ui.read(|d| d.tabs[0].work.rows.len()), 1);
    ui.resize([960, 660]);
    let frame = ui.render().unwrap();
    assert_eq!(frame.len(), 960 * 660 * 4);
    ui.click("plot").unwrap();
    assert_eq!(ui.read(|d| d.tabs[0].work.rows.len()), 2);
    ui.click("search").unwrap();
    ui.text_input(rxui::TextInputEvent::Insert("config.kp".into()))
        .unwrap();
    assert!(!ui.semantics("watch").unwrap().unwrap().disabled);
    assert!(!ui.semantics("plot").unwrap().unwrap().disabled);
    ui.click("read").unwrap();
    finish(&mut ui);
    assert!(ui.read(|d| d.tabs[0].reading.as_ref().unwrap().starts_with("2 ")));
    assert!(ui.click("open-menu").unwrap());
    assert!(ui.click("new").unwrap());
    finish(&mut ui);
    assert_eq!(ui.read(|d| d.current), 1);
    ui.click("close").unwrap();
    assert_eq!(ui.read(|d| d.tabs[0].search.clone()), "config.kp");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("controls.mcap");
    let root = ui.entity().clone();
    ui.runtime().update(|cx| {
        root.update(cx, |desk, cx| {
            desk.start_capture(
                desk.tabs[0].work.charts.document.token.clone(),
                path.clone(),
                cx,
            )
        })
    });
    ui.render().unwrap();
    std::thread::sleep(Duration::from_millis(60));
    ui.click("stop-record").unwrap();
    finish(&mut ui);
    assert!(ui.read(|d| d.media.saved.is_some()));
    ui.runtime()
        .update(|cx| root.update(cx, |desk, cx| desk.open_path(path, cx)));
    finish(&mut ui);
    assert!(ui.read(|d| d.media.selected == Some(0) && d.tabs[0].connected));
    ui.click("close-file").unwrap();
    ui.click("board-menu").unwrap();
    ui.click("disconnect").unwrap();
    assert!(ui.read(|d| !d.tabs[0].connected));
    ui.click("close").unwrap();
    assert!(ui.read(|d| d.tabs.is_empty()));
    ui.render().unwrap();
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
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut desk = demo_desk();
    let job = media::Job::start(desk.active(), dir.path().join("set.mcap")).unwrap();
    desk.media.job = Some(job);
    let kept = desk.tabs[0].work.rows[1].node;
    let size = [960, 660];
    let mut ui = TestUi::new(&graphics, size, desk).unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.parts().1.set_theme(crate::view::themes().dark).unwrap();
    ui.render().unwrap();
    assert!(ui.element("recording-changes").unwrap().is_none());
    let dot = format!("recorded-{kept}");
    assert!(ui.element(dot.clone()).unwrap().is_some());
    let root = ui.entity().clone();
    ui.runtime().update(|cx| {
        root.update(cx, |d, _| {
            d.tabs[0].work.rows[1].options.rate_hz += 1;
        })
    });
    ui.render().unwrap();
    frame(&mut ui, "capture-changes", size);
    assert!(ui.element(dot).unwrap().is_none());
    let bounds = ui.element("recording-changes").unwrap().unwrap().bounds;
    assert!(bounds.x + bounds.width <= 960.);
    let mut job = ui
        .runtime()
        .update(|cx| root.update(cx, |d, _| d.media.job.take().unwrap()));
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
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut desk = Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap();
    desk.media.files.push(media::Playback::open(&path).unwrap());
    desk.media.selected = Some(0);
    let mut ui = TestUi::new(&graphics, [1180, 780], desk).unwrap();
    ui.runtime()
        .configure_tasks(
            Arc::new(rxui::ThreadPoolExecutor::new(1, 1).unwrap()),
            || {},
        )
        .unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    let themes = crate::view::themes();
    ui.parts().1.set_theme(themes.dark).unwrap();
    let frame = ui.render().unwrap();
    assert_eq!(frame.len(), 1180 * 780 * 4);
    ui.parts().1.set_theme(themes.light).unwrap();
    assert!(ui.click("add-trace-1").unwrap());
    assert!(ui.click("new-formula").unwrap());
    assert!(ui.click("cancel-formula").unwrap());
    assert!(ui.element("record").unwrap().is_none());
    ui.click("next").unwrap();
    ui.click("loop-in").unwrap();
    ui.click("loop").unwrap();
    assert!(ui.read(|d| d.media.files[0].looping));
    ui.click("timeline").unwrap();
    ui.click("track-2").unwrap();
    assert!(ui.read(|d| d.media.files[0].charts.visible(charts::SignalId::Raw(2))));
    ui.resize([960, 660]);
    assert!(ui.click("add-trace-1").unwrap());
    assert!(ui.click("place-1").unwrap());
    assert!(ui.click("trace-1-1").unwrap());
    assert!(ui.click("trace-destinations").unwrap());
    assert!(ui.click("copy-0").unwrap());
    assert_eq!(ui.read(|d| d.media.files[0].charts.list().len()), 4);
    ui.click("undo-chart").unwrap();
    assert_eq!(ui.read(|d| d.media.files[0].charts.list().len()), 3);
    assert!(ui.click("menu-1").unwrap());
    ui.text_input(rxui::TextInputEvent::Insert("Motor".into()))
        .unwrap();
    assert!(ui.click("rename").unwrap());
    assert_eq!(
        ui.read(|d| d.media.files[0].charts.list()[0].name()),
        "Motor"
    );
    ui.click("play").unwrap();
    assert!(ui.click("measure").unwrap());
    assert!(ui.read(|d| !d.media.files[0].playing(Instant::now())
        && d.media.files[0].charts.selection.is_some()));
    ui.render().unwrap();
    assert!(ui.click("analyze-range").unwrap());
    finish(&mut ui);
    assert!(ui.click("Spectrum").unwrap());
    assert!(ui.click("choose-range").unwrap());
    assert!(ui.read(|d| d.media.files[0].charts.selection.is_some() && d.analysis.is_none()));
    ui.click("next").unwrap();
    assert!(ui.read(|d| d.media.files[0].charts.selection.is_none()));
    ui.click("close-file").unwrap();
    assert!(ui.read(|d| d.media.files.is_empty() && d.tabs.is_empty()));
    ui.render().unwrap();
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
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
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
    let mut ui = TestUi::new(&graphics, [960, 660], desk).unwrap();
    ui.runtime()
        .configure_tasks(
            Arc::new(rxui::ThreadPoolExecutor::new(1, 1).unwrap()),
            || {},
        )
        .unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    assert!(ui.click(format!("trace-1-{node}")).unwrap());
    assert!(ui.click("analyze-trace").unwrap());
    finish(&mut ui);
    assert!(ui.read(|d| d.tabs[0].work.frozen));
    ui.render().unwrap();
    assert!(ui.element("estimate").unwrap().is_some());
    assert!(ui.click("Spectrum").unwrap());
    assert!(ui.click("fit-peaks").unwrap());
    ui.render().unwrap();
    assert!(ui.click("fit-peaks").unwrap());
    assert!(ui.element("spectrum-plot").unwrap().is_some());
    assert!(ui.click("Frequency").unwrap());
    assert!(ui.click("setting-0").unwrap());
    ui.text_input(rxui::TextInputEvent::Insert("15".into()))
        .unwrap();
    assert!(ui.click("apply-settings").unwrap());
    finish(&mut ui);
    assert!(ui.element("estimate").unwrap().is_none());
    assert!(ui.click("reset-settings").unwrap());
    finish(&mut ui);
    assert!(ui.element("estimate").unwrap().is_some());
    assert!(ui.click("close-analysis").unwrap());
    assert!(ui.click("measure").unwrap());
    let before = ui.read(|d| d.tabs[0].work.charts.selection.as_ref().unwrap().at);
    assert!(ui.click("analyze-range").unwrap());
    finish(&mut ui);
    assert!(ui.element("estimate").unwrap().is_some());
    assert!(ui.click("close-analysis").unwrap());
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
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut desk = demo_desk();
    until(&mut desk, |w| w.rows[0].live.events.len() >= 36);
    let raw = desk.active().work.rows[0].node;
    let mut ui = TestUi::new(&graphics, [960, 660], desk).unwrap();
    ui.runtime()
        .configure_tasks(
            Arc::new(rxui::ThreadPoolExecutor::new(1, 1).unwrap()),
            || {},
        )
        .unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.runtime().set_reduce_motion(true);
    let origin = Instant::now();
    let wait_for = |ui: &mut TestUi<Desk>, id| {
        let start = Instant::now();
        loop {
            ui.runtime().begin_frame(origin.elapsed());
            ui.render().unwrap();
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
    assert!(ui.click(format!("trace-1-{raw}")).unwrap());
    assert!(ui.click("transform").unwrap());
    assert!(ui.element("transform-rms").unwrap().is_some());
    assert!(ui.element("transform-derivative").unwrap().is_some());
    assert!(ui.click("transform-mean").unwrap());
    finish(&mut ui);
    assert!(ui.element("formula-preview").unwrap().is_some());
    assert!(ui.click("apply-formula").unwrap());
    let mean = SignalId::Derived(0);
    wait_for(&mut ui, mean);
    assert_eq!(ui.read(|d| d.tabs[0].work.rows.len()), 2);
    assert!(ui.click(format!("swatch-1-{raw}")).unwrap());
    assert!(ui.click("trace-1-d0").unwrap());
    assert!(ui.click("measure-trace").unwrap());
    wait_for(&mut ui, mean);
    assert!(ui.read(|d| {
        let s = d.tabs[0].work.charts.selection.as_ref().unwrap();
        s.focus.signal == mean && s.stats(mean).unwrap().valid > 0
    }));
    assert!(ui.click("measure-more").unwrap());
    assert!(ui.click("pin-1-d0-Mean").unwrap());
    assert!(ui.click("close-measures").unwrap());
    assert!(ui.click("measure").unwrap());
    assert!(ui.click("add-chart").unwrap());
    ui.text_input(rxui::TextInputEvent::Insert("smooth".into()))
        .unwrap();
    assert!(ui.element("place-d0").unwrap().is_some());
    let (runtime, window, _) = ui.parts();
    assert!(window.focus_next(false));
    assert!(window.activate_focused(runtime).unwrap());
    assert_eq!(ui.read(|d| d.tabs[0].work.charts.list().len()), 3);
    assert!(ui.click("trace-1-d0").unwrap());
    assert!(ui.click("transform").unwrap());
    assert!(ui.click("transform-invert").unwrap());
    assert!(ui.click("apply-formula").unwrap());
    wait_for(&mut ui, SignalId::Derived(1));
    assert!(ui.click("trace-1-d1").unwrap());
    assert!(ui.click("analyze-trace").unwrap());
    finish(&mut ui);
    assert!(ui.element("crossings").unwrap().is_some());
    assert!(ui.click("close-analysis").unwrap());
    assert!(ui.click("undo-chart").unwrap());
    assert_eq!(ui.read(|d| d.tabs[0].work.charts.derived_ids().count()), 1);

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("test.mcap");
    sample_file(&path);
    let root = ui.entity().clone();
    ui.runtime()
        .update(|cx| root.update(cx, |d, cx| d.load_recording(path, cx)));
    finish(&mut ui);
    assert!(ui.click("trace-1-0").unwrap());
    assert!(ui.click("transform").unwrap());
    assert!(ui.click("transform-convert").unwrap());
    assert!(ui.click("apply-formula").unwrap());
    wait_for(&mut ui, mean);
    assert!(ui.read(|d| {
        let charts = &d.media.files[0].charts;
        let t = charts.list()[0].traces.last().unwrap();
        t.side == charts::Side::Right
            && t.unit.as_ref().unwrap().to_string() == "rpm"
            && t.signal == mean
    }));
    assert!(ui.click("next").unwrap());
    wait_for(&mut ui, mean);
    assert!(ui.click("trace-1-d0").unwrap());
    assert!(ui.click("measure-trace").unwrap());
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
    use rxui::TextInputEvent::{Insert, SelectAll};
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut desk = demo_desk();
    until(&mut desk, |w| w.rows[0].live.events.len() >= 36);
    let mut ui = TestUi::new(&graphics, [960, 660], desk).unwrap();
    ui.runtime()
        .configure_tasks(
            Arc::new(rxui::ThreadPoolExecutor::new(1, 1).unwrap()),
            || {},
        )
        .unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.runtime().set_reduce_motion(true);
    assert!(ui.click("add-trace-1").unwrap());
    assert!(ui.click("new-formula").unwrap());
    assert!(ui.click("formula-name").unwrap());
    ui.text_input(Insert("smooth".into())).unwrap();
    assert!(ui.click("formula-expression").unwrap());
    ui.text_input(Insert("moving_mean(".into())).unwrap();
    assert!(ui.click("insert-speed").unwrap());
    assert!(ui.element("formula-error").unwrap().is_some());
    ui.text_input(Insert(", 50ms)".into())).unwrap();
    finish(&mut ui);
    ui.render().unwrap();
    assert!(ui.element("formula-preview").unwrap().is_some());
    assert!(ui.click("apply-formula").unwrap());
    assert!(ui.click("trace-1-d0").unwrap());
    assert!(ui.click("edit-formula").unwrap());
    finish(&mut ui);
    ui.render().unwrap();
    assert!(ui.element("formula-search").unwrap().is_none());
    assert!(ui.click("formula-inputs").unwrap());
    assert!(ui.element("formula-search").unwrap().is_some());
    assert!(ui.click("formula-inputs").unwrap());
    assert!(ui.click("formula-expression").unwrap());
    ui.text_input(SelectAll).unwrap();
    ui.text_input(Insert("smooth + speed".into())).unwrap();
    ui.runtime().begin_frame(Duration::from_millis(150));
    ui.render().unwrap();
    assert!(ui.element("formula-error").unwrap().is_some());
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
    ui.text_input(SelectAll).unwrap();
    ui.text_input(Insert("moving_mean(speed, 75ms)".into()))
        .unwrap();
    finish(&mut ui);
    assert!(ui.click("apply-formula").unwrap());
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
    assert!(ui.click("add-chart").unwrap());
    assert!(ui.click("edit-d0").unwrap());
    assert!(ui.click("duplicate-formula").unwrap());
    assert!(ui.click("apply-formula").unwrap());
    assert!(ui.read(|d| d.board().unwrap().charts().definitions().count() == 2));
    assert!(ui.click("undo-chart").unwrap());
    assert!(ui.read(|d| d.board().unwrap().charts().definitions().count() == 1));
    let raw = ui.read(|d| d.tabs[0].work.rows[0].node);
    assert!(ui.click(format!("remove-{raw}")).unwrap());
    assert!(ui.click("cancel-watch-action").unwrap());
    assert!(ui.click(format!("stop-{raw}")).unwrap());
    assert!(ui.click("confirm-watch-action").unwrap());
    assert!(!ui.read(|d| d.tabs[0].work.rows[0].running()));
    assert!(ui.click("record").unwrap());
    assert!(ui.click("cancel-watch-action").unwrap());
    assert!(ui.click(format!("remove-{raw}")).unwrap());
    assert!(ui.click("confirm-watch-action").unwrap());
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
    use rxui::TextInputEvent::{Insert, SelectAll};
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut desk = demo_desk();
    let w = &mut desk.tabs[0].work;
    let raw = w.slot_by_path("firmware.sim.speed").unwrap();
    w.watch(raw, WatchOptions::new(50), false, &desk.pump)
        .unwrap();
    until(&mut desk, |w| w.row(raw).unwrap().live.total >= 8);
    let mut ui = TestUi::new(&graphics, [960, 660], desk).unwrap();
    ui.runtime()
        .configure_tasks(
            Arc::new(rxui::ThreadPoolExecutor::new(1, 1).unwrap()),
            || {},
        )
        .unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.runtime().set_reduce_motion(true);
    assert!(ui.click("add-chart").unwrap());
    assert!(ui.click("new-formula").unwrap());
    assert!(ui.click("formula-name").unwrap());
    ui.text_input(Insert("error".into())).unwrap();
    assert!(ui.click("formula-expression").unwrap());
    ui.text_input(Insert("speed_2 - speed".into())).unwrap();
    ui.runtime().begin_frame(Duration::from_millis(150));
    assert!(ui.element("formula-error").unwrap().is_some());
    assert!(ui.click("driver-speed").unwrap());
    finish(&mut ui);
    ui.runtime().begin_frame(Duration::from_millis(150));
    assert!(ui.element("alignment-summary").unwrap().is_some());
    assert!(ui.click("previous-speed_2").unwrap());
    ui.runtime().begin_frame(Duration::from_millis(150));
    assert!(ui.element("formula-error").unwrap().is_some());
    assert!(ui.click("age-speed_2").unwrap());
    ui.text_input(Insert("0".into())).unwrap();
    ui.runtime().begin_frame(Duration::from_millis(150));
    assert!(ui.element("formula-error").unwrap().is_some());
    ui.text_input(SelectAll).unwrap();
    ui.text_input(Insert("15.001ms".into())).unwrap();
    finish(&mut ui);
    ui.runtime().begin_frame(Duration::from_millis(150));
    assert!(ui.element("formula-preview").unwrap().is_some());
    assert!(ui.click("apply-formula").unwrap());
    let check = |ui: &mut TestUi<Desk>, count| {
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
    assert!(ui.click("add-chart").unwrap());
    assert!(ui.click("edit-d0").unwrap());
    assert!(ui.click("duplicate-formula").unwrap());
    assert!(ui.click("apply-formula").unwrap());
    check(&mut ui, 2);
    assert!(ui.click("add-chart").unwrap());
    assert!(ui.click("edit-d0").unwrap());
    assert!(ui.click("formula-expression").unwrap());
    ui.text_input(SelectAll).unwrap();
    ui.text_input(Insert("abs(speed)".into())).unwrap();
    ui.runtime().begin_frame(Duration::from_millis(150));
    assert!(ui.element("formula-error").unwrap().is_some());
    check(&mut ui, 2);
    assert!(ui.click("reset-alignment").unwrap());
    finish(&mut ui);
    assert!(ui.click("apply-formula").unwrap());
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
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let size = [960, 660];
    let mut ui = TestUi::new(&graphics, size, desk).unwrap();
    ui.runtime()
        .configure_tasks(
            Arc::new(rxui::ThreadPoolExecutor::new(1, 1).unwrap()),
            || {},
        )
        .unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    let root = ui.entity().clone();
    ui.runtime()
        .update(|cx| root.update(cx, |app, cx| app.open_path(saved, cx)));
    finish(&mut ui);
    frame(&mut ui, "comparison", size);
    ui.read(|d| {
        assert!(d.tabs.is_empty() && d.media.files.is_empty() && d.experiment.show);
        let c = d.experiment.comparison().unwrap();
        assert_eq!(c.change(Metric::Settling), Some(-690_000.));
        assert!((c.change(Metric::Overshoot).unwrap() + 14.8465).abs() < 0.001);
    });
    assert!(ui.click("experiment-details").unwrap());
    assert!(ui.element("experiment-evidence").unwrap().is_some());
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
    use rxui::TextInputEvent::{Insert, SelectAll, Submit};
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let desk = demo_desk();
    let raw = desk.tabs[0].work.rows[0].node;
    let mut ui = TestUi::new(&graphics, [960, 660], desk).unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.parts().1.set_theme(crate::view::themes().dark).unwrap();
    ui.render().unwrap();
    let color = |d: &Desk| d.tabs[0].work.charts.list()[0].traces[0].color;
    let checked = |ui: &mut TestUi<Desk>, name: &str| {
        ui.semantics(format!("color-{name}"))
            .unwrap()
            .unwrap()
            .checked
    };
    let before = ui.read(color);
    assert!(ui.click(format!("trace-1-{raw}")).unwrap());
    assert!(ui.element("trace-color").unwrap().is_none());
    frame(&mut ui, "trace-menu", [960, 660]);
    assert!(ui.click("trace-style").unwrap());
    assert_eq!(
        ui.read(|d| d.tabs[0].work.charts.color_input.clone()),
        before.to_string()
    );
    assert_eq!(
        checked(&mut ui, &before.to_string()),
        Some(rxui::Checked::True)
    );
    let note = |ui: &mut TestUi<Desk>| {
        let note = ui.element("trace-color-note").unwrap().unwrap();
        note.text.unwrap_or_default().to_owned()
    };
    assert_eq!(note(&mut ui), "");
    let back_button = ui.element("trace-back").unwrap().unwrap().bounds;
    assert!(ui.click("trace-color").unwrap());
    ui.text_input(SelectAll).unwrap();
    ui.text_input(Insert("#12".into())).unwrap();
    assert_eq!(note(&mut ui), "Hex colors need 3 or 6 digits");
    let field = ui.semantics("trace-color").unwrap().unwrap();
    assert_eq!(field.description, Some("Hex colors need 3 or 6 digits"));
    assert_eq!(
        ui.element("trace-back").unwrap().unwrap().bounds,
        back_button
    );
    frame(&mut ui, "trace-color-rejected", [960, 660]);
    ui.text_input(Submit).unwrap();
    ui.click("set-trace-color").unwrap();
    assert_eq!(ui.read(color), before);
    assert!(ui.click("trace-color").unwrap());
    ui.text_input(SelectAll).unwrap();
    ui.text_input(Insert("hsl(210, 50%, 40%)".into())).unwrap();
    assert_eq!(note(&mut ui), "#336699");
    frame(&mut ui, "trace-color-custom", [960, 660]);
    ui.text_input(Submit).unwrap();
    let custom = TraceColor::rgb([0x33, 0x66, 0x99]);
    assert_eq!(ui.read(color), custom);
    assert!(ui.element("trace-color").unwrap().is_none());
    ui.render().unwrap();
    assert!(ui.click(format!("trace-1-{raw}")).unwrap());
    assert!(ui.element("trace-color").unwrap().is_none());
    assert!(ui.click("trace-style").unwrap());
    assert_eq!(
        ui.read(|d| d.tabs[0].work.charts.color_input.clone()),
        "#336699"
    );
    assert_eq!(
        checked(&mut ui, &before.to_string()),
        Some(rxui::Checked::False)
    );
    assert!(ui.click("trace-color").unwrap());
    ui.text_input(SelectAll).unwrap();
    ui.text_input(Insert("rgb(255 136 0)".into())).unwrap();
    assert_eq!(note(&mut ui), "#ff8800");
    assert!(ui.click("rename-input").unwrap());
    ui.text_input(Insert("Speed".into())).unwrap();
    assert!(ui.click("set-trace-color").unwrap());
    assert_eq!(ui.read(color), TraceColor::rgb([255, 136, 0]));
    let title = |d: &Desk| d.tabs[0].work.charts.list()[0].traces[0].label.clone();
    assert_eq!(ui.read(title), "Speed");
    assert!(ui.click("undo-chart").unwrap());
    assert_eq!(ui.read(color), custom);
    assert!(ui.read(title).is_empty());
    assert!(ui.click(format!("trace-1-{raw}")).unwrap());
    assert!(ui.element("trace-color").unwrap().is_none());
    assert!(ui.click("trace-style").unwrap());
    assert!(ui.click("color-pink").unwrap());
    assert_eq!(ui.read(color), TraceColor::palette(4));
    ui.render().unwrap();
}
