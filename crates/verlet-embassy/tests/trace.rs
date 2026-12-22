//! Feeds a local profiler by hand, then runs the hooks of `profiler!` and
//! `#[verlet::task]` under a real `embassy-executor` on the mock time
//! driver. A task spends time by advancing the mock clock inside its poll.
//! The test wakes tasks through signals, as an interrupt handler would. The
//! mock driver cannot be read while it fires a timer, which the hooks do.

use std::sync::atomic::{AtomicU32, Ordering};

use embassy_executor::SpawnError;
use embassy_executor::raw::Executor;
use embassy_futures::yield_now;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, MockDriver};
use verlet::trace::{Counters, Event, Kind, Label, Profiler, TaskInfo, TaskState};
use verlet_embassy as verlet;

const A: u32 = 0x2000_0100;
const B: u32 = 0x2000_0200;
/// The thread executor and an interrupt executor that preempts it.
const THREAD: u32 = 1;
const IRQ: u32 = 2;

fn feed<const T: usize, const E: usize>(profiler: &Profiler<T, E>, steps: &[(u64, u32, Kind)]) {
    for &(time, executor, kind) in steps {
        profiler.record(Some(time), executor, kind);
    }
}

fn events<const T: usize, const E: usize>(profiler: &Profiler<T, E>) -> Vec<Event> {
    std::iter::from_fn(|| profiler.pop_event()).collect()
}

static CONTROL: Label = Label {
    name: "control",
    period_us: Some(1_000),
    deadline_us: Some(50),
};

#[test]
fn a_poll_is_timed_from_its_wake_to_its_end() {
    let profiler = Profiler::<2, 8>::new();
    let steps = [
        (100, THREAD, Kind::Spawn(A)),
        (100, THREAD, Kind::Ready(A)),
        (110, THREAD, Kind::PollStart),
        (120, THREAD, Kind::PollBegin(A)),
        (150, THREAD, Kind::PollEnd(A)),
        (151, THREAD, Kind::ExecutorIdle),
    ];
    feed(&profiler, &steps[..2]);
    assert_eq!(profiler.find(A).unwrap().state, TaskState::Ready);
    feed(&profiler, &steps[2..4]);
    assert_eq!(profiler.find(A).unwrap().state, TaskState::Polling);
    feed(&profiler, &steps[4..]);

    let task = profiler.find(A).unwrap();
    assert_eq!((task.task, task.executor, task.label), (A, THREAD, None));
    assert_eq!(task.info(), None);
    assert_eq!(task.state, TaskState::Idle);
    assert_eq!((task.wakes, task.polls, task.deadline_misses), (1, 1, 0));
    assert_eq!(task.latency.last_us, 20);
    assert_eq!(task.poll_elapsed.last_us, 30);
    assert_eq!(task.poll_exclusive.last_us, 30);
    assert_eq!(task.response.last_us, 50);
    assert_eq!(task.wake_interval.count, 0);
    assert_eq!(profiler.tasks().count(), 1);

    let expected: Vec<_> = steps
        .iter()
        .map(|&(time_us, executor, kind)| Event {
            time_us,
            executor,
            kind,
        })
        .collect();
    assert_eq!(events(&profiler), expected);
    assert_eq!(profiler.counters(), Counters::default());
}

#[test]
fn timing_keeps_the_extremes_and_the_mean() {
    let profiler = Profiler::<1, 0>::new();
    feed(&profiler, &[(0, THREAD, Kind::Spawn(A))]);
    assert_eq!(profiler.find(A).unwrap().poll_elapsed.mean_us(), None);
    for (begin, end) in [(10, 40), (100, 110), (200, 280)] {
        feed(
            &profiler,
            &[
                (begin, THREAD, Kind::PollBegin(A)),
                (end, THREAD, Kind::PollEnd(A)),
            ],
        );
    }
    let elapsed = profiler.find(A).unwrap().poll_elapsed;
    assert_eq!(
        (
            elapsed.count,
            elapsed.last_us,
            elapsed.min_us,
            elapsed.max_us
        ),
        (3, 80, 10, 80)
    );
    assert_eq!((elapsed.total_us, elapsed.mean_us()), (120, Some(40)));
}

#[test]
fn a_wake_during_the_poll_belongs_to_the_next_poll() {
    let profiler = Profiler::<1, 0>::new();
    feed(
        &profiler,
        &[
            (100, THREAD, Kind::Spawn(A)),
            (100, THREAD, Kind::Ready(A)),
            (120, THREAD, Kind::PollBegin(A)),
            (130, THREAD, Kind::Ready(A)),
        ],
    );
    assert_eq!(profiler.find(A).unwrap().state, TaskState::Polling);
    feed(&profiler, &[(150, THREAD, Kind::PollEnd(A))]);

    let task = profiler.find(A).unwrap();
    // Measured from the wake at 100, not the one at 130.
    assert_eq!(task.response.last_us, 50);
    assert_eq!(task.state, TaskState::Ready);
    assert_eq!(task.wake_interval.last_us, 30);

    feed(
        &profiler,
        &[
            (160, THREAD, Kind::PollBegin(A)),
            (170, THREAD, Kind::PollEnd(A)),
        ],
    );
    let task = profiler.find(A).unwrap();
    assert_eq!((task.wakes, task.polls), (2, 2));
    assert_eq!(task.latency.last_us, 30);
    assert_eq!(task.response.last_us, 40);
    assert_eq!(task.state, TaskState::Idle);
}

#[test]
fn a_task_that_ends_inside_its_poll_keeps_that_poll() {
    let profiler = Profiler::<1, 0>::new();
    feed(
        &profiler,
        &[
            (0, THREAD, Kind::Spawn(A)),
            (0, THREAD, Kind::Ready(A)),
            (10, THREAD, Kind::PollBegin(A)),
            (30, THREAD, Kind::End(A)),
            (35, THREAD, Kind::PollEnd(A)),
        ],
    );
    let task = profiler.find(A).unwrap();
    assert_eq!(task.state, TaskState::Ended);
    assert_eq!((task.polls, task.poll_elapsed.last_us), (1, 25));
    assert_eq!(task.response.last_us, 35);
}

#[test]
fn an_interrupt_can_respawn_before_the_end_hook() {
    for executor in [THREAD, IRQ] {
        let profiler = Profiler::<1, 0>::new();
        feed(
            &profiler,
            &[
                (0, THREAD, Kind::Spawn(A)),
                (10, THREAD, Kind::PollBegin(A)),
                (20, executor, Kind::Spawn(A)),
                (20, executor, Kind::Ready(A)),
                (25, THREAD, Kind::End(A)),
                (30, THREAD, Kind::PollEnd(A)),
            ],
        );
        let task = profiler.find(A).unwrap();
        assert_eq!((task.executor, task.polls, task.wakes), (executor, 0, 1));
        assert_eq!(task.state, TaskState::Ready);
    }
}

#[test]
fn a_reused_id_starts_a_new_lifetime() {
    let profiler = Profiler::<1, 0>::new();
    profiler.label(A, &CONTROL);
    // Labelled through the token, not spawned yet.
    assert_eq!(profiler.find(A), None);
    feed(
        &profiler,
        &[
            (0, THREAD, Kind::Spawn(A)),
            (0, THREAD, Kind::Ready(A)),
            (10, THREAD, Kind::PollBegin(A)),
            (20, THREAD, Kind::End(A)),
            (20, THREAD, Kind::PollEnd(A)),
        ],
    );
    let ended = profiler.find(A).unwrap();
    assert_eq!((ended.label, ended.polls), (Some(&CONTROL), 1));

    // An unchanged task takes the same storage. It is anonymous.
    feed(&profiler, &[(30, IRQ, Kind::Spawn(A))]);
    let task = profiler.find(A).unwrap();
    assert_eq!((task.label, task.polls, task.wakes), (None, 0, 0));
    assert_eq!((task.executor, task.state), (IRQ, TaskState::Idle));
    assert_eq!(task.poll_elapsed.count, 0);

    // A labelled one takes it next.
    feed(&profiler, &[(40, IRQ, Kind::End(A))]);
    profiler.label(A, &CONTROL);
    feed(&profiler, &[(50, THREAD, Kind::Spawn(A))]);
    assert_eq!(
        profiler.find(A).unwrap().info(),
        Some(TaskInfo {
            task: A,
            name: "control",
            period_us: Some(1_000),
            deadline_us: Some(50),
        })
    );
    assert_eq!(profiler.counters().untracked_tasks, 0);
}

#[test]
fn the_open_poll_of_an_ended_task_does_not_count_for_its_successor() {
    let profiler = Profiler::<1, 0>::new();
    feed(
        &profiler,
        &[
            (0, THREAD, Kind::Spawn(A)),
            (10, THREAD, Kind::PollBegin(A)),
            (20, THREAD, Kind::End(A)),
            // An interrupt spawns into the freed storage before the poll
            // of the old task returns.
            (25, IRQ, Kind::Spawn(A)),
            (25, IRQ, Kind::Ready(A)),
            (30, THREAD, Kind::PollEnd(A)),
        ],
    );
    let task = profiler.find(A).unwrap();
    assert_eq!((task.executor, task.polls, task.wakes), (IRQ, 0, 1));
    assert_eq!(task.state, TaskState::Ready);
}

#[test]
fn before_the_clock_polls_count_and_nothing_is_timed() {
    let profiler = Profiler::<1, 8>::new();
    for kind in [Kind::Spawn(A), Kind::Ready(A), Kind::PollBegin(A)] {
        profiler.record(None, THREAD, kind);
    }
    // The HAL starts the time driver inside the first poll.
    feed(&profiler, &[(700, THREAD, Kind::PollEnd(A))]);
    let task = profiler.find(A).unwrap();
    assert_eq!((task.wakes, task.polls), (1, 1));
    assert_eq!(task.poll_elapsed.count, 0);
    assert_eq!(task.latency.count, 0);
    assert_eq!(task.response.count, 0);

    feed(
        &profiler,
        &[
            (800, THREAD, Kind::Ready(A)),
            (810, THREAD, Kind::PollBegin(A)),
            (830, THREAD, Kind::PollEnd(A)),
        ],
    );
    let task = profiler.find(A).unwrap();
    assert_eq!(task.polls, 2);
    assert_eq!(
        (task.poll_elapsed.count, task.poll_elapsed.last_us),
        (1, 20)
    );
    assert_eq!(task.response.last_us, 30);
    // No interval from the untimed wake.
    assert_eq!(task.wake_interval.count, 0);

    let times: Vec<_> = events(&profiler)
        .iter()
        .map(|event| event.time_us)
        .collect();
    assert_eq!(times, [0, 0, 0, 700, 800, 810, 830]);
}

#[test]
fn a_full_ring_overwrites_the_oldest_and_reports_the_loss_first() {
    let profiler = Profiler::<1, 4>::new();
    let kinds = [
        Kind::Spawn(A),
        Kind::Ready(A),
        Kind::PollStart,
        Kind::PollBegin(A),
        Kind::PollEnd(A),
        Kind::ExecutorIdle,
    ];
    for (time, &kind) in (10..).step_by(10).zip(&kinds) {
        profiler.record(Some(time), THREAD, kind);
    }
    assert_eq!(profiler.counters().lost_events, 2);

    let read = events(&profiler);
    assert_eq!(
        read[0],
        Event {
            time_us: 20,
            executor: 0,
            kind: Kind::Lost(2),
        }
    );
    let rest: Vec<_> = read[1..].iter().map(|event| event.kind).collect();
    assert_eq!(rest, kinds[2..]);

    // The loss is reported once. Statistics do not depend on the ring.
    profiler.record(Some(70), THREAD, Kind::PollStart);
    assert_eq!(events(&profiler).len(), 1);
    assert_eq!(profiler.counters().lost_events, 2);
    assert_eq!(profiler.find(A).unwrap().poll_elapsed.last_us, 10);

    let mut out = [read[0]; 2];
    for time in 80..83 {
        profiler.record(Some(time), THREAD, Kind::PollStart);
    }
    assert_eq!(profiler.drain_events(&mut out), 2);
    assert_eq!(out.map(|event| event.time_us), [80, 81]);
    assert_eq!(profiler.drain_events(&mut out), 1);
}

#[test]
fn a_ring_of_zero_events_captures_nothing_and_loses_nothing() {
    let profiler = Profiler::<1, 0>::new();
    feed(&profiler, &[(0, THREAD, Kind::Spawn(A))]);
    assert_eq!(profiler.pop_event(), None);
    assert_eq!(profiler.counters().lost_events, 0);
}

#[test]
fn a_preempting_executor_leaves_elapsed_time_and_reduces_exclusive_time() {
    let profiler = Profiler::<2, 0>::new();
    feed(
        &profiler,
        &[
            (0, THREAD, Kind::Spawn(A)),
            (0, IRQ, Kind::Spawn(B)),
            (100, THREAD, Kind::PollBegin(A)),
            (110, IRQ, Kind::Ready(B)),
            (120, IRQ, Kind::PollBegin(B)),
            (160, IRQ, Kind::PollEnd(B)),
            (200, THREAD, Kind::PollEnd(A)),
        ],
    );
    let (a, b) = (profiler.find(A).unwrap(), profiler.find(B).unwrap());
    assert_eq!(
        (a.poll_elapsed.last_us, a.poll_exclusive.last_us),
        (100, 60)
    );
    assert_eq!((b.poll_elapsed.last_us, b.poll_exclusive.last_us), (40, 40));
    assert_eq!((b.latency.last_us, b.response.last_us), (10, 50));
}

#[test]
fn a_response_longer_than_the_deadline_is_a_miss() {
    let profiler = Profiler::<1, 0>::new();
    profiler.label(A, &CONTROL);
    feed(&profiler, &[(0, THREAD, Kind::Spawn(A))]);
    // Responses of 50, 51 and 50 against a deadline of 50.
    for (wake, end) in [(1_000, 1_050), (2_000, 2_051), (3_000, 3_050)] {
        feed(
            &profiler,
            &[
                (wake, THREAD, Kind::Ready(A)),
                (wake + 45, THREAD, Kind::PollBegin(A)),
                (end, THREAD, Kind::PollEnd(A)),
            ],
        );
    }
    let task = profiler.find(A).unwrap();
    assert_eq!((task.polls, task.deadline_misses), (3, 1));
    assert_eq!((task.response.min_us, task.response.max_us), (50, 51));
    // Short polls. The misses come from the wait before them.
    assert_eq!(task.poll_elapsed.max_us, 6);
    assert_eq!(
        (task.wake_interval.min_us, task.wake_interval.max_us),
        (1_000, 1_000)
    );
}

#[test]
fn a_full_table_keeps_the_events_and_counts_the_task() {
    let profiler = Profiler::<1, 8>::new();
    feed(
        &profiler,
        &[
            (0, THREAD, Kind::Spawn(A)),
            (1, THREAD, Kind::Spawn(B)),
            (2, THREAD, Kind::PollBegin(B)),
            (3, THREAD, Kind::PollEnd(B)),
        ],
    );
    assert_eq!(profiler.counters().untracked_tasks, 1);
    assert_eq!(profiler.find(B), None);
    assert_eq!(events(&profiler).len(), 4);

    // The slot of an ended task goes to the next spawn.
    feed(
        &profiler,
        &[(4, THREAD, Kind::End(A)), (5, THREAD, Kind::Spawn(B))],
    );
    assert_eq!(profiler.find(A), None);
    assert_eq!(profiler.find(B).unwrap().state, TaskState::Idle);
    assert_eq!(profiler.counters().untracked_tasks, 1);
}

#[test]
fn a_ninth_nested_poll_is_counted_and_not_timed() {
    let profiler = Profiler::<9, 0>::new();
    for task in 1..=9 {
        feed(
            &profiler,
            &[
                (0, task, Kind::Spawn(task)),
                (u64::from(task) * 10, task, Kind::PollBegin(task)),
            ],
        );
    }
    assert_eq!(profiler.find(9).unwrap().state, TaskState::Polling);
    for task in (1..=9).rev() {
        feed(&profiler, &[(200, task, Kind::PollEnd(task))]);
    }
    assert_eq!(profiler.counters().untimed_polls, 1);
    let ninth = profiler.find(9).unwrap();
    assert_eq!((ninth.polls, ninth.poll_elapsed.count), (1, 0));
    assert_eq!(ninth.state, TaskState::Idle);
    let eighth = profiler.find(8).unwrap();
    assert_eq!((eighth.polls, eighth.poll_elapsed.last_us), (1, 120));
}

#[test]
fn a_reset_clears_the_numbers_and_keeps_the_task() {
    let profiler = Profiler::<1, 4>::new();
    profiler.label(A, &CONTROL);
    feed(
        &profiler,
        &[
            (0, THREAD, Kind::Spawn(A)),
            (0, THREAD, Kind::Ready(A)),
            (60, THREAD, Kind::PollBegin(A)),
            (70, THREAD, Kind::PollEnd(A)),
            (80, THREAD, Kind::Ready(A)),
        ],
    );
    profiler.reset_stats();
    let task = profiler.find(A).unwrap();
    assert_eq!((task.polls, task.wakes, task.deadline_misses), (0, 0, 0));
    assert_eq!(task.poll_elapsed.count, 0);
    assert_eq!((task.label, task.state), (Some(&CONTROL), TaskState::Ready));
    assert_eq!(profiler.counters().lost_events, 1);
    assert_eq!(events(&profiler).len(), 5);
}

// The rest runs the hooks under an executor.

verlet::profiler!(static PROFILER: tasks = 6, events = 512);

/// The test polls by hand, so a pend has nothing to do.
// SAFETY: `embassy-executor` declares `__pender` with this signature.
#[unsafe(export_name = "__pender")]
fn pender(_context: *mut ()) {}

type Wake = Signal<CriticalSectionRawMutex, ()>;

const PERIOD_US: u32 = 1_000;
static TICKS: AtomicU32 = AtomicU32::new(0);
static TICK: Wake = Signal::new();
static GO: Wake = Signal::new();
static SLOW: Wake = Signal::new();

fn work(micros: u64) {
    MockDriver::get().advance(Duration::from_micros(micros));
}

/// An ordinary Embassy task. Nothing names it.
#[embassy_executor::task]
async fn ordinary() {
    GO.wait().await;
    work(20);
}

#[verlet::task(name = "control", period_us = PERIOD_US, deadline_us = 400)]
async fn control(ticks: &'static AtomicU32) -> ! {
    loop {
        TICK.wait().await;
        work(30);
        ticks.fetch_add(1, Ordering::Relaxed);
    }
}

/// Wakes itself during its first poll and ends in its second.
#[verlet::task(pool_size = 2)]
async fn worker(micros: u64) {
    yield_now().await;
    work(micros);
}

#[verlet::task(deadline_us = 50)]
async fn slow() {
    SLOW.wait().await;
    work(80);
}

fn named(name: &str) -> Vec<verlet::trace::TaskStats> {
    PROFILER
        .tasks()
        .filter(|task| task.label.is_some_and(|label| label.name == name))
        .collect()
}

#[test]
fn the_hooks_profile_ordinary_and_annotated_tasks() {
    MockDriver::get().reset();
    let executor: &'static Executor = Box::leak(Box::new(Executor::new(std::ptr::null_mut())));
    let spawner = executor.spawner();
    // SAFETY: only this thread polls the executor, and never from inside a poll.
    let poll = || unsafe { executor.poll() };

    // As in an image: the first poll runs before the time driver is up.
    assert_eq!(verlet::trace::now(), None);
    work(5_000);
    spawner.spawn(ordinary().unwrap());
    poll();
    verlet::trace::start_clock();
    assert_eq!(verlet::trace::now(), Some(5_000));

    spawner.spawn(control(&TICKS).unwrap());
    spawner.spawn(slow().unwrap());
    let first = worker(10).unwrap();
    let second = worker(15).unwrap();
    let (first_id, second_id) = (first.id(), second.id());
    assert_ne!(first_id, second_id);
    // The pool of two is taken. The wrapper passes the error on.
    assert!(matches!(worker(0), Err(SpawnError::Busy)));
    spawner.spawn(first);
    spawner.spawn(second);

    // Every task reaches its first await. Both workers queue themselves.
    poll();
    // The workers end: 25 us.
    poll();
    // The tick interrupt, 1 ms apart. The control work takes 30 us of it.
    for _ in 0..5 {
        work(u64::from(PERIOD_US) - 30);
        TICK.signal(());
        poll();
    }
    GO.signal(());
    poll();
    // The executor gets to the slow task 20 us after its wake.
    SLOW.signal(());
    work(20);
    poll();
    let ticks = TICKS.load(Ordering::Relaxed);
    assert_eq!(ticks, 5);
    assert_eq!(PROFILER.counters(), Counters::default());

    let control = named("control");
    assert_eq!(control.len(), 1);
    let control = control[0];
    assert_eq!(
        control.info(),
        Some(TaskInfo {
            task: control.task,
            name: "control",
            period_us: Some(PERIOD_US),
            deadline_us: Some(400),
        })
    );
    assert_eq!(control.state, TaskState::Idle);
    assert_eq!(control.executor, executor.id() as u32);
    assert_eq!((control.polls, control.wakes), (ticks + 1, ticks + 1));
    assert_eq!(
        (control.poll_elapsed.max_us, control.poll_exclusive.max_us),
        (30, 30)
    );
    assert_eq!(control.deadline_misses, 0);
    let interval = control.wake_interval;
    assert_eq!(interval.count, ticks);
    // The first one starts at the spawn, 5 us before the first full period.
    assert_eq!((interval.min_us, interval.max_us), (995, 1_000));
    assert_eq!(control.latency.max_us, 0);

    // Both instances of the pool carry the label. Each has its own ID.
    let workers = named("worker");
    assert_eq!(workers.len(), 2);
    for (id, micros) in [(first_id, 10), (second_id, 15)] {
        let worker = PROFILER.find(id).unwrap();
        assert_eq!(worker.info().unwrap().name, "worker");
        assert_eq!(worker.info().unwrap().period_us, None);
        assert_eq!(worker.state, TaskState::Ended);
        assert_eq!((worker.wakes, worker.polls), (2, 2));
        assert_eq!(worker.poll_elapsed.max_us, micros);
    }

    let slow = named("slow")[0];
    assert_eq!(slow.state, TaskState::Ended);
    assert_eq!(slow.poll_elapsed.max_us, 80);
    assert_eq!((slow.latency.last_us, slow.response.last_us), (20, 100));
    assert_eq!(slow.deadline_misses, 1);

    // The task nobody named, by elimination.
    let anonymous: Vec<_> = PROFILER
        .tasks()
        .filter(|task| task.label.is_none())
        .collect();
    assert_eq!(anonymous.len(), 1);
    let ordinary = anonymous[0];
    assert_eq!(ordinary.state, TaskState::Ended);
    assert_eq!((ordinary.wakes, ordinary.polls), (2, 2));
    // Its first poll ran without a clock.
    assert_eq!(
        (ordinary.poll_elapsed.count, ordinary.poll_elapsed.last_us),
        (1, 20)
    );
    assert_eq!(PROFILER.tasks().count(), 5);

    let events = events(&PROFILER);
    assert!(
        events
            .iter()
            .all(|event| !matches!(event.kind, Kind::Lost(_)))
    );
    assert!(
        events
            .windows(2)
            .all(|pair| pair[0].time_us <= pair[1].time_us)
    );
    let kinds = |task: u32| -> Vec<Kind> {
        let of_task = |kind: &Kind| {
            let (Kind::Spawn(id)
            | Kind::Ready(id)
            | Kind::PollBegin(id)
            | Kind::PollEnd(id)
            | Kind::End(id)) = *kind
            else {
                return false;
            };
            id == task
        };
        events
            .iter()
            .map(|event| event.kind)
            .filter(of_task)
            .collect()
    };

    // The early events have no time.
    let early = &events[..6];
    assert_eq!(early[0].kind, Kind::Spawn(ordinary.task));
    assert_eq!(early[5].kind, Kind::ExecutorIdle);
    assert!(early.iter().all(|event| event.time_us == 0));
    assert_eq!(events[6].time_us, 5_000);
    assert_eq!(
        kinds(ordinary.task),
        [
            Kind::Spawn(ordinary.task),
            Kind::Ready(ordinary.task),
            Kind::PollBegin(ordinary.task),
            Kind::PollEnd(ordinary.task),
            Kind::Ready(ordinary.task),
            Kind::PollBegin(ordinary.task),
            Kind::End(ordinary.task),
            Kind::PollEnd(ordinary.task),
        ]
    );
    // The yield queues the worker inside its own poll.
    assert_eq!(
        kinds(first_id),
        [
            Kind::Spawn(first_id),
            Kind::Ready(first_id),
            Kind::PollBegin(first_id),
            Kind::Ready(first_id),
            Kind::PollEnd(first_id),
            Kind::PollBegin(first_id),
            Kind::End(first_id),
            Kind::PollEnd(first_id),
        ]
    );
    let batches = |kind| events.iter().filter(|event| event.kind == kind).count();
    assert_eq!(batches(Kind::PollStart), batches(Kind::ExecutorIdle));
    assert!(
        events
            .iter()
            .all(|event| event.executor == control.executor)
    );

    // A second spawn reuses the storage of the first worker.
    spawner.spawn(worker(1).unwrap());
    let again = PROFILER.find(first_id).unwrap();
    assert_eq!(
        (again.state, again.polls, again.wakes),
        (TaskState::Ready, 0, 1)
    );
    assert_eq!(again.info().unwrap().name, "worker");
}
