use super::*;
use crate::{media::Playback, rig::demo::command, tests::demo_desk};
use rxui::{TestUi, drawing::GraphicsContext};
use std::{path::Path, time::Duration};
use verlet_core::{WatchEvent, WatchOptions};
use verlet_recording::{Capture, Request};

fn until(desk: &mut Desk, condition: impl Fn(&Desk) -> bool) {
    let start = Instant::now();
    loop {
        desk.refresh();
        if condition(desk) {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(3), "reader timeout");
        std::thread::sleep(Duration::from_millis(4));
    }
}

/// The elbow lags the command by 150 ms, so compare against that time.
fn assert_demo_pose(pose: &Pose) {
    let at = pose.at.unwrap();
    for (joint, [measured, commanded]) in pose.readings.iter().enumerate() {
        for (reading, delay) in [(measured, 150_000), (commanded, 0)] {
            assert_eq!(reading.evidence, Evidence::Fresh);
            let time = reading.sample.unwrap().time_us;
            assert!(time <= at);
            let expected = command(time.saturating_sub(delay))[joint];
            let actual = reading.angle.unwrap().to_degrees();
            assert!((actual - expected).abs() < 1e-3, "{actual} != {expected}");
        }
    }
}

fn arm_desk() -> Desk {
    let mut desk = demo_desk();
    desk.bind_demo_arm();
    assert_eq!(desk.charts().rig.error, None);
    until(&mut desk, |d| {
        let rows = &d.tabs[0].work.rows;
        rows.len() == 8 && rows.iter().all(|r| r.live.events.len() > 20)
    });
    desk
}

fn arm_file(path: &Path) {
    let mut desk = demo_desk();
    let requests = ["arm.state", "arm.command", "motor.state"].map(|id| Request {
        id: id.parse().unwrap(),
        selection: vec![],
        options: WatchOptions::new(100).binding(
            // Keep one stream on another clock.
            if id == "motor.state" {
                "mock"
            } else {
                "telemetry"
            }
            .parse()
            .unwrap(),
        ),
        origin_json: None,
    });
    Capture::subscribe(desk.active().work.session.local(), requests)
        .unwrap()
        .write(path, std::num::NonZeroU64::new(90), || false)
        .unwrap();
}

#[test]
fn live_joints_use_calibrated_samples_and_freeze_with_the_view() {
    let mut desk = arm_desk();
    assert_demo_pose(&desk.chart_board().pose());

    desk.active().work.freeze();
    let frozen = desk.chart_board().pose();
    let end = desk.active().work.rows[2].live.latest();
    until(&mut desk, |d| d.tabs[0].work.rows[2].live.latest() > end);
    let later = desk.chart_board().pose();
    assert_eq!((later.at, &later.readings), (frozen.at, &frozen.readings));
    // The model follows the pinned source time across page changes.
    let pinned = frozen.at.unwrap() - 100_000;
    desk.turn_page(crate::charts::Page::States);
    desk.charts().pinned = Some((ClockSource::Target, pinned));
    desk.turn_page(crate::charts::Page::Model);
    let earlier = desk.chart_board().pose();
    assert_eq!(earlier.at.unwrap() + 100_000, frozen.at.unwrap());
    assert_demo_pose(&earlier);
    desk.charts().pinned = Some((ClockSource::Host, 10));
    assert_eq!(desk.chart_board().pose().at, frozen.at);
}

#[test]
fn stopping_or_removing_a_watch_is_visible_in_the_pose() {
    let mut desk = arm_desk();
    let shoulder = desk.charts().rig.channels[1][0].signal.unwrap();
    let work = &mut desk.active().work;
    let row = work.rows.iter_mut().find(|r| r.node == shoulder).unwrap();
    row.stop();
    let last = row.live.latest().unwrap();
    until(&mut desk, |d| {
        d.chart_board().pose().at.unwrap() > last + 100_000
    });
    let pose = desk.chart_board().pose();
    let [measured, _] = &pose.readings[1];
    assert_eq!(measured.evidence, Evidence::Ended);
    assert_eq!(measured.sample.unwrap().time_us, last);

    desk.active().work.remove(shoulder);
    let pose = desk.chart_board().pose();
    assert_eq!(pose.readings[1][0].evidence, Evidence::NotWatched);
    let links = rig::chain(pose.readings.each_ref().map(|r| &r[0]));
    assert_eq!(
        links.map(|l| l.trust),
        [Trust::Known, Trust::Unknown, Trust::Unknown]
    );
}

#[test]
fn replay_reads_the_index_at_the_source_time_in_both_directions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arm.mcap");
    arm_file(&path);
    let mut desk = demo_desk();
    desk.media.files.push(Playback::open(&path).unwrap());
    desk.media.selected = Some(0);
    desk.bind_demo_arm();
    assert_eq!(desk.charts().rig.error, None);
    // A narrow chart window must not limit the model's lookup.
    desk.playback().span = 10_000;
    let events = desk.media.files[0].recording.clone();
    for index in [80, 40, 60] {
        let position = events.seek(0)[index].elapsed_us;
        desk.playback().seek(position);
        let board = desk.chart_board();
        let pose = board.pose();
        assert_eq!(pose.clock, Some(ClockSource::Target));
        assert_eq!(pose.at, board.selected_time(ClockSource::Target));
        assert_demo_pose(&pose);
    }

    let file = &desk.media.files[0];
    let yaw = &file.tracks[desk.media.files[0].charts.rig.channels[0][0]
        .signal
        .unwrap()];
    let at = desk.chart_board().pose().at.unwrap();
    let time = |at| file.event_at(yaw, at).as_ref().map(WatchEvent::time_us);
    assert_eq!(time(at), Some(at));
    assert!(time(at - 1).unwrap() < at);
    assert_eq!(time(0).filter(|&t| t > 0), None);
    assert!(matches!(
        file.event_at(yaw, u64::MAX),
        Some(WatchEvent::Sample(_))
    ));
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_controls_for_the_model_view() {
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut ui = TestUi::new(&graphics, [1180, 780], demo_desk()).unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    let themes = crate::view::themes();
    ui.parts().1.set_theme(themes.dark).unwrap();
    if !cfg!(feature = "experimental-model") {
        assert!(ui.element("page-model").unwrap().is_none());
        return;
    }
    assert!(ui.click("page-model").unwrap());
    let empty = ui.render().unwrap();
    assert!(ui.click("rig-demo").unwrap());
    let entity = ui.entity().clone();
    let refresh = |ui: &mut TestUi<Desk>, ready: &dyn Fn(&Desk) -> bool| {
        let start = Instant::now();
        while !ui.read(ready) {
            assert!(start.elapsed() < Duration::from_secs(3), "reader timeout");
            std::thread::sleep(Duration::from_millis(5));
            ui.runtime()
                .update(|cx| entity.update(cx, |d, _| d.refresh()));
        }
    };
    refresh(&mut ui, &|d| {
        let pose = d.chart_board().pose();
        pose.readings.iter().flatten().all(|r| r.angle.is_some())
            && pose.at.is_some_and(|t| t > 400_000)
    });
    assert!(ui.click("freeze").unwrap());
    let dark = ui.render().unwrap();
    assert_ne!(dark, empty);

    // A drag orbits the camera without touching the pose.
    let pose = ui.read(|d| d.chart_board().pose().readings);
    let b = ui.element("rig-canvas").unwrap().unwrap().bounds;
    let center = [b.x + b.width / 2., b.y + b.height / 2.];
    let modifiers = rxui::Modifiers::default();
    let button = PointerButton::Primary;
    ui.pointer(rxui::PointerEvent::Down {
        position: center,
        button,
        modifiers,
    })
    .unwrap();
    let position = [center[0] + 40., center[1] + 10.];
    ui.pointer(rxui::PointerEvent::Motion {
        position,
        modifiers,
    })
    .unwrap();
    ui.pointer(rxui::PointerEvent::Up {
        position,
        button,
        modifiers,
    })
    .unwrap();
    ui.wheel(center, [0., -40.]).unwrap();
    assert!(ui.read(|d| {
        let camera = d.tabs[0].work.charts.rig.camera;
        camera.yaw != Camera::default().yaw && camera.zoom > 1.
    }));
    assert_eq!(ui.read(|d| d.chart_board().pose().readings), pose);
    assert!(ui.click("rig-reset").unwrap());

    ui.parts().1.set_theme(themes.light).unwrap();
    ui.resize([960, 660]);
    assert!(ui.click("joint-1").unwrap());
    let light = ui.render().unwrap();
    assert_eq!(light.len(), 960 * 660 * 4);

    // Rebind through the picker, then edit the offset.
    assert!(ui.click("rig-clear-1-Measured").unwrap());
    assert!(ui.read(|d| d.chart_board().pose().readings[1][0].evidence == Evidence::Unbound));
    ui.render().unwrap();
    assert!(ui.click("rig-signal-1-Measured").unwrap());
    ui.text_input(rxui::TextInputEvent::Insert("state.shoulder".into()))
        .unwrap();
    ui.key(rxui::KeyEvent {
        key: KeyboardKey::Enter,
        physical_key: Default::default(),
        pressed: true,
        repeat: false,
        modifiers,
    })
    .unwrap();
    let raw = ui.read(|d| d.chart_board().pose().readings[1][0].angle.unwrap());
    assert!(ui.click("rig-offset-1-Measured").unwrap());
    ui.text_input(rxui::TextInputEvent::Insert("-35".into()))
        .unwrap();
    let shoulder = |d: &Desk| d.chart_board().pose().readings[1][0].angle.unwrap();
    assert!((ui.read(shoulder) - raw + 35f64.to_radians()).abs() < 1e-9);

    // Held and unknown links use their own drawing paths.
    let elbow = ui.read(|d| d.tabs[0].work.charts.rig.channels[2][0].signal.unwrap());
    ui.runtime().update(|cx| {
        entity.update(cx, |d, _| {
            let work = &mut d.active().work;
            work.follow();
            let shoulder = work.charts.rig.channels[1][0].signal;
            let row = work.rows.iter_mut().find(|r| Some(r.node) == shoulder);
            row.unwrap().stop();
            work.remove(elbow);
        })
    });
    let degraded = ui.render().unwrap();
    assert_ne!(degraded, light);

    // The charts keep their own state across a round trip.
    let charts = ui.read(|d| d.tabs[0].work.charts.list().len());
    assert!(ui.click("page-charts").unwrap());
    assert!(ui.element("chart-1").unwrap().is_some());
    assert_eq!(ui.read(|d| d.tabs[0].work.charts.list().len()), charts);
}
