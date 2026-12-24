use super::*;
use crate::{Pump, Runtime, media::Playback};
use std::{collections::VecDeque, path::PathBuf};

fn example(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../verlet-web/fixtures")
        .join(name)
}

/// The 8138 records of the example trace: four tasks on two executors.
fn records() -> Vec<TraceRecord> {
    let file = std::fs::File::open(example("tasks.mcap")).unwrap();
    let recording =
        verlet_recording::Recording::any_from_reader(std::io::BufReader::new(file)).unwrap();
    recording.trace().unwrap().records().to_vec()
}

/// Replays scripted reads, then reports nothing new.
struct Script {
    reads: VecDeque<Result<Vec<TraceRecord>, String>>,
    count: Arc<Mutex<usize>>,
    closed: Arc<AtomicBool>,
}

impl Source for Script {
    async fn close(self) {}

    async fn read(&mut self) -> Result<Vec<TraceRecord>, String> {
        *self.count.lock().unwrap() += 1;
        self.reads.pop_front().unwrap_or(Ok(vec![]))
    }
}

impl Drop for Script {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Relaxed);
    }
}

struct Probe {
    count: Arc<Mutex<usize>>,
    closed: Arc<AtomicBool>,
}

fn start(trace: &mut Trace, reads: Vec<Result<Vec<TraceRecord>, String>>, limit: usize) -> Probe {
    let probe = Probe {
        count: Arc::default(),
        closed: Arc::default(),
    };
    let script = Script {
        reads: reads.into(),
        count: probe.count.clone(),
        closed: probe.closed.clone(),
    };
    trace.start(async move { Ok(script) }, limit, || {});
    probe
}

fn until(mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(5), "worker timeout");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn a_capture_publishes_lanes_and_stops_on_request() {
    let records = records();
    let total = records.len() as u64;
    let batches = records.chunks(1000).map(|c| Ok(c.to_vec())).collect();
    let mut trace = Trace::default();
    let probe = start(&mut trace, batches, LIMIT);
    assert!(trace.running());
    until(|| {
        trace.sync();
        trace.records == total
    });
    let lanes = trace.panel.lanes().unwrap().clone();
    assert_eq!(lanes.rows.len(), 4);
    assert_eq!(lanes.rows[0].label(), "control");
    assert!(trace.panel.following());
    assert_eq!((trace.dropped, trace.error.as_deref()), (0, None));

    // An idle worker waits between reads.
    let before = *probe.count.lock().unwrap();
    std::thread::sleep(Duration::from_millis(100));
    assert!(*probe.count.lock().unwrap() - before <= 10);

    trace.stop();
    until(|| {
        trace.sync();
        !trace.running()
    });
    assert!(probe.closed.load(Ordering::Relaxed));
    // The timeline stays for inspection.
    assert_eq!(trace.panel.lanes().unwrap().rows.len(), 4);
    assert_eq!(trace.error, None);
}

#[test]
fn the_live_buffer_is_bounded() {
    let records = records();
    let total = records.len() as u64;
    let batches = records.chunks(500).map(|c| Ok(c.to_vec())).collect();
    let mut trace = Trace::default();
    let _probe = start(&mut trace, batches, 2000);
    until(|| {
        trace.sync();
        trace.records == total
    });
    assert!(trace.dropped >= total - 2000, "{}", trace.dropped);
    let lanes = trace.panel.lanes().unwrap();
    // Only the newest part of the second remains.
    assert!(lanes.duration_us() < 500_000, "{}", lanes.duration_us());
    assert!(lanes.rows.iter().any(|row| row.label() == "control"));
}

#[test]
fn a_failed_read_ends_the_capture_and_keeps_the_events() {
    let records = records();
    let mut trace = Trace::default();
    let probe = start(
        &mut trace,
        vec![Ok(records[..3000].to_vec()), Err("target went away".into())],
        LIMIT,
    );
    until(|| {
        trace.sync();
        !trace.running()
    });
    assert_eq!(trace.error.as_deref(), Some("target went away"));
    assert_eq!(trace.records, 3000);
    assert!(!trace.panel.lanes().unwrap().rows.is_empty());
    assert!(probe.closed.load(Ordering::Relaxed));

    // Starting again clears the failure and the old timeline.
    let _probe = start(&mut trace, vec![], LIMIT);
    assert!(trace.running() && trace.error.is_none() && trace.panel.lanes().is_none());
}

#[test]
fn a_source_that_cannot_open_reports_why() {
    let mut trace = Trace::default();
    trace.start(
        async { Err::<Script, _>("another client reads the task trace".into()) },
        LIMIT,
        || {},
    );
    until(|| {
        trace.sync();
        !trace.running()
    });
    assert_eq!(
        trace.error.as_deref(),
        Some("another client reads the task trace")
    );
}

#[test]
fn the_reader_that_holds_the_trace_keeps_stop_while_others_see_it_busy() {
    use crate::actions::DISCONNECTED;
    use verlet_core::{SessionFacts, TraceAccess};
    let trace = |supported, busy| -> Actions {
        SessionFacts {
            trace: Some(TraceAccess::new(supported, busy)),
            ..SessionFacts::default()
        }
        .actions()
        .into()
    };
    let blocked = |desk: &mut Desk, actions: &Actions| match desk.active().trace_control(actions) {
        Control::Blocked(reason) => reason,
        other => panic!("expected a blocked Start, got {other:?}"),
    };
    let mut desk = crate::tests::demo_desk();
    desk.toggle_tasks();
    // Only a Start can find out whether the firmware has a profiler.
    assert_eq!(
        desk.active().trace_control(&trace(None, false)),
        Control::Start
    );
    assert!(blocked(&mut desk, &trace(Some(true), true)).contains("Another reader"));
    assert!(blocked(&mut desk, &trace(Some(false), false)).contains("no task profiler"));

    // The owner reports a held slot to every client, the holder included.
    let probe = start(desk.active().tasks.as_mut().unwrap(), vec![], LIMIT);
    let busy = trace(Some(true), true);
    assert_eq!(desk.active().trace_control(&busy), Control::Stop);
    desk.active().connected = false;
    assert_eq!(desk.active().trace_control(&busy), Control::Stop);
    desk.stop_tasks();
    until(|| probe.closed.load(Ordering::Relaxed));
    until(|| {
        desk.sync_tasks();
        !desk.active().tasks.as_ref().unwrap().running()
    });
    assert_eq!(blocked(&mut desk, &trace(Some(true), false)), DISCONNECTED);
    desk.active().connected = true;
    // After the release the last observed support decides.
    assert_eq!(
        desk.active().trace_control(&trace(Some(true), false)),
        Control::Start
    );
}

#[test]
fn removing_the_tab_ends_its_capture() {
    let mut desk = crate::tests::demo_desk();
    desk.toggle_tasks();
    let probe = start(desk.active().tasks.as_mut().unwrap(), vec![], LIMIT);
    until(|| *probe.count.lock().unwrap() > 0);
    // A local session has no daemon to trace.
    let session = &desk.active().work.session;
    assert!(!available(session, &session.actions()));
    assert!(desk.task_panel().is_some());
    desk.toggle_tasks();
    assert!(desk.active().tasks.is_none() && desk.task_panel().is_none());
    until(|| probe.closed.load(Ordering::Relaxed));

    desk.toggle_tasks();
    let probe = start(desk.active().tasks.as_mut().unwrap(), vec![], LIMIT);
    desk.tabs.clear();
    until(|| probe.closed.load(Ordering::Relaxed));
}

#[test]
fn a_recording_with_only_a_trace_opens_as_a_timeline() {
    let replay = Playback::open(&example("tasks.mcap")).unwrap();
    assert!(replay.tracks.is_empty());
    let tasks = replay.tasks.as_ref().unwrap();
    assert_eq!(tasks.lanes.rows.len(), 4);
    assert_eq!(tasks.panel.lanes().unwrap().rows.len(), 4);
    assert!(replay.recording.duration_us() > 900_000);
    assert_eq!(replay.task_time(0), None);
    let middle = replay.task_time(500_000).unwrap();
    let end = replay.task_time(replay.recording.duration_us()).unwrap();
    assert!(middle < end && end == tasks.lanes.end_us);
    // Another tab of the file shares the reduced lanes.
    let other = replay.another_view().unwrap();
    assert!(Arc::ptr_eq(&other.tasks.unwrap().lanes, &tasks.lanes));
}

#[test]
fn a_recording_with_watches_and_a_trace_opens_both() {
    let replay = Playback::open(&example("tasks-and-watches.mcap")).unwrap();
    assert_eq!(replay.tracks.len(), 1);
    assert_eq!(replay.tracks[0].name, "firmware.sim.speed");
    assert!(replay.tasks.as_ref().unwrap().show);
    assert_eq!(replay.tasks.as_ref().unwrap().lanes.rows.len(), 4);
}

fn offscreen(desk: Desk, size: [u32; 2]) -> rxui::TestUi<Desk> {
    let graphics = pollster::block_on(rxui::drawing::GraphicsContext::headless()).unwrap();
    let mut ui = rxui::TestUi::new(&graphics, size, desk).unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.parts().1.set_theme(crate::view::themes().dark).unwrap();
    ui
}

fn replay_desk(name: &str) -> Desk {
    let mut desk = Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap();
    desk.media
        .files
        .push(Playback::open(&example(name)).unwrap());
    desk.media.selected = Some(0);
    desk
}

/// Runs `f` on the desk, as a listener would.
fn change<R>(ui: &mut rxui::TestUi<Desk>, f: impl FnOnce(&mut Desk) -> R) -> R {
    let root = ui.entity().clone();
    ui.runtime().update(|cx| root.update(cx, |desk, _| f(desk)))
}

fn window(ui: &mut rxui::TestUi<Desk>) -> [u64; 2] {
    let window = change(ui, |d| d.task_panel().unwrap().window());
    [window.start, window.span]
}

fn center(ui: &mut rxui::TestUi<Desk>, key: &str) -> [f32; 2] {
    let b = ui.element(key).unwrap().unwrap().bounds;
    [b.x + b.width / 2., b.y + b.height / 2.]
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_controls_for_recorded_tasks() {
    let size = [1180, 780];
    let mut ui = offscreen(replay_desk("tasks.mcap"), size);
    crate::tests::frame(&mut ui, "tasks-replay", size);
    // A trace without signals shows no charts and no toggle.
    assert!(ui.element("toggle-replay-tasks").unwrap().is_none());
    assert!(ui.element("replay-tasks").unwrap().is_some());
    assert!(ui.element("task-row-0").unwrap().is_some());
    ui.click("timeline").unwrap();
    let at = ui.read(|d| d.media.files[0].position(Instant::now()));
    assert!(at > 0);
    // The pointer zooms about its own time.
    let full = window(&mut ui);
    let [x, y] = center(&mut ui, "task-strip-0");
    ui.pointer(rxui::PointerEvent::Motion {
        position: [x, y],
        modifiers: Default::default(),
    })
    .unwrap();
    ui.wheel([x, y], [0., -200.]).unwrap();
    let zoomed = window(&mut ui);
    assert_ne!(full, zoomed);
    assert!(ui.click("task-fit").unwrap());
    assert_eq!(window(&mut ui), full);
    assert!(ui.click("task-row-1").unwrap());
    assert_eq!(
        change(&mut ui, |d| d
            .task_panel()
            .unwrap()
            .selected()
            .map(|r| r.label())),
        Some("telemetry".into())
    );
    assert!(ui.click("task-sort").unwrap());
    crate::tests::frame(&mut ui, "tasks-replay-selected", size);

    let mut ui = offscreen(replay_desk("tasks-and-watches.mcap"), size);
    crate::tests::frame(&mut ui, "tasks-and-watches", size);
    assert!(ui.element("task-row-0").unwrap().is_some());
    // The signal chart stays above the timeline.
    assert!(ui.element("track-0").unwrap().is_some());
    assert!(ui.click("toggle-replay-tasks").unwrap());
    assert!(ui.element("replay-tasks").unwrap().is_none());
    assert!(ui.click("toggle-replay-tasks").unwrap());
    assert!(ui.element("replay-tasks").unwrap().is_some());
    ui.click("play").unwrap();
    ui.render().unwrap();
    ui.click("close-file").unwrap();
    assert!(ui.read(|d| d.media.files.is_empty()));
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_controls_for_live_tasks() {
    let size = [1180, 780];
    let mut desk = crate::tests::demo_desk();
    desk.toggle_tasks();
    let mut ui = offscreen(desk, size);
    // The demo session is local, so the top bar offers no task trace.
    assert!(ui.element("task-start").unwrap().is_some());
    assert!(ui.element("task-stop").unwrap().is_none());
    assert!(ui.click("task-start").unwrap());
    assert!(change(&mut ui, |d| !d
        .active()
        .tasks
        .as_ref()
        .unwrap()
        .running()));

    let records = records();
    let total = records.len() as u64;
    let probe = change(&mut ui, |d| {
        let batches = records.chunks(1000).map(|c| Ok(c.to_vec())).collect();
        start(d.active().tasks.as_mut().unwrap(), batches, LIMIT)
    });
    until(|| {
        change(&mut ui, |d| {
            d.sync_tasks();
            d.active().tasks.as_ref().unwrap().records == total
        })
    });
    crate::tests::frame(&mut ui, "tasks-live", size);
    assert!(ui.element("task-start").unwrap().is_none());
    assert!(ui.element("task-row-0").unwrap().is_some());
    // The header leaves the whole panel in view, down to its readout.
    assert!(ui.element("task-readout").unwrap().is_some());
    assert!(ui.click("task-follow").unwrap());
    assert!(change(&mut ui, |d| !d.task_panel().unwrap().following()));
    assert!(ui.click("task-stop").unwrap());
    until(|| {
        change(&mut ui, |d| {
            d.sync_tasks();
            !d.active().tasks.as_ref().unwrap().running()
        })
    });
    ui.render().unwrap();
    assert!(probe.closed.load(Ordering::Relaxed));
    assert!(ui.element("task-start").unwrap().is_some());
    // The watches of the tab still work beside the timeline.
    assert!(ui.element(format!("workspace-{}", 0)).unwrap().is_some());
    assert!(ui.click("task-close").unwrap());
    assert!(change(&mut ui, |d| d.active().tasks.is_none()));
    assert!(ui.element("task-trace").unwrap().is_none());
}
