//! One bounded capture ring with independent reader cursors.
use crate::{Body, BusEvent, ControllerState, Filter, Report, Stage, Stamp, Unwrapper};
use std::{
    collections::VecDeque,
    num::NonZeroUsize,
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

/// Loss that one stage reported.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Loss {
    /// Number of loss reports.
    pub reports: u64,
    /// Frames lost according to the reports that carried a count.
    pub frames: u64,
    /// Reports without a count. The frames they stand for are unknown.
    pub uncounted: u64,
}

/// Totals since the ring was created. They cover every ingested report and
/// do not depend on any reader. A reader's own loss is not in here.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Events that received a sequence.
    pub events: u64,
    /// Received frames.
    pub rx: u64,
    /// Echoes of transmitted frames.
    pub tx_echoes: u64,
    /// Receive overflows in the adapter.
    pub adapter: Loss,
    /// Receive queue overflows in the operating system.
    pub kernel: Loss,
    /// Reports lost in the host driver callback queue.
    pub backend: Loss,
    /// Bus errors that the adapter reported.
    pub bus_errors: u64,
    /// The latest controller state, if the adapter reported one.
    pub state: Option<ControllerState>,
}

struct State {
    /// The newest events. The last one has sequence `next - 1`.
    events: VecDeque<BusEvent>,
    capacity: usize,
    next: u64,
    last_host_us: u64,
    /// Host time of the newest event that left the ring.
    evicted_host_us: u64,
    closed: bool,
    stats: Stats,
}

struct Shared {
    state: Mutex<State>,
    arrived: Condvar,
}

impl Shared {
    // No critical section can leave the state half updated, so a poisoned
    // lock still guards a consistent ring.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The writing side of a capture. One owner ingests every adapter report.
/// Readers never slow it down: a full ring discards its oldest event.
pub struct Ring {
    shared: Arc<Shared>,
    unwrapper: Unwrapper,
}

impl std::fmt::Debug for Ring {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ring")
            .field("stats", &self.stats())
            .finish_non_exhaustive()
    }
}

impl Ring {
    /// A ring that keeps the newest `capacity` events.
    pub fn new(capacity: NonZeroUsize) -> Self {
        Self {
            shared: Arc::new(Shared {
                state: Mutex::new(State {
                    events: VecDeque::with_capacity(capacity.get()),
                    capacity: capacity.get(),
                    next: 0,
                    last_host_us: 0,
                    evicted_host_us: 0,
                    closed: false,
                    stats: Stats::default(),
                }),
                arrived: Condvar::new(),
            }),
            unwrapper: Unwrapper::new(),
        }
    }

    /// Stores one report and returns its sequence.
    pub fn ingest(&mut self, report: Report) -> u64 {
        let adapter_us = report.adapter.map(|stamp| match stamp {
            Stamp::Micros(us) => us,
            Stamp::Wrapping(raw) => self.unwrapper.unwrap(raw),
        });
        let mut state = self.shared.lock();
        let stats = &mut state.stats;
        stats.events += 1;
        match report.body {
            Body::Rx(_) => stats.rx += 1,
            Body::TxEcho(_) => stats.tx_echoes += 1,
            Body::Dropped { stage, count } => {
                let loss = match stage {
                    Stage::Adapter => Some(&mut stats.adapter),
                    Stage::Kernel => Some(&mut stats.kernel),
                    Stage::Backend => Some(&mut stats.backend),
                    Stage::Reader => None,
                };
                if let Some(loss) = loss {
                    loss.reports += 1;
                    match count {
                        Some(n) => loss.frames = loss.frames.saturating_add(n),
                        None => loss.uncounted += 1,
                    }
                }
            }
            Body::State(controller) => stats.state = Some(controller),
            Body::BusError(_) => stats.bus_errors += 1,
        }
        let sequence = state.next;
        state.next += 1;
        state.last_host_us = state.last_host_us.max(report.host_us);
        if state.events.len() == state.capacity
            && let Some(old) = state.events.pop_front()
        {
            state.evicted_host_us = old.host_us;
        }
        let host_us = state.last_host_us;
        state.events.push_back(BusEvent {
            sequence,
            host_us,
            adapter_us,
            body: report.body,
        });
        drop(state);
        self.shared.arrived.notify_all();
        sequence
    }

    /// Feeds a periodic reading of a wrapping adapter counter. See
    /// [`Unwrapper::sync`].
    pub fn sync_adapter_time(&mut self, raw: u32) {
        self.unwrapper.sync(raw);
    }

    /// A new reader. It receives events ingested from now on.
    pub fn frames(&self, filter: Filter) -> Frames {
        Frames {
            cursor: self.shared.lock().next,
            shared: self.shared.clone(),
            filter,
            skipped: 0,
        }
    }

    /// Totals since the ring was created.
    pub fn stats(&self) -> Stats {
        self.shared.lock().stats
    }
}

impl Drop for Ring {
    /// Readers drain what the ring still holds, then see
    /// [`FrameReceive::Closed`].
    fn drop(&mut self) {
        self.shared.lock().closed = true;
        self.shared.arrived.notify_all();
    }
}

/// The result of waiting for the next event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameReceive {
    /// The next event this reader's filter passes.
    Event(BusEvent),
    /// Nothing arrived in time.
    TimedOut,
    /// The ring is gone and this reader has seen everything it kept.
    Closed,
}

/// One reader's cursor into a [`Ring`]. A reader that falls further behind
/// than the ring's capacity loses the events in between. It then receives
/// one [`Stage::Reader`] loss event with the number of events it skipped.
/// No other reader and no ring total sees that loss.
pub struct Frames {
    shared: Arc<Shared>,
    filter: Filter,
    /// Sequence of the next event to look at.
    cursor: u64,
    skipped: u64,
}

impl std::fmt::Debug for Frames {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Frames")
            .field("cursor", &self.cursor)
            .field("skipped", &self.skipped)
            .finish_non_exhaustive()
    }
}

impl Frames {
    /// The next waiting event, or [`FrameReceive::TimedOut`] if none waits.
    pub fn try_recv(&mut self) -> FrameReceive {
        let shared = self.shared.clone();
        self.take(&shared.lock()).unwrap_or(FrameReceive::TimedOut)
    }

    /// Waits up to `timeout` for the next event.
    pub fn recv_timeout(&mut self, timeout: Duration) -> FrameReceive {
        let shared = self.shared.clone();
        let mut state = shared.lock();
        let start = Instant::now();
        loop {
            if let Some(received) = self.take(&state) {
                return received;
            }
            let Some(left) = timeout
                .checked_sub(start.elapsed())
                .filter(|d| !d.is_zero())
            else {
                return FrameReceive::TimedOut;
            };
            state = shared
                .arrived
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Ring events this reader lost by falling behind, before filtering.
    pub fn skipped(&self) -> u64 {
        self.skipped
    }

    fn take(&mut self, state: &State) -> Option<FrameReceive> {
        let first = state.next - state.events.len() as u64;
        if self.cursor < first {
            let count = first - self.cursor;
            let lost = BusEvent {
                sequence: self.cursor,
                host_us: state.evicted_host_us,
                adapter_us: None,
                body: Body::Dropped {
                    stage: Stage::Reader,
                    count: Some(count),
                },
            };
            self.cursor = first;
            self.skipped += count;
            return Some(FrameReceive::Event(lost));
        }
        while self.cursor < state.next {
            let event = state.events[(self.cursor - first) as usize];
            self.cursor += 1;
            if self.filter.accepts(&event.body) {
                return Some(FrameReceive::Event(event));
            }
        }
        state.closed.then_some(FrameReceive::Closed)
    }
}
