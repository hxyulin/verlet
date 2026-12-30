//! The default layouts, driven end to end on a simulated chassis.
type Rendered = TestUi<Desk, rxui::render::engine::Engine>;

use super::browser::window;
use super::*;
use crate::{docking::Panel, view::Menu};
use rxui::PointerButton;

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

fn update(
    ui: &mut TestUi<Desk, impl rxui::render::text::TextEngine>,
    change: impl FnOnce(&mut Desk),
) {
    ui.update(|d, cx| {
        change(d);
        cx.notify();
    });
    ui.settle();
}

/// Lets the simulated target run and the window follow it.
fn run(ui: &mut TestUi<Desk, impl rxui::render::text::TextEngine>, time: Duration) {
    std::thread::sleep(time);
    update(ui, Desk::refresh);
}

fn index(ui: &mut TestUi<Desk, impl rxui::render::text::TextEngine>, id: &str) -> usize {
    ui.read(|d| {
        let rows = &d.tabs[d.current].parameters.rows;
        rows.iter().position(|r| r.spec.info.id == id).unwrap()
    })
}

pub(super) fn click(
    ui: &mut TestUi<Desk, impl rxui::render::text::TextEngine>,
    key: impl std::hash::Hash,
) {
    ui.click(Find::key(key));
    finish(ui);
    ui.settle();
}

fn retype(ui: &mut TestUi<Desk, impl rxui::render::text::TextEngine>, text: &str) {
    ui.key(Key::Char('a').with_command());
    ui.write(text);
    ui.settle();
}

/// Opens a parameter and types a draft.
fn draft(
    ui: &mut TestUi<Desk, impl rxui::render::text::TextEngine>,
    id: &str,
    value: &str,
) -> usize {
    let i = index(ui, id);
    if !ui.has(Find::key(format!("param-{i}-0"))) {
        click(ui, format!("tune-{i}"));
    }
    click(ui, format!("param-{i}-0"));
    retype(ui, value);
    i
}

fn label(ui: &mut TestUi<Desk, impl rxui::render::text::TextEngine>, key: &'static str) -> String {
    let node = ui.find(Find::key(key));
    node.name
}

fn active(ui: &mut TestUi<Desk, impl rxui::render::text::TextEngine>, i: usize) -> String {
    ui.read(|d| d.tabs[d.current].parameters.rows[i].active(0))
}

fn visible(ui: &mut TestUi<Desk, impl rxui::render::text::TextEngine>, panel: Panel) -> bool {
    ui.read(|d| d.board().unwrap().charts().document.dock.visible(panel))
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_tuning_writes_beside_the_charts_while_the_browser_moves_on() {
    let mut ui = window(chassis());
    for size in [WIDE, NARROW] {
        ui.resize(size.map(|n| n as f32));
        ui.settle();
        assert_eq!(label(&mut ui, "session-state"), "Live");
        assert!(visible(&mut ui, Panel::Analysis));
        assert_eq!(visible(&mut ui, Panel::Browser), size == WIDE);
        assert!(visible(&mut ui, Panel::Tuning));
        let to = if size == WIDE { "1.6" } else { "1.8" };
        let first = ui.find(Find::key("tune-0")).rect;
        let kp = draft(&mut ui, "tuning.drive.kp", to);
        let row = ui.find(Find::key("tune-0")).rect;
        let editor = ui.find(Find::key("param-card")).rect;
        let pane = ui.find(Find::key("tuning")).rect;
        assert_eq!(row[1], first[1]);
        assert!(row[1] + row[3] <= editor[1]);
        assert!((editor[1] + editor[3] - pane[1] - pane[3]).abs() <= 1.);
        for key in ["param-refresh", "param-discard", "param-apply"] {
            let b = ui.find(Find::key(key)).rect;
            assert!(
                b[0] >= editor[0] && b[0] + b[2] <= editor[0] + editor[2],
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
            assert!(ui.has(Find::key("param-apply")));
        }
        click(&mut ui, "parameter-sets");
        let pane = ui.find(Find::key("sets-page")).rect;
        let close = ui.find(Find::key("sets-close")).rect;
        assert!(close[0] >= pane[0] && close[0] + close[2] <= pane[0] + pane[2]);
        click(&mut ui, "sets-close");
        frame(&mut ui, "tuning-draft", size);
        assert_eq!(active(&mut ui, kp), before);
        click(&mut ui, "param-apply");
        assert_eq!(active(&mut ui, kp), to);
        run(&mut ui, Duration::from_millis(1200));
        // The chart shows the parameter that was written.
        assert!(ui.has(Find::key("param-plotted")));
        frame(&mut ui, "tuning-written", size);
        let result = Find::key("param-result");
        let text = row_texts(&mut ui, result).join("\n");
        assert_eq!(text, format!("Verified {before} → {to}"));
        // Restore fills the draft. It takes a second, explicit write.
        click(&mut ui, "param-restore");
        assert_eq!(active(&mut ui, kp), to);
        click(&mut ui, "param-discard");
    }
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_drafts_go_through_one_checked_review() {
    let mut ui = window(chassis());
    ui.resize(WIDE.map(|n| n as f32));
    ui.settle();
    click(&mut ui, "tuning-read");
    let kp = draft(&mut ui, "tuning.drive.kp", "1.6");
    assert!(!ui.has(Find::key("review-drafts")));
    let limit = draft(&mut ui, "tuning.drive.limit", "5");
    // Up and Down step the draft. Nothing reaches the target.
    key(&mut ui, Key::Down);
    ui.settle();
    let text = ui.read(|d| d.tabs[0].parameters.rows[limit].draft[0].clone());
    assert_eq!(text, "4.9");
    retype(&mut ui, "9");
    assert!(ui.find(Find::key("param-apply")).is_disabled);
    retype(&mut ui, "5");
    for size in [WIDE, NARROW] {
        ui.resize(size.map(|n| n as f32));
        ui.settle();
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
            assert!(ui.has(Find::key("review-drafts")));
        }
    }
    click(&mut ui, "set-apply");
    frame(&mut ui, "review-results", NARROW);
    click(&mut ui, "sets-close");
    assert_eq!(
        (active(&mut ui, kp), active(&mut ui, limit)),
        ("1.6".into(), "5".into())
    );
    assert!(!ui.has(Find::key("review-drafts")));
    assert_eq!(ui.read(|d| d.tabs[0].parameters.drafts().count()), 0);
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_session_bar_names_each_state_and_keeps_a_lost_draft() {
    let mut ui = window(chassis());
    ui.resize(WIDE.map(|n| n as f32));
    ui.settle();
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
        ui.resize(size.map(|n| n as f32));
        ui.settle();
        assert_eq!(label(&mut ui, "session-state"), "Link lost");
        assert!(ui.find(Find::key("param-apply")).is_disabled);
        let result = Find::key("param-result");
        let text = row_texts(&mut ui, result).join("\n");
        assert_eq!(text, "Draft kept. Not written.");
        frame(&mut ui, "link-lost", size);
    }
    let text = ui.read(|d| d.tabs[0].parameters.rows[limit].draft[0].clone());
    assert_eq!(text, "5");
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_menus_reach_every_entry_and_a_requested_disconnect_is_no_lost_link() {
    let mut ui = window(chassis());
    ui.resize(NARROW.map(|n| n as f32));
    ui.settle();
    click(&mut ui, "open-menu");
    for entry in [
        "open-probe",
        "join-session",
        "open-file",
        "compare-runs",
        "offline-sets",
    ] {
        assert!(ui.has(Find::key(entry)), "{entry}");
    }
    frame(&mut ui, "menu-open", NARROW);
    key(&mut ui, Key::Escape);
    ui.settle();
    assert!(ui.read(|d| d.menu.is_none()));
    click(&mut ui, "panels-menu");
    frame(&mut ui, "menu-panels", NARROW);
    // A narrow window opens on the Browser, with Tuning in the next tab.
    assert!(visible(&mut ui, Panel::Browser) && !visible(&mut ui, Panel::Tuning));
    click(&mut ui, "panel-tuning");
    assert!(!visible(&mut ui, Panel::Browser) && visible(&mut ui, Panel::Tuning));
    // Choosing a tab arranges nothing. A wider window has room for both.
    ui.resize(WIDE.map(|n| n as f32));
    ui.settle();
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
        assert!(ui.has(Find::key(entry)), "{entry}");
    }
    frame(&mut ui, "menu-board", WIDE);
    click(&mut ui, "disconnect");
    assert_eq!(label(&mut ui, "session-state"), "Disconnected");
    assert!(!ui.has(Find::key("reconnect")));
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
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
        ui.resize(size.map(|n| n as f32));
        ui.settle();
        // Nothing searched for a probe, so the list makes no claim.
        assert_eq!(label(&mut ui, "scan-probes"), "Find probes");
        assert!(!ui.has(Find::key("debug-mode")));
        assert!(!ui.has(Find::key("address")));
        assert!(ui.has(Find::key("open-elf")));
        assert!(ui.has(Find::key("open-build")));
        frame(&mut ui, "connect", size);
        click(&mut ui, "connection-options");
        click(&mut ui, "debug-mode");
        frame(&mut ui, "connect-options", size);
        click(&mut ui, "connection-options");
        let dialog = Find::key("probe-setup");
        let text = row_texts(&mut ui, dialog).join("\n");
        assert!(text.contains("Debug can halt the CPU"), "{text}");
        update(&mut ui, |d| {
            d.setup.as_mut().unwrap().mode = verlet_core::probe::AttachMode::MemAp
        });
    }
    update(&mut ui, |d| d.setup.as_mut().unwrap().refresh(vec![]));
    assert_eq!(label(&mut ui, "scan-probes"), "Refresh");
    assert!(!ui.has(Find::key("manual")));
    assert!(ui.find(Find::key("submit-probe")).is_disabled);
    let dialog = Find::key("probe-setup");
    assert!(
        row_texts(&mut ui, dialog)
            .join("\n")
            .contains("No probe found")
    );
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_replay_lists_the_writes_that_the_recording_holds() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chassis-drive.mcap");
    let mut desk = chassis();
    let mut job = media::Job::start(desk.active(), path.clone()).unwrap();
    let mut ui = window(desk);
    ui.resize(WIDE.map(|n| n as f32));
    ui.settle();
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
        ui.resize(size.map(|n| n as f32));
        ui.settle();
        assert_eq!(label(&mut ui, "session-state"), "Replay");
        super::panel(&mut ui, Panel::Tuning);
        assert!(!ui.has(Find::key("param-apply")));
        for (i, at) in times.iter().enumerate() {
            click(&mut ui, format!("write-{i}"));
            assert_eq!(ui.read(|d| d.media.files[0].position(Instant::now())), *at);
        }
        let said = label(&mut ui, "write-0");
        assert!(said.contains("tuning.drive.kp 1.2 → 1.6"), "{said}");
        frame(&mut ui, "replay", size);
    }
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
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

    ui.update(|d, cx| {
        d.open_path(path, cx);
        cx.notify();
    });
    finish(&mut ui);
    ui.settle();
    ui.read(|d| {
        let setup = d.setup.as_ref().unwrap();
        assert!(setup.image.is_some() && setup.probes.is_empty() && !setup.scanned);
    });
    assert_eq!(label(&mut ui, "scan-probes"), "Find probes");
    let dialog = Find::key("probe-setup");
    let text = row_texts(&mut ui, dialog).join("\n");
    assert!(text.contains("Not searched yet") && !text.contains("No probe found"));
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_a_watch_button_appears_only_for_a_change() {
    let mut ui = window(chassis());
    let at = |ui: &mut Rendered, id: &str| {
        let at = NodeRef::capability(id.parse().unwrap());
        update(ui, |d| d.active().show(&at));
    };
    at(&mut ui, "tuning.drive.limit");
    assert_eq!(label(&mut ui, "watch"), "Watch");
    at(&mut ui, "drive.rr.current");
    assert!(!ui.has(Find::key("watch")));
    click(&mut ui, "rate");
    retype(&mut ui, "50");
    assert_eq!(label(&mut ui, "watch"), "Update watch");
    click(&mut ui, "watch");
    let rate = ui.read(|d| d.tabs[0].work.rows[1].options.rate_hz);
    assert_eq!(rate, 50);
    assert!(!ui.has(Find::key("watch")));
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_dialogs_share_the_edges_of_their_columns() {
    // A quiet button keeps its padding outside the column. See view::QUIET_INSET.
    const INSET: f32 = 13.;
    fn span(
        ui: &mut TestUi<Desk, impl rxui::render::text::TextEngine>,
        key: &'static str,
    ) -> [f32; 2] {
        let b = ui.find(Find::key(key)).rect;
        [b[0], b[0] + b[2]]
    }
    fn same(a: f32, b: f32) {
        assert!((a - b).abs() < 1., "{a} and {b}");
    }
    let mut ui = window(chassis());
    ui.resize(NARROW.map(|n| n as f32));
    ui.settle();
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
    ui.settle();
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
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_drag_signals_and_traces_between_plots() {
    use rxui::Modifiers;

    let mut ui = window(chassis());
    ui.resize(WIDE.map(|n| n as f32));
    ui.settle();
    let before = ui.read(|d| d.tabs[0].work.rows.len());
    let target = ui.read(|d| {
        let w = &d.tabs[0].work;
        w.signal_slot(&NodeRef::capability("drive.rr.target".parse().unwrap()))
            .unwrap()
    });
    let drag = |ui: &mut Rendered, key: String, chart: usize, copy: bool, cancel: bool| {
        ui.grab(Find::key(key));
        ui.window().set_modifiers(Modifiers {
            alt: copy,
            ..Default::default()
        });
        ui.drag_over(Find::key(format!("chart-{chart}")));
        let hint = ui.find(Find::key("trace-drop-preview")).text;
        if cancel {
            assert!(ui.window().cancel_drag());
        } else {
            ui.release();
        }
        ui.window().set_modifiers(Modifiers::default());
        ui.settle();
        assert!(!ui.has(Find::key("trace-drop-preview")));
        hint
    };
    let watch = format!("inspect-{target}");
    let trace = format!("trace-1-{target}");
    assert!(drag(&mut ui, watch, 1, false, false).contains("left"));
    assert!(ui.has(Find::key(trace.clone())));
    assert!(drag(&mut ui, trace.clone(), 2, true, false).contains("Copy to right"));
    assert!(ui.has(Find::key(trace.clone())));
    assert!(ui.has(Find::key(format!("trace-2-{target}"))));
    assert!(drag(&mut ui, trace.clone(), 3, false, false).contains("Move to right"));
    assert!(!ui.has(Find::key(trace.clone())));
    click(&mut ui, "undo-chart");
    assert!(ui.has(Find::key(trace)));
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
    let mut desk = demo_desk();
    let w = &mut desk.active().work;
    let speed = crate::browse::key(&w.nodes[w.rows[0].node].at);
    w.freeze();
    let mut ui = TestUi::new(desk, [1180., 780.]);
    ui.settle();
    let active = |ui: &mut TestUi<Desk>| {
        ui.settle();
        ui.read(|d| d.tabs[0].browse.selection.clone())
    };
    let b = ui.find(Find::key(speed.clone())).visible;
    let row = [b[0] + 72., b[1] + b[3] / 2.];
    for drag in [false, true] {
        // Start from the search field, which a press on a row must leave.
        ui.click(Find::key("search"));
        assert!(ui.find(Find::key("search")).has_focus);
        ui.window().pointer_moved(row);
        ui.window().pointer_pressed(PointerButton::Primary);
        ui.settle();
        if drag {
            ui.window().pointer_moved([row[0] + 9., row[1]]);
            ui.settle();
            assert!(ui.window().is_drag_source());
            ui.drag_to((ui.current(), row));
            ui.release();
            assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
        } else {
            ui.window().pointer_released(PointerButton::Primary);
        }
        ui.settle();
        assert_eq!(active(&mut ui), Some(speed.clone()));
        assert!(!ui.window().is_drag_source());
        for (key, moved) in [(Key::Down, true), (Key::Up, false)] {
            ui.key(key);
            assert_eq!(active(&mut ui) != Some(speed.clone()), moved);
        }
    }
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_drag_browser_fields_to_empty_watches_and_charts() {
    let mut desk = demo_desk();
    let w = &mut desk.active().work;
    let speed = crate::browse::key(&w.nodes[w.rows[0].node].at);
    let current = crate::browse::key(&w.nodes[w.rows[1].node].at);
    while let Some(row) = w.rows.last() {
        w.remove(row.node);
    }
    let mut ui = window(desk);
    let counts = |ui: &mut Rendered| {
        ui.read(|d| {
            let w = &d.tabs[0].work;
            (w.rows.len(), w.charts.list().len())
        })
    };
    let drag = |ui: &mut Rendered, from: String, to: &'static str, hint: &str| {
        let b = ui.find(Find::key(from)).rect;
        let start = [b[0] + 72., b[1] + b[3] / 2.];
        let end = ui.find(Find::key(to)).center();
        ui.window().pointer_moved(start);
        ui.window().pointer_pressed(PointerButton::Primary);
        ui.window().pointer_moved([start[0] + 3., start[1]]);
        ui.settle();
        assert!(!ui.window().is_drag_source());
        ui.window().pointer_moved([start[0] + 16., start[1]]);
        ui.settle();
        assert!(ui.window().is_drag_source());
        for p in [[end[0] - 4., end[1]], end] {
            ui.drag_to((ui.current(), p));
            assert_eq!(ui.find(Find::key("trace-drop-preview")).text, hint);
            assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
        }
        if hint != "Already watching" {
            frame(ui, to, [1180, 780]);
        }
        ui.release();
        ui.settle();
        assert!(!ui.window().is_drag_source());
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
    use crate::shell::FileDropEvent::{Cancelled, Dropped, Hovered};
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
    let send = |ui: &mut Rendered, event| {
        ui.update(|desk, cx| {
            desk.file_drop(&event, cx);
            cx.notify();
        });
        finish(ui);
        ui.settle();
    };
    send(&mut ui, Hovered);
    assert!(ui.has(Find::key("file-drop-hint")));
    send(&mut ui, Cancelled);
    assert!(!ui.has(Find::key("file-drop-hint")));
    send(&mut ui, Dropped(capture.clone()));
    assert_eq!(ui.read(|d| d.media.selected), Some(0));
    assert_eq!(ui.read(|d| d.tabs.len()), 1);

    update(&mut ui, |d| {
        d.setup = Some(Setup::for_connection(ConnectionPage::Swd))
    });
    send(&mut ui, Hovered);
    assert!(ui.has(Find::key("file-drop-hint")));
    send(&mut ui, Dropped(elf.clone()));
    assert!(!ui.has(Find::key("file-drop-hint")));
    let check_image = |ui: &mut Rendered| {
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
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}

/// Moves a panel beside another one, as a header drag does.
fn dock(
    ui: &mut TestUi<Desk, impl rxui::render::text::TextEngine>,
    panel: Panel,
    onto: Panel,
    side: rxui::Side,
    at: f32,
) {
    update(ui, |d| {
        d.change_panels(|dock| {
            dock.reset();
            split(dock, panel, onto, side, at);
            dock.show(panel);
        })
    });
    ui.settle();
}

fn split(dock: &mut crate::docking::Panels, panel: Panel, onto: Panel, side: rxui::Side, at: f32) {
    use rxui::controls::{DockNode, SplitPosition};
    fn insert(node: &mut DockNode, panel: Panel, onto: Panel, side: rxui::Side, at: f32) {
        match node {
            DockNode::Tabs { panels, .. } if panels.iter().any(|p| p == onto.key()) => {
                let p = DockNode::tabs([panel.key()]);
                let target = std::mem::take(node);
                let position = if at > 1. {
                    SplitPosition::Pixels(at)
                } else {
                    SplitPosition::Fraction(at)
                };
                *node = match side {
                    rxui::Side::Left => DockNode::row(position, p, target),
                    rxui::Side::Right => DockNode::row(position, target, p),
                    rxui::Side::Below => DockNode::column(position, target, p),
                    _ => unreachable!(),
                }
            }
            DockNode::Split { panes, .. } => {
                for pane in panes.iter_mut() {
                    insert(pane, panel, onto, side, at);
                }
            }
            _ => {}
        }
    }
    let mut layout = dock.layout();
    layout.retain(|key| key != panel.key());
    insert(&mut layout.main, panel, onto, side, at);
    dock.apply(dock.id(), &layout);
}

/// Left, top, right and bottom of an element, all of it on screen.
fn shown(
    ui: &mut TestUi<Desk, impl rxui::render::text::TextEngine>,
    key: impl std::hash::Hash + std::fmt::Debug,
) -> [f32; 4] {
    let e = ui.find(Find::key(&key));
    let (b, c) = (e.rect, e.visible);
    assert!(
        b[0] >= c[0] - 0.5
            && b[1] >= c[1] - 0.5
            && b[0] + b[2] <= c[0] + c[2] + 0.5
            && b[1] + b[3] <= c[1] + c[3] + 0.5,
        "{key:?}: {b:?} in {c:?}"
    );
    [b[0], b[1], b[0] + b[2], b[1] + b[3]]
}
#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_watches_keep_every_column_in_a_pane_of_any_width() {
    let mut ui = window(chassis());
    ui.resize([1920, 1080].map(|n| n as f32));
    let node = ui.read(|d| d.tabs[0].work.rows[1].node);
    for (width, lines) in [(212., 2), (300., 2), (438., 2), (442., 1), (1300., 1)] {
        dock(
            &mut ui,
            Panel::Watches,
            Panel::Analysis,
            rxui::Side::Left,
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
                ui.find_all(Find::text(text))
                    .into_iter()
                    .find(|e| e.rect[1] < name[1])
                    .expect(text)
                    .rect
            };
            let trend = heading("Trend");
            assert!((trend[0] + trend[2] + 6. - latest[0]).abs() < 1., "{width}");
            assert!((heading("Latest")[0] - latest[0]).abs() < 1., "{width}");
            assert!((heading("State")[0] - state[0]).abs() < 1., "{width}");
        }
    }
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_chart_toolbar_stays_whole_in_the_smallest_window() {
    let mut ui = window(chassis());
    // The captions leave before a control does.
    for size in [[760, 560], [820, 560], [885, 560], [940, 560], NARROW, WIDE] {
        ui.resize(size.map(|n| n as f32));
        ui.settle();
        frame(&mut ui, "toolbar", size);
        if cfg!(feature = "experimental-model") {
            shown(&mut ui, "page-model");
        }
        for key in [
            "page-charts",
            "freeze",
            "measure",
            "undo-chart",
            "add-chart",
        ] {
            shown(&mut ui, key);
        }
        let measure = ui.find(Find::key("measure"));
        assert_eq!(measure.name, "Measure", "{size:?}");
        click(&mut ui, "measure");
        assert_eq!(ui.find(Find::key("measure")).name, "Done");
        shown(&mut ui, "add-chart");
        click(&mut ui, "measure");
        assert!(ui.read(|d| d.tabs[0].work.charts.selection.is_none()));
        click(&mut ui, "freeze");
        if ui.read(|d| d.tabs[0].work.frozen) {
            click(&mut ui, "freeze");
        }
    }
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_short_or_narrow_tuning_reaches_its_controls() {
    let mut ui = window(chassis());
    ui.resize(WIDE.map(|n| n as f32));
    ui.settle();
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
        rxui::Side::Left,
        212.,
    );
    let discard = shown(&mut ui, "discard-drafts");
    let review = shown(&mut ui, "review-drafts");
    assert_eq!(discard[1], review[1]);
    let text = ui.find("2 drafts").rect;
    assert!(text[3] < 20., "one line: {text:?}");

    // A pane too short for the editor scrolls to it.
    dock(
        &mut ui,
        Panel::Tuning,
        Panel::Analysis,
        rxui::Side::Below,
        0.8,
    );
    for sets in [false, true] {
        if sets {
            click(&mut ui, "parameter-sets");
        }
        let key = if sets { "sets-page" } else { "tuning" };
        let pane = ui.find(Find::key(key));
        let (b, c) = (pane.rect, pane.visible);
        assert!(b[3] > c[3], "{b:?} in {c:?}");
        let over = [c[0] + c[2] / 2., c[1] + 4.];
        ui.window().pointer_moved(over);
        ui.window().wheel([0., 2000.]);
        ui.window().end_wheel();
        ui.settle();
        let end = ui.find(Find::key(key)).rect;
        assert!((end[1] + end[3] - c[1] - c[3]).abs() < 1., "{end:?}");
        if !sets {
            shown(&mut ui, "param-apply");
            shown(&mut ui, "review-drafts");
            ui.window().pointer_moved(over);
            ui.window().wheel([0., -2000.]);
            ui.window().end_wheel();
            ui.settle();
        }
    }
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_many_tabs_leave_the_rest_of_the_bar_in_the_window() {
    let mut ui = window(chassis());
    ui.resize(NARROW.map(|n| n as f32));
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
        ui.settle();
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
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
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
        ui.resize(NARROW.map(|n| n as f32));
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
        assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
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
    ui.resize(WIDE.map(|n| n as f32));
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
        rxui::Side::Left,
        212.,
    );
    let toggle = shown(&mut ui, "toggle-browser");
    let filter = shown(&mut ui, "browser-filter");
    let search = shown(&mut ui, "search");
    assert_eq!(shown(&mut ui, "details-toggle")[2], filter[2]);
    // Watches takes the lower half here, so the details start closed.
    assert!(!ui.has(Find::key("copy-reference")));
    click(&mut ui, "details-toggle");
    shown(&mut ui, "copy-reference");
    click(&mut ui, "browser-filter");
    shown(&mut ui, "show-symbols");
    click(&mut ui, "browser-filter");
    update(&mut ui, Desk::browse_symbols);
    finish(&mut ui);
    ui.settle();
    assert_eq!(shown(&mut ui, "toggle-browser"), toggle);
    let find = shown(&mut ui, "find-field");
    assert_eq!([find[0], find[2]], [search[0], filter[2]]);
    // The panel clips. A focus ring is drawn outside the field.
    let clip = ui.find((Role::TabPanel, "Browser")).visible;
    assert!(clip[0] <= find[0] - 4. && clip[0] + clip[2] >= find[2] + 4.);
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_oversized_dock_scrolls_to_the_last_panel() {
    let mut ui = window(chassis());
    ui.resize(NARROW.map(|n| n as f32));
    update(&mut ui, |d| {
        d.change_panels(|dock| {
            dock.set_console(true, false);
            for panel in [Panel::Tuning, Panel::Watches, Panel::Console] {
                split(dock, panel, Panel::Analysis, rxui::Side::Right, 0.5);
            }
        })
    });
    ui.settle();
    // Tuning is the last column. Its right side starts past the window.
    let pane = ui.find(Find::key("tuning"));
    let (before, clip) = (pane.rect, pane.visible);
    assert!(before[0] + before[2] > clip[0] + clip[2] + 100.);
    ui.window().pointer_moved([480., 95.]);
    ui.window().wheel([2000., 0.]);
    ui.window().end_wheel();
    ui.settle();
    let after = shown(&mut ui, "tuning");
    assert!(before[0] - after[0] > 100., "{after:?}");
    // The panel accepts clicks at its new position.
    shown(&mut ui, "tune-0");
    click(&mut ui, "tune-0");
    shown(&mut ui, "param-card");
    ui.resize([1440, 900].map(|n| n as f32));
    ui.settle();
    // Both ends now fit without scrolling.
    shown(&mut ui, "search");
    shown(&mut ui, "tuning");
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}

#[test]
fn samples_preserve_draft_selection_composition_and_undo() {
    let mut ui = window(chassis());
    ui.resize(WIDE.map(|n| n as f32));
    let i = draft(&mut ui, "tuning.drive.kp", "1.6");
    ui.key(Key::Left.with_shift());
    let selection = ui.selected_range().unwrap();
    assert!(!selection.is_empty());
    let sample = |ui: &mut Rendered| {
        ui.update(|d, _| {
            d.refresh();
            d.readings.update(|n| *n += 1);
        })
    };
    sample(&mut ui);
    assert_eq!(ui.selected_range(), Some(selection));
    ui.compose("7");
    sample(&mut ui);
    ui.commit("8");
    let text = |ui: &Rendered| ui.read(|d| d.tabs[0].parameters.rows[i].draft[0].clone());
    assert_eq!(text(&ui), "1.8");
    ui.key(Key::Char('z').with_command());
    assert_eq!(text(&ui), "1.6");
    assert_eq!(active(&mut ui, i), "1.2");
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}

#[test]
fn delayed_read_respects_focus_row_and_tab_changes() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use verlet_core::{
        Capability, Descriptor, MockHandlers, MockTarget, Operation, Role, ScalarType, Signature,
    };
    for action in ["stay", "search", "row", "tab", "close", "inside", "return"] {
        let waiting = Arc::new(AtomicBool::new(true));
        let mut target = MockTarget::new("slow".parse().unwrap());
        for id in ["gain", "limit"] {
            let ty = Descriptor::scalar(ScalarType::U64);
            let gate = waiting.clone();
            target
                .add_capability(
                    Capability::new(
                        id.parse().unwrap(),
                        vec![Role::Parameter],
                        vec![Signature::Read(ty.clone()), Signature::Write(ty)],
                    ),
                    &[Operation::Read, Operation::Write],
                    MockHandlers::default()
                        .sample(move |_| {
                            let start = Instant::now();
                            while gate.load(Ordering::Acquire)
                                && start.elapsed() < Duration::from_secs(3)
                            {
                                std::thread::sleep(Duration::from_millis(2));
                            }
                            Ok(Value::U64(4))
                        })
                        .write(|_| panic!("reading never writes")),
                )
                .unwrap();
        }
        let runtime = Arc::new(Runtime::new());
        let session = super::browse::open(&runtime, target);
        let mut desk = Desk::new(runtime, Pump::new(|| true).unwrap(), None).unwrap();
        desk.tabs.push(Tab::from_workspace(
            Workspace::empty(session.clone()).unwrap(),
        ));
        desk.tabs
            .push(Tab::from_workspace(Workspace::empty(session).unwrap()));
        let mut ui = window(desk);
        ui.resize(WIDE.map(|n| n as f32));
        panel(&mut ui, Panel::Tuning);
        ui.click(Find::key("tune-0"));
        assert!(ui.read(|d| d.tabs[0].parameters.rows[0].busy()));
        for button in ["param-apply", "param-refresh"] {
            assert!(ui.find(Find::key(button)).is_disabled, "{button}");
        }
        match action {
            "search" => ui.click(Find::key("tuning-search")),
            "row" => ui.click(Find::key("tune-1")),
            "tab" => ui.click(Find::key("live-1")),
            "inside" => {
                ui.key(Key::Tab);
                assert!(ui.find(Find::key("param-close")).has_focus);
            }
            "return" => {
                ui.click(Find::key("live-1"));
                ui.click(Find::key("live-0"));
                ui.click(Find::key("tuning-search"));
            }
            "close" => ui.click(Find::key("param-close")),
            _ => {}
        }
        waiting.store(false, Ordering::Release);
        finish(&mut ui);
        match action {
            "inside" => assert!(ui.find(Find::key("param-close")).has_focus),
            "stay" => assert!(ui.find(Find::key("param-0-0")).has_focus),
            "row" => assert!(ui.find(Find::key("param-1-0")).has_focus),
            "tab" => {
                assert_eq!(ui.read(|d| d.current), 1);
                assert!(!ui.has(Find::key("param-card")));
            }
            _ => assert!(ui.find(Find::key("tuning-search")).has_focus, "{action}"),
        }
        assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
    }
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
