//! The default layouts, driven end to end on a simulated chassis.
use super::browser::window;
use super::*;
use crate::{docking::Panel, view::Menu};
use rxui::{KeyboardKey, TextInputEvent};

const WIDE: [u32; 2] = [1440, 900];
const NARROW: [u32; 2] = [960, 660];

fn profile() -> String {
    let mut text = String::from("[target]\nid = \"chassis\"\nchip = \"STM32H723VG\"\n");
    for (id, unit, source) in [
        (
            "drive.rr.measured",
            "rad/s",
            "sine = { frequency = 0.5, amplitude = 24 }",
        ),
        (
            "drive.rr.target",
            "rad/s",
            "sine = { frequency = 0.5, amplitude = 25, phase = 0.2 }",
        ),
        (
            "drive.rr.current",
            "A",
            "noise = { seed = 7, min = -3, max = 3 }",
        ),
        (
            "drive.rr.temperature",
            "°C",
            "ramp = { from = 40, to = 44, period_ms = 60000 }",
        ),
    ] {
        text.push_str(&format!(
            "[[signals]]\nid = \"{id}\"\ntype = \"f32\"\nunit = \"{unit}\"\nsource = {{ {source} }}\n"
        ));
    }
    for (id, unit, default, min, max) in [
        ("tuning.drive.kp", "A/(rad/s)", 1.2, 0., 2.4),
        ("tuning.drive.limit", "A", 6., 0., 6.),
        ("tuning.steering.kp", "N·m/rad", 4., 0., 8.),
        ("tuning.steering.kd", "N·m/(rad/s)", 0.15, 0., 0.3),
        ("tuning.steering.limit", "N·m", 2.5, 0., 2.5),
        ("tuning.lift.thrust", "N/A", 180., 90., 360.),
        ("tuning.lift.height", "N/m", 4000., 0., 8000.),
    ] {
        text.push_str(&format!(
            "[[parameters]]\nid = \"{id}\"\ntype = \"f32\"\nunit = \"{unit}\"\ndefault = {default}\nmin = {min}\nmax = {max}\noperations = [\"read\", \"write\", \"subscribe\"]\n"
        ));
    }
    text
}

/// Three charts: the wheel, its current and the gain that shapes both.
pub(super) fn chassis() -> Desk {
    let runtime = Arc::new(Runtime::new());
    let target = verlet_core::mock_profile::target(&profile()).unwrap();
    let session = super::browse::open(&runtime, target);
    let mut desk = Desk::new(runtime, Pump::new(|| true).unwrap(), None).unwrap();
    desk.tabs
        .push(Tab::from_workspace(Workspace::empty(session).unwrap()));
    for id in ["drive.rr.measured", "drive.rr.current", "tuning.drive.kp"] {
        let at = NodeRef::capability(id.parse().unwrap());
        desk.active().show(&at);
        let index = desk.active().selected.unwrap();
        desk.watch(index, true);
    }
    for id in ["drive.rr.target", "drive.rr.temperature"] {
        let at = NodeRef::capability(id.parse().unwrap());
        desk.active().show(&at);
        let index = desk.active().selected.unwrap();
        desk.watch(index, false);
    }
    until(&mut desk, |w| {
        w.rows.iter().all(|r| r.live.events.len() > 100)
    });
    desk
}

fn update(ui: &mut TestUi<Desk>, change: impl FnOnce(&mut Desk)) {
    let root = ui.entity().clone();
    ui.runtime().update(|cx| root.update(cx, |d, _| change(d)));
    ui.render().unwrap();
}

/// Lets the simulated target run and the window follow it.
fn run(ui: &mut TestUi<Desk>, time: Duration) {
    std::thread::sleep(time);
    update(ui, Desk::refresh);
}

fn index(ui: &mut TestUi<Desk>, id: &str) -> usize {
    ui.read(|d| {
        let rows = &d.tabs[d.current].parameters.rows;
        rows.iter().position(|r| r.spec.info.id == id).unwrap()
    })
}

pub(super) fn click(ui: &mut TestUi<Desk>, key: impl Into<rxui::Key>) {
    let key = key.into();
    assert!(ui.click(key.clone()).unwrap(), "{key:?}");
    finish(ui);
    ui.render().unwrap();
}

fn retype(ui: &mut TestUi<Desk>, text: &str) {
    ui.text_input(TextInputEvent::SelectAll).unwrap();
    ui.text_input(TextInputEvent::Insert(text.into())).unwrap();
    ui.render().unwrap();
}

/// Opens a parameter and types a draft.
fn draft(ui: &mut TestUi<Desk>, id: &str, value: &str) -> usize {
    let i = index(ui, id);
    if ui.element(format!("param-{i}-0")).unwrap().is_none() {
        click(ui, format!("tune-{i}"));
    }
    click(ui, format!("param-{i}-0"));
    retype(ui, value);
    i
}

fn label(ui: &mut TestUi<Desk>, key: &'static str) -> String {
    let node = ui.semantics(key).unwrap().unwrap();
    node.label.unwrap().to_owned()
}

fn active(ui: &mut TestUi<Desk>, i: usize) -> String {
    ui.read(|d| d.tabs[d.current].parameters.rows[i].active(0))
}

fn visible(ui: &mut TestUi<Desk>, panel: Panel) -> bool {
    ui.read(|d| d.board().unwrap().charts().document.dock.visible(panel))
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_tuning_writes_beside_the_charts_while_the_browser_moves_on() {
    let mut ui = window(chassis());
    for size in [WIDE, NARROW] {
        ui.resize(size);
        ui.render().unwrap();
        assert_eq!(label(&mut ui, "session-state"), "Live");
        assert!(visible(&mut ui, Panel::Analysis));
        assert_eq!(visible(&mut ui, Panel::Browser), size == WIDE);
        assert!(visible(&mut ui, Panel::Tuning));
        let to = if size == WIDE { "1.6" } else { "1.8" };
        let first = ui.element("tune-0").unwrap().unwrap().bounds;
        let kp = draft(&mut ui, "tuning.drive.kp", to);
        let row = ui.element("tune-0").unwrap().unwrap().bounds;
        let editor = ui.element("param-card").unwrap().unwrap().bounds;
        let pane = ui.element("tuning").unwrap().unwrap().bounds;
        assert_eq!(row.y, first.y);
        assert!(row.y + row.height <= editor.y);
        assert!((editor.y + editor.height - pane.y - pane.height).abs() <= 1.);
        for key in ["param-refresh", "param-discard", "param-apply"] {
            let b = ui.element(key).unwrap().unwrap().bounds;
            assert!(
                b.x >= editor.x && b.x + b.width <= editor.x + editor.width,
                "{key}: {b:?}"
            );
        }
        let before = active(&mut ui, kp);
        assert_eq!(label(&mut ui, "param-apply"), "Write to target");
        if size == WIDE {
            // Another signal in the Browser leaves the draft and its card.
            update(&mut ui, |d| {
                let at = NodeRef::capability("drive.rr.current".parse().unwrap());
                d.active().show(&at);
            });
            assert!(ui.element("param-apply").unwrap().is_some());
        }
        click(&mut ui, "parameter-sets");
        let pane = ui.element("sets-page").unwrap().unwrap().bounds;
        let close = ui.element("sets-close").unwrap().unwrap().bounds;
        assert!(close.x >= pane.x && close.x + close.width <= pane.x + pane.width);
        click(&mut ui, "sets-close");
        frame(&mut ui, "tuning-draft", size);
        assert_eq!(active(&mut ui, kp), before);
        click(&mut ui, "param-apply");
        assert_eq!(active(&mut ui, kp), to);
        run(&mut ui, Duration::from_millis(1200));
        // The chart shows the parameter that was written.
        assert!(ui.element("param-plotted").unwrap().is_some());
        frame(&mut ui, "tuning-written", size);
        let result = ui.element("param-result").unwrap().unwrap().id;
        let text = row_texts(&mut ui, result).join("\n");
        assert_eq!(text, format!("Verified {before} → {to}"));
        // Restore fills the draft. It takes a second, explicit write.
        click(&mut ui, "param-restore");
        assert_eq!(active(&mut ui, kp), to);
        click(&mut ui, "param-discard");
    }
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_drafts_go_through_one_checked_review() {
    let mut ui = window(chassis());
    ui.resize(WIDE);
    ui.render().unwrap();
    click(&mut ui, "tuning-read");
    let kp = draft(&mut ui, "tuning.drive.kp", "1.6");
    assert!(ui.element("review-drafts").unwrap().is_none());
    let limit = draft(&mut ui, "tuning.drive.limit", "5");
    // Up and Down step the draft. Nothing reaches the target.
    key(&mut ui, KeyboardKey::ArrowDown);
    ui.render().unwrap();
    let text = ui.read(|d| d.tabs[0].parameters.rows[limit].draft[0].clone());
    assert_eq!(text, "4.9");
    retype(&mut ui, "9");
    assert!(ui.semantics("param-apply").unwrap().unwrap().disabled);
    retype(&mut ui, "5");
    for size in [WIDE, NARROW] {
        ui.resize(size);
        ui.render().unwrap();
        ui.render().unwrap();
        click(&mut ui, "review-drafts");
        assert!(ui.read(|d| d.control_dialog_open()));
        assert_eq!(label(&mut ui, "set-apply"), "Write 2 changes to target");
        frame(&mut ui, "review", size);
        assert_eq!(
            (active(&mut ui, kp), active(&mut ui, limit)),
            ("1.2".into(), "6".into())
        );
        if size == WIDE {
            click(&mut ui, "sets-close");
            // Leaving the review keeps the drafts.
            assert!(ui.element("review-drafts").unwrap().is_some());
        }
    }
    click(&mut ui, "set-apply");
    frame(&mut ui, "review-results", NARROW);
    click(&mut ui, "sets-close");
    assert_eq!(
        (active(&mut ui, kp), active(&mut ui, limit)),
        ("1.6".into(), "5".into())
    );
    assert!(ui.element("review-drafts").unwrap().is_none());
    assert_eq!(ui.read(|d| d.tabs[0].parameters.drafts().count()), 0);
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_session_bar_names_each_state_and_keeps_a_lost_draft() {
    let mut ui = window(chassis());
    ui.resize(WIDE);
    ui.render().unwrap();
    click(&mut ui, "freeze");
    assert_eq!(label(&mut ui, "session-state"), "Frozen");
    click(&mut ui, "freeze");
    let limit = draft(&mut ui, "tuning.drive.limit", "5");
    // The session closes without a request.
    update(&mut ui, |d| {
        d.runtime.shutdown().unwrap();
        for tab in &mut d.tabs {
            tab.connected = false;
        }
    });
    for size in [WIDE, NARROW] {
        ui.resize(size);
        ui.render().unwrap();
        ui.render().unwrap();
        assert_eq!(label(&mut ui, "session-state"), "Link lost");
        assert!(ui.semantics("param-apply").unwrap().unwrap().disabled);
        let result = ui.element("param-result").unwrap().unwrap().id;
        let text = row_texts(&mut ui, result).join("\n");
        assert_eq!(text, "Draft kept. Not written.");
        frame(&mut ui, "link-lost", size);
    }
    let text = ui.read(|d| d.tabs[0].parameters.rows[limit].draft[0].clone());
    assert_eq!(text, "5");
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_menus_reach_every_entry_and_a_requested_disconnect_is_no_lost_link() {
    let mut ui = window(chassis());
    ui.resize(NARROW);
    ui.render().unwrap();
    ui.render().unwrap();
    click(&mut ui, "open-menu");
    for entry in [
        "open-probe",
        "join-session",
        "open-file",
        "compare-runs",
        "offline-sets",
    ] {
        assert!(ui.element(entry).unwrap().is_some(), "{entry}");
    }
    frame(&mut ui, "menu-open", NARROW);
    key(&mut ui, KeyboardKey::Escape);
    ui.render().unwrap();
    assert!(ui.read(|d| d.menu.is_none()));
    click(&mut ui, "panels-menu");
    frame(&mut ui, "menu-panels", NARROW);
    // A narrow window opens on the Browser, with Tuning in the next tab.
    assert!(visible(&mut ui, Panel::Browser) && !visible(&mut ui, Panel::Tuning));
    click(&mut ui, "panel-tuning");
    assert!(!visible(&mut ui, Panel::Browser) && visible(&mut ui, Panel::Tuning));
    // Choosing a tab arranges nothing. A wider window has room for both.
    ui.resize(WIDE);
    ui.render().unwrap();
    ui.render().unwrap();
    assert!(visible(&mut ui, Panel::Browser) && visible(&mut ui, Panel::Tuning));
    click(&mut ui, "panels-menu");
    click(&mut ui, "reset-panels");
    assert!(visible(&mut ui, Panel::Browser) && visible(&mut ui, Panel::Tuning));
    click(&mut ui, "board-menu");
    assert!(ui.read(|d| d.menu == Some(Menu::Board)));
    for entry in [
        "board-memory",
        "board-faults",
        "board-inspect",
        "board-flash",
        "board-build",
    ] {
        assert!(ui.element(entry).unwrap().is_some(), "{entry}");
    }
    frame(&mut ui, "menu-board", WIDE);
    click(&mut ui, "disconnect");
    assert_eq!(label(&mut ui, "session-state"), "Disconnected");
    assert!(ui.element("reconnect").unwrap().is_none());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_connect_keeps_risky_options_in_view() {
    let mut ui = window(chassis());
    update(&mut ui, |d| {
        d.setup = Some(crate::hardware::Setup::for_connection(
            crate::hardware::ConnectionPage::Swd,
        ))
    });
    for size in [WIDE, NARROW] {
        ui.resize(size);
        ui.render().unwrap();
        // Nothing searched for a probe, so the list makes no claim.
        assert_eq!(label(&mut ui, "scan-probes"), "Find probes");
        assert!(ui.element("debug-mode").unwrap().is_none());
        assert!(ui.element("address").unwrap().is_none());
        assert!(ui.element("open-elf").unwrap().is_some());
        assert!(ui.element("open-build").unwrap().is_some());
        frame(&mut ui, "connect", size);
        click(&mut ui, "connection-options");
        click(&mut ui, "debug-mode");
        frame(&mut ui, "connect-options", size);
        click(&mut ui, "connection-options");
        let dialog = ui.element("probe-setup").unwrap().unwrap().id;
        let text = row_texts(&mut ui, dialog).join("\n");
        assert!(text.contains("Debug can halt the CPU"), "{text}");
        update(&mut ui, |d| {
            d.setup.as_mut().unwrap().mode = verlet_core::probe::AttachMode::MemAp
        });
    }
    update(&mut ui, |d| d.setup.as_mut().unwrap().refresh(vec![]));
    assert_eq!(label(&mut ui, "scan-probes"), "Refresh");
    assert!(ui.element("manual").unwrap().is_none());
    assert!(ui.semantics("submit-probe").unwrap().unwrap().disabled);
    let dialog = ui.element("probe-setup").unwrap().unwrap().id;
    assert!(
        row_texts(&mut ui, dialog)
            .join("\n")
            .contains("No probe found")
    );
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_replay_lists_the_writes_that_the_recording_holds() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chassis-drive.mcap");
    let mut desk = chassis();
    let mut job = media::Job::start(desk.active(), path.clone()).unwrap();
    let mut ui = window(desk);
    ui.resize(WIDE);
    ui.render().unwrap();
    run(&mut ui, Duration::from_millis(900));
    draft(&mut ui, "tuning.drive.kp", "1.6");
    click(&mut ui, "param-apply");
    run(&mut ui, Duration::from_millis(900));
    draft(&mut ui, "tuning.drive.limit", "5");
    click(&mut ui, "param-apply");
    run(&mut ui, Duration::from_millis(600));
    job.stop();
    job.join().unwrap();
    let replay = media::Playback::open(&path).unwrap();
    assert!(replay.has_writes());
    let times: Vec<_> = replay
        .recording
        .changes()
        .iter()
        .map(|c| c.elapsed_us)
        .collect();
    update(&mut ui, |d| {
        d.media.files.push(replay);
        d.media.selected = Some(0);
    });
    for size in [WIDE, NARROW] {
        ui.resize(size);
        ui.render().unwrap();
        ui.render().unwrap();
        assert_eq!(label(&mut ui, "session-state"), "Replay");
        super::panel(&mut ui, Panel::Tuning);
        assert!(ui.element("param-apply").unwrap().is_none());
        for (i, at) in times.iter().enumerate() {
            click(&mut ui, format!("write-{i}"));
            assert_eq!(ui.read(|d| d.media.files[0].position(Instant::now())), *at);
        }
        let said = ui
            .semantics("write-0")
            .unwrap()
            .unwrap()
            .label
            .unwrap()
            .to_owned();
        assert!(said.contains("tuning.drive.kp 1.2 → 1.6"), "{said}");
        frame(&mut ui, "replay", size);
    }
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_open_shows_firmware_without_searching_for_a_probe() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app-1.2");
    let elf = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../verlet-core/tests/fixtures/elf/app.elf"
    );
    std::fs::copy(elf, &path).unwrap();
    let mut ui = window(chassis());
    let root = ui.entity().clone();
    ui.runtime()
        .update(|cx| root.update(cx, |d, cx| d.open_path(path, cx)));
    finish(&mut ui);
    ui.render().unwrap();
    ui.read(|d| {
        let setup = d.setup.as_ref().unwrap();
        assert!(setup.image.is_some() && setup.probes.is_empty() && !setup.scanned);
    });
    assert_eq!(label(&mut ui, "scan-probes"), "Find probes");
    let dialog = ui.element("probe-setup").unwrap().unwrap().id;
    let text = row_texts(&mut ui, dialog).join("\n");
    assert!(text.contains("Not searched yet") && !text.contains("No probe found"));
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_a_watch_button_appears_only_for_a_change() {
    let mut ui = window(chassis());
    let at = |ui: &mut TestUi<Desk>, id: &str| {
        let at = NodeRef::capability(id.parse().unwrap());
        update(ui, |d| d.active().show(&at));
    };
    at(&mut ui, "tuning.drive.limit");
    assert_eq!(label(&mut ui, "watch"), "Watch");
    at(&mut ui, "drive.rr.current");
    assert!(ui.element("watch").unwrap().is_none());
    click(&mut ui, "rate");
    retype(&mut ui, "50");
    assert_eq!(label(&mut ui, "watch"), "Update watch");
    click(&mut ui, "watch");
    let rate = ui.read(|d| d.tabs[0].work.rows[1].options.rate_hz);
    assert_eq!(rate, 50);
    assert!(ui.element("watch").unwrap().is_none());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_dialogs_share_the_edges_of_their_columns() {
    // A quiet button keeps its padding outside the column. See view::QUIET_INSET.
    const INSET: f32 = 13.;
    fn span(ui: &mut TestUi<Desk>, key: &'static str) -> [f32; 2] {
        let b = ui.element(key).unwrap().expect(key).bounds;
        [b.x, b.x + b.width]
    }
    fn same(a: f32, b: f32) {
        assert!((a - b).abs() < 1., "{a} and {b}");
    }
    let mut ui = window(chassis());
    ui.resize(NARROW);
    ui.render().unwrap();
    for (open, name) in [
        ("workspace", "workspace"),
        ("settings", "settings"),
        ("share", "share"),
    ] {
        click(&mut ui, "more-menu");
        crate::tests::picture::capture(&mut ui, "more-menu", [960, 660]);
        click(&mut ui, open);
        frame(&mut ui, name, NARROW);
        if open == "workspace" {
            let save = span(&mut ui, "save-workspace");
            let view = span(&mut ui, "default-view");
            same(view[0] + INSET, save[0]);
        }
        click(&mut ui, "cancel-workspace");
    }
    update(&mut ui, |d| {
        d.setup = Some(crate::hardware::Setup::for_connection(
            crate::hardware::ConnectionPage::Swd,
        ))
    });
    ui.render().unwrap();
    let chip = span(&mut ui, "chip");
    for key in ["cancel-probe", "scan-probes", "open-elf"] {
        same(span(&mut ui, key)[1] - INSET, chip[1]);
    }
    click(&mut ui, "transport-tools");
    frame(&mut ui, "connect-tools", NARROW);
    let chip = span(&mut ui, "chip");
    same(span(&mut ui, "board-tool")[0], chip[0]);
    click(&mut ui, "transport-serial");
    frame(&mut ui, "connect-serial", NARROW);
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_drag_signals_and_traces_between_plots() {
    use rxui::{Modifiers, PointerButton, PointerEvent};

    let mut ui = window(chassis());
    ui.resize(WIDE);
    ui.render().unwrap();
    ui.render().unwrap();
    let before = ui.read(|d| d.tabs[0].work.rows.len());
    let target = ui.read(|d| {
        let w = &d.tabs[0].work;
        w.signal_slot(&NodeRef::capability("drive.rr.target".parse().unwrap()))
            .unwrap()
    });
    let drag = |ui: &mut TestUi<Desk>, key: rxui::Key, chart: usize, copy: bool, cancel: bool| {
        let b = ui.element(key.clone()).unwrap().unwrap().bounds;
        ui.pointer(PointerEvent::Pressed([
            b.x + b.width * 0.5,
            b.y + b.height * 0.5,
        ]))
        .unwrap();
        ui.render().unwrap();
        let dest = ui
            .element(format!("chart-{chart}"))
            .unwrap()
            .unwrap()
            .bounds;
        let position = [dest.x + dest.width * 0.5, dest.y + dest.height * 0.5];
        let modifiers = Modifiers {
            alt: copy,
            ..Default::default()
        };
        ui.pointer(PointerEvent::Motion {
            position,
            modifiers,
        })
        .unwrap();
        ui.render().unwrap();
        let hint = ui
            .element("trace-drop-preview")
            .unwrap()
            .unwrap_or_else(|| panic!("no preview for {key:?}"))
            .text
            .unwrap()
            .to_owned();
        if cancel {
            ui.pointer(PointerEvent::Cancelled).unwrap();
        } else {
            ui.pointer(PointerEvent::Up {
                position,
                modifiers,
                button: PointerButton::Primary,
            })
            .unwrap();
        }
        ui.render().unwrap();
        assert!(ui.element("trace-drop-preview").unwrap().is_none());
        hint
    };
    let watch = format!("inspect-{target}");
    let trace = format!("trace-1-{target}");
    assert!(drag(&mut ui, watch.into(), 1, false, false).contains("left"));
    assert!(ui.element(trace.clone()).unwrap().is_some());
    assert!(drag(&mut ui, trace.clone().into(), 2, true, false).contains("Copy to right"));
    assert!(ui.element(trace.clone()).unwrap().is_some());
    assert!(ui.element(format!("trace-2-{target}")).unwrap().is_some());
    assert!(drag(&mut ui, trace.clone().into(), 3, false, false).contains("Move to right"));
    assert!(ui.element(trace.clone()).unwrap().is_none());
    click(&mut ui, "undo-chart");
    assert!(ui.element(trace).unwrap().is_some());
    assert_eq!(ui.read(|d| d.tabs[0].work.rows.len()), before);

    // A browser drag starts a reader only on a compatible drop.
    let limit = crate::browse::key(&NodeRef::capability("tuning.drive.limit".parse().unwrap()));
    assert!(drag(&mut ui, limit.clone(), 1, false, true).contains("right"));
    assert_eq!(ui.read(|d| d.tabs[0].work.rows.len()), before);
    drag(&mut ui, limit, 1, false, false);
    assert_eq!(ui.read(|d| d.tabs[0].work.rows.len()), before + 1);
    let kd = crate::browse::key(&NodeRef::capability("tuning.steering.kd".parse().unwrap()));
    assert_eq!(drag(&mut ui, kd, 1, false, false), "Both axes in use");
    assert_eq!(ui.read(|d| d.tabs[0].work.rows.len()), before + 1);
}

#[test]
fn a_browser_row_keeps_selection_and_keyboard_focus_around_a_drag() {
    use rxui::{KeyboardKey, PointerEvent};
    let mut desk = demo_desk();
    let w = &mut desk.active().work;
    let speed = crate::browse::key(&w.nodes[w.rows[0].node].at);
    w.freeze();
    let mut ui = TestUi::with_measure([1180, 780], desk, rxui::FixedMeasure).unwrap();
    ui.settle().unwrap();
    let active = |ui: &mut TestUi<Desk, rxui::FixedMeasure>| {
        ui.settle().unwrap();
        ui.read(|d| d.tabs[0].browse.state.active().cloned())
    };
    let b = ui.element(speed.clone()).unwrap().unwrap();
    let b = b.visible_bounds().unwrap();
    let row = [b.x + 72., b.y + b.height / 2.];
    for drag in [false, true] {
        // Start from the search field, which a press on a row must leave.
        let b = ui.element("search").unwrap().unwrap().bounds;
        let search = [b.x + b.width / 2., b.y + b.height / 2.];
        ui.pointer(PointerEvent::Pressed(search)).unwrap();
        ui.pointer(PointerEvent::Released(search)).unwrap();
        assert_eq!(ui.focused_key().unwrap(), Some(&"search".into()));
        ui.pointer(PointerEvent::Pressed(row)).unwrap();
        if drag {
            ui.pointer(PointerEvent::Moved([row[0] + 9., row[1]]))
                .unwrap();
            assert!(ui.element("drag-cursor").unwrap().is_some());
        }
        ui.pointer(PointerEvent::Released(row)).unwrap();
        assert_eq!(active(&mut ui), Some(speed.clone()));
        assert!(ui.element("drag-cursor").unwrap().is_none());
        for (key, moved) in [
            (KeyboardKey::ArrowDown, true),
            (KeyboardKey::ArrowUp, false),
        ] {
            ui.key(rxui::KeyEvent {
                key,
                physical_key: Default::default(),
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            })
            .unwrap();
            assert_eq!(active(&mut ui) != Some(speed.clone()), moved);
        }
    }
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_drag_browser_fields_to_empty_watches_and_charts() {
    use rxui::PointerEvent;
    let mut desk = demo_desk();
    let w = &mut desk.active().work;
    let speed = crate::browse::key(&w.nodes[w.rows[0].node].at);
    let current = crate::browse::key(&w.nodes[w.rows[1].node].at);
    while let Some(row) = w.rows.last() {
        w.remove(row.node);
    }
    let mut ui = window(desk);
    let counts = |ui: &mut TestUi<Desk>| {
        ui.read(|d| {
            let w = &d.tabs[0].work;
            (w.rows.len(), w.charts.list().len())
        })
    };
    let drag = |ui: &mut TestUi<Desk>, from: rxui::Key, to: &'static str, hint: &str| {
        let b = ui.element(from).unwrap().unwrap().bounds;
        let start = [b.x + 72., b.y + b.height / 2.];
        let b = ui.element(to).unwrap().unwrap().bounds;
        let end = [b.x + b.width / 2., b.y + b.height / 2.];
        ui.pointer(PointerEvent::Pressed(start)).unwrap();
        ui.pointer(PointerEvent::Moved([start[0] + 3., start[1]]))
            .unwrap();
        assert!(ui.element("drag-cursor").unwrap().is_none());
        ui.pointer(PointerEvent::Moved([start[0] + 16., start[1]]))
            .unwrap();
        assert!(ui.element("drag-cursor").unwrap().is_some());
        for p in [[end[0] - 4., end[1]], end] {
            ui.pointer(PointerEvent::Moved(p)).unwrap();
            ui.render().unwrap();
            let preview = ui
                .element("trace-drop-preview")
                .unwrap()
                .unwrap_or_else(|| panic!("no preview over {to}"));
            assert_eq!(preview.text, Some(hint));
        }
        if hint != "Already watching" {
            frame(ui, to, [1180, 780]);
        }
        ui.pointer(PointerEvent::Released(end)).unwrap();
        ui.render().unwrap();
        assert!(ui.element("drag-cursor").unwrap().is_none());
    };
    assert_eq!(counts(&mut ui), (0, 0));
    drag(&mut ui, current.clone(), "watch-drop", "Add to Watches");
    assert_eq!(counts(&mut ui), (1, 0));
    drag(&mut ui, current.clone(), "watch-drop", "Already watching");
    assert_eq!(counts(&mut ui), (1, 0));
    drag(&mut ui, current, "chart-stack", "New chart");
    assert_eq!(counts(&mut ui), (1, 1));
    drag(&mut ui, speed, "add-chart", "New chart");
    assert_eq!(counts(&mut ui), (2, 2));
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_file_drop_routes_to_the_open_screen() {
    use crate::hardware::{ConnectionPage, Setup, tools::Tool};
    use rxui::FileDropEvent::{Cancelled, Dropped, Hovered};
    let dir = tempfile::tempdir().unwrap();
    let elf = dir.path().join("firmware");
    std::fs::copy(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../verlet-core/tests/fixtures/elf/app.elf"
        ),
        &elf,
    )
    .unwrap();
    let capture = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/examples/pi-gain-step.mcap");
    let mut ui = window(demo_desk());
    let send = |ui: &mut TestUi<Desk>, event| {
        let root = ui.entity().clone();
        ui.runtime()
            .update(|cx| root.update(cx, |desk, cx| desk.file_drop(&event, cx)));
        finish(ui);
        ui.render().unwrap();
    };
    send(&mut ui, Hovered(capture.clone()));
    assert!(ui.element("file-drop-hint").unwrap().is_some());
    send(&mut ui, Cancelled);
    assert!(ui.element("file-drop-hint").unwrap().is_none());
    send(&mut ui, Dropped(capture.clone()));
    assert_eq!(ui.read(|d| d.media.selected), Some(0));
    assert_eq!(ui.read(|d| d.tabs.len()), 1);

    update(&mut ui, |d| {
        d.setup = Some(Setup::for_connection(ConnectionPage::Swd))
    });
    send(&mut ui, Hovered(elf.clone()));
    assert!(ui.element("file-drop-hint").unwrap().is_some());
    send(&mut ui, Dropped(elf.clone()));
    assert!(ui.element("file-drop-hint").unwrap().is_none());
    let check_image = |ui: &mut TestUi<Desk>| {
        ui.read(|d| {
            let setup = d.setup.as_ref().unwrap();
            assert_eq!(setup.image.as_ref().unwrap().path, elf);
            assert!(!setup.scanned && setup.tools.editing());
        })
    };
    check_image(&mut ui);
    // A bad ELF leaves the selected image and replay alone.
    send(&mut ui, Dropped(capture));
    check_image(&mut ui);
    assert!(ui.read(|d| d.setup.as_ref().unwrap().error.is_some()));
    assert_eq!(ui.read(|d| d.media.files.len()), 1);

    update(&mut ui, |d| {
        let mut setup = Setup::for_connection(ConnectionPage::Tools);
        setup.tools.tool = Tool::Reset;
        d.setup = Some(setup);
    });
    send(&mut ui, Dropped(elf.clone()));
    assert!(ui.read(|d| d.setup.as_ref().unwrap().image.is_none()));
    update(&mut ui, |d| {
        d.setup.as_mut().unwrap().tools.tool = Tool::Flash
    });
    send(&mut ui, Dropped(elf.clone()));
    check_image(&mut ui);
}

/// Moves a panel beside another one, as a header drag does.
fn dock(ui: &mut TestUi<Desk>, panel: Panel, onto: Panel, side: rxui::DockSide, at: f32) {
    use rxui::{DockDropTarget, DockEvent, SplitPosition};
    let key = |panel: Panel| rxui::Key::from(panel.title());
    update(ui, |d| {
        d.change_panels(|dock| {
            dock.reset();
            let tree = dock.displayed().into_owned();
            dock.apply(&DockEvent::Drop {
                source: tree.group_for(&key(panel)).unwrap(),
                panel: key(panel),
                target: DockDropTarget::Split {
                    group: tree.group_for(&key(onto)).unwrap(),
                    side,
                    position: if at > 1. {
                        SplitPosition::Pixels(at)
                    } else {
                        SplitPosition::Fraction(at)
                    },
                },
            });
            dock.show(panel);
        })
    });
    // The width of a pane reaches its rows one frame later.
    ui.render().unwrap();
    ui.render().unwrap();
}

/// Left, top, right and bottom of an element, all of it on screen.
fn shown(ui: &mut TestUi<Desk>, key: impl Into<rxui::Key>) -> [f32; 4] {
    let key = key.into();
    let e = ui.element(key.clone()).unwrap().expect("on screen");
    let (b, c) = (e.bounds, e.clip_bounds);
    assert!(
        b.x >= c.x - 0.5
            && b.y >= c.y - 0.5
            && b.x + b.width <= c.x + c.width + 0.5
            && b.y + b.height <= c.y + c.height + 0.5,
        "{key:?}: {b:?} in {c:?}"
    );
    [b.x, b.y, b.x + b.width, b.y + b.height]
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_watches_keep_every_column_in_a_pane_of_any_width() {
    let mut ui = window(chassis());
    ui.resize([1920, 1080]);
    let node = ui.read(|d| d.tabs[0].work.rows[1].node);
    for (width, lines) in [(212., 2), (300., 2), (438., 2), (442., 1), (1300., 1)] {
        dock(
            &mut ui,
            Panel::Watches,
            Panel::Analysis,
            rxui::DockSide::Left,
            width,
        );
        let pane = shown(&mut ui, "watch-drop");
        for key in ["inspect", "latest", "state", "visible", "stop", "remove"] {
            let b = shown(&mut ui, format!("{key}-{node}"));
            assert!(b[0] >= pane[0] && b[2] <= pane[2], "{width} {key}: {b:?}");
        }
        let name = shown(&mut ui, format!("inspect-{node}"));
        let latest = shown(&mut ui, format!("latest-{node}"));
        let remove = shown(&mut ui, format!("remove-{node}"));
        assert_eq!(latest[1] >= name[3], lines == 2, "{width}");
        // The buttons end where the row does, above the value if it wraps.
        assert!(pane[2] - remove[2] < 40., "{width}: {remove:?}");
        if lines == 2 {
            assert!((latest[2] - pane[2] + 22.).abs() < 1., "{latest:?}");
        } else {
            // Each heading covers its column.
            let state = shown(&mut ui, format!("state-{node}"));
            let heading = |text| {
                let mut all = ui.ui().elements();
                let e = all.find(|e| e.text == Some(text) && e.bounds.y < name[1]);
                e.expect(text).bounds
            };
            let trend = heading("Trend");
            assert!(
                (trend.x + trend.width + 6. - latest[0]).abs() < 1.,
                "{width}"
            );
            assert!((heading("Latest").x - latest[0]).abs() < 1., "{width}");
            assert!((heading("State").x - state[0]).abs() < 1., "{width}");
        }
    }
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_chart_toolbar_stays_whole_in_the_smallest_window() {
    let mut ui = window(chassis());
    // The captions leave before a control does.
    for size in [[760, 560], [820, 560], NARROW, WIDE] {
        ui.resize(size);
        ui.render().unwrap();
        ui.render().unwrap();
        frame(&mut ui, "toolbar", size);
        for key in [
            "page-charts",
            "freeze",
            "measure",
            "undo-chart",
            "add-chart",
        ] {
            shown(&mut ui, key);
        }
        let measure = ui.semantics("measure").unwrap().unwrap();
        assert_eq!(measure.label, Some("Measure"), "{size:?}");
        click(&mut ui, "measure");
        shown(&mut ui, "add-chart");
        click(&mut ui, "measure");
        assert!(ui.read(|d| d.tabs[0].work.charts.selection.is_none()));
        click(&mut ui, "freeze");
        if ui.read(|d| d.tabs[0].work.frozen) {
            click(&mut ui, "freeze");
        }
    }
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_short_or_narrow_tuning_reaches_its_controls() {
    let mut ui = window(chassis());
    ui.resize(WIDE);
    ui.render().unwrap();
    draft(&mut ui, "tuning.drive.kp", "1.6");
    draft(&mut ui, "tuning.drive.limit", "5");
    // The card and the row of buttons below it share their edges.
    let input = shown(&mut ui, "param-1-0");
    let write = shown(&mut ui, "param-apply");
    assert!((input[2] - write[2]).abs() < 0.5, "{input:?} {write:?}");

    // The narrowest pane wraps the footer between the label and the buttons.
    dock(
        &mut ui,
        Panel::Tuning,
        Panel::Analysis,
        rxui::DockSide::Left,
        212.,
    );
    let discard = shown(&mut ui, "discard-drafts");
    let review = shown(&mut ui, "review-drafts");
    assert_eq!(discard[1], review[1]);
    let text = ui
        .ui()
        .elements()
        .find(|e| e.text == Some("2 drafts"))
        .unwrap()
        .bounds;
    assert!(text.height < 20., "one line: {text:?}");

    // A pane too short for the editor scrolls to it.
    dock(
        &mut ui,
        Panel::Tuning,
        Panel::Analysis,
        rxui::DockSide::Bottom,
        0.8,
    );
    for sets in [false, true] {
        if sets {
            click(&mut ui, "parameter-sets");
        }
        let key = if sets { "sets-page" } else { "tuning" };
        let pane = ui.element(key).unwrap().unwrap();
        let (b, c) = (pane.bounds, pane.clip_bounds);
        assert!(b.height > c.height, "{b:?} in {c:?}");
        let over = [c.x + c.width / 2., c.y + 4.];
        ui.wheel(over, [0., 2000.]).unwrap();
        ui.render().unwrap();
        ui.render().unwrap();
        let end = ui.element(key).unwrap().unwrap().bounds;
        assert!((end.y + end.height - c.y - c.height).abs() < 1., "{end:?}");
        if !sets {
            shown(&mut ui, "param-apply");
            shown(&mut ui, "review-drafts");
            ui.wheel(over, [0., -2000.]).unwrap();
            ui.render().unwrap();
        }
    }
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_many_tabs_leave_the_rest_of_the_bar_in_the_window() {
    let mut ui = window(chassis());
    ui.resize(NARROW);
    update(&mut ui, |d| {
        for i in 0..6 {
            let text = profile().replace("\"chassis\"", &format!("\"chassis_front_left_{i}\""));
            let target = verlet_core::mock_profile::target(&text).unwrap();
            let session = super::browse::open(&d.runtime, target);
            d.tabs
                .push(Tab::from_workspace(Workspace::empty(session).unwrap()));
        }
    });
    for front in [0, 6] {
        update(&mut ui, |d| d.current = front);
        ui.render().unwrap();
        for i in 0..7 {
            let b = shown(&mut ui, format!("live-{i}"));
            // Room for the state and the start of the name.
            assert!(b[2] - b[0] >= 70., "{i}: {b:?}");
        }
        for key in ["close", "open-menu", "more-menu"] {
            let b = shown(&mut ui, key);
            assert!(b[2] <= NARROW[0] as f32, "{key}: {b:?}");
        }
    }
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_an_error_stays_readable_beside_every_session_fact() {
    use verlet_daemon::{Access, Attach};
    super::service::with_service(|cli, desktop| {
        let attached = cli.attach(Attach::Tuning, Access::User, true).unwrap();
        let session =
            verlet_client::wait(crate::session::Remote::open(desktop, attached.id, false)).unwrap();
        let mut desk =
            Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap();
        desk.accept_service(session).unwrap();
        let speed = desk.active().work.slot_by_path("motor.state.speed");
        desk.active().select(speed.unwrap());
        desk.watch(speed.unwrap(), true);
        let mut ui = window(desk);
        ui.resize(NARROW);
        update(&mut ui, |d| {
            let tab = d.active();
            tab.work.board = Some(Arc::new(crate::hardware::Board {
                rtt: None,
                chip: "STM32H723VG".into(),
                selector: "1234:5678:abc".parse().unwrap(),
                speed: verlet_core::probe::SwdSpeed::Auto,
                mode: verlet_core::probe::AttachMode::Debug,
                image: None,
                origins: Default::default(),
            }));
            tab.work.rows[0].missing = 1_234_567;
            tab.work.rows[0].failure = Some("Lost".into());
            tab.error = Some("The probe stopped answering during a read".into());
            tab.connected = false;
        });
        let error = shown(&mut ui, "error");
        assert!(error[2] - error[0] > 120., "{error:?}");
        for key in ["dismiss-error", "rejoin", "board-menu", "panels-menu"] {
            assert!(shown(&mut ui, key)[2] <= NARROW[0] as f32, "{key}");
        }
    });
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_browser_modes_share_their_edges_in_the_narrowest_pane() {
    let elf = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../verlet-core/tests/fixtures/elf/app.elf"
    );
    let mut ui = window(chassis());
    ui.resize(WIDE);
    update(&mut ui, |d| {
        d.active().work.board = Some(Arc::new(crate::hardware::Board {
            rtt: None,
            chip: "STM32H723VG".into(),
            selector: "1234:5678:abc".parse().unwrap(),
            speed: verlet_core::probe::SwdSpeed::Auto,
            mode: verlet_core::probe::AttachMode::MemAp,
            image: Some(Arc::new(
                crate::hardware::Image::indexed(elf.into()).unwrap(),
            )),
            origins: Default::default(),
        }));
    });
    dock(
        &mut ui,
        Panel::Browser,
        Panel::Analysis,
        rxui::DockSide::Left,
        212.,
    );
    let toggle = shown(&mut ui, "toggle-browser");
    let filter = shown(&mut ui, "browser-filter");
    let search = shown(&mut ui, "search");
    assert_eq!(shown(&mut ui, "details-toggle")[2], filter[2]);
    // Watches takes the lower half here, so the details start closed.
    assert!(ui.element("copy-reference").unwrap().is_none());
    click(&mut ui, "details-toggle");
    shown(&mut ui, "copy-reference");
    click(&mut ui, "browser-filter");
    shown(&mut ui, "show-symbols");
    click(&mut ui, "browser-filter");
    update(&mut ui, Desk::browse_symbols);
    finish(&mut ui);
    ui.render().unwrap();
    assert_eq!(shown(&mut ui, "toggle-browser"), toggle);
    let find = shown(&mut ui, "find-field");
    assert_eq!([find[0], find[2]], [search[0], filter[2]]);
    // The panel clips. A focus ring is drawn outside the field.
    let clip = ui.element("find-field").unwrap().unwrap().clip_bounds;
    assert!(clip.x <= find[0] - 4. && clip.x + clip.width >= find[2] + 4.);
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_oversized_dock_scrolls_to_the_last_panel() {
    use rxui::{DockDropTarget, DockEvent, DockSide, SplitPosition};
    let mut ui = window(chassis());
    ui.resize(NARROW);
    update(&mut ui, |d| {
        d.change_panels(|dock| {
            dock.set_console(true, false);
            for panel in [Panel::Tuning, Panel::Watches, Panel::Console] {
                let key = rxui::Key::from(panel.title());
                let tree = dock.displayed().into_owned();
                dock.apply(&DockEvent::Drop {
                    source: tree.group_for(&key).unwrap(),
                    panel: key,
                    target: DockDropTarget::Split {
                        group: tree.group_for(&Panel::Analysis.title().into()).unwrap(),
                        side: DockSide::Right,
                        position: SplitPosition::Fraction(0.5),
                    },
                });
            }
        })
    });
    ui.render().unwrap();
    // Tuning is the last column. Its right side starts past the window.
    let pane = ui.element("tuning").unwrap().unwrap();
    let (before, clip) = (pane.bounds, pane.clip_bounds);
    assert!(before.x + before.width > clip.x + clip.width + 100.);
    ui.wheel([480., 95.], [2000., 0.]).unwrap();
    ui.render().unwrap();
    let after = shown(&mut ui, "tuning");
    assert!(before.x - after[0] > 100., "{after:?}");
    // The panel accepts clicks at its new position.
    shown(&mut ui, "tune-0");
    click(&mut ui, "tune-0");
    shown(&mut ui, "param-card");
    ui.resize([1440, 900]);
    ui.render().unwrap();
    // Both ends now fit without scrolling.
    shown(&mut ui, "search");
    shown(&mut ui, "tuning");
}

#[test]
#[ignore = "reference pictures with system fonts and a GPU"]
fn native_reference_panels() {
    let mut desk = chassis();
    for (index, row) in desk.active().work.rows.iter_mut().enumerate() {
        row.simulated_reader();
        row.live = verlet_ui::Snapshot::new(
            (0..=500)
                .map(|sequence| {
                    let t = sequence as f32 / 100.;
                    let value = match index {
                        0 => 24. * (t * std::f32::consts::PI).sin(),
                        1 => 2. * (t * 9.).cos(),
                        2 => 1.2,
                        3 => 25. * (t * std::f32::consts::PI + 0.2).sin(),
                        _ => 40. + t / 15.,
                    };
                    WatchEvent::Sample(verlet_core::Sample {
                        time_us: sequence * 10000,
                        sequence,
                        value: Value::F32(value),
                    })
                })
                .collect(),
        );
    }
    let mut ui = window(desk);
    ui.resize(WIDE.map(|n| n as f32));
    ui.settle();
    frame(&mut ui, "chassis", WIDE);
    for (key_name, picture) in [
        ("browser-filter", "filter"),
        ("menu-1", "chart-menu"),
        ("add-trace-1", "add-trace"),
    ] {
        click(&mut ui, key_name);
        frame(&mut ui, picture, WIDE);
        key(&mut ui, Key::Escape);
    }
    click(&mut ui, "tuning-read");
    draft(&mut ui, "tuning.drive.kp", "1.6");
    frame(&mut ui, "parameter-draft", WIDE);
    super::panel(&mut ui, Panel::Table);
    frame(&mut ui, "Table", WIDE);
}
