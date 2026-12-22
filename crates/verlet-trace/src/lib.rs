//! Execution events shared by firmware profilers and recording readers.
//!
//! Producers report events in observation order. Keep this order even when
//! several events share a timestamp. IDs are opaque and can be reused after
//! a task ends. A recording can start in the middle of an active task.
#![no_std]

#[cfg(feature = "timeline")]
extern crate alloc;
#[cfg(feature = "timeline")]
pub mod timeline;
pub mod wire;

/// A scheduler observation in one target clock domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Event {
    /// Monotonic target time in microseconds, relative to the producer's epoch.
    pub time_us: u64,
    /// Executor ID. Ignored for [`Kind::Lost`].
    pub executor: u32,
    /// The transition observed at this instant.
    pub kind: Kind,
}

/// Task transitions carry the task ID. No event identifies who woke a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The executor starts processing its ready queue.
    PollStart,
    /// The executor finished this batch. Other executors may still be active.
    ExecutorIdle,
    /// Start a new lifetime for this task ID.
    Spawn(u32),
    /// The task was queued. This can happen during its own poll.
    Ready(u32),
    /// The executor starts polling the task.
    PollBegin(u32),
    /// The poll returned. Its elapsed duration includes any preemption.
    PollEnd(u32),
    /// The task finished. The final [`Kind::PollEnd`] may still follow.
    End(u32),
    /// Observations dropped across all executors. Invalidate open intervals.
    Lost(u32),
}

/// Optional application hints for a task. Unlabelled tasks still emit events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskInfo<'a> {
    /// Opaque task ID for the associated lifetime.
    pub task: u32,
    /// Human-readable label. Several instances can have the same name.
    pub name: &'a str,
    /// Intended interval between activations, in microseconds.
    pub period_us: Option<u32>,
    /// Declared relative deadline, in microseconds.
    pub deadline_us: Option<u32>,
}
