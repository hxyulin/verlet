//! Exercise the real executor on a deterministic clock. The two tasks share
//! a queue so a ready task can wait for its predecessor to yield.

use embassy_executor::{Spawner, raw::Executor};
use embassy_time::{Duration, MockDriver};
use verlet_embassy as verlet;
use verlet_recording::{Recording, TraceWriter};

verlet::profiler!(static PROFILER: tasks = 2, events = 32);

fn advance(us: u64) {
    MockDriver::get().advance(Duration::from_micros(us));
}

// SAFETY: This test binary provides the only Embassy pender. The test drives
// the executor synchronously and the opaque context is never dereferenced.
#[unsafe(no_mangle)]
fn __pender(_: *mut ()) {}

#[embassy_executor::task]
async fn link(spawner: Spawner) {
    advance(75);
    spawner.spawn(control().unwrap());
    advance(200);
}

#[verlet::task(period_us = 1_000, deadline_us = 300)]
async fn control() {
    advance(80);
    // The second activation starts 40 µs before the first poll returns.
    let mut first = true;
    std::future::poll_fn(|cx| {
        if first {
            first = false;
            cx.waker().wake_by_ref();
            advance(40);
            std::task::Poll::Pending
        } else {
            std::task::Poll::Ready(())
        }
    })
    .await;
    advance(30);
}

fn run_tasks() -> u32 {
    let executor = Box::leak(Box::new(Executor::new(std::ptr::null_mut())));
    let spawner = executor.spawner();
    advance(25);
    let token = link(spawner).unwrap();
    let link_id = token.id();
    spawner.spawn(token);
    // The default executor drains the tasks ready at entry. The first call
    // runs link, the second runs control, and the third resumes control.
    for _ in 0..3 {
        // SAFETY: This is the only caller. Neither the pender nor the tasks
        // call poll, and the executor lives for the duration of the process.
        unsafe { executor.poll() };
    }
    link_id
}

#[test]
fn replay_matches_executor_stats_for_anonymous_and_named_tasks() {
    verlet::trace::start_clock();
    let link_id = run_tasks();
    let link = PROFILER.find(link_id).unwrap();
    assert_eq!(link.info(), None);
    assert_eq!(link.poll_elapsed.total_us, 275);
    let control = PROFILER.tasks().find(|t| t.task != link_id).unwrap();
    let info = control.info().unwrap();
    assert_eq!(info.name, "control");
    assert_eq!(control.polls, 2);
    assert_eq!(control.latency.max_us, 200);
    assert_eq!(control.latency.total_us, 240);
    assert_eq!(control.poll_elapsed.total_us, 150);
    assert_eq!(control.response.max_us, 320);
    assert_eq!(control.deadline_misses, 1);

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tasks.mcap");
    let mut recorder = TraceWriter::create(&path, "bench").unwrap();
    recorder.task(info).unwrap();
    while let Some(event) = PROFILER.pop_event() {
        recorder.event(event).unwrap();
    }
    assert_eq!(recorder.finish().unwrap().lost, 0);

    let recording = Recording::open_trace(path).unwrap();
    let timeline = recording.trace().unwrap().timeline();
    assert_eq!(timeline.malformed, 0);
    assert!(timeline.losses.is_empty());
    assert_eq!(timeline.lanes.len(), 2);
    for task in [link, control] {
        let lane = timeline
            .lanes
            .iter()
            .find(|lane| lane.task == task.task)
            .unwrap();
        assert!(lane.spawned && lane.ended);
        assert_eq!(lane.executor, task.executor);
        assert_eq!(lane.name.as_deref(), task.info().map(|i| i.name));
        assert_eq!(lane.period_us, task.info().and_then(|i| i.period_us));
        assert_eq!(lane.deadline_us, task.info().and_then(|i| i.deadline_us));
        let stats = lane.stats();
        assert_eq!(stats.incomplete, 0);
        assert_eq!(stats.polls, u64::from(task.polls));
        assert_eq!(stats.poll_us, task.poll_elapsed.total_us);
        assert_eq!(stats.wait_us, task.latency.total_us);
        assert_eq!(stats.response_max_us, u64::from(task.response.max_us));
        assert_eq!(stats.deadline_misses, u64::from(task.deadline_misses));
    }
}
