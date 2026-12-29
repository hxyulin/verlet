use super::*;
use crate::{
    Pump, Runtime,
    charts::SignalId,
    model::Row,
    preferences::Preferences,
    tests::{demo_desk, frame},
};
use rxui::{Find, Key, PointerButton, TestUi};
use std::path::PathBuf;

type Window = TestUi<Desk, rxui::render::engine::Engine>;
const SIZE: [u32; 2] = [960, 660];

fn empty_desk() -> Desk {
    Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap()
}

fn window(desk: Desk) -> Window {
    crate::tests::rendered(desk, SIZE.map(|n| n as f32))
}

/// The first launch, with the guide just started.
fn guided() -> Window {
    let mut desk = empty_desk();
    desk.greet();
    let mut ui = window(desk);
    ui.click(Find::key("start-guide"));
    ui.settle();
    ui
}

fn guide(desk: &Desk) -> Option<&Guide> {
    match &desk.intro.as_ref()?.page {
        Page::Guide(guide) => Some(guide),
        _ => None,
    }
}

fn task(ui: &mut Window) -> Option<Task> {
    ui.read(|d| guide(d).map(|g| g.task))
}

/// Looks into the private workspace.
fn inner<R>(ui: &mut Window, f: impl FnOnce(&Desk) -> R) -> R {
    let desk = ui.read(|d| guide(d).unwrap().desk.clone());
    desk.read(f)
}

fn on_desk<R>(ui: &mut Window, f: impl FnOnce(&mut Desk, &mut Cx<'_, Desk>) -> R) -> R {
    ui.update(f)
}

/// Does what the wake handler does, until the guide is ready.
fn wait(ui: &mut Window, ready: impl Fn(&Guide) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        on_desk(ui, |d, cx| d.refresh_guide(cx));
        if ui.read(|d| guide(d).is_some_and(&ready)) {
            return;
        }
        if Instant::now() >= deadline {
            let state = ui.read(|d| guide(d).map(|g| (g.task, g.heard.0, g.stalled())));
            panic!("guide timeout (task, samples, stalled): {state:?}");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

const COMMAND: &str = "v\u{1f}motor.state\u{1f}.command";
const CHART: &str = "chart-1";
const ADD: &str = "add-trace-1";

fn place(ui: &mut Window, key: &str) -> [f32; 2] {
    let e = ui.find(if key == CHART {
        Find::key(key).inside(Find::key("guide-desk"))
    } else {
        Find::key(key)
    });
    assert!(
        e.visible[2] > 0. && e.visible[3] > 0.,
        "{key} is not visible"
    );
    e.center()
}
fn press(ui: &mut Window, at: [f32; 2]) {
    ui.click_at(at);
}
fn drag(ui: &mut Window, to: [f32; 2]) {
    ui.grab(Find::key(COMMAND));
    ui.window().pointer_moved(to);
    ui.settle();
}
fn drop_command(ui: &mut Window) {
    let to = place(ui, CHART);
    drag(ui, to);
    assert!(ui.release());
}
// Inert elements have no accessible node in RXUI 0.3. Exercise both
// actions on any node exposed at the requested control's bounds.
fn accessible_nodes(ui: &mut Window, key: &str) -> Vec<accesskit::NodeId> {
    let Some(e) = ui.find_all(Find::key(key)).into_iter().next() else {
        return vec![];
    };
    let tree = ui.window().start_accessibility("Guide");
    tree.nodes
        .iter()
        .filter_map(|(id, n)| {
            let r = n.bounds()?;
            let bounds = [
                r.x0 as f32,
                r.y0 as f32,
                r.width() as f32,
                r.height() as f32,
            ];
            (bounds == e.rect
                && (n.supports_action(accesskit::Action::Click)
                    || n.supports_action(accesskit::Action::Focus)
                    || (!e.name.is_empty()
                        && (n.label() == Some(e.name.as_str())
                            || n.value() == Some(e.name.as_str())))))
            .then_some(*id)
        })
        .collect()
}
fn exposed(ui: &mut Window, key: &str) -> bool {
    !accessible_nodes(ui, key).is_empty()
}

/// How many signals the only chart of the guide shows.
fn traces(ui: &mut Window) -> usize {
    inner(ui, |d| {
        let charts = d.tabs[0].work.charts.list();
        assert_eq!(charts.len(), 1);
        charts[0].traces.len()
    })
}

#[test]
fn only_an_ordinary_first_launch_opens_welcome() {
    let mut first = empty_desk();
    first.greet();
    assert!(matches!(first.intro.as_ref().unwrap().page, Page::Welcome));
    assert!(!first.prefs.guided);

    let mut returning = empty_desk();
    returning.prefs.guided = true;
    returning.greet();
    assert!(returning.intro.is_none());

    // A session that the command line or the last layout opened.
    let mut direct = demo_desk();
    direct.greet();
    assert!(direct.intro.is_none());

    let mut ui = window(empty_desk());
    on_desk(&mut ui, |d, cx| {
        // The layout is still resuming.
        d.open(true, cx);
        d.greet();
        assert!(d.intro.is_none());
    });
    finish_tasks(&mut ui);
    assert!(ui.read(|d| d.intro.is_none() && !d.on_home()));
}

fn finish_tasks(ui: &mut Window) {
    ui.finish_tasks();
}

#[test]
fn skipping_and_opening_the_demo_leave_welcome_for_good() {
    let mut desk = empty_desk();
    desk.greet();
    let mut ui = window(desk);
    assert!(!ui.has(Find::key("home-page")));
    ui.click(Find::key("intro-skip"));
    assert!(ui.read(|d| d.intro.is_none() && d.prefs.guided && d.on_home()));
    assert!(ui.has(Find::key("home-page")));

    // Home opens the page again. Closing it must not end in a new choice.
    ui.click(Find::key("open-welcome"));
    assert!(ui.read(|d| d.intro.as_ref().is_some_and(|i| i.reopened) && d.prefs.guided));
    assert!(!exposed(&mut ui, "open-welcome"));
    key_to(&mut ui, Key::Escape);
    assert!(ui.read(|d| d.intro.is_none()));
}

/// The native host moves the focus and presses the focused control this way.
fn tab(ui: &mut Window) {
    ui.key(Key::Tab);
}
fn enter(ui: &mut Window) {
    ui.key(Key::Enter);
}
fn key_to(ui: &mut Window, key: Key) {
    ui.key(key);
}
#[test]
fn worker_wakes_deliver_guide_samples_without_input() {
    let mut desk = empty_desk();
    let (send, receive) = std::sync::mpsc::channel();
    desk.inspect_wake = Some(desk.pump.worker_wake(move || {
        let _ = send.send(());
    }));
    desk.greet();
    let mut ui = window(desk);
    ui.click(Find::key("start-guide"));
    let deadline = Instant::now() + Duration::from_secs(10);
    while ui.read(|d| guide(d).unwrap().heard.0) <= 10 {
        receive
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("guide worker stopped waking the desk");
        ui.update(Desk::woken);
    }
    assert_eq!(task(&mut ui), Some(Task::Compare));
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}

#[test]
fn a_drag_finishes_every_task_and_the_peak_is_measured() {
    let mut ui = guided();
    assert_eq!(task(&mut ui), Some(Task::Compare));
    wait(&mut ui, |g| g.heard.0 > 10);
    drop_command(&mut ui);
    assert_eq!(traces(&mut ui), 2);
    // The first run has not ended yet, so there is no peak to read.
    assert_eq!(task(&mut ui), Some(Task::Wait));
    wait(&mut ui, |g| g.task == Task::Freeze);
    let freeze = place(&mut ui, "freeze");
    press(&mut ui, freeze);
    assert_eq!(task(&mut ui), Some(Task::Read));

    // The number comes from the samples on the chart.
    let peak = ui.read(|d| guide(d).unwrap().peak.unwrap());
    let highest = inner(&mut ui, |d| {
        let work = &d.tabs[0].work;
        assert!(work.frozen);
        let speed = work.lesson.as_ref().unwrap().speed;
        let live = &work.row(speed).unwrap().live;
        live.events
            .iter()
            .filter_map(|e| match e {
                verlet_core::WatchEvent::Sample(s) => match s.value {
                    verlet_core::Value::F32(v) => Some(f64::from(v)),
                    _ => None,
                },
                _ => None,
            })
            .fold(f64::MIN, f64::max)
    });
    assert!((peak.value - highest).abs() < 0.01, "{peak:?} {highest}");
    assert!((11. ..12.).contains(&peak.value) && peak.command == 10.);
    let text = ui.find(Find::key("guide-task"));
    assert_eq!(
        Some(text.name.as_str()),
        Some(
            "Step 3 of 3. Speed peaked at 11.5 rad/s. You asked for 10 rad/s. \
             Choose Live to follow the motor again."
        )
    );

    // The second click of a double-click must not skip the result.
    press(&mut ui, freeze);
    assert_eq!(task(&mut ui), Some(Task::Read));
    std::thread::sleep(DOUBLE_CLICK);
    let live = place(&mut ui, "freeze");
    press(&mut ui, live);
    assert!(ui.read(|d| matches!(d.intro.as_ref().unwrap().page, Page::Done(p) if p == peak)));
    assert!(ui.read(|d| d.prefs.guided && d.tabs.is_empty()));
    ui.click(Find::key("explore-demo"));
    finish_tasks(&mut ui);
    assert!(ui.read(|d| d.intro.is_none() && d.tabs.len() == 1 && d.tabs[0].connected));
    assert!(ui.read(|d| d.tabs[0].work.lesson.is_none()));
}

#[test]
fn pressing_the_command_row_keeps_the_keyboard_path_to_add_trace() {
    let mut ui = guided();
    let command = place(&mut ui, COMMAND);
    press(&mut ui, command);
    assert!(ui.find(Find::key(ADD)).has_focus);
    enter(&mut ui);
    enter(&mut ui);
    assert_eq!(traces(&mut ui), 2);
}

#[test]
fn the_keyboard_alone_finishes_the_guide() {
    let mut desk = empty_desk();
    desk.greet();
    let mut ui = window(desk);
    let start = |ui: &mut Window| {
        for _ in 0..12 {
            tab(ui);
            if ui.find(Find::key("start-guide")).has_focus {
                return;
            }
        }
        panic!("Tab never reached Start guide");
    };
    start(&mut ui);
    enter(&mut ui);
    assert!(ui.find(Find::key(ADD)).has_focus);
    enter(&mut ui);
    // The picker offers one signal. Everything else in it is out of reach.
    let command = inner(&mut ui, |d| d.tabs[0].work.lesson.as_ref().unwrap().command);
    let row = format!("place-{}", SignalId::Raw(command));
    assert!(ui.find(Find::key(row)).has_focus);
    for other in ["chart-search", "new-formula"] {
        assert!(!exposed(&mut ui, other), "{other}");
    }
    enter(&mut ui);
    assert_eq!(traces(&mut ui), 2);
    wait(&mut ui, |g| g.task == Task::Freeze);
    assert!(ui.find(Find::key("freeze")).has_focus);
    enter(&mut ui);
    assert_eq!(task(&mut ui), Some(Task::Read));
    assert!(ui.find(Find::key("freeze")).has_focus);
    std::thread::sleep(DOUBLE_CLICK);
    enter(&mut ui);
    assert!(ui.read(|d| matches!(d.intro.as_ref().unwrap().page, Page::Done(_))));
    assert!(ui.find(Find::key("intro-connect")).has_focus);
}

#[test]
fn the_demonstration_only_paints() {
    let mut ui = guided();
    wait(&mut ui, |g| g.heard.0 > 10);
    let state = |ui: &mut Window| {
        let focus = ui.focused().map(|e| (e.name, e.rect));
        let page = ui.read(|d| (d.prefs.guided, d.tabs.len(), d.error.clone()));
        let work = inner(ui, |d| {
            let tab = &d.tabs[0];
            (
                tab.hovered.clone(),
                tab.selected,
                tab.work.frozen,
                tab.work.charts.menu.is_some(),
                tab.work.charts.list()[0].traces.len(),
                tab.work.charts.trace_drag.active(),
            )
        });
        (focus, page, work)
    };
    let before = state(&mut ui);
    let clock = std::cell::Cell::new(0_u64);
    let mut seen = [false; 3];
    for ms in (0..5000).step_by(50) {
        ui.advance(Duration::from_millis(ms - clock.replace(ms)));
        ui.settle();
        for (seen, key) in seen
            .iter_mut()
            .zip(["guide-hand", "guide-copy", "guide-drop"])
        {
            *seen |= ui.has(Find::key(key));
        }
        assert!(!exposed(&mut ui, "guide-pointer"));
        assert_eq!(state(&mut ui), before, "at {ms} ms");
    }
    assert_eq!(seen, [true; 3]);
    assert!(!ui.has(Find::key("guide-hand")));

    // It plays once more by itself, and never a third time.
    let mut shows = 0;
    let mut showing = false;
    for ms in (5000..60_000).step_by(200) {
        ui.advance(Duration::from_millis(ms - clock.replace(ms)));
        let now = ui.has(Find::key("guide-hand"));
        shows += usize::from(now && !showing);
        showing = now;
    }
    assert_eq!(shows, 1);

    // The user takes over in the middle of a showing.
    ui.click(Find::key("show-guide"));
    for ms in [60_000, 61_000] {
        ui.advance(Duration::from_millis(ms - clock.replace(ms)));
        ui.settle();
    }
    assert!(ui.has(Find::key("guide-hand")));
    let from = place(&mut ui, COMMAND);
    ui.window().pointer_moved(from);
    ui.window().pointer_pressed(PointerButton::Primary);
    ui.settle();
    assert!(!ui.has(Find::key("guide-hand")));
    ui.window().pointer_moved(from);
    ui.window().pointer_released(PointerButton::Primary);
    drop_command(&mut ui);
    assert_eq!(traces(&mut ui), 2);
}

#[test]
fn a_second_misplaced_press_plays_the_task_again() {
    let mut ui = guided();
    let clock = std::cell::Cell::new(0_u64);
    let at = |ui: &mut Window, ms| {
        ui.advance(Duration::from_millis(ms - clock.replace(ms)));
        ui.settle();
        ui.has(Find::key("guide-hand"))
    };
    assert!(!at(&mut ui, 0) && at(&mut ui, 1000));
    let empty = place(&mut ui, "freeze");
    press(&mut ui, empty);
    assert!(!at(&mut ui, 1050) && !at(&mut ui, 2500));
    press(&mut ui, empty);
    at(&mut ui, 2550);
    assert!(at(&mut ui, 3500));
    assert_eq!(task(&mut ui), Some(Task::Compare));
}

#[test]
fn reduced_motion_marks_the_controls_without_a_pointer() {
    let mut desk = empty_desk();
    desk.greet();
    let mut ui = window(desk);
    ui.set_system(rxui::SystemState {
        reduce_motion: true,
        ..Default::default()
    });
    ui.click(Find::key("start-guide"));
    let clock = std::cell::Cell::new(0_u64);
    for ms in (0..5000).step_by(250) {
        ui.advance(Duration::from_millis(ms - clock.replace(ms)));
        ui.settle();
        assert!(!ui.has(Find::key("guide-hand")));
        for mark in ["guide-ring", "guide-one", "guide-two", "guide-drop"] {
            assert!(ui.has(Find::key(mark)), "{mark} at {ms} ms");
        }
    }
    wait(&mut ui, |g| g.heard.0 > 10);
    drop_command(&mut ui);
    wait(&mut ui, |g| g.task == Task::Freeze);
    assert!(ui.has(Find::key("guide-ring")));
    assert!(!ui.has(Find::key("guide-one")));
}

#[test]
fn a_task_ignores_every_other_input() {
    let mut ui = guided();
    wait(&mut ui, |g| g.heard.0 > 10);
    let keys = [
        "search".to_owned(),
        "browser-filter".into(),
        // The time window.
        "time-window".into(),
        "freeze".into(),
        "measure".into(),
        "undo-chart".into(),
        "add-chart".into(),
        "page-states".into(),
        "menu-1".into(),
        CHART.into(),
    ];
    for key in &keys {
        let at = place(&mut ui, key);
        press(&mut ui, at);
        for target_node in accessible_nodes(&mut ui, key) {
            for action in [accesskit::Action::Click, accesskit::Action::Focus] {
                assert!(
                    !ui.window().accessibility_action(&accesskit::ActionRequest {
                        action,
                        target_tree: accesskit::TreeId::ROOT,
                        target_node,
                        data: None,
                    }),
                    "{action:?} on {key}"
                );
                ui.settle();
            }
        }
        if !key.starts_with("chart-") {
            assert!(!exposed(&mut ui, key.as_str()), "{key}");
        }
    }
    let graph = place(&mut ui, CHART);
    ui.window().pointer_moved(graph);
    ui.window().wheel([0., 90.]);
    ui.settle();
    for key in [Key::Char(' '), Key::Char('f')] {
        key_to(&mut ui, key);
        ui.key(key.with_command());
        ui.settle();
    }
    assert_eq!(task(&mut ui), Some(Task::Compare));
    inner(&mut ui, |d| {
        let tab = &d.tabs[0];
        let work = &tab.work;
        assert!(!work.frozen && work.span == 5_000_000 && tab.search.is_empty());
        assert!(work.charts.menu.is_none() && work.charts.selection.is_none());
        assert!(work.charts.page == crate::charts::Page::Charts);
        assert_eq!(work.charts.list().len(), 1);
        assert_eq!(work.charts.list()[0].traces.len(), 1);
    });
    // Double-clicking or pressing the row is not the drag that the task asks for.
    let row = place(&mut ui, COMMAND);
    press(&mut ui, row);
    press(&mut ui, row);
    assert_eq!(traces(&mut ui), 1);
    // Neither is a drop outside the chart.
    drag(&mut ui, [row[0], 20.]);
    ui.window().pointer_moved([row[0], 20.]);
    ui.window().pointer_released(PointerButton::Primary);
    ui.settle();
    assert_eq!(traces(&mut ui), 1);
    assert_eq!(task(&mut ui), Some(Task::Compare));
    // A file can not reach the workspace, and an agent can not drive it.
    on_desk(&mut ui, |d, cx| {
        d.file_drop(
            &crate::shell::FileDropEvent::Dropped(PathBuf::from("other.mcap")),
            cx,
        );
        assert!(d.opening.is_none() && d.error.is_none());
    });
}

#[test]
fn escape_cancels_a_drag_then_the_picker_then_the_guide() {
    let mut ui = guided();
    wait(&mut ui, |g| g.heard.0 > 10);
    let to = place(&mut ui, CHART);
    drag(&mut ui, to);
    assert!(ui.read(|d| guide(d).unwrap().busy));
    key_to(&mut ui, Key::Escape);
    ui.window().pointer_moved(to);
    ui.window().pointer_released(PointerButton::Primary);
    ui.settle();
    assert!(ui.read(|d| guide(d).is_some_and(|g| !g.busy)));
    assert_eq!(traces(&mut ui), 1);

    let add = place(&mut ui, ADD);
    press(&mut ui, add);
    assert!(ui.read(|d| guide(d).unwrap().busy));
    key_to(&mut ui, Key::Escape);
    assert!(ui.read(|d| guide(d).is_some_and(|g| !g.busy)));

    key_to(&mut ui, Key::Escape);
    assert!(ui.read(|d| d.intro.is_none() && d.prefs.guided && d.on_home()));
}

#[test]
fn a_dialog_over_welcome_takes_escape_first() {
    let mut desk = empty_desk();
    desk.greet();
    let mut ui = window(desk);
    ui.click(Find::key("intro-settings"));
    assert!(ui.read(|d| d.dashboard.open));
    key_to(&mut ui, Key::Escape);
    assert!(ui.read(|d| !d.dashboard.open && d.intro.is_some() && !d.prefs.guided));
    key_to(&mut ui, Key::Escape);
    assert!(ui.read(|d| d.intro.is_none() && d.prefs.guided));
}

#[test]
fn the_guide_changes_one_preference_and_no_real_work() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("desktop.json");
    let read =
        || -> serde_json::Value { serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap() };
    let mut desk = demo_desk();
    desk.prefs = Preferences::read(path.clone());
    desk.prefs.save();
    desk.remember_layout();
    let before = read();
    assert_eq!(before["guided"], false);
    assert_eq!(before["layouts"].as_array().unwrap().len(), 1);
    let view = |d: &Desk| {
        let w = &d.tabs[0].work;
        let dock = &w.charts.document.dock;
        (
            w.frozen,
            w.span,
            w.rows.len(),
            w.charts.list().len(),
            dock.visible(crate::docking::Panel::Browser),
        )
    };
    let shown = view(&desk);
    let samples = desk.tabs[0].work.rows[0].live.total;

    let mut ui = window(desk);
    on_desk(&mut ui, |d, cx| d.open_welcome(cx));
    ui.click(Find::key("start-guide"));
    ui.settle();
    wait(&mut ui, |g| g.heard.0 > 10);
    drop_command(&mut ui);
    wait(&mut ui, |g| g.task == Task::Freeze);
    // Autosave runs while the guide is open.
    on_desk(&mut ui, |d, _| {
        d.refresh();
        d.remember_layout();
    });
    assert_eq!(read(), before);
    assert!(ui.read(|d| {
        let row: &Row = &d.tabs[0].work.rows[0];
        d.tabs.len() == 1 && d.tabs[0].connected && row.running() && row.live.total > samples
    }));
    assert_eq!(ui.read(view), shown);

    let real = ui.read(|d| d.runtime.clone());
    let private = inner(&mut ui, |d| {
        assert!(!Arc::ptr_eq(&d.runtime, &real) && d.inspection.is_none());
        d.runtime.clone()
    });
    assert_eq!(private.client().sessions().unwrap().len(), 1);
    ui.click(Find::key("end-guide"));
    ui.settle();
    let mut after = read();
    assert_eq!(after["guided"], true);
    after["guided"] = false.into();
    assert_eq!(after, before);
    assert_eq!(ui.read(view), shown);
    // The simulation ends with the guide.
    assert!(private.client().sessions().is_err());
    assert_eq!(real.client().sessions().unwrap().len(), 1);
}

#[test]
fn closing_a_reopened_welcome_returns_to_the_same_control() {
    let mut desk = demo_desk();
    desk.prefs.guided = true;
    let mut ui = window(desk);
    let mut focused = None;
    for _ in 0..6 {
        tab(&mut ui);
        focused = ui.focused().map(|e| (e.name, e.rect));
    }
    assert!(focused.is_some());
    on_desk(&mut ui, |d, cx| d.open_welcome(cx));
    assert_ne!(ui.focused().map(|e| (e.name, e.rect)), focused);
    // The session below is out of reach, but still there.
    assert!(!exposed(&mut ui, "freeze"));
    assert!(ui.has(Find::key("freeze")));
    key_to(&mut ui, Key::Escape);
    assert!(ui.read(|d| d.intro.is_none() && !d.on_home()));
    assert_eq!(ui.focused().map(|e| (e.name, e.rect)), focused);
}

#[test]
fn trial_timeout_counts_simulated_samples_but_silence_uses_wall_time() {
    let mut ui = guided();
    on_desk(&mut ui, |desk, _| {
        let Page::Guide(guide) = &mut desk.intro.as_mut().unwrap().page else {
            panic!("guide should be open");
        };
        guide.task = Task::Wait;
        let six_seconds = 6 * u64::from(crate::model::DEMO_RATE_HZ);
        guide.heard = (six_seconds - 1, Instant::now());
        assert!(!guide.stalled());
        guide.heard.0 += 1;
        assert!(guide.stalled());
        guide.heard = (1, Instant::now() - Duration::from_secs(7));
        assert!(guide.stalled());
    });
}

#[test]
fn a_stalled_simulation_can_start_again() {
    let mut ui = guided();
    wait(&mut ui, |g| g.heard.0 > 10);
    inner(&mut ui, |d| d.runtime.clone()).shutdown().unwrap();
    wait(&mut ui, |g| g.stalled());
    assert!(!ui.has(Find::key("show-guide")));
    assert!(!ui.has(Find::key("guide-ring")));
    ui.click(Find::key("restart-guide"));
    ui.settle();
    assert!(ui.read(|d| guide(d).is_some_and(|g| !g.stalled() && g.task == Task::Compare)));
    wait(&mut ui, |g| g.heard.0 > 10);
    drop_command(&mut ui);
    assert_eq!(traces(&mut ui), 2);
}

#[test]
fn a_lost_real_session_shows_without_stopping_the_guide() {
    let mut desk = demo_desk();
    desk.prefs.guided = true;
    let mut ui = window(desk);
    on_desk(&mut ui, |d, cx| d.open_welcome(cx));
    ui.click(Find::key("start-guide"));
    ui.settle();
    assert!(!ui.has(Find::key("guide-news")));
    let sid = ui.read(|d| d.tabs[0].work.id);
    on_desk(&mut ui, |d, cx| {
        d.disconnect(sid);
        d.pump.worker_wake(|| {})();
        d.woken(cx);
    });
    let news = ui.read(|d| d.interruption()).unwrap();
    assert!(news.ends_with("lost its connection."), "{news}");
    assert!(ui.has(Find::key("guide-news")));
    wait(&mut ui, |g| g.heard.0 > 10);
    drop_command(&mut ui);
    assert_eq!(traces(&mut ui), 2);
    ui.click(Find::key("end-guide"));
    assert!(ui.read(|d| !d.on_home() && d.tabs.len() == 1));
}

#[test]
fn a_recording_that_finishes_behind_the_guide_reports_its_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("motor.mcap");
    let mut ui = window(demo_desk());
    on_desk(&mut ui, |d, cx| {
        let token = d.active().work.charts.document.token.clone();
        d.start_capture(token, path.clone(), cx);
        d.open_welcome(cx);
    });
    ui.click(Find::key("start-guide"));
    let started = ui.read(|d| d.media.job.as_ref().unwrap().started.clone());
    let deadline = Instant::now() + Duration::from_secs(5);
    while started.get().is_none() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!ui.has(Find::key("guide-news")));
    ui.read(|d| d.media.job.as_ref().unwrap().stop());
    while ui.read(|d| d.media.job.is_some()) {
        assert!(Instant::now() < deadline);
        ui.advance(Duration::from_millis(100));
        std::thread::sleep(Duration::from_millis(2));
    }
    finish_tasks(&mut ui);
    assert!(ui.has(Find::key("guide-news")));
    assert!(ui.read(|d| d.interruption().unwrap().contains("motor.mcap")));
    assert!(verlet_recording::Recording::open(path).is_ok());
    assert_eq!(task(&mut ui), Some(Task::Compare));
}

#[test]
fn an_opening_that_fails_keeps_welcome_and_says_why() {
    let mut desk = empty_desk();
    desk.greet();
    let mut ui = window(desk);
    on_desk(&mut ui, |d, cx| {
        d.open_path(PathBuf::from("/no/such/recording.mcap"), cx);
    });
    finish_tasks(&mut ui);
    assert!(ui.read(|d| d.intro.is_some() && !d.prefs.guided && d.intro_error().is_some()));
    assert!(ui.has(Find::key("open-error")));
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_guide_from_welcome_to_the_end() {
    let mut desk = empty_desk();
    desk.greet();
    let mut ui = window(desk);
    let themes = crate::view::themes();
    let looks = [
        ("light", themes.light().clone()),
        ("contrast", rxui::Theme::high_contrast()),
        ("dark", themes.dark().clone()),
    ];
    // Every page fits the smallest window in every theme.
    let clock = std::cell::Cell::new(0_u64);
    let at = |ui: &mut Window, ms| {
        ui.advance(Duration::from_millis(ms - clock.replace(ms)));
        ui.settle();
    };
    let show = |ui: &mut Window, name: &str| {
        for (look, theme) in &looks {
            ui.window().set_theme(theme.clone());
            // Popups and colors take time to arrive.
            at(ui, clock.get() + 1);
            at(ui, clock.get() + 1000);
            let clipped = ui.clipped_controls();
            assert!(clipped.is_empty(), "{name} {look}: {clipped:?}");
            frame(ui, &format!("{name}-{look}"), SIZE);
        }
    };
    at(&mut ui, 0);
    show(&mut ui, "1-welcome");
    ui.click(Find::key("intro-settings"));
    show(&mut ui, "1-welcome-settings");
    crate::tests::key(&mut ui, Key::Escape);
    ui.click(Find::key("start-guide"));
    wait(&mut ui, |g| g.heard.0 > 330);
    for (look, theme) in &looks {
        ui.window().set_theme(theme.clone());
        at(&mut ui, clock.get() + 1);
        at(&mut ui, clock.get() + 1000);
        ui.click(Find::key("show-guide"));
        let start = clock.get() + 1;
        at(&mut ui, start);
        for (name, ms) in [("2-press", 1400), ("3-carry", 2500)] {
            at(&mut ui, start + ms);
            frame(&mut ui, &format!("{name}-{look}"), SIZE);
        }
    }
    let to = place(&mut ui, CHART);
    drag(&mut ui, to);
    show(&mut ui, "4-real-drag");
    ui.window().pointer_cancelled(PointerButton::Primary);
    ui.settle();
    let add = place(&mut ui, ADD);
    press(&mut ui, add);
    show(&mut ui, "5-picker");
    crate::tests::key(&mut ui, Key::Escape);
    drop_command(&mut ui);
    wait(&mut ui, |g| g.task == Task::Freeze);
    // A complete run was available before the drop. The drag ending must
    // not cancel the automatic demonstration of Freeze.
    at(&mut ui, clock.get() + 1500);
    assert!(ui.has(Find::key("guide-hand")));
    show(&mut ui, "6-freeze");
    let freeze = place(&mut ui, "freeze");
    press(&mut ui, freeze);
    show(&mut ui, "7-read");
    std::thread::sleep(DOUBLE_CLICK);
    let live = place(&mut ui, "freeze");
    press(&mut ui, live);
    show(&mut ui, "8-done");

    // Reduced motion, over a real session that ends.
    ui.set_system(rxui::SystemState {
        reduce_motion: true,
        ..Default::default()
    });
    ui.click(Find::key("guide-home"));
    on_desk(&mut ui, |d, cx| {
        let session = crate::open_demo(&d.runtime).unwrap();
        let tab = crate::Tab::new(session, &d.pump).unwrap();
        d.add_tab(tab);
        d.open_welcome(cx);
    });
    show(&mut ui, "9-reopened");
    ui.click(Find::key("start-guide"));
    wait(&mut ui, |g| g.heard.0 > 170);
    on_desk(&mut ui, |d, cx| {
        let sid = d.tabs[0].work.id;
        d.disconnect(sid);
        d.pump.worker_wake(|| {})();
        d.woken(cx);
    });
    show(&mut ui, "10-reduced-motion");
    inner(&mut ui, |d| d.runtime.clone()).shutdown().unwrap();
    wait(&mut ui, |g| g.stalled());
    show(&mut ui, "11-stalled");
}
