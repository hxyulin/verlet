//! The one-row bar, the shared chart strip and the flat Browser, in the
//! windows that the layout has to fit.
use super::bench::click;
use super::*;
use rxui::{KeyboardKey, PointerEvent};

const SIZES: [[u32; 2]; 3] = [[760, 560], [960, 660], [1440, 900]];

/// Where the chart strip starts. The experimental Model page needs more width
/// than the smallest window has beside the Analysis tab.
fn strip_top(size: [u32; 2]) -> f32 {
    if cfg!(feature = "experimental-model") && size[0] == 760 {
        76.
    } else {
        40.
    }
}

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

fn sized(graphics: &GraphicsContext, desk: Desk, size: [u32; 2]) -> TestUi<Desk> {
    let mut ui = TestUi::new(graphics, size, desk).unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.parts().1.set_theme(crate::view::themes().dark).unwrap();
    ui.render().unwrap();
    ui
}

fn bounds(ui: &mut TestUi<Desk>, key: impl Into<rxui::Key>) -> Option<rxui::Bounds> {
    ui.element(key).unwrap().map(|e| e.bounds)
}

fn plotted(ui: &mut TestUi<Desk>, id: &str) -> bool {
    ui.read(|d| {
        let work = &d.tabs[0].work;
        let at = NodeRef::capability(id.parse().unwrap());
        work.signal_slot(&at)
            .is_some_and(|slot| work.charts.visible(crate::charts::SignalId::Raw(slot)))
    })
}

/// The middle of a dock tab.
fn dock_tab(ui: &TestUi<Desk>, title: &str) -> [f32; 2] {
    let id = ui
        .ui()
        .semantics()
        .find(|n| n.role == rxui::SemanticRole::Tab && n.label == Some(title))
        .unwrap()
        .id;
    let b = ui.ui().element(id).unwrap().bounds;
    [b.x + b.width / 2., b.y + b.height / 2.]
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_one_bar_and_one_strip_sit_above_the_charts() {
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    for size in SIZES {
        let mut ui = sized(&graphics, wheels(), size);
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
        let bar = bounds(&mut ui, "session-bar").unwrap();
        assert_eq!([bar.y, bar.height, bar.width], [0., 40., w], "{size:?}");
        let strip = bounds(&mut ui, "chart-toolbar").unwrap();
        assert_eq!([strip.y, strip.height], [strip_top(size), 36.], "{size:?}");
        assert!(bounds(&mut ui, "chart-stack").unwrap().y >= strip.y + 36.);

        // Below 1024 points one menu holds the entries that the bar drops.
        let narrow = size[0] < 1024;
        assert_eq!(bounds(&mut ui, "more-menu").is_some(), narrow);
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
            let b = bounds(&mut ui, key).unwrap_or_else(|| panic!("no {key} at {size:?}"));
            assert!(
                b.x >= 0. && b.y >= 0. && b.x + b.width <= w && b.y + b.height <= h,
                "{key} leaves {size:?}: {b:?}"
            );
        }
        if narrow {
            click(&mut ui, "more-menu");
            for key in ["workspace", "share", "settings"] {
                assert!(bounds(&mut ui, key).is_some(), "{key}");
            }
            key(&mut ui, KeyboardKey::Escape);
        }

        // An error without room in the bar takes its own row and gives it back.
        let root = ui.entity().clone();
        ui.runtime()
            .update(|cx| root.update(cx, |d, _| d.error = Some("Cannot write the file".into())));
        frame(&mut ui, "balanced-error", size);
        // The compact bar has room for it at 960 points.
        let row = size[0] < 960;
        assert_eq!(bounds(&mut ui, "session-row").is_some(), row, "{size:?}");
        assert_eq!(bounds(&mut ui, "session-bar").unwrap().height, 40.);
        assert_eq!(bounds(&mut ui, "error").unwrap().y >= 40., row);
        let top = strip.y + if row { 36. } else { 0. };
        assert_eq!(bounds(&mut ui, "chart-toolbar").unwrap().y, top);
        click(&mut ui, "dismiss-error");
        assert_eq!(bounds(&mut ui, "chart-toolbar").unwrap().y, strip.y);
    }
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_the_least_window_keeps_sharing_recording_and_errors_in_view() {
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let size = [960, 660];
    let dir = tempfile::tempdir().unwrap();
    let mut desk = wheels();
    desk.inspect_wake = Some(Arc::new(|| {}));
    let mut ui = sized(&graphics, desk, size);
    let inside = |ui: &mut TestUi<Desk>, key: &'static str| {
        let b = bounds(ui, key).unwrap_or_else(|| panic!("no {key}"));
        assert!(
            b.width > 0. && b.x >= 0. && b.x + b.width <= 960.,
            "{key}: {b:?}"
        );
    };
    assert!(bounds(&mut ui, "share").is_none());
    inside(&mut ui, "record");
    click(&mut ui, "more-menu");
    click(&mut ui, "share");
    click(&mut ui, "share-desktop");
    click(&mut ui, "cancel-workspace");
    assert!(ui.read(|d| d.inspection.is_some()));

    let root = ui.entity().clone();
    let path = dir.path().join("compact.mcap");
    ui.runtime().update(|cx| {
        root.update(cx, |d, _| {
            d.media.job = Some(crate::media::Job::start(&d.tabs[0], path).unwrap());
            d.error = Some("Cannot write the file".into());
        })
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
    assert!(bounds(&mut ui, "workspace").is_some());
    // The button that holds the menu leaves a wider window, and the menu with it.
    ui.resize([1440, 900]);
    ui.render().unwrap();
    ui.render().unwrap();
    assert!(bounds(&mut ui, "more-menu").is_none());
    assert!(ui.read(|d| d.menu.is_none()));
    click(&mut ui, "stop-record");
    ui.runtime()
        .update(|cx| root.update(cx, |d, _| d.media.job.take().unwrap().join().unwrap()));
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_the_analysis_tab_still_drags_beside_its_tools() {
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    for size in SIZES {
        let mut ui = sized(&graphics, wheels(), size);
        ui.runtime().set_reduce_motion(true);
        let from = dock_tab(&ui, "Analysis");
        let strip = bounds(&mut ui, "chart-toolbar").unwrap();
        assert_eq!(strip.y, strip_top(size), "{size:?}");
        let to = dock_tab(&ui, "Watches");
        ui.pointer(PointerEvent::Pressed(from)).unwrap();
        ui.pointer(PointerEvent::Moved([from[0], from[1] + 40.]))
            .unwrap();
        assert!(ui.ui().dock_drag().is_some(), "{size:?}");
        ui.pointer(PointerEvent::Moved(to)).unwrap();
        ui.pointer(PointerEvent::Released(to)).unwrap();
        ui.render().unwrap();

        // Beside another tab the tools take the row below.
        let header = dock_tab(&ui, "Watches")[1];
        assert_eq!(dock_tab(&ui, "Analysis")[1], header, "{size:?}");
        assert_eq!(bounds(&mut ui, "chart-toolbar").unwrap().y, 76.);
        click(&mut ui, "panels-menu");
        click(&mut ui, "reset-panels");
        assert_eq!(bounds(&mut ui, "chart-toolbar").unwrap().y, strip.y);
    }
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_browser_is_flat_and_plots_from_the_row() {
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    for size in SIZES {
        let mut ui = sized(&graphics, wheels(), size);
        let at = |id: &str| crate::browse::key(&NodeRef::capability(id.parse().unwrap()));
        let group = |path: &str| crate::browse::key(&NodeRef::Group(path.into()));

        // Details start closed in a short panel. Plot stays in both.
        let open = size[0] > 760;
        assert_eq!(bounds(&mut ui, "read").is_some(), open, "{size:?}");
        click(&mut ui, "details-toggle");
        assert_eq!(bounds(&mut ui, "read").is_some(), !open);
        assert!(bounds(&mut ui, "plot-to").is_some());
        if !open {
            frame(&mut ui, "balanced-details", size);
        }
        click(&mut ui, "details-toggle");

        // The gutter plots a row, and Space does the same for the selected row.
        let row = bounds(&mut ui, at("drive.rr.temperature")).unwrap();
        assert_eq!(row.height, 25.);
        assert!(!plotted(&mut ui, "drive.rr.temperature"));
        let gutter = [row.x + 13. + 8., row.y + row.height / 2.];
        ui.pointer(PointerEvent::Pressed(gutter)).unwrap();
        ui.pointer(PointerEvent::Released(gutter)).unwrap();
        ui.render().unwrap();
        assert!(plotted(&mut ui, "drive.rr.temperature"), "{size:?}");
        click(&mut ui, at("drive.rr.temperature"));
        key(&mut ui, KeyboardKey::Space);
        ui.render().unwrap();
        assert!(!plotted(&mut ui, "drive.rr.temperature"), "{size:?}");

        // One heading per path folds its rows.
        let heading = bounds(&mut ui, group("drive.rr")).unwrap();
        assert!([28., 34.].contains(&heading.height), "{heading:?}");
        click(&mut ui, group("drive.rr"));
        assert!(bounds(&mut ui, at("drive.rr.measured")).is_none());

        // A search lists every match without headings, folded or not.
        click(&mut ui, "search");
        ui.text_input(rxui::TextInputEvent::Insert("measured".into()))
            .unwrap();
        frame(&mut ui, "balanced-search", size);
        let first = bounds(&mut ui, at("drive.fl.measured")).unwrap();
        for (i, wheel) in ["fl", "fr", "rl", "rr"].into_iter().enumerate() {
            let row = bounds(&mut ui, at(&format!("drive.{wheel}.measured"))).unwrap();
            assert_eq!(row.y, first.y + 25. * i as f32);
        }
        assert!(bounds(&mut ui, group("drive.fl")).is_none());

        // Clearing it brings the fold back.
        key(&mut ui, KeyboardKey::Escape);
        ui.render().unwrap();
        assert!(bounds(&mut ui, group("drive.rr")).is_some(), "{size:?}");
        assert!(bounds(&mut ui, at("drive.rr.measured")).is_none());
    }
}
