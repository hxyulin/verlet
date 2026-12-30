//! The one-row bar, the shared chart strip and the flat Browser, in the
//! windows that the layout has to fit.

use super::*;
fn click(ui: &mut TestUi<Desk, rxui::render::engine::Engine>, key: impl std::hash::Hash) {
    ui.click(Find::key(key));
}

const SIZES: [[u32; 2]; 3] = [[760, 560], [960, 660], [1440, 900]];

// The toolbar shares the tab strip immediately below the session bar.
const STRIP_TOP: f32 = 40.;

/// Four wheels with the same signals, and one long path.
fn wheels() -> Desk {
    let mut text = String::from("[target]\nid = \"chassis\"\nchip = \"STM32H723VG\"\n");
    let mut signal = |id: &str, unit: &str| {
        text.push_str(&format!(
            "[[signals]]\nid = \"{id}\"\ntype = \"f32\"\nunit = \"{unit}\"\nsource = {{ sine = {{ frequency = 0.5, amplitude = 24 }} }}\n"
        ));
    };
    for wheel in ["fl", "fr", "rl", "rr"] {
        for (name, unit) in [
            ("measured", "rad/s"),
            ("target", "rad/s"),
            ("current", "A"),
            ("temperature", "°C"),
        ] {
            signal(&format!("drive.{wheel}.{name}"), unit);
        }
    }
    signal("chassis.steering.front_left_module.angle", "rad");
    let runtime = Arc::new(Runtime::new());
    let target = verlet_core::mock_profile::target(&text).unwrap();
    let session = super::browse::open(&runtime, target);
    let mut desk = Desk::new(runtime, Pump::new(|| true).unwrap(), None).unwrap();
    desk.tabs
        .push(Tab::from_workspace(Workspace::empty(session).unwrap()));
    for (id, plot) in [
        ("drive.rl.measured", false),
        ("drive.rr.measured", true),
        ("drive.rr.current", true),
        ("drive.rr.temperature", false),
    ] {
        desk.active()
            .show(&NodeRef::capability(id.parse().unwrap()));
        let index = desk.active().selected.unwrap();
        desk.watch(index, plot);
    }
    until(&mut desk, |w| {
        w.rows.iter().all(|r| r.live.events.len() > 100)
    });
    desk
}

fn sized(desk: Desk, size: [u32; 2]) -> TestUi<Desk, rxui::render::engine::Engine> {
    let mut ui = rendered(desk, size.map(|n| n as f32));
    ui.window().set_theme(crate::view::themes().dark().clone());
    ui.settle();
    ui
}
fn bounds(
    ui: &TestUi<Desk, rxui::render::engine::Engine>,
    key: impl std::hash::Hash,
) -> Option<[f32; 4]> {
    ui.find_all(Find::key(key)).first().map(|e| e.rect)
}
fn plotted(ui: &mut TestUi<Desk, rxui::render::engine::Engine>, id: &str) -> bool {
    ui.read(|d| {
        let work = &d.tabs[0].work;
        let at = NodeRef::capability(id.parse().unwrap());
        work.signal_slot(&at)
            .is_some_and(|slot| work.charts.visible(crate::charts::SignalId::Raw(slot)))
    })
}

/// The top edge of a dock tab.
fn dock_tab(ui: &TestUi<Desk, rxui::render::engine::Engine>, title: &str) -> f32 {
    ui.find((Role::Tab, title)).rect[1]
}
#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_one_bar_and_one_strip_sit_above_the_charts() {
    for size in SIZES {
        let mut ui = sized(wheels(), size);
        assert!(!ui.read(|d| {
            d.tabs[0]
                .work
                .charts
                .document
                .dock
                .has(crate::docking::Panel::Tuning)
        }));
        frame(&mut ui, "balanced", size);
        let [w, h] = size.map(|v| v as f32);
        let bar = bounds(&ui, "session-bar").unwrap();
        assert_eq!([bar[1], bar[3], bar[2]], [0., 40., w], "{size:?}");
        let strip = bounds(&ui, "chart-toolbar").unwrap();
        assert_eq!([strip[1], strip[3]], [STRIP_TOP, 36.], "{size:?}");
        assert!(bounds(&ui, "chart-stack").unwrap()[1] >= strip[1] + 36.);

        // Below 1024 points one menu holds the entries that the bar drops.
        let narrow = size[0] < 1024;
        assert_eq!(bounds(&ui, "more-menu").is_some(), narrow);
        let mut keys = vec![
            "toggle-browser",
            "live-0",
            "close",
            "open-menu",
            "board-menu",
            "panels-menu",
            "record",
            "page-charts",
            "page-states",
            "freeze",
            "measure",
            "add-chart",
            "search",
            "browser-filter",
            "details-toggle",
            "plot-to",
        ];
        if narrow {
            keys.push("more-menu");
        } else {
            keys.extend(["workspace", "share", "settings"]);
        }
        for key in keys {
            let b = bounds(&ui, key).unwrap_or_else(|| panic!("no {key} at {size:?}"));
            assert!(
                b[0] >= 0. && b[1] >= 0. && b[0] + b[2] <= w && b[1] + b[3] <= h,
                "{key} leaves {size:?}: {b:?}"
            );
        }
        if narrow {
            click(&mut ui, "more-menu");
            for key in ["workspace", "share", "settings"] {
                assert!(bounds(&ui, key).is_some(), "{key}");
            }
            key(&mut ui, Key::Escape);
        }

        // An error without room in the bar takes its own row and gives it back.

        ui.update(|d, cx| {
            d.error = Some("Cannot write the file".into());
            cx.notify();
        });
        frame(&mut ui, "balanced-error", size);
        // The compact bar has room for it at 960 points.
        let row = size[0] < 960;
        assert_eq!(bounds(&ui, "session-row").is_some(), row, "{size:?}");
        assert_eq!(bounds(&ui, "session-bar").unwrap()[3], 40.);
        assert_eq!(bounds(&ui, "error").unwrap()[1] >= 40., row);
        let top = strip[1] + if row { 36. } else { 0. };
        assert_eq!(bounds(&ui, "chart-toolbar").unwrap()[1], top);
        click(&mut ui, "dismiss-error");
        assert_eq!(bounds(&ui, "chart-toolbar").unwrap()[1], strip[1]);
    }
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_the_least_window_keeps_sharing_recording_and_errors_in_view() {
    let size = [960, 660];
    let dir = tempfile::tempdir().unwrap();
    let mut desk = wheels();
    desk.inspect_wake = Some(Arc::new(|| {}));
    let mut ui = sized(desk, size);
    let inside = |ui: &mut TestUi<Desk, rxui::render::engine::Engine>, key: &'static str| {
        let b = bounds(ui, key).unwrap_or_else(|| panic!("no {key}"));
        assert!(
            b[2] > 0. && b[0] >= 0. && b[0] + b[2] <= 960.,
            "{key}: {b:?}"
        );
    };
    assert!(bounds(&ui, "share").is_none());
    inside(&mut ui, "record");
    click(&mut ui, "more-menu");
    click(&mut ui, "share");
    click(&mut ui, "share-desktop");
    click(&mut ui, "cancel-workspace");
    assert!(ui.read(|d| d.inspection.is_some()));

    let path = dir.path().join("compact.mcap");
    ui.update(|d, cx| {
        d.media.job = Some(crate::media::Job::start(&d.tabs[0], path).unwrap());
        d.error = Some("Cannot write the file".into());
        cx.notify();
    });
    frame(&mut ui, "balanced-compact", size);
    for key in [
        "share",
        "stop-record",
        "error",
        "dismiss-error",
        "more-menu",
    ] {
        inside(&mut ui, key);
    }
    // The bar shows Sharing, so the menu does not repeat it.
    click(&mut ui, "more-menu");
    assert!(bounds(&ui, "workspace").is_some());
    // The button that holds the menu leaves a wider window, and the menu with it.
    ui.resize([1440., 900.]);
    ui.settle();
    ui.settle();
    assert!(bounds(&ui, "more-menu").is_none());
    assert!(ui.read(|d| d.menu.is_none()));
    click(&mut ui, "stop-record");
    ui.update(|d, _| d.media.job.take().unwrap().join().unwrap());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_the_analysis_tab_still_drags_beside_its_tools() {
    for size in SIZES {
        let mut ui = sized(wheels(), size);
        ui.set_system(rxui::SystemState {
            reduce_motion: true,
            ..Default::default()
        });
        let strip = bounds(&ui, "chart-toolbar").unwrap();
        assert_eq!(strip[1], STRIP_TOP, "{size:?}");
        ui.grab((Role::Tab, "Analysis"));
        assert!(ui.window().is_drag_source(), "{size:?}");
        ui.drag_over((Role::Tab, "Watches"));
        assert!(ui.release());
        // Moving beside another tab keeps the toolbar in the same strip.
        let header = dock_tab(&ui, "Watches");
        frame(&mut ui, "docked-tabs", size);
        assert_eq!(dock_tab(&ui, "Analysis"), header, "{size:?}");
        assert_eq!(bounds(&ui, "chart-toolbar").unwrap()[1], header);
        for viewport in [size, [960, 660], size] {
            ui.resize(viewport.map(|n| n as f32));
            ui.settle();
            for name in ["Analysis", "Watches"] {
                let tab = ui.find((Role::Tab, name));
                assert_eq!(tab.rect, tab.visible, "{viewport:?} {name}");
            }
            for (key, name) in [
                ("page-charts", "Charts"),
                ("page-states", "States"),
                ("page-model", "Model"),
            ] {
                if name != "Model" || cfg!(feature = "experimental-model") {
                    assert_eq!(ui.find(Find::key(key)).name, name);
                }
            }
            for key in [
                "time-window",
                "freeze",
                "measure",
                "undo-chart",
                "add-chart",
            ] {
                let control = ui.find(Find::key(key));
                assert!(
                    (control.rect[2] - control.visible[2]).abs() < 0.5,
                    "{viewport:?} {key}"
                );
            }
        }
        ui.click((Role::Tab, "Watches"));
        assert!(bounds(&ui, "chart-toolbar").is_none());
        ui.click((Role::Tab, "Analysis"));
        assert_eq!(bounds(&ui, "chart-toolbar").unwrap()[1], header);
        click(&mut ui, "panels-menu");
        click(&mut ui, "reset-panels");
        assert_eq!(bounds(&ui, "chart-toolbar").unwrap()[1], strip[1]);
    }
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_browser_is_flat_and_plots_from_the_row() {
    for size in SIZES {
        let mut ui = sized(wheels(), size);
        let at = |id: &str| crate::browse::key(&NodeRef::capability(id.parse().unwrap()));
        let group = |path: &str| crate::browse::key(&NodeRef::Group(path.into()));

        // Details start closed in a short panel. Plot stays in both.
        let open = size[0] > 760;
        assert_eq!(bounds(&ui, "read").is_some(), open, "{size:?}");
        click(&mut ui, "details-toggle");
        assert_eq!(bounds(&ui, "read").is_some(), !open);
        assert!(bounds(&ui, "plot-to").is_some());
        if !open {
            frame(&mut ui, "balanced-details", size);
        }
        click(&mut ui, "details-toggle");

        // The gutter plots a row, and Space does the same for the selected row.
        let row = bounds(&ui, at("drive.rr.temperature")).unwrap();
        assert_eq!(row[3], 25.);
        assert!(!plotted(&mut ui, "drive.rr.temperature"));
        let gutter = [row[0] + 13. + 8., row[1] + row[3] / 2.];
        ui.click_at(gutter);
        assert!(plotted(&mut ui, "drive.rr.temperature"), "{size:?}");
        click(&mut ui, at("drive.rr.temperature"));
        key(&mut ui, Key::Char(' '));
        ui.settle();
        assert!(!plotted(&mut ui, "drive.rr.temperature"), "{size:?}");

        // One heading per path folds its rows.
        let heading = bounds(&ui, group("drive.rr")).unwrap();
        assert!([28., 34.].contains(&heading[3]), "{heading:?}");
        click(&mut ui, group("drive.rr"));
        assert!(bounds(&ui, at("drive.rr.measured")).is_none());

        // A search lists every match without headings, folded or not.
        click(&mut ui, "search");
        ui.write("measured");
        frame(&mut ui, "balanced-search", size);
        let first = bounds(&ui, at("drive.fl.measured")).unwrap();
        for (i, wheel) in ["fl", "fr", "rl", "rr"].into_iter().enumerate() {
            let row = bounds(&ui, at(&format!("drive.{wheel}.measured"))).unwrap();
            assert_eq!(row[1], first[1] + 25. * i as f32);
        }
        assert!(bounds(&ui, group("drive.fl")).is_none());

        // Clearing it brings the fold back.
        key(&mut ui, Key::Escape);
        ui.settle();
        assert!(bounds(&ui, group("drive.rr")).is_some(), "{size:?}");
        assert!(bounds(&ui, at("drive.rr.measured")).is_none());
    }
}
