//! Explicit chart destinations for live signals.
use super::bench::{chassis, click};
use super::*;
use crate::{charts::ChartId, docking::Panel};
use verlet_core::tree::NodeRef;

pub(crate) fn open(desk: Desk, size: [u32; 2]) -> TestUi<Desk> {
    let mut ui = super::browser::window(desk);
    ui.resize(size);
    ui.render().unwrap();
    // The width reaches the dock one frame later.
    ui.render().unwrap();
    ui
}

fn traces(desk: &mut Desk) -> Vec<usize> {
    let charts = &desk.active().work.charts;
    charts.list().iter().map(|c| c.traces.len()).collect()
}

#[test]
fn placing_a_running_watch_edits_only_the_layout() {
    let mut desk = demo_desk();
    let tab = desk.active();
    let speed = tab.selected.unwrap();
    let to = tab.work.charts.list()[1].id;
    let history = tab.work.row(speed).unwrap().live.generation.clone();
    // An unfinished rate edit belongs to Update watch.
    tab.rate = "fast".into();
    assert!(desk.plot_to(speed, Some(to)));
    assert_eq!(traces(&mut desk), [1, 2]);
    let row = desk.active().work.row(speed).unwrap();
    assert!(row.running() && Arc::ptr_eq(&row.live.generation, &history));
    assert!(!desk.plot_to(speed, Some(to)));
    assert_eq!(desk.active().error.as_deref(), Some("Already here"));
    assert!(!desk.plot_to(speed, Some(ChartId(99))));
    assert_eq!(desk.active().error.as_deref(), Some("Chart removed"));
    assert_eq!(traces(&mut desk), [1, 2]);
    desk.active().work.charts.undo();
    assert_eq!(traces(&mut desk), [1, 1]);
}

#[test]
fn a_refused_destination_starts_no_watch() {
    let mut desk = demo_desk();
    let tab = desk.active();
    let speed = tab.selected.unwrap();
    tab.work.remove(speed);
    let to = tab.work.charts.list()[0].id;
    tab.route = Some("mock".parse().unwrap());
    tab.rate = "50".into();
    assert!(!desk.plot_to(speed, Some(to)));
    assert_eq!(desk.active().error.as_deref(), Some("Different clock"));
    assert!(desk.active().work.row(speed).is_none());
    assert_eq!(traces(&mut desk), [1]);
    assert!(desk.plot_to(speed, None));
    let w = &desk.active().work;
    assert_eq!(w.row(speed).unwrap().options.rate_hz, 50);
    assert_eq!(w.charts.list()[1].clock, ClockSource::Host);
    // An ended session can still arrange the histories it kept.
    let id = w.id;
    desk.disconnect(id);
    assert!(desk.plot_to(speed, None));
    assert_eq!(traces(&mut desk), [1, 1, 1]);
    desk.active().work.remove(speed);
    assert!(!desk.plot_to(speed, None));
    assert_eq!(desk.active().error.as_deref(), Some("Session closed"));
    assert!(desk.active().work.row(speed).is_none());
}

fn option(ui: &mut TestUi<Desk>, key: &'static str) -> (String, bool) {
    let node = ui.semantics(key).unwrap().unwrap();
    (node.label.unwrap().to_owned(), node.disabled)
}

fn show(ui: &mut TestUi<Desk>, id: &str) {
    let root = ui.entity().clone();
    let at = NodeRef::capability(id.parse().unwrap());
    ui.runtime()
        .update(|cx| root.update(cx, |d, _| d.active().show(&at)));
    panel(ui, Panel::Browser);
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_plot_menu_names_scales_and_refusals() {
    for size in [[1440, 900], [960, 660], [760, 560]] {
        let mut ui = open(chassis(), size);
        show(&mut ui, "drive.rr.target");
        assert!(ui.element("plot").unwrap().is_some());
        let expanded = |ui: &mut TestUi<Desk>| ui.semantics("plot-to").unwrap().unwrap().expanded;
        assert_eq!(expanded(&mut ui), Some(false));
        frame(&mut ui, "picker-closed", size);
        click(&mut ui, "plot-to");
        assert_eq!(expanded(&mut ui), Some(true));
        assert_eq!(option(&mut ui, "plot-new"), ("New chart".into(), false));
        let left = ("Chart 1, Left scale".into(), false);
        assert_eq!(option(&mut ui, "plot-on-1"), left);
        let right = ("Chart 2, Right scale".into(), false);
        assert_eq!(option(&mut ui, "plot-on-2"), right);
        frame(&mut ui, "picker-browser", size);
        let b = ui.element("plot-destinations").unwrap().unwrap().bounds;
        assert!(b.x >= 0. && b.x + b.width <= size[0] as f32, "{b:?}");
        click(&mut ui, "plot-on-1");
        assert!(ui.element("plot-destinations").unwrap().is_none());
        // A signal on a chart keeps the other destinations.
        panel(&mut ui, Panel::Browser);
        assert!(ui.element("plot").unwrap().is_none());
        frame(&mut ui, "picker-shown", size);
        click(&mut ui, "plot-to");
        let here = ("Chart 1, Already here".into(), true);
        assert_eq!(option(&mut ui, "plot-on-1"), here);
        let _ = ui.click("plot-on-1").unwrap();
        assert_eq!(ui.read(|d| d.tabs[0].work.charts.list()[0].traces.len()), 2);
        key(&mut ui, rxui::KeyboardKey::Escape);
        ui.render().unwrap();
        assert!(ui.element("plot-destinations").unwrap().is_none());

        // Tuning reaches the other charts for a parameter that has one.
        panel(&mut ui, Panel::Tuning);
        let i = ui.read(|d| {
            let rows = &d.tabs[0].parameters.rows;
            rows.iter()
                .position(|r| r.spec.info.id == "tuning.drive.kp")
        });
        click(&mut ui, format!("tune-{}", i.unwrap()));
        assert!(ui.element("param-plotted").unwrap().is_some());
        click(&mut ui, "param-plot-to");
        frame(&mut ui, "picker-tuning", size);
        let here = ("Chart 3, Already here".into(), true);
        assert_eq!(option(&mut ui, "plot-on-3"), here);
        click(&mut ui, "plot-on-1");
        assert_eq!(ui.read(|d| d.tabs[0].work.charts.list()[0].traces.len()), 3);

        show(&mut ui, "drive.rr.temperature");
        click(&mut ui, "plot-to");
        let full = ("Chart 1, Both axes in use".into(), true);
        assert_eq!(option(&mut ui, "plot-on-1"), full);
        click(&mut ui, "plot-new");
        ui.read(|d| {
            assert_eq!(d.tabs[0].work.charts.list().len(), 4);
            assert!(d.tabs[0].error.is_none());
        });
    }
}

#[test]
fn a_read_only_drop_explains_how_to_read_without_polling() {
    let calls = super::browser::Calls::default();
    let runtime = Runtime::new();
    let session = super::browse::open(&runtime, super::browser::board(&calls));
    let work = Workspace::empty(session).unwrap();
    let at = NodeRef::capability("motor.limit".parse().unwrap());
    let reason = work
        .plot_source(
            &at,
            &verlet_core::WatchOptions {
                rate_hz: 100,
                binding: None,
                clock: None,
            },
        )
        .err()
        .unwrap();
    assert!(reason.contains("Read once"), "{reason}");
    assert_eq!(calls.all(), [0; 3]);
}

#[test]
fn demo_gain_plots_from_the_browser() {
    let mut desk = demo_desk();
    let kp = super::browse::value(
        "motor.config",
        vec![verlet_core::Selector::Field("kp".into())],
    );
    desk.active().show(&kp);
    let index = desk.active().selected.unwrap();
    assert!(desk.plot_to(index, None), "{:?}", desk.active().error);
    assert!(desk.active().work.row(index).unwrap().running());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_plot_destinations_keep_long_titles_distinct_and_scroll_to_the_last_chart() {
    use crate::charts::Edit;
    let mut desk = chassis();
    let book = &mut desk.active().work.charts;
    let chart = book.list()[0].id;
    let signal = book.list()[0].traces[0].signal;
    for i in 0..26 {
        book.edit(Edit::Duplicate(chart)).unwrap();
        book.edit(Edit::Rename(
            ChartId(i + 4),
            None,
            format!("Chassis right rear closed-loop velocity reference {i}"),
        ))
        .unwrap();
    }
    book.edit(Edit::Rename(
        chart,
        Some(signal),
        "Right rear measured shaft velocity, reference and feedback".to_owned(),
    ))
    .unwrap();
    let mut ui = open(desk, [960, 660]);
    show(&mut ui, "drive.rr.target");
    click(&mut ui, "plot-to");
    let first = ui.element("plot-on-4").unwrap().unwrap();
    assert!(first.clip_bounds.height <= 300.);
    let first_id = first.id;
    let labels = row_texts(&mut ui, first_id);
    assert!(
        labels.iter().any(|label| label.ends_with(" 0")),
        "{labels:?}"
    );
    key(&mut ui, rxui::KeyboardKey::End);
    ui.render().unwrap();
    let last = ui.element("plot-on-29").unwrap().unwrap();
    assert!(last.bounds.y >= last.clip_bounds.y);
    assert!(last.bounds.y + last.bounds.height <= last.clip_bounds.y + last.clip_bounds.height);
    key(&mut ui, rxui::KeyboardKey::Escape);
    ui.render().unwrap();
    assert!(ui.element("plot-destinations").unwrap().is_none());
    click(&mut ui, format!("trace-1-{signal}"));
    click(&mut ui, "trace-destinations");
}
