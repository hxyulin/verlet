//! A synthetic 100 Hz control loop. Every tenth cycle, a long poll in
//! another executor pushes the control task past its 3 ms deadline.

use std::{
    env,
    error::Error,
    thread,
    time::{Duration, Instant},
};
use verlet_recording::{
    TraceWriter,
    verlet_trace::{Event, Kind::*, TaskInfo},
};

fn main() -> Result<(), Box<dyn Error>> {
    let path = env::args_os().nth(1).ok_or("expected a new MCAP path")?;
    let mut writer = TraceWriter::create(path, "scheduler-demo")?;
    for (executor, task, name, deadline_us) in [
        (1, 1, "control", Some(3_000)),
        (1, 2, "telemetry", None),
        (2, 3, "sensor", None),
    ] {
        writer.task(TaskInfo {
            task,
            name,
            period_us: Some(10_000),
            deadline_us,
        })?;
        writer.event(Event {
            time_us: 0,
            executor,
            kind: Spawn(task),
        })?;
    }
    let start = Instant::now();
    for cycle in 0..40 {
        let base = cycle * 10_000;
        let sample = if cycle % 10 == 9 { 2_500 } else { 400 };
        for (offset, executor, kind) in [
            (0, 1, Ready(1)),
            (100, 1, PollStart),
            (200, 1, PollBegin(1)),
            (500, 2, Ready(3)),
            (550, 2, PollStart),
            (600, 2, PollBegin(3)),
            (600 + sample, 2, PollEnd(3)),
            (650 + sample, 2, ExecutorIdle),
            (800 + sample, 1, PollEnd(1)),
            (850 + sample, 1, ExecutorIdle),
            (4_000, 1, Ready(2)),
            (4_500, 1, PollStart),
            (4_600, 1, PollBegin(2)),
            (6_000, 1, PollEnd(2)),
            (6_100, 1, ExecutorIdle),
        ] {
            // One transport gap cuts a poll. Keep its partial interval
            // visible, but exclude it from the timing statistics.
            if cycle == 15 && offset == 6_000 {
                writer.event(Event {
                    time_us: base + offset,
                    executor: 0,
                    kind: Lost(1),
                })?;
            } else {
                writer.event(Event {
                    time_us: base + offset,
                    executor,
                    kind,
                })?;
            }
        }
        thread::sleep(Duration::from_micros(base + 10_000).saturating_sub(start.elapsed()));
        writer.flush()?;
    }
    writer.finish()?;
    Ok(())
}
