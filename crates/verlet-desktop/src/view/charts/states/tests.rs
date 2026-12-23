use super::*;
use crate::{
    charts, demo_target, history,
    history::Scalar,
    measure,
    media::Playback,
    model::{Index, Snapshot, Workspace},
    plot,
    tests::{demo_desk, key, until},
};
use rxui::{TestUi, drawing::GraphicsContext};
use verlet_core::{GapReason, Sample, Value, WatchEvent, WatchOptions};
use verlet_recording::{Capture, Request};

const TARGET: ClockSource = ClockSource::Target;
const HOST: ClockSource = ClockSource::Host;

fn node(w: &mut Workspace, path: &str) -> Index {
    w.slot_by_path(path).unwrap()
}

fn watch(desk: &mut Desk, path: &str) -> Index {
    let index = node(&mut desk.active().work, path);
    desk.active().select(index);
    desk.active().route = Some("telemetry".parse().unwrap());
    desk.watch(index, false);
    assert!(desk.active().error.is_none());
    index
}

fn codes(events: impl IntoIterator<Item = (u64, Option<u8>)>) -> Snapshot {
    Snapshot::new(
        events
            .into_iter()
            .map(|(time_us, value)| match value {
                Some(value) => WatchEvent::Sample(Sample {
                    sequence: time_us,
                    time_us,
                    value: Value::U8(value),
                }),
                None => WatchEvent::Gap {
                    sequence: time_us,
                    time_us,
                    count: 1,
                    reason: GapReason::Source("lost".into()),
                },
            })
            .collect(),
    )
}

/// Record the demo status with its scheduled gap, without wall-clock timing.
fn status_file(path: &std::path::Path, end_us: u64) {
    let target = std::cell::RefCell::new(demo_target().unwrap());
    let session = target.borrow().open().unwrap();
    let capture = Capture::subscribe(
        &session,
        [Request {
            id: "drive.status".parse().unwrap(),
            selection: vec![],
            options: WatchOptions::new(100),
            origin_json: None,
        }],
    )
    .unwrap();
    capture
        .write(path, None, || {
            let mut target = target.borrow_mut();
            if target.time_us().unwrap() > end_us {
                return true;
            }
            target.sample_due();
            target.advance_us(10_000).unwrap();
            false
        })
        .unwrap();
}

#[test]
fn selected_time_prefers_hover_then_pin_then_cursor_and_never_crosses_clocks() {
    let mut desk = demo_desk();
    let w = &mut desk.active().work;
    w.span = 1_000_000;
    w.rows[0].live = codes([(1_000_000, Some(0)), (3_000_000, Some(1))]);
    w.rows[1].live = codes([(40, Some(0)), (900, Some(1))]);
    w.rows[1].clock = HOST;
    let selected = |w: &Workspace| [TARGET, HOST].map(|c| Board::Live(w).selected_time(c));
    assert_eq!(selected(w), [Some(3_000_000), Some(900)]);

    let focus = measure::Focus {
        chart: w.charts.list()[0].id,
        signal: charts::SignalId::Raw(w.rows[0].node),
        clock: TARGET,
        isolated: None,
    };
    w.charts.selection = measure::Selection::start(
        focus,
        [(
            focus.signal,
            history::History::Raw(w.rows[0].visible().clone()),
        )]
        .into(),
        plot::Window {
            start: 0,
            span: 3_000_000,
        },
        None,
    );
    let selection = w.charts.selection.as_mut().unwrap();
    selection.at = [1_000_000, 3_000_000];
    selection.active = 0;
    assert_eq!(selected(w), [Some(1_000_000), Some(900)]);

    w.charts.pinned = Some((TARGET, 2_345_678));
    assert_eq!(selected(w), [Some(2_345_678), Some(900)]);
    w.charts.cursor = Some((TARGET, 0.25, None));
    assert_eq!(selected(w), [Some(2_250_000), Some(900)]);
    w.charts.cursor = Some((HOST, 0.5, None));
    assert_eq!(selected(w)[0], Some(2_345_678));
    // A chart with only stopped traces has its own window on the same clock.
    w.charts.cursor = Some((TARGET, 0.5, Some(focus.chart)));
    assert_eq!(selected(w)[0], Some(2_345_678));

    w.follow();
    assert_eq!(selected(w), [Some(3_000_000), Some(900)]);
    w.rows.retain(|r| r.clock == TARGET);
    assert_eq!(selected(w), [Some(3_000_000), None]);
}

#[test]
fn revealing_a_live_time_freezes_and_pans_only_when_needed() {
    let mut desk = demo_desk();
    let w = &mut desk.active().work;
    w.span = 1_000_000;
    w.rows.truncate(1);
    w.rows[0].live = codes((0..=60).map(|i| (i * 100_000, Some((i / 20) as u8))));
    w.reveal(TARGET, 5_500_000);
    assert!(w.frozen);
    assert_eq!(w.offset(TARGET), 0);
    w.reveal(TARGET, 2_000_000);
    let window = plot::Window::new(6_000_000, w.span, w.offset(TARGET));
    assert_eq!(window.at(0.5), 2_000_000);
    // The last window of a stopped watch stays available.
    w.rows[0].stop();
    assert_eq!(w.latest(TARGET), Some(6_000_000));
}

#[test]
fn replay_finds_changes_beyond_the_window_and_keeps_gaps_separate() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("status.mcap");
    status_file(&path, 6_000_000);
    let mut p = Playback::open(&path).unwrap();
    p.span = 100_000;
    assert_eq!(p.tracks[0].name, "drive.status.mode");
    let (signals, total) = Board::Replay(&p, 0).state_signals();
    assert_eq!((signals, total), (vec![0, 1], 2));
    p.search = "enabled".into();
    assert_eq!(Board::Replay(&p, 0).state_signals(), (vec![1], 1));

    // Mode 2 became 3 while frames were lost. Only the gap is known.
    let mut from = 0;
    let mut found = vec![];
    while let Search::Found(us) = p.find_change(0, from, true) {
        found.push(us);
        from = us;
    }
    assert_eq!(found, [500_000, 1_000_000, 3_500_000, 4_500_000, 5_000_000]);
    assert_eq!(p.find_change(0, from, true), Search::End);
    assert_eq!(p.find_change(0, from, false), Search::Found(4_500_000));
    assert_eq!(p.find_change(0, 500_000, false), Search::End);

    p.seek_source(0, 3_000_000);
    p.charts.pinned = Some((TARGET, 3_000_000));
    let pos = p.position(Instant::now());
    let board = Board::Replay(&p, pos);
    assert_eq!(board.selected_time(TARGET), Some(3_000_000));
    assert_eq!(board.selected_time(HOST), None);
    let timeline: Arc<Timeline> = board.timeline(0);
    assert_eq!((timeline.gaps, timeline.missing), (1, 6));
    assert_eq!(timeline.at(3_000_000), Some(Reading::Gap));
    for (at, expected) in [(600_000, 1), (4_000_000, 0)] {
        assert!(!timeline.covers(at));
        assert_eq!(
            board.state_at(0, &timeline, at),
            Some(Reading::Held(Scalar::Integer(expected)))
        );
    }
    assert_eq!(timeline.bounds(0), [Some(2_960_000), Some(3_030_000)]);
    assert_eq!(
        timeline.at(3_030_000),
        Some(Reading::Held(Scalar::Integer(3)))
    );
    assert!(Arc::ptr_eq(&timeline, &board.timeline(0)));
    // Playing or seeking returns the selection to the playhead.
    p.seek_source(0, 1_000_000);
    let pos = p.position(Instant::now());
    assert_eq!(
        Board::Replay(&p, pos).selected_time(TARGET),
        Some(1_000_000)
    );
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_states_can_start_watching_without_the_browser() {
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let desk = demo_desk();
    let size = [960, 660];
    let mut ui = TestUi::new(&graphics, size, desk).unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.parts().1.set_theme(crate::view::themes().dark).unwrap();
    assert!(ui.click("page-states").unwrap());
    crate::tests::frame(&mut ui, "state-picker", size);
    let count = ui.read(|d| d.tabs[0].work.rows.len());
    assert!(ui.click("watch-state-0").unwrap());
    assert!(ui.read(|d| d.tabs[0].work.rows.len() == count + 1));
    assert!(ui.element("state-rows").unwrap().is_some());
    assert!(ui.click("add-state").unwrap());
    assert!(ui.semantics("watch-state-0").unwrap().unwrap().disabled);
    assert!(ui.click("watch-state-1").unwrap());
    assert!(ui.read(|d| d.tabs[0].work.rows.len() == count + 2));
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_controls_for_states() {
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut desk = demo_desk();
    let mode = watch(&mut desk, "drive.status.mode");
    let enabled = watch(&mut desk, "drive.status.enabled");
    until(&mut desk, |w| {
        w.row(enabled).unwrap().live.latest().is_some()
    });
    let w = &mut desk.active().work;
    let history = codes((0..=900).map(|i| {
        let us = i * 10_000;
        (us, crate::demo_mode(us))
    }));
    for row in &mut w.rows {
        row.live = history.clone();
    }
    let mut ui = TestUi::new(&graphics, [1180, 780], desk).unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.parts().1.set_theme(crate::view::themes().dark).unwrap();
    assert!(ui.click("page-states").unwrap());
    assert!(ui.read(|d| d.tabs[0].work.charts.page == charts::Page::States));
    ui.render().unwrap();
    assert!(ui.element("chart-stack").unwrap().is_none());
    let pinned = |ui: &mut TestUi<Desk>| ui.read(|d| d.board().unwrap().charts().pinned);

    // The first step freezes live data and pans back to a known boundary.
    assert!(ui.click("previous-change").unwrap());
    assert_eq!(pinned(&mut ui), Some((TARGET, 8_500_000)));
    assert!(ui.read(|d| d.tabs[0].work.frozen));
    for at in [7_500_000, 5_000_000, 4_500_000, 3_500_000, 1_000_000] {
        assert!(ui.click("previous-change").unwrap());
        assert_eq!(pinned(&mut ui), Some((TARGET, at)));
    }
    ui.render().unwrap();
    assert!(ui.element("mark-1000000").unwrap().is_some());
    assert!(ui.click("next-change").unwrap());
    assert_eq!(pinned(&mut ui), Some((TARGET, 3_500_000)));
    assert!(ui.element("state-gaps").unwrap().is_some());

    // A click selects the time under the pointer. Arrows leave from there.
    let b = ui
        .element(format!("state-ribbon-{mode}"))
        .unwrap()
        .unwrap()
        .bounds;
    let position = [b.x + b.width * 0.7, b.y + b.height / 2.];
    let (button, modifiers) = (rxui::PointerButton::Primary, Default::default());
    for event in [
        rxui::PointerEvent::Down {
            position,
            button,
            modifiers,
        },
        rxui::PointerEvent::Up {
            position,
            button,
            modifiers,
        },
    ] {
        ui.pointer(event).unwrap();
    }
    let (_, at) = pinned(&mut ui).unwrap();
    assert!(at > 3_500_000 && at < 6_000_000);
    key(&mut ui, rxui::KeyboardKey::ArrowLeft);
    let (_, change) = pinned(&mut ui).unwrap();
    assert_eq!(change, if at > 4_500_000 { 4_500_000 } else { 3_500_000 });

    // The charts show the same instant until the tab follows live data.
    assert!(ui.click("page-charts").unwrap());
    ui.render().unwrap();
    assert!(ui.element("chart-stack").unwrap().is_some());
    assert_eq!(pinned(&mut ui), Some((TARGET, change)));
    assert!(ui.click("measure").unwrap());
    assert_eq!(pinned(&mut ui), None);
    assert!(ui.click("measure").unwrap());
    assert!(ui.click("page-states").unwrap());
    assert!(ui.click("freeze").unwrap());
    assert!(ui.read(|d| !d.tabs[0].work.frozen));
    ui.resize([960, 660]);
    ui.parts().1.set_theme(crate::view::themes().light).unwrap();
    ui.render().unwrap();
    assert!(ui.element("next-change").unwrap().is_some());

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("status.mcap");
    status_file(&path, 6_000_000);
    let root = ui.entity().clone();
    ui.runtime().update(|cx| {
        root.update(cx, |d, _| {
            d.media.files.push(Playback::open(&path).unwrap());
            d.media.selected = Some(0);
            d.playback().span = 400_000;
        })
    });
    assert!(ui.click("page-states").unwrap());
    ui.render().unwrap();
    assert!(ui.click("next-change").unwrap());
    assert_eq!(pinned(&mut ui), Some((TARGET, 500_000)));
    assert!(ui.read(|d| d.media.files[0].position(Instant::now()) > 0));
    ui.render().unwrap();
    assert!(ui.click("mark-500000").unwrap());
    assert!(ui.click("play").unwrap());
    assert_eq!(pinned(&mut ui), None);
}

#[test]
fn state_lanes_show_names_and_preserve_unknown_codes() {
    use verlet_core::{ScalarType, VariantPolicy, VariantTable};
    let table = VariantTable::new(
        ScalarType::U8,
        VariantPolicy::Open,
        vec![(1, "Tracking".into())],
    )
    .unwrap();
    let d = Descriptor::scalar(ScalarType::U8)
        .with_variants(table)
        .unwrap();
    assert_eq!(state_text(&d, Scalar::Integer(1)), "Tracking");
    assert_eq!(state_text(&d, Scalar::Integer(2)), "Unknown (2)");
    assert_eq!(
        Scalar::Integer(1).variant(&d).as_deref(),
        Some("Tracking (1)")
    );
}
