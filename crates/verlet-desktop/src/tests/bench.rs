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
fn chassis() -> Desk {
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

fn click(ui: &mut TestUi<Desk>, key: impl Into<rxui::Key>) {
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
        // The width reaches the dock one frame later.
        ui.render().unwrap();
        assert_eq!(label(&mut ui, "session-state"), "Live");
        assert!(visible(&mut ui, Panel::Analysis));
        assert_eq!(visible(&mut ui, Panel::Browser), size == WIDE);
        assert!(visible(&mut ui, Panel::Tuning));
        let to = if size == WIDE { "1.6" } else { "1.8" };
        let kp = draft(&mut ui, "tuning.drive.kp", to);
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
