//! An in-process bus with a simulated clock, for tests and demos.
use crate::{
    Body, BusErrorKind, BusInfo, Clock, ControllerState, Frame, Mode, Report, Stage, Stamp,
};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
};

/// How a virtual adapter reports frames that its queue could not hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LossReport {
    /// As an adapter overflow flag, without a count.
    AdapterFlag,
    /// As a kernel queue counter, with the number of lost frames.
    KernelCount,
}

/// The behavior of one virtual adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VirtualOptions {
    /// Reports the adapter holds until the owner polls them. Further
    /// reports are lost.
    pub queue: usize,
    /// The value of the adapter's wrapping 32-bit microsecond counter at
    /// bus time zero, or `None` for an adapter without a clock.
    pub counter: Option<u32>,
    /// How the adapter reports a full queue.
    pub loss: LossReport,
}

impl Default for VirtualOptions {
    /// A 1024-report queue, a counter that starts at zero and loss
    /// reported as an adapter overflow flag.
    fn default() -> Self {
        Self {
            queue: 1024,
            counter: Some(0),
            loss: LossReport::AdapterFlag,
        }
    }
}

struct Queue {
    options: VirtualOptions,
    reports: VecDeque<(Report, Option<Report>)>,
    /// Reports lost since the last one that fit.
    lost: u64,
}

impl Queue {
    fn push(&mut self, now_us: u64, body: Body) {
        if self.reports.len() >= self.options.queue {
            self.lost += 1;
            return;
        }
        let stamp = |body| Report {
            host_us: now_us,
            adapter: self
                .options
                .counter
                .map(|start| Stamp::Wrapping(start.wrapping_add(now_us as u32))),
            body,
        };
        let loss = (self.lost > 0).then(|| {
            stamp(match self.options.loss {
                LossReport::AdapterFlag => Body::Dropped {
                    stage: Stage::Adapter,
                    count: None,
                },
                LossReport::KernelCount => Body::Dropped {
                    stage: Stage::Kernel,
                    count: Some(self.lost),
                },
            })
        });
        self.lost = 0;
        self.reports.push_back((stamp(body), loss));
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Wire {
    now_us: u64,
    adapters: Vec<Weak<Mutex<Queue>>>,
}

/// A simulated bus. Nodes transmit frames onto it and every attached
/// [`VirtualAdapter`] receives them. Time advances only when told to.
#[derive(Clone)]
pub struct VirtualBus {
    name: Arc<str>,
    bitrate: u32,
    wire: Arc<Mutex<Wire>>,
}

impl std::fmt::Debug for VirtualBus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VirtualBus")
            .field("name", &self.name)
            .field("bitrate", &self.bitrate)
            .finish_non_exhaustive()
    }
}

impl VirtualBus {
    /// A bus at time zero with no adapters.
    pub fn new(name: &str, bitrate: u32) -> Self {
        Self {
            name: name.into(),
            bitrate,
            wire: Arc::new(Mutex::new(Wire {
                now_us: 0,
                adapters: vec![],
            })),
        }
    }

    /// The bus time in microseconds.
    pub fn now_us(&self) -> u64 {
        lock(&self.wire).now_us
    }

    /// Moves the bus time forward.
    pub fn advance_us(&self, us: u64) {
        let mut wire = lock(&self.wire);
        wire.now_us = wire.now_us.saturating_add(us);
    }

    /// A simulated node sends a frame. Every attached adapter receives it
    /// at the current bus time.
    pub fn transmit(&self, frame: Frame) {
        self.deliver(Body::Rx(frame));
    }

    /// Every attached adapter reports this controller state.
    pub fn report_state(&self, state: ControllerState) {
        self.deliver(Body::State(state));
    }

    /// Every attached adapter reports this bus error.
    pub fn report_bus_error(&self, kind: BusErrorKind) {
        self.deliver(Body::BusError(kind));
    }

    /// Attaches a listen-only adapter. It receives what happens from now on.
    pub fn attach(&self, options: VirtualOptions) -> VirtualAdapter {
        let queue = Arc::new(Mutex::new(Queue {
            options,
            reports: VecDeque::new(),
            lost: 0,
        }));
        lock(&self.wire).adapters.push(Arc::downgrade(&queue));
        VirtualAdapter {
            info: BusInfo {
                name: self.name.to_string(),
                adapter: "virtual".into(),
                bitrate: self.bitrate,
                data_bitrate: None,
                mode: Mode::ListenOnly,
                clock: match options.counter {
                    Some(_) => Clock::Adapter,
                    None => Clock::Host,
                },
                source_filters: vec![],
            },
            queue,
        }
    }

    fn deliver(&self, body: Body) {
        let mut wire = lock(&self.wire);
        let now_us = wire.now_us;
        wire.adapters.retain(|adapter| {
            let Some(queue) = adapter.upgrade() else {
                return false;
            };
            lock(&queue).push(now_us, body);
            true
        });
    }
}

/// A listen-only adapter on a [`VirtualBus`]. It has no transmit path.
pub struct VirtualAdapter {
    info: BusInfo,
    queue: Arc<Mutex<Queue>>,
}

impl std::fmt::Debug for VirtualAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VirtualAdapter")
            .field("info", &self.info)
            .finish_non_exhaustive()
    }
}

impl VirtualAdapter {
    /// The bus facts this adapter confirmed.
    pub fn info(&self) -> &BusInfo {
        &self.info
    }

    /// The next waiting report. A loss report precedes the first report
    /// that fit after the queue overflowed.
    pub fn poll(&mut self) -> Option<Report> {
        let mut queue = lock(&self.queue);
        let (_, loss) = queue.reports.front_mut()?;
        match loss.take() {
            Some(loss) => Some(loss),
            None => queue.reports.pop_front().map(|(report, _)| report),
        }
    }
}
