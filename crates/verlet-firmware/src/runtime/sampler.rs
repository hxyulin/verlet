//! State shared by the control tick and the transport context, and the
//! tick's side of it.
//!
//! Every shared word is an atomic that one side stores and the other loads.
//! Nothing compares and swaps, so the core builds for a Cortex-M0, and
//! neither context ever waits for the other.

use core::sync::atomic::{
    AtomicU8, AtomicU16, AtomicU32,
    Ordering::{Acquire, Relaxed, Release},
};

use super::catalog::Catalog;
use super::wire::SET_HANDLES;

/// Selector of a request that disarms a set. 0 and 1 select a configuration.
pub(crate) const DISARM: u32 = 2;
/// Bytes of a ring record before its values: length, stream, sequence, time.
pub(crate) const RECORD_PREFIX: usize = 15;

/// One of the two layouts of a set. The port fills the one the sampler does
/// not use, then publishes its index.
pub(crate) struct SetConfig {
    pub period: AtomicU16,
    pub stream: AtomicU16,
    pub count: AtomicU16,
    /// Bytes of one ring record, with its length byte.
    pub record: AtomicU16,
    pub handles: [AtomicU16; SET_HANDLES],
}

pub(crate) struct SetShared {
    /// A counter above a two-bit selector. Stored by the port.
    pub request: AtomicU32,
    /// The last request the sampler applied, stored after the three words below.
    pub ack: AtomicU32,
    /// The sequence after the last observation of the stream that request ended.
    pub final_next: AtomicU32,
    /// Target time of the tick that applied the request, low word first.
    pub cutover: [AtomicU32; 2],
    /// Observations of this set that found the ring full.
    pub dropped: AtomicU32,
    pub configs: [SetConfig; 2],
}

impl SetShared {
    pub const fn new() -> Self {
        const fn config() -> SetConfig {
            SetConfig {
                period: AtomicU16::new(0),
                stream: AtomicU16::new(0),
                count: AtomicU16::new(0),
                record: AtomicU16::new(0),
                handles: [const { AtomicU16::new(0) }; SET_HANDLES],
            }
        }
        Self {
            request: AtomicU32::new(0),
            ack: AtomicU32::new(0),
            final_next: AtomicU32::new(0),
            cutover: [const { AtomicU32::new(0) }; 2],
            dropped: AtomicU32::new(0),
            configs: [config(), config()],
        }
    }

    /// Whether the sampler has applied the latest request. Only then may the
    /// port write either configuration.
    pub fn settled(&self) -> bool {
        self.ack.load(Acquire) == self.request.load(Relaxed)
    }

    /// Publishes a new request with `selector`. Port only.
    pub fn submit(&self, selector: u32) {
        let counter = (self.request.load(Relaxed) >> 2).wrapping_add(1);
        self.request.store(counter << 2 | selector, Release);
    }
}

pub(crate) struct Control {
    /// Ring index of the next record the sampler writes.
    pub head: AtomicU32,
    /// Ring index of the next record the port reads.
    pub tail: AtomicU32,
    /// Calls of `Sampler::sample` so far.
    pub ticks: AtomicU32,
    /// Zero without a lease, else a number that changes with every lease.
    pub lease: AtomicU32,
    /// Low word of the target time at which the lease ends.
    pub deadline: AtomicU32,
}

impl Control {
    pub const fn new() -> Self {
        Self {
            head: AtomicU32::new(0),
            tail: AtomicU32::new(0),
            ticks: AtomicU32::new(0),
            lease: AtomicU32::new(0),
            deadline: AtomicU32::new(0),
        }
    }
}

/// The shared state without its const parameters.
#[derive(Clone, Copy)]
pub(crate) struct View<'a> {
    pub control: &'a Control,
    pub sets: &'a [SetShared],
    /// Whole records: a length byte, then stream, sequence, time and values.
    /// One byte stays free so a full ring differs from an empty one.
    pub ring: &'a [AtomicU8],
}

impl View<'_> {
    pub fn next(&self, at: usize) -> usize {
        if at + 1 == self.ring.len() { 0 } else { at + 1 }
    }
}

/// What the sampler remembers about one set between ticks.
pub(crate) struct SetLocal {
    applied: u32,
    /// Index of the configuration in use, or [`DISARM`].
    active: u32,
    period: u16,
    /// Ticks to skip before the next observation.
    wait: u16,
    sequence: u32,
}

impl SetLocal {
    pub const fn new() -> Self {
        Self {
            applied: 0,
            active: DISARM,
            period: 0,
            wait: 0,
            sequence: 0,
        }
    }
}

/// The control tick's handle. Call [`Sampler::sample`] last in each tick.
pub struct Sampler<'a> {
    pub(crate) view: View<'a>,
    pub(crate) catalog: &'static Catalog,
    pub(crate) wake: Option<fn()>,
    pub(crate) sets: &'a mut [SetLocal],
    /// The lease number and deadline last seen, and whether that lease ran out.
    pub(crate) lease: (u32, u32),
    pub(crate) expired: bool,
}

impl Sampler<'_> {
    /// Copies every due subscription set into the sample ring, stamped with
    /// `now_us`, the target's monotonic time in microseconds.
    ///
    /// Call it once per control tick, after the tick has published its
    /// mirrors. It never waits, encodes or touches a peripheral. A record
    /// that does not fit the ring is dropped whole and counted. The sequence
    /// of its set still advances, so the host sees the exact loss.
    pub fn sample(&mut self, now_us: u64) {
        let control = self.view.control;
        control
            .ticks
            .store(control.ticks.load(Relaxed).wrapping_add(1), Relaxed);
        let leased = self.leased(now_us);
        let mut wake = false;
        for (shared, local) in self.view.sets.iter().zip(self.sets.iter_mut()) {
            let request = shared.request.load(Acquire);
            if request != local.applied {
                let ended = if local.active == DISARM {
                    0
                } else {
                    local.sequence
                };
                let selector = request & 3;
                let period = match shared.configs.get(selector as usize) {
                    Some(config) => config.period.load(Relaxed),
                    None => 0,
                };
                // A layout change at the same period keeps its sampling phase.
                if local.active == DISARM || period != local.period {
                    local.wait = 0;
                }
                local.active = if period == 0 { DISARM } else { selector };
                (local.period, local.sequence, local.applied) = (period, 0, request);
                shared.final_next.store(ended, Relaxed);
                shared.cutover[0].store(now_us as u32, Relaxed);
                shared.cutover[1].store((now_us >> 32) as u32, Relaxed);
                shared.ack.store(request, Release);
                wake = true;
            }
            let Some(config) = shared.configs.get(local.active as usize) else {
                continue;
            };
            if !leased {
                continue;
            }
            if local.wait != 0 {
                local.wait -= 1;
                continue;
            }
            local.wait = local.period - 1;
            let sequence = local.sequence;
            local.sequence = sequence.wrapping_add(1);
            if push(self.view, self.catalog, config, sequence, now_us) {
                wake = true;
            } else {
                shared
                    .dropped
                    .store(shared.dropped.load(Relaxed).wrapping_add(1), Relaxed);
            }
        }
        if wake && let Some(wake) = self.wake {
            wake();
        }
    }

    /// Whether a lease is running. A transport task that stopped polling
    /// cannot keep the tick sampling past the deadline.
    fn leased(&mut self, now_us: u64) -> bool {
        let control = self.view.control;
        let lease = control.lease.load(Acquire);
        if lease == 0 {
            return false;
        }
        let seen = (lease, control.deadline.load(Relaxed));
        if seen != self.lease {
            (self.lease, self.expired) = (seen, false);
        }
        // A lease lasts seconds, so the wrapped difference stays far inside
        // half the range. The flag keeps an expiry seen past the wrap.
        if (now_us as u32).wrapping_sub(seen.1) as i32 >= 0 {
            self.expired = true;
        }
        !self.expired
    }
}

/// Appends one record, or returns false and leaves the ring as it was.
fn push(view: View<'_>, catalog: &Catalog, config: &SetConfig, sequence: u32, now_us: u64) -> bool {
    let len = usize::from(config.record.load(Relaxed));
    let head = view.control.head.load(Relaxed) as usize;
    let tail = view.control.tail.load(Acquire) as usize;
    let capacity = view.ring.len();
    if head >= capacity || len > (tail + capacity - head - 1) % capacity {
        return false;
    }
    let mut at = head;
    let mut put = |bytes: &[u8]| {
        for &byte in bytes {
            view.ring[at].store(byte, Relaxed);
            at = view.next(at);
        }
    };
    put(&[len as u8]);
    put(&config.stream.load(Relaxed).to_le_bytes());
    put(&sequence.to_le_bytes());
    put(&now_us.to_le_bytes());
    let count = usize::from(config.count.load(Relaxed));
    for handle in config.handles.iter().take(count) {
        // The port validated every handle before it published this layout.
        let Some(row) = catalog.row(handle.load(Relaxed)) else {
            return false;
        };
        put(&row.load().to_le_bytes()[..row.width()]);
    }
    view.control.head.store(at as u32, Release);
    true
}
