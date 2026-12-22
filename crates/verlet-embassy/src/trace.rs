//! Task profiling from the trace callbacks of `embassy-executor`.
//!
//! `embassy-executor` 0.10 calls seven `_embassy_trace_*` functions when its
//! `trace` feature is on. [`profiler!`](crate::profiler) defines them once in
//! the firmware crate and sends each call to a static [`Profiler`]. Tasks
//! need no change. A task the firmware never names is reported under its raw
//! ID, which is the address of its storage today.
//!
//! ```ignore
//! use verlet_embassy as verlet;
//!
//! verlet::profiler!(static PROFILER: tasks = 8, events = 256);
//!
//! #[embassy_executor::main]
//! async fn main(spawner: Spawner) {
//!     let p = embassy_stm32::init(Default::default());
//!     verlet::trace::start_clock();
//!     spawner.spawn(control().unwrap());
//! }
//!
//! #[verlet::task(period_us = 1_000, deadline_us = 1_000)]
//! async fn control() -> ! { /* ... */ }
//! ```
//!
//! Enable `trace` here and `trace` on `embassy-executor` together. The
//! executor feature alone fails to link. This one alone records nothing.
//!
//! This crate defines no hook and does not depend on `embassy-executor`.
//! [`profiler!`](crate::profiler) emits the `#[unsafe(no_mangle)]` functions
//! into the crate that uses it.
//!
//! # What the profiler keeps
//!
//! - **Events.** A ring of the last `events` [`Event`]s. A full ring
//!   overwrites its oldest event. The next [`Profiler::pop_event`] then
//!   returns [`Kind::Lost`] with the number overwritten, before the events
//!   that remain. `events = 0` turns capture off.
//! - **Statistics.** One [`TaskStats`] for each of up to `tasks` tasks. A
//!   spawn that finds the table full still produces events. It adds one to
//!   [`Counters::untracked_tasks`] and gets no statistics.
//!
//! # Time
//!
//! The executor polls the main task before the HAL starts the time driver.
//! Until [`start_clock`] runs, the profiler does not read the clock. Events
//! carry `time_us = 0` and keep their order. Polls are counted. A duration
//! with an end before [`start_clock`] is not measured.
//!
//! A wake calls a hook, and the hook reads `embassy_time::Instant::now`.
//! The time driver must allow that while it wakes a task from its own
//! queue. The `embassy-stm32` drivers do: `now` reads an atomic and a
//! counter register. `embassy_time::MockDriver` does not. It panics when
//! one of its timers wakes a profiled task.
//!
//! # What the durations mean
//!
//! | Field | From | To |
//! | --- | --- | --- |
//! | [`poll_elapsed`](TaskStats::poll_elapsed) | poll begin | poll end |
//! | [`poll_exclusive`](TaskStats::poll_exclusive) | poll begin | poll end, minus nested polls |
//! | [`latency`](TaskStats::latency) | wake | poll begin |
//! | [`response`](TaskStats::response) | wake | poll end |
//! | [`wake_interval`](TaskStats::wake_interval) | wake | next wake |
//!
//! `poll_elapsed` is wall time. It includes every interrupt handler and
//! every higher-priority executor that ran inside the poll.
//!
//! `poll_exclusive` subtracts the polls of other executors that the profiler
//! saw start and end inside this poll. It is **not CPU time**. An interrupt
//! handler that polls no task is invisible to the executor, so its time
//! stays in both fields. `poll_exclusive` is an upper bound on the CPU time
//! of the poll. The subtraction assumes one core.
//!
//! # Deadlines and periods
//!
//! A deadline is relative to a wake. A poll misses a `deadline_us` when its
//! `response` is longer: the task was woken, and the poll that served the
//! wake returned more than `deadline_us` later. The check runs at poll end,
//! so a task that never returns from a poll never counts a miss.
//!
//! This is a deadline per poll, not per job. A job that awaits twice has two
//! wakes and two responses. For a loop of the form
//! `ticker.next().await; work();` one poll is one job, and the deadline is
//! the usual relative deadline of the job.
//!
//! `period_us` is a label. The profiler reports it and enforces nothing.
//! Compare it with `wake_interval`.
//!
//! A wake during the task's own poll starts the response of the next poll.
//! It does not change the poll in progress.
//!
//! # Events for a host
//!
//! A [`Profiler`] is a [`Trace`] source.
//! Put it in `Config::trace` and a host on the link takes records in
//! batches, each on its own request. Nothing leaves the board unasked, and
//! a batch is at most one message.
//!
//! ```ignore
//! let runtime = Runtime::new(&CATALOG, Config { trace: Some(&PROFILER), ..config });
//! let link = link(port, rx, tx).unwrap();
//! PROFILER.mute(link.id());
//! spawner.spawn(link);
//! ```
//!
//! - **Labels.** The label of a task follows its [`Kind::Spawn`]. A host
//!   that attaches later asks for every label again.
//! - **Loss.** Events the ring overwrote arrive as one [`Kind::Lost`]. Size
//!   `events` for the longest pause between two requests.
//! - **The link task.** Serving a request polls the link task, which would
//!   queue new events for the next request without end. [`Profiler::mute`]
//!   keeps the events of that task out of the ring.
//! - **Time.** Events from before [`start_clock`] carry `time_us = 0`.

use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, Ordering};

use critical_section::Mutex;
use verlet_firmware::runtime::Trace;
use verlet_trace::wire::{Codec, MAX_EVENT, MAX_TASK, Record};
pub use verlet_trace::{Event, Kind, TaskInfo};

/// Polls that can be open at once. A poll opens inside another only when an
/// interrupt executor preempts.
const DEPTH: usize = 8;

static CLOCK: AtomicBool = AtomicBool::new(false);

/// Lets the profiler read `embassy_time`. Call it once the HAL has started
/// the time driver, for example after `embassy_stm32::init`.
pub fn start_clock() {
    CLOCK.store(true, Ordering::Relaxed);
}

/// The time the hooks stamp with: `None` before [`start_clock`].
pub fn now() -> Option<u64> {
    CLOCK.load(Ordering::Relaxed).then(crate::now_us)
}

/// What the firmware declares about a task. `#[verlet::task]` builds one.
#[derive(Debug, PartialEq, Eq)]
pub struct Label {
    /// Shown instead of the raw ID. Instances of a pool share it.
    pub name: &'static str,
    /// Intended interval between wakes, in microseconds. Not enforced.
    pub period_us: Option<u32>,
    /// Longest allowed time from a wake to the end of the poll that serves
    /// it, in microseconds.
    pub deadline_us: Option<u32>,
}

/// Durations of one kind, in microseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Timing {
    /// Durations measured. The other fields are zero while this is zero.
    pub count: u32,
    /// The most recent one.
    pub last_us: u32,
    /// The shortest.
    pub min_us: u32,
    /// The longest.
    pub max_us: u32,
    /// The sum.
    pub total_us: u64,
}

impl Timing {
    const ZERO: Self = Self {
        count: 0,
        last_us: 0,
        min_us: 0,
        max_us: 0,
        total_us: 0,
    };

    /// A single duration saturates at `u32::MAX` microseconds, 71 minutes.
    fn add(&mut self, us: u64) {
        let short = u32::try_from(us).unwrap_or(u32::MAX);
        if self.count == 0 || short < self.min_us {
            self.min_us = short;
        }
        if short > self.max_us {
            self.max_us = short;
        }
        self.last_us = short;
        self.count = self.count.saturating_add(1);
        self.total_us = self.total_us.saturating_add(us);
    }

    /// `None` before the first duration.
    pub fn mean_us(&self) -> Option<u32> {
        let mean = self.total_us.checked_div(u64::from(self.count))?;
        Some(u32::try_from(mean).unwrap_or(u32::MAX))
    }
}

/// Where a task is in its lifetime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    /// Waiting for a wake.
    Idle,
    /// Woken and queued.
    Ready,
    /// Inside a poll. A wake during the poll does not change this.
    Polling,
    /// Finished. The statistics stay until the table needs the slot or the
    /// ID is spawned again.
    Ended,
}

/// The statistics of one task lifetime. The [module](self) defines each
/// duration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskStats {
    /// Raw task ID. A later task can reuse it after this one ends.
    pub task: u32,
    /// The executor that runs the task.
    pub executor: u32,
    /// `None` for a task the firmware did not name.
    pub label: Option<&'static Label>,
    /// State at the time of the snapshot.
    pub state: TaskState,
    /// Times the task was queued, the spawn included.
    pub wakes: u32,
    /// Polls that returned, with or without a clock.
    pub polls: u32,
    /// Wall time of a poll. Includes preemption.
    pub poll_elapsed: Timing,
    /// Wall time of a poll minus the nested polls of other executors. An
    /// upper bound on CPU time, not CPU time.
    pub poll_exclusive: Timing,
    /// From a wake to the start of the poll that serves it.
    pub latency: Timing,
    /// From a wake to the end of the poll that serves it.
    pub response: Timing,
    /// Between one wake and the next.
    pub wake_interval: Timing,
    /// Polls with a `response` longer than the label's `deadline_us`.
    pub deadline_misses: u32,
}

impl TaskStats {
    const fn new(task: u32, executor: u32, label: Option<&'static Label>) -> Self {
        Self {
            task,
            executor,
            label,
            state: TaskState::Idle,
            wakes: 0,
            polls: 0,
            poll_elapsed: Timing::ZERO,
            poll_exclusive: Timing::ZERO,
            latency: Timing::ZERO,
            response: Timing::ZERO,
            wake_interval: Timing::ZERO,
            deadline_misses: 0,
        }
    }

    /// The label in the form a recording stores. `None` without a label.
    pub fn info(&self) -> Option<TaskInfo<'static>> {
        self.label.map(|label| TaskInfo {
            task: self.task,
            name: label.name,
            period_us: label.period_us,
            deadline_us: label.deadline_us,
        })
    }
}

/// What the profiler could not record, since boot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Counters {
    /// Events the ring overwrote. Each also appears in a [`Kind::Lost`].
    pub lost_events: u32,
    /// Spawns that found the task table full.
    pub untracked_tasks: u32,
    /// Polls that opened more than eight deep and were not timed.
    pub untimed_polls: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Free,
    /// Labelled through a spawn token. The spawn has not happened yet.
    Labelled,
    Live,
    Ended,
}

#[derive(Clone, Copy)]
struct Slot {
    phase: Phase,
    /// Changes at every reuse, so an open poll of the earlier lifetime
    /// cannot write into this one.
    epoch: u32,
    ready: bool,
    polling: bool,
    /// A host has not been sent the label since it last changed.
    announce: bool,
    /// The wake the next poll serves. `None` without a clock.
    ready_at: Option<u64>,
    last_wake: Option<u64>,
    stats: TaskStats,
}

impl Slot {
    const FREE: Self = Self {
        phase: Phase::Free,
        epoch: 0,
        ready: false,
        polling: false,
        announce: false,
        ready_at: None,
        last_wake: None,
        stats: TaskStats::new(0, 0, None),
    };

    fn reuse(&mut self, phase: Phase, task: u32, executor: u32, label: Option<&'static Label>) {
        *self = Self {
            phase,
            epoch: self.epoch.wrapping_add(1),
            stats: TaskStats::new(task, executor, label),
            ..Self::FREE
        };
    }
}

/// An open poll.
#[derive(Clone, Copy)]
struct Frame {
    task: u32,
    executor: u32,
    /// `None` for a task without statistics.
    slot: Option<usize>,
    epoch: u32,
    begin: Option<u64>,
    /// The wake this poll serves.
    release: Option<u64>,
    /// Elapsed time of the polls that ran inside this one.
    nested_us: u64,
}

impl Frame {
    const EMPTY: Self = Self {
        task: 0,
        executor: 0,
        slot: None,
        epoch: 0,
        begin: None,
        release: None,
        nested_us: 0,
    };
}

struct State<const TASKS: usize, const EVENTS: usize> {
    slots: [Slot; TASKS],
    events: [Event; EVENTS],
    /// Index of the oldest event.
    head: usize,
    len: usize,
    /// Events overwritten since the last `Lost` was popped.
    lost: u32,
    /// Time of the newest overwritten event.
    lost_time_us: u64,
    frames: [Frame; DEPTH],
    depth: usize,
    /// The task whose events stay out of the ring, or zero.
    muted: u32,
    /// Executors whose `PollStart` waits for a task that is not muted.
    held: [u32; DEPTH],
    held_len: usize,
    counters: Counters,
}

impl<const TASKS: usize, const EVENTS: usize> State<TASKS, EVENTS> {
    const NEW: Self = Self {
        slots: [Slot::FREE; TASKS],
        events: [Event {
            time_us: 0,
            executor: 0,
            kind: Kind::PollStart,
        }; EVENTS],
        head: 0,
        len: 0,
        lost: 0,
        lost_time_us: 0,
        frames: [Frame::EMPTY; DEPTH],
        depth: 0,
        muted: 0,
        held: [0; DEPTH],
        held_len: 0,
        counters: Counters {
            lost_events: 0,
            untracked_tasks: 0,
            untimed_polls: 0,
        },
    };

    fn push(&mut self, event: Event) {
        if EVENTS == 0 {
            return;
        }
        if self.len == EVENTS {
            self.lost_time_us = self.events[self.head].time_us;
            self.events[self.head] = event;
            self.head = wrap(self.head + 1, EVENTS);
            self.lost = self.lost.saturating_add(1);
            self.counters.lost_events = self.counters.lost_events.saturating_add(1);
        } else {
            let at = wrap(self.head + self.len, EVENTS);
            self.events[at] = event;
            self.len += 1;
        }
    }

    /// Forgets the held `PollStart` of an executor. False if none is held.
    fn release(&mut self, executor: u32) -> bool {
        let held = &self.held[..self.held_len];
        let Some(at) = held.iter().rposition(|&held| held == executor) else {
            return false;
        };
        self.held.copy_within(at + 1..self.held_len, at);
        self.held_len -= 1;
        true
    }

    /// Queues an event, unless it belongs to the muted task or to a batch
    /// that polled no other task.
    fn capture(&mut self, event: Event) {
        if self.muted == 0 {
            return self.push(event);
        }
        match event.kind {
            Kind::PollStart if self.held_len < DEPTH => {
                self.held[self.held_len] = event.executor;
                self.held_len += 1;
                return;
            }
            Kind::ExecutorIdle if self.release(event.executor) => return,
            Kind::Spawn(task)
            | Kind::Ready(task)
            | Kind::PollBegin(task)
            | Kind::PollEnd(task)
            | Kind::End(task)
                if task == self.muted =>
            {
                return;
            }
            // The batch starts for the host where its first visible poll does.
            Kind::PollBegin(_) if self.release(event.executor) => self.push(Event {
                kind: Kind::PollStart,
                ..event
            }),
            _ => {}
        }
        self.push(event);
    }

    fn mute(&mut self, task: u32) {
        (self.muted, self.held_len) = (task, 0);
    }

    /// Every labelled task is announced again.
    fn rewind(&mut self) {
        let muted = self.muted;
        for slot in &mut self.slots {
            slot.announce =
                slot.phase != Phase::Free && slot.stats.label.is_some() && slot.stats.task != muted;
        }
    }

    /// Encodes the next record for a host at the front of `out`: a label
    /// that waits, or else the oldest event. `None` leaves everything queued.
    fn next(&mut self, codec: &mut Codec, out: &mut [u8]) -> Option<usize> {
        if let Some(slot) = self.slots.iter_mut().find(|slot| slot.announce) {
            if out.len() < MAX_TASK {
                return None;
            }
            slot.announce = false;
            return codec.encode(&Record::Task(slot.stats.info()?), out);
        }
        if out.len() < MAX_EVENT {
            return None;
        }
        let event = self.pop()?;
        // The label follows the spawn, so it names this lifetime.
        if let Kind::Spawn(task) = event.kind
            && let Some(at) = self.find(task)
        {
            self.slots[at].announce = self.slots[at].stats.label.is_some();
        }
        codec.encode(&Record::Event(event), out)
    }

    fn pop(&mut self) -> Option<Event> {
        if self.lost > 0 {
            let kind = Kind::Lost(core::mem::take(&mut self.lost));
            return Some(Event {
                time_us: self.lost_time_us,
                executor: 0,
                kind,
            });
        }
        if self.len == 0 {
            return None;
        }
        let event = self.events[self.head];
        self.head = wrap(self.head + 1, EVENTS);
        self.len -= 1;
        Some(event)
    }

    /// The slot that holds this ID in any phase but `Free`.
    fn find(&self, task: u32) -> Option<usize> {
        self.slots
            .iter()
            .position(|slot| slot.phase != Phase::Free && slot.stats.task == task)
    }

    fn live(&mut self, task: u32) -> Option<(usize, &mut Slot)> {
        let at = self.find(task)?;
        let slot = &mut self.slots[at];
        (slot.phase == Phase::Live).then_some((at, slot))
    }

    /// A free slot, or else the slot of a task that has ended.
    fn vacant(&self) -> Option<usize> {
        let phase = |wanted| self.slots.iter().position(|slot| slot.phase == wanted);
        phase(Phase::Free).or_else(|| phase(Phase::Ended))
    }

    fn label(&mut self, task: u32, label: &'static Label) {
        match self.find(task) {
            Some(at) if self.slots[at].phase != Phase::Ended => {
                self.slots[at].stats.label = Some(label);
                // Before its spawn, the spawn announces it.
                self.slots[at].announce = self.slots[at].phase == Phase::Live;
            }
            // The storage of an ended task is about to run a new one.
            found => {
                if let Some(at) = found.or_else(|| self.vacant()) {
                    self.slots[at].reuse(Phase::Labelled, task, 0, Some(label));
                }
            }
        }
    }

    fn record(&mut self, now: Option<u64>, executor: u32, kind: Kind) {
        self.capture(Event {
            time_us: now.unwrap_or(0),
            executor,
            kind,
        });
        match kind {
            Kind::Spawn(task) => self.spawn(executor, task),
            Kind::Ready(task) => self.ready(now, task),
            Kind::PollBegin(task) => self.poll_begin(now, executor, task),
            Kind::PollEnd(task) => self.poll_end(now, executor, task),
            Kind::End(task) => {
                // Embassy frees the storage just before this hook. An IRQ
                // can respawn the task in between, even on this executor.
                let owner = self.frames[..self.depth]
                    .iter()
                    .rev()
                    .find(|frame| frame.task == task && frame.executor == executor)
                    .map(|frame| (frame.slot, frame.epoch));
                if let Some((at, slot)) = self.live(task)
                    && slot.stats.executor == executor
                    && owner.is_none_or(|key| key == (Some(at), slot.epoch))
                {
                    slot.phase = Phase::Ended;
                }
            }
            Kind::PollStart | Kind::ExecutorIdle | Kind::Lost(_) => {}
        }
    }

    fn spawn(&mut self, executor: u32, task: u32) {
        let found = self.find(task);
        let Some(at) = found.or_else(|| self.vacant()) else {
            self.counters.untracked_tasks = self.counters.untracked_tasks.saturating_add(1);
            return;
        };
        let slot = &mut self.slots[at];
        // A label set through the spawn token belongs to this lifetime. The
        // label of an ended task does not.
        let label = match (found, slot.phase) {
            (Some(_), Phase::Labelled | Phase::Live) => slot.stats.label,
            _ => None,
        };
        slot.reuse(Phase::Live, task, executor, label);
    }

    fn ready(&mut self, now: Option<u64>, task: u32) {
        let Some((_, slot)) = self.live(task) else {
            return;
        };
        slot.stats.wakes = slot.stats.wakes.saturating_add(1);
        slot.ready = true;
        slot.ready_at = now;
        if let Some(now) = now {
            if let Some(last) = slot.last_wake {
                slot.stats.wake_interval.add(now.saturating_sub(last));
            }
            slot.last_wake = Some(now);
        }
    }

    fn poll_begin(&mut self, now: Option<u64>, executor: u32, task: u32) {
        let mut frame = Frame {
            task,
            executor,
            begin: now,
            ..Frame::EMPTY
        };
        if let Some((at, slot)) = self.live(task) {
            slot.polling = true;
            slot.ready = false;
            frame.slot = Some(at);
            frame.epoch = slot.epoch;
            frame.release = slot.ready_at.take();
            if let (Some(now), Some(release)) = (now, frame.release) {
                slot.stats.latency.add(now.saturating_sub(release));
            }
        }
        if self.depth == DEPTH {
            self.counters.untimed_polls = self.counters.untimed_polls.saturating_add(1);
            return;
        }
        self.frames[self.depth] = frame;
        self.depth += 1;
    }

    fn poll_end(&mut self, now: Option<u64>, executor: u32, task: u32) {
        // On one core the open poll that ends is the innermost one.
        let open = &self.frames[..self.depth];
        let Some(at) = open
            .iter()
            .rposition(|frame| frame.task == task && frame.executor == executor)
        else {
            // Opened too deep. The slot still leaves the polling state.
            if let Some(slot) = self.slots.iter_mut().find(|slot| {
                slot.polling && slot.stats.task == task && slot.stats.executor == executor
            }) {
                slot.polling = false;
                slot.stats.polls = slot.stats.polls.saturating_add(1);
            }
            return;
        };
        let frame = self.frames[at];
        let innermost = at + 1 == self.depth;
        self.frames.copy_within(at + 1..self.depth, at);
        self.depth -= 1;

        let elapsed = now
            .zip(frame.begin)
            .map(|(end, begin)| end.saturating_sub(begin));
        if let (true, Some(elapsed), Some(outer)) = (innermost, elapsed, at.checked_sub(1)) {
            let outer = &mut self.frames[outer];
            outer.nested_us = outer.nested_us.saturating_add(elapsed);
        }

        let Some(slot) = frame.slot.and_then(|at| self.slots.get_mut(at)) else {
            return;
        };
        if slot.epoch != frame.epoch {
            return;
        }
        slot.polling = false;
        let stats = &mut slot.stats;
        stats.polls = stats.polls.saturating_add(1);
        if let Some(elapsed) = elapsed {
            stats.poll_elapsed.add(elapsed);
            stats
                .poll_exclusive
                .add(elapsed.saturating_sub(frame.nested_us));
        }
        if let Some((end, release)) = now.zip(frame.release) {
            let response = end.saturating_sub(release);
            stats.response.add(response);
            let deadline = stats.label.and_then(|label| label.deadline_us);
            if deadline.is_some_and(|deadline| response > u64::from(deadline)) {
                stats.deadline_misses = stats.deadline_misses.saturating_add(1);
            }
        }
    }

    fn task(&self, index: usize) -> Option<TaskStats> {
        let slot = self.slots.get(index)?;
        let state = match slot.phase {
            Phase::Free | Phase::Labelled => return None,
            Phase::Ended => TaskState::Ended,
            Phase::Live if slot.polling => TaskState::Polling,
            Phase::Live if slot.ready => TaskState::Ready,
            Phase::Live => TaskState::Idle,
        };
        Some(TaskStats {
            state,
            ..slot.stats
        })
    }

    fn reset_stats(&mut self) {
        for slot in &mut self.slots {
            slot.stats = TaskStats::new(slot.stats.task, slot.stats.executor, slot.stats.label);
            slot.last_wake = None;
        }
    }
}

fn wrap(index: usize, len: usize) -> usize {
    if index >= len { index - len } else { index }
}

/// Statistics for `TASKS` tasks and a ring of `EVENTS` events.
///
/// Every method takes one critical section, so the executor hooks, interrupt
/// handlers and a reader task can share one profiler. No method allocates,
/// blocks or reads the clock outside [`Profiler::record_now`].
///
/// Use [`profiler!`](crate::profiler) for the profiler of an image. A local
/// one works without an executor: feed it with [`Profiler::record`].
pub struct Profiler<const TASKS: usize, const EVENTS: usize> {
    state: Mutex<RefCell<State<TASKS, EVENTS>>>,
}

impl<const TASKS: usize, const EVENTS: usize> Default for Profiler<TASKS, EVENTS> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const TASKS: usize, const EVENTS: usize> Profiler<TASKS, EVENTS> {
    /// An empty profiler. It fits in a `static` and lives in `.bss`.
    pub const fn new() -> Self {
        Self {
            state: Mutex::new(RefCell::new(State::NEW)),
        }
    }

    fn with<R>(&self, f: impl FnOnce(&mut State<TASKS, EVENTS>) -> R) -> R {
        critical_section::with(|cs| f(&mut self.state.borrow_ref_mut(cs)))
    }

    /// Records one observation at a given time. `None` means no clock yet.
    /// Call in observation order. [`Kind::Lost`] is an output and is stored
    /// as given.
    pub fn record(&self, time_us: Option<u64>, executor: u32, kind: Kind) {
        self.with(|state| state.record(time_us, executor, kind));
    }

    /// Records one observation at [`now`]. It reads the clock inside the
    /// critical section, so stored times never decrease.
    pub fn record_now(&self, executor: u32, kind: Kind) {
        self.with(|state| state.record(now(), executor, kind));
    }

    /// Names a task. `#[verlet::task]` calls this with the ID of the spawn
    /// token, before the spawn. For a running task it replaces the label
    /// and keeps the statistics.
    pub fn label(&self, task: u32, label: &'static Label) {
        self.with(|state| state.label(task, label));
    }

    /// Takes the oldest event. After a loss it first returns one
    /// [`Kind::Lost`] with the count, stamped with the time of the newest
    /// lost event.
    pub fn pop_event(&self) -> Option<Event> {
        self.with(State::pop)
    }

    /// Takes events into `out`, oldest first, and returns how many. Each
    /// event has its own critical section.
    pub fn drain_events(&self, out: &mut [Event]) -> usize {
        let mut taken = 0;
        for slot in out.iter_mut() {
            let Some(event) = self.pop_event() else { break };
            *slot = event;
            taken += 1;
        }
        taken
    }

    /// The task in table slot `index`, below `TASKS`. `None` for an empty
    /// slot. A slot keeps its task for the whole lifetime.
    pub fn task(&self, index: usize) -> Option<TaskStats> {
        self.with(|state| state.task(index))
    }

    /// Every task in the table. Each is copied in its own critical section,
    /// so two tasks can come from different instants.
    pub fn tasks(&self) -> impl Iterator<Item = TaskStats> + '_ {
        (0..TASKS).filter_map(|index| self.task(index))
    }

    /// The task with this raw ID, running or ended.
    pub fn find(&self, task: u32) -> Option<TaskStats> {
        self.with(|state| state.find(task).and_then(|at| state.task(at)))
    }

    /// Keeps the events of one task out of the ring, and with them each
    /// executor batch that polls no other task. The statistics of the task
    /// stay. Use it for the task that serves the link, with the ID of its
    /// spawn token, so that draining events does not queue new ones. A
    /// second call replaces the task. Zero mutes none.
    ///
    /// A batch that polls the muted task first starts, for the events, at
    /// its first other poll.
    pub fn mute(&self, task: u32) {
        self.with(|state| state.mute(task));
    }

    /// What was dropped since boot.
    pub fn counters(&self) -> Counters {
        self.with(|state| state.counters)
    }

    /// Clears the counts and durations of every task to start a measurement
    /// window. Labels, states, events and [`Counters`] stay.
    pub fn reset_stats(&self) {
        self.with(State::reset_stats);
    }
}

/// Hands the labels and events to a host in the encoding of
/// [`verlet_trace::wire`]. Each record has its own critical section.
impl<const TASKS: usize, const EVENTS: usize> Trace for Profiler<TASKS, EVENTS> {
    fn drain(&self, rewind: bool, limit: u8, out: &mut [u8]) -> (usize, u8) {
        if rewind {
            self.with(State::rewind);
        }
        let mut codec = Codec::new();
        let (mut len, mut count) = (0, 0);
        while count < limit
            && let Some(used) = self.with(|state| state.next(&mut codec, &mut out[len..]))
        {
            len += used;
            count += 1;
        }
        (len, count)
    }
}

/// Defines the profiler of the image and installs it as the trace hooks of
/// `embassy-executor`.
///
/// ```ignore
/// verlet_embassy::profiler!(pub static PROFILER: tasks = 8, events = 256);
/// ```
///
/// `tasks` is the size of the statistics table and `events` the size of the
/// event ring. The static is a [`Profiler`](crate::trace::Profiler).
///
/// Use it once per image. It defines the seven `_embassy_trace_*` symbols
/// and `_verlet_trace_label` with `#[unsafe(no_mangle)]`, so a second use,
/// or another crate that installs trace hooks, fails to link. This crate
/// itself defines none of them.
#[macro_export]
macro_rules! profiler {
    ($(#[$attr:meta])* $vis:vis static $name:ident: tasks = $tasks:expr, events = $events:expr $(,)?) => {
        $(#[$attr])*
        $vis static $name: $crate::trace::Profiler<{ $tasks }, { $events }> =
            $crate::trace::Profiler::new();

        const _: () = {
            use $crate::trace::Kind;

            // SAFETY: `embassy-executor` declares each `_embassy_trace_*`
            // symbol with this signature, and `#[verlet_embassy::task]`
            // declares `_verlet_trace_label` with this one. All are safe to
            // call from any context.
            #[unsafe(no_mangle)]
            fn _embassy_trace_poll_start(executor: u32) {
                $name.record_now(executor, Kind::PollStart);
            }
            // SAFETY: as above.
            #[unsafe(no_mangle)]
            fn _embassy_trace_executor_idle(executor: u32) {
                $name.record_now(executor, Kind::ExecutorIdle);
            }
            // SAFETY: as above.
            #[unsafe(no_mangle)]
            fn _embassy_trace_task_new(executor: u32, task: u32) {
                $name.record_now(executor, Kind::Spawn(task));
            }
            // SAFETY: as above.
            #[unsafe(no_mangle)]
            fn _embassy_trace_task_ready_begin(executor: u32, task: u32) {
                $name.record_now(executor, Kind::Ready(task));
            }
            // SAFETY: as above.
            #[unsafe(no_mangle)]
            fn _embassy_trace_task_exec_begin(executor: u32, task: u32) {
                $name.record_now(executor, Kind::PollBegin(task));
            }
            // SAFETY: as above.
            #[unsafe(no_mangle)]
            fn _embassy_trace_task_exec_end(executor: u32, task: u32) {
                $name.record_now(executor, Kind::PollEnd(task));
            }
            // SAFETY: as above.
            #[unsafe(no_mangle)]
            fn _embassy_trace_task_end(executor: u32, task: u32) {
                $name.record_now(executor, Kind::End(task));
            }
            // SAFETY: as above.
            #[unsafe(no_mangle)]
            fn _verlet_trace_label(task: u32, label: &'static $crate::trace::Label) {
                $name.label(task, label);
            }
        };
    };
}
