//! Chart rows driven by the pointer and keyboard in the real window.
use super::*;
use crate::charts::{ChartId, Edit};
use rxui::Key as KeyboardKey;
type Bounds = [f32; 4];

fn window(size: [u32; 2]) -> TestUi<Desk, rxui::render::engine::Engine> {
    let mut desk = demo_desk();
    until(&mut desk, |w| {
        w.rows.iter().all(|r| r.live.events.len() > 20)
    });
    // Freeze so that no sample changes the layout during a gesture.
    desk.active().work.freeze();
    let mut ui = crate::tests::rendered(desk, size.map(|v| v as f32));

    ui.set_system(rxui::SystemState {
        reduce_motion: true,
        ..Default::default()
    });
    ui.settle();
    ui
}

fn bounds(ui: &mut TestUi<Desk, rxui::render::engine::Engine>, key: &str) -> Bounds {
    ui.find(Find::key(key)).rect
}

fn at(b: Bounds, x: f32, y: f32) -> [f32; 2] {
    [b[0] + b[2] * x, b[1] + b[3] * y]
}

fn rows(ui: &mut TestUi<Desk, rxui::render::engine::Engine>) -> Vec<Vec<usize>> {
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

fn double_click(ui: &mut TestUi<Desk, rxui::render::engine::Engine>, position: [f32; 2]) {
    ui.click_at(position);
    ui.advance(Duration::from_millis(100));
    ui.window().pointer_pressed(rxui::PointerButton::Primary);
    ui.window().pointer_released(rxui::PointerButton::Primary);
    ui.settle();
}

fn drop_title(
    ui: &mut TestUi<Desk, rxui::render::engine::Engine>,
    chart: usize,
    target: usize,
    x: f32,
    y: f32,
) {
    let from = at(bounds(ui, &format!("title-{chart}")), 0.5, 0.5);
    let to = at(bounds(ui, &format!("chart-row-{target}")), x, y);
    ui.window().pointer_moved(from);
    ui.settle();
    ui.window().pointer_pressed(rxui::PointerButton::Primary);
    ui.settle();
    ui.window().pointer_moved([from[0] + 9., from[1]]);
    ui.settle();
    ui.window().pointer_moved(to);
    ui.settle();
    assert!(ui.has(Find::key("drop-preview")));
    ui.window().pointer_moved(to);
    ui.settle();
    ui.window().pointer_released(rxui::PointerButton::Primary);
    ui.settle();
    ui.settle();
    assert!(!ui.has(Find::key("drop-preview")));
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_controls_resize_rows_with_one_undo_step() {
    let mut ui = window([1440, 900]);
    assert_eq!(rows(&mut ui), [[1], [2]]);
    let [a, b] = ["chart-row-1", "chart-row-2"].map(|key| bounds(&mut ui, key)[3]);
    let grip = at(bounds(&mut ui, "row-divider-1"), 0.5, 0.5);
    ui.window().pointer_moved(grip);
    ui.settle();
    ui.window().pointer_pressed(rxui::PointerButton::Primary);
    ui.settle();
    for y in [10., 25., 40.] {
        ui.window().pointer_moved([grip[0], grip[1] + y]);
        ui.settle();
    }
    let moved = bounds(&mut ui, "chart-row-1")[3];
    assert!((moved - a - 40.).abs() < 2., "{a} became {moved}");
    let other = bounds(&mut ui, "chart-row-2")[3];
    assert!((b - other - 40.).abs() < 2., "{b} became {other}");
    ui.window().pointer_moved([grip[0], grip[1] + 40.]);
    ui.settle();
    ui.window().pointer_released(rxui::PointerButton::Primary);
    ui.settle();
    ui.click(Find::key("undo-chart"));
    assert!((bounds(&mut ui, "chart-row-1")[3] - a).abs() < 1.);
    assert!(!ui.read(|d| d.tabs[0].work.charts.can_undo()));

    // Focus stays on the divider after a press, so arrows work at once.
    ui.window().pointer_moved(grip);
    ui.settle();
    ui.window().pointer_pressed(rxui::PointerButton::Primary);
    ui.settle();
    ui.window().pointer_moved(grip);
    ui.settle();
    ui.window().pointer_released(rxui::PointerButton::Primary);
    ui.settle();
    assert!(!ui.read(|d| d.tabs[0].work.charts.can_undo()));
    key(&mut ui, KeyboardKey::Down);
    key(&mut ui, KeyboardKey::Down);
    let moved = bounds(&mut ui, "chart-row-1")[3];
    assert!((moved - a - 32.).abs() < 2., "{a} became {moved}");
    let grip = at(bounds(&mut ui, "row-divider-1"), 0.5, 0.5);
    double_click(&mut ui, grip);
    assert!((bounds(&mut ui, "chart-row-1")[3] - a).abs() < 1.);
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_controls_drag_a_title_beside_a_chart_and_back() {
    let mut ui = window([1440, 900]);
    drop_title(&mut ui, 2, 1, 0.95, 0.5);
    assert_eq!(rows(&mut ui), [vec![1, 2]]);
    let [a, b] = ["chart-1", "chart-2"].map(|key| bounds(&mut ui, key));
    assert!(
        a[0] + a[2] < b[0] && (a[1] - b[1]).abs() < 1.,
        "{a:?} {b:?}"
    );
    assert!((a[3] - b[3]).abs() < 1.);

    // Both charts still follow one pointer time.
    ui.window().pointer_moved(at(a, 0.25, 0.5));
    ui.settle();
    let cursor = ui.read(|d| d.tabs[0].work.charts.cursor.unwrap());
    assert!((cursor.1 - 0.25).abs() < 0.01 && cursor.2.is_none());

    let grip = at(bounds(&mut ui, "column-divider-2"), 0.5, 0.5);
    let pair = bounds(&mut ui, "chart-row-1")[2];
    let wide = pair >= 2. * 350. + 8.;
    ui.window().pointer_moved(grip);
    ui.settle();
    ui.window().pointer_pressed(rxui::PointerButton::Primary);
    ui.settle();
    ui.window().pointer_moved([grip[0] - 25., grip[1]]);
    ui.settle();
    ui.window().pointer_moved([grip[0] - 25., grip[1]]);
    ui.settle();
    ui.window().pointer_released(rxui::PointerButton::Primary);
    ui.settle();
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
    ui.click(Find::key("menu-1"));
    ui.click(Find::key("beside"));
    assert_eq!(rows(&mut ui), [vec![2, 1]]);
    ui.click(Find::key("menu-1"));
    ui.click(Find::key("up"));
    assert_eq!(rows(&mut ui), [[1], [2]]);
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_drag_scrolls_to_an_offscreen_chart_and_escape_cancels() {
    let mut ui = window([960, 660]);
    ui.update(|desk, cx| {
        cx.notify();
        let charts = &mut desk.active().work.charts;
        for _ in 0..5 {
            charts.edit(Edit::Duplicate(ChartId(2))).unwrap();
        }
    });
    ui.settle();
    let (watch, last) = ui.read(|desk| {
        let work = &desk.tabs[0].work;
        (work.rows[0].node, work.charts.list().last().unwrap().id.0)
    });
    let from = at(bounds(&mut ui, &format!("inspect-{watch}")), 0.5, 0.5);
    let stack = bounds(&mut ui, "chart-stack");
    let bottom = stack[1] + stack[3];
    let chart = format!("chart-{last}");
    assert!(!ui.has(Find::key(chart.as_str())));
    ui.window().pointer_moved(from);
    ui.settle();
    ui.window().pointer_pressed(rxui::PointerButton::Primary);
    ui.settle();
    ui.window()
        .pointer_moved([stack[0] + stack[2] / 2., bottom - 4.]);
    ui.settle();
    // Hold still. Only RXUI's frame clock advances the scroll.
    for _ in 1..=120 {
        ui.advance(Duration::from_millis(16));
        ui.settle();
        if ui.has(Find::key(chart.as_str())) {
            let plot = bounds(&mut ui, &chart);
            if plot[1] + plot[3] <= bottom {
                break;
            }
        }
    }
    let to = at(bounds(&mut ui, &chart), 0.5, 0.5);
    assert!(to[1] < bottom, "last plot at {to:?}, stack {stack:?}");
    ui.window().pointer_moved(to);
    ui.settle();
    key(&mut ui, KeyboardKey::Escape);
    ui.window().pointer_moved(to);
    ui.settle();
    ui.window().pointer_released(rxui::PointerButton::Primary);
    ui.settle();
    let trace = format!("trace-{last}-{watch}");
    assert!(!ui.has(Find::key(trace.clone())));
    ui.window().pointer_moved(from);
    ui.settle();
    ui.window().pointer_pressed(rxui::PointerButton::Primary);
    ui.settle();
    ui.window().pointer_moved(to);
    ui.settle();
    ui.window().pointer_moved(to);
    ui.settle();
    ui.window().pointer_released(rxui::PointerButton::Primary);
    ui.settle();
    assert!(ui.has(Find::key(trace)));
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_controls_stack_a_pair_in_a_narrow_window_only() {
    let mut ui = window([1440, 900]);
    drop_title(&mut ui, 2, 1, 0.95, 0.5);
    ui.resize([800, 900].map(|v| v as f32));
    ui.settle();
    let [a, b] = ["chart-1", "chart-2"].map(|key| bounds(&mut ui, key));
    assert!(
        (a[0] - b[0]).abs() < 1. && a[1] + a[3] < b[1],
        "{a:?} {b:?}"
    );
    assert_eq!(rows(&mut ui), [vec![1, 2]]);
    ui.resize([1440, 900].map(|v| v as f32));
    ui.settle();
    let [a, b] = ["chart-1", "chart-2"].map(|key| bounds(&mut ui, key));
    assert!((a[1] - b[1]).abs() < 1. && a[0] < b[0]);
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
    assert!((a[3] - b[3]).abs() < 0.5, "{a:?} {b:?}");
    assert!((a[0] - b[0]).abs() < 0.5 && (a[2] - b[2]).abs() < 0.5);

    // A narrow share from a wide window never squeezes a chart in a small one.
    drop_title(&mut ui, 2, 1, 0.95, 0.5);
    let grip = at(bounds(&mut ui, "column-divider-2"), 0.5, 0.5);
    let to = [grip[0] - 600., grip[1]];
    ui.window().pointer_moved(grip);
    ui.settle();
    ui.window().pointer_pressed(rxui::PointerButton::Primary);
    ui.settle();
    ui.window().pointer_moved(to);
    ui.settle();
    ui.window().pointer_moved(to);
    ui.settle();
    ui.window().pointer_released(rxui::PointerButton::Primary);
    ui.settle();
    for width in [1440, 1250] {
        ui.resize([width, 900].map(|v| v as f32));
        ui.settle();
        let row = bounds(&mut ui, "chart-row-1");
        let divider = bounds(&mut ui, "column-divider-2");
        assert!(
            divider[0] - row[0] >= 319.,
            "{width}: {divider:?} in {row:?}"
        );
        let menu = bounds(&mut ui, "menu-1");
        assert!(menu[0] + menu[2] <= divider[0] + 1., "{menu:?} {divider:?}");
        let [a, b] = ["chart-1", "chart-2"].map(|key| bounds(&mut ui, key));
        assert!((a[1] - b[1]).abs() < 0.5 && (a[3] - b[3]).abs() < 0.5);
        // The divider follows the pointer from where it shows.
        let grip = at(divider, 0.5, 0.5);
        ui.window().pointer_moved(grip);
        ui.settle();
        ui.window().pointer_pressed(rxui::PointerButton::Primary);
        ui.settle();
        ui.window().pointer_moved([grip[0] + 9., grip[1]]);
        ui.settle();
        let moved = bounds(&mut ui, "column-divider-2")[0] - divider[0];
        ui.window().pointer_moved([grip[0] + 9., grip[1]]);
        ui.settle();
        ui.window().pointer_released(rxui::PointerButton::Primary);
        ui.settle();
        assert!((moved - 9.).abs() < 1.5, "{width}: moved {moved}");
        ui.click(Find::key("undo-chart"));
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
    assert!(ui.has(Find::containing("Δ from")));
    let [a, b] = ["chart-1", "chart-3"].map(|key| bounds(&mut ui, key));
    assert!(
        (a[1] - b[1]).abs() < 0.5 && (a[3] - b[3]).abs() < 0.5,
        "{a:?} {b:?}"
    );
}
