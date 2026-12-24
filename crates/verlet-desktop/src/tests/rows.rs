//! Chart rows driven by the pointer and keyboard in the real window.
use super::*;
use crate::charts::{ChartId, Edit};
use rxui::{Bounds, KeyboardKey, Modifiers, PointerButton, PointerEvent};

fn window(size: [u32; 2]) -> TestUi<Desk> {
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut desk = demo_desk();
    until(&mut desk, |w| {
        w.rows.iter().all(|r| r.live.events.len() > 20)
    });
    // Freeze so that no sample changes the layout during a gesture.
    desk.active().work.freeze();
    let mut ui = TestUi::new(&graphics, size, desk).unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.runtime().set_reduce_motion(true);
    ui.render().unwrap();
    ui
}

fn bounds(ui: &mut TestUi<Desk>, key: &str) -> Bounds {
    ui.element(key.to_owned())
        .unwrap()
        .unwrap_or_else(|| panic!("no {key}"))
        .bounds
}

fn at(b: Bounds, x: f32, y: f32) -> [f32; 2] {
    [b.x + b.width * x, b.y + b.height * y]
}

fn rows(ui: &mut TestUi<Desk>) -> Vec<Vec<usize>> {
    ui.read(|d| {
        d.tabs[0]
            .work
            .charts
            .layout()
            .rows()
            .iter()
            .map(|row| row.iter().map(|c| c.id.0).collect())
            .collect()
    })
}

fn double_click(ui: &mut TestUi<Desk>, position: [f32; 2]) {
    ui.prepare().unwrap();
    let (runtime, window, painter) = ui.parts();
    for clicks in [1, 2] {
        for event in [
            PointerEvent::Down {
                position,
                button: PointerButton::Primary,
                modifiers: Modifiers::default(),
            },
            PointerEvent::Up {
                position,
                button: PointerButton::Primary,
                modifiers: Modifiers::default(),
            },
        ] {
            window
                .pointer_with_text_clicks(runtime, event, painter, false, clicks)
                .unwrap();
        }
    }
    ui.prepare().unwrap();
}

fn drop_title(ui: &mut TestUi<Desk>, chart: usize, target: usize, x: f32, y: f32) {
    let from = at(bounds(ui, &format!("title-{chart}")), 0.5, 0.5);
    let to = at(bounds(ui, &format!("chart-row-{target}")), x, y);
    ui.pointer(PointerEvent::Pressed(from)).unwrap();
    ui.pointer(PointerEvent::Moved([from[0] + 9., from[1]]))
        .unwrap();
    ui.pointer(PointerEvent::Moved(to)).unwrap();
    assert!(ui.element("drop-preview").unwrap().is_some());
    ui.pointer(PointerEvent::Released(to)).unwrap();
    ui.prepare().unwrap();
    assert!(ui.element("drop-preview").unwrap().is_none());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_controls_resize_rows_with_one_undo_step() {
    let mut ui = window([1440, 900]);
    assert_eq!(rows(&mut ui), [[1], [2]]);
    let [a, b] = ["chart-row-1", "chart-row-2"].map(|key| bounds(&mut ui, key).height);
    let grip = at(bounds(&mut ui, "row-divider-1"), 0.5, 0.5);
    ui.pointer(PointerEvent::Pressed(grip)).unwrap();
    for y in [10., 25., 40.] {
        ui.pointer(PointerEvent::Moved([grip[0], grip[1] + y]))
            .unwrap();
    }
    let moved = bounds(&mut ui, "chart-row-1").height;
    assert!((moved - a - 40.).abs() < 2., "{a} became {moved}");
    let other = bounds(&mut ui, "chart-row-2").height;
    assert!((b - other - 40.).abs() < 2., "{b} became {other}");
    ui.pointer(PointerEvent::Released([grip[0], grip[1] + 40.]))
        .unwrap();
    assert!(ui.click("undo-chart").unwrap());
    assert!((bounds(&mut ui, "chart-row-1").height - a).abs() < 1.);
    assert!(!ui.read(|d| d.tabs[0].work.charts.can_undo()));

    // Focus stays on the divider after a press, so arrows work at once.
    ui.pointer(PointerEvent::Pressed(grip)).unwrap();
    ui.pointer(PointerEvent::Released(grip)).unwrap();
    assert!(!ui.read(|d| d.tabs[0].work.charts.can_undo()));
    key(&mut ui, KeyboardKey::ArrowDown);
    key(&mut ui, KeyboardKey::ArrowDown);
    let moved = bounds(&mut ui, "chart-row-1").height;
    assert!((moved - a - 32.).abs() < 2., "{a} became {moved}");
    let grip = at(bounds(&mut ui, "row-divider-1"), 0.5, 0.5);
    double_click(&mut ui, grip);
    assert!((bounds(&mut ui, "chart-row-1").height - a).abs() < 1.);
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_controls_drag_a_title_beside_a_chart_and_back() {
    let mut ui = window([1440, 900]);
    drop_title(&mut ui, 2, 1, 0.95, 0.5);
    assert_eq!(rows(&mut ui), [vec![1, 2]]);
    let [a, b] = ["chart-1", "chart-2"].map(|key| bounds(&mut ui, key));
    assert!(a.x + a.width < b.x && (a.y - b.y).abs() < 1., "{a:?} {b:?}");
    assert!((a.height - b.height).abs() < 1.);

    // Both charts still follow one pointer time.
    ui.pointer(PointerEvent::Moved(at(a, 0.25, 0.5))).unwrap();
    let cursor = ui.read(|d| d.tabs[0].work.charts.cursor.unwrap());
    assert!((cursor.1 - 0.25).abs() < 0.01 && cursor.2.is_none());

    let grip = at(bounds(&mut ui, "column-divider-2"), 0.5, 0.5);
    let pair = bounds(&mut ui, "chart-row-1").width;
    let wide = pair >= 2. * 350. + 8.;
    ui.pointer(PointerEvent::Pressed(grip)).unwrap();
    ui.pointer(PointerEvent::Moved([grip[0] - 25., grip[1]]))
        .unwrap();
    ui.pointer(PointerEvent::Released([grip[0] - 25., grip[1]]))
        .unwrap();
    let moved = at(bounds(&mut ui, "column-divider-2"), 0.5, 0.5);
    assert!(wide && (grip[0] - moved[0] - 25.).abs() < 2., "{pair}");
    double_click(&mut ui, moved);
    let even = at(bounds(&mut ui, "column-divider-2"), 0.5, 0.5);
    assert!((even[0] - grip[0]).abs() < 1.);

    drop_title(&mut ui, 1, 1, 0.75, 0.95);
    assert_eq!(rows(&mut ui), [[2], [1]]);
    let title = at(bounds(&mut ui, "title-1"), 0.5, 0.5);
    double_click(&mut ui, title);
    assert_eq!(
        ui.read(|d| d.tabs[0].work.charts.maximized()),
        Some(ChartId(1))
    );
    let title = at(bounds(&mut ui, "title-1"), 0.5, 0.5);
    double_click(&mut ui, title);
    assert_eq!(ui.read(|d| d.tabs[0].work.charts.maximized()), None);

    // The menu does the same without a pointer.
    assert!(ui.click("menu-1").unwrap());
    assert!(ui.click("beside").unwrap());
    assert_eq!(rows(&mut ui), [vec![2, 1]]);
    assert!(ui.click("menu-1").unwrap());
    assert!(ui.click("up").unwrap());
    assert_eq!(rows(&mut ui), [[1], [2]]);
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_drag_scrolls_to_an_offscreen_chart_and_escape_cancels() {
    let mut ui = window([960, 660]);
    let root = ui.entity().clone();
    ui.runtime().update(|cx| {
        root.update(cx, |desk, _| {
            let charts = &mut desk.active().work.charts;
            for _ in 0..5 {
                charts.edit(Edit::Duplicate(ChartId(2))).unwrap();
            }
        })
    });
    ui.settle().unwrap();
    let (watch, last) = ui.read(|desk| {
        let work = &desk.tabs[0].work;
        (work.rows[0].node, work.charts.list().last().unwrap().id.0)
    });
    let from = at(bounds(&mut ui, &format!("inspect-{watch}")), 0.5, 0.5);
    let stack = bounds(&mut ui, "chart-stack");
    let bottom = stack.y + stack.height;
    let chart = format!("chart-{last}");
    assert!(bounds(&mut ui, &chart).y > bottom);
    ui.pointer(PointerEvent::Pressed(from)).unwrap();
    ui.pointer(PointerEvent::Moved([
        stack.x + stack.width / 2.,
        bottom - 4.,
    ]))
    .unwrap();
    // Hold still. Only RXUI's frame clock advances the scroll.
    for tick in 1..=120 {
        ui.runtime().begin_frame(Duration::from_millis(tick * 16));
        ui.prepare().unwrap();
        let plot = bounds(&mut ui, &chart);
        if plot.y + plot.height <= bottom {
            break;
        }
    }
    let to = at(bounds(&mut ui, &chart), 0.5, 0.5);
    assert!(to[1] < bottom, "last plot at {to:?}, stack {stack:?}");
    ui.pointer(PointerEvent::Moved(to)).unwrap();
    key(&mut ui, KeyboardKey::Escape);
    ui.pointer(PointerEvent::Released(to)).unwrap();
    let trace = format!("trace-{last}-{watch}");
    assert!(ui.element(trace.clone()).unwrap().is_none());
    ui.pointer(PointerEvent::Pressed(from)).unwrap();
    ui.pointer(PointerEvent::Moved(to)).unwrap();
    ui.pointer(PointerEvent::Released(to)).unwrap();
    assert!(ui.element(trace).unwrap().is_some());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_controls_stack_a_pair_in_a_narrow_window_only() {
    let mut ui = window([1440, 900]);
    drop_title(&mut ui, 2, 1, 0.95, 0.5);
    ui.resize([800, 900]);
    ui.prepare().unwrap();
    let [a, b] = ["chart-1", "chart-2"].map(|key| bounds(&mut ui, key));
    assert!(
        (a.x - b.x).abs() < 1. && a.y + a.height < b.y,
        "{a:?} {b:?}"
    );
    assert_eq!(rows(&mut ui), [vec![1, 2]]);
    ui.resize([1440, 900]);
    ui.prepare().unwrap();
    let [a, b] = ["chart-1", "chart-2"].map(|key| bounds(&mut ui, key));
    assert!((a.y - b.y).abs() < 1. && a.x < b.x);
}

#[test]
fn an_edit_during_a_drag_keeps_both_undo_steps_in_order() {
    use crate::charts::Resize;
    use verlet_ui::layout::rows::{Fit, Grip, Slot};
    let mut desk = demo_desk();
    let charts = &mut desk.active().work.charts;
    let ids: Vec<_> = charts.list().iter().map(|c| c.id).collect();
    let slots = ids
        .iter()
        .map(|&chart| Slot {
            chart,
            base: 0.,
            content: 100.,
            lanes: 1,
        })
        .collect();
    let first = charts.list().to_vec();
    charts.resize(Resize::Begin(Grip::Row(
        ids[0],
        Fit {
            slots,
            available: 600.,
        },
    )));
    charts.resize(Resize::To(50.));
    assert!(charts.can_undo());
    let resized = charts.list().to_vec();
    charts
        .edit(Edit::Rename(ids[0], None, "Speed".into()))
        .unwrap();
    charts.resize(Resize::To(90.));
    charts.resize(Resize::End);
    charts.undo();
    assert_eq!(charts.list(), resized);
    charts.undo();
    assert_eq!(charts.list(), first);
    assert!(!charts.can_undo());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_controls_keep_plots_aligned_through_a_resize() {
    let mut ui = window([1440, 900]);
    // Only the last row shows the time axis. The plots still have one height.
    let [a, b] = ["chart-1", "chart-2"].map(|key| bounds(&mut ui, key));
    assert!((a.height - b.height).abs() < 0.5, "{a:?} {b:?}");
    assert!((a.x - b.x).abs() < 0.5 && (a.width - b.width).abs() < 0.5);

    // A narrow share from a wide window never squeezes a chart in a small one.
    drop_title(&mut ui, 2, 1, 0.95, 0.5);
    let grip = at(bounds(&mut ui, "column-divider-2"), 0.5, 0.5);
    let to = [grip[0] - 600., grip[1]];
    ui.pointer(PointerEvent::Pressed(grip)).unwrap();
    ui.pointer(PointerEvent::Moved(to)).unwrap();
    ui.pointer(PointerEvent::Released(to)).unwrap();
    for width in [1440, 1250] {
        ui.resize([width, 900]);
        ui.render().unwrap();
        let row = bounds(&mut ui, "chart-row-1");
        let divider = bounds(&mut ui, "column-divider-2");
        assert!(divider.x - row.x >= 319., "{width}: {divider:?} in {row:?}");
        let menu = bounds(&mut ui, "menu-1");
        assert!(
            menu.x + menu.width <= divider.x + 1.,
            "{menu:?} {divider:?}"
        );
        let [a, b] = ["chart-1", "chart-2"].map(|key| bounds(&mut ui, key));
        assert!((a.y - b.y).abs() < 0.5 && (a.height - b.height).abs() < 0.5);
        // The divider follows the pointer from where it shows.
        let grip = at(divider, 0.5, 0.5);
        ui.pointer(PointerEvent::Pressed(grip)).unwrap();
        ui.pointer(PointerEvent::Moved([grip[0] + 9., grip[1]]))
            .unwrap();
        let moved = bounds(&mut ui, "column-divider-2").x - divider.x;
        ui.pointer(PointerEvent::Released([grip[0] + 9., grip[1]]))
            .unwrap();
        assert!((moved - 9.).abs() < 1.5, "{width}: moved {moved}");
        assert!(ui.click("undo-chart").unwrap());
    }
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_counter_offset_reserves_space_only_in_its_pair() {
    let mut desk = demo_desk();
    let counter = desk
        .active()
        .work
        .slot_by_path("firmware.sim.counter")
        .unwrap();
    assert!(desk.plot_to(counter, None));
    until(&mut desk, |w| {
        w.row(counter).unwrap().live.events.len() >= 3
    });
    desk.active().work.freeze();
    let mut ui = super::picker::open(desk, [1440, 900]);
    drop_title(&mut ui, 3, 1, 0.95, 0.5);
    assert!(
        ui.ui()
            .elements()
            .any(|e| e.text.is_some_and(|s| s.contains("Δ from")))
    );
    let [a, b] = ["chart-1", "chart-3"].map(|key| bounds(&mut ui, key));
    assert!(
        (a.y - b.y).abs() < 0.5 && (a.height - b.height).abs() < 0.5,
        "{a:?} {b:?}"
    );
}
