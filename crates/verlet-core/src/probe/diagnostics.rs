//! Passive diagnostics. Reading these counters never opens a memory port.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::{AttachMode, SwdSpeed};
use crate::{CapabilityId, Session};

/// Driver compiled into the process that owns the connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbeDriver {
    /// Exact probe-rs dependency version.
    pub version: String,
    /// The Git build uses Verlet's probe-rs fork.
    pub patched: bool,
    /// Packed CMSIS-DAP reads were compiled in.
    pub batch_enabled: bool,
}

impl ProbeDriver {
    /// Inspect the local build without starting a service or enumerating USB.
    pub fn current() -> Self {
        Self {
            // Both the registry and Git dependency are pinned to this exact version.
            version: "0.32.0".into(),
            patched: cfg!(verlet_probe_fork),
            batch_enabled: cfg!(verlet_probe_batch),
        }
    }
}

/// One shared acquisition, independent of how many cursors consume it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SampleStats {
    /// Watched parent capability.
    pub capability: CapabilityId,
    /// Requested sample frequency.
    pub requested_hz: u32,
    /// Successful observations in the last complete second, once available.
    pub effective_hz: Option<u64>,
    /// Observations since this subscription started.
    pub samples: u64,
    /// Lost source slots, excluding overruns of individual readers.
    pub missed: u64,
}

/// Completed memory reads in a one-second interval.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReadStats {
    /// Successful word payload, including any padding in read blocks.
    pub bytes: u64,
    /// Host time in memory reads, including failed calls. Excludes writes.
    pub busy_us: u64,
}

/// A point-in-time view of one attached SWD session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbeDiagnostics {
    /// Build of the process holding the probe.
    pub driver: ProbeDriver,
    /// Probe backend name from probe-rs.
    pub backend: String,
    /// Selected attachment strategy.
    pub mode: AttachMode,
    /// User's requested clock policy.
    pub requested: SwdSpeed,
    /// Clock reported by the driver, not a wire measurement.
    pub speed_khz: u32,
    /// Packed reads enabled for this adapter.
    pub batch_active: bool,
    /// Last complete second since attach, once available.
    pub reads: Option<ReadStats>,
    /// Failed memory calls since attach.
    pub read_errors: u64,
    /// Currently active sources, in subscription order.
    pub sources: Vec<SampleStats>,
}

// Keep just two buckets. Advancing on observation as well as on publication
// makes idle seconds visible without a timer thread or resetting other readers.
#[derive(Debug)]
struct Seconds<T> {
    start: Instant,
    previous: Option<T>,
    current: T,
}

impl<T: Default> Default for Seconds<T> {
    fn default() -> Self {
        Self {
            start: Instant::now(),
            previous: None,
            current: T::default(),
        }
    }
}

impl<T: Default> Seconds<T> {
    fn advance(&mut self, now: Instant) {
        let elapsed = now.saturating_duration_since(self.start).as_secs();
        if elapsed != 0 {
            self.start += Duration::from_secs(elapsed);
            let last = std::mem::take(&mut self.current);
            self.previous = Some(if elapsed == 1 { last } else { T::default() });
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Samples {
    rate: Seconds<u64>,
    samples: u64,
    missed: u64,
}

impl Samples {
    pub(crate) fn publish(&mut self, count: u64, gap: bool) {
        if gap {
            self.missed += count;
        } else {
            self.rate.advance(Instant::now());
            self.rate.current += count;
            self.samples += count;
        }
    }

    pub(crate) fn snapshot(
        &mut self,
        capability: CapabilityId,
        requested_hz: u32,
        now: Instant,
    ) -> SampleStats {
        self.rate.advance(now);
        SampleStats {
            capability,
            requested_hz,
            effective_hz: self.rate.previous,
            samples: self.samples,
            missed: self.missed,
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct Reads {
    rate: Seconds<ReadStats>,
    errors: u64,
}

impl Reads {
    pub(super) fn record(&mut self, start: Instant, end: Instant, words: usize, success: bool) {
        self.rate.advance(end);
        // Reads are serialized. Split busy time at the interval boundary,
        // crediting payload only when a call actually completes.
        let boundary = self.rate.start;
        if let Some(last) = &mut self.rate.previous {
            last.busy_us += boundary
                .saturating_duration_since(start)
                .as_micros()
                .min(1_000_000) as u64;
        }
        self.rate.current.busy_us += end
            .saturating_duration_since(start.max(boundary))
            .as_micros() as u64;
        if success {
            self.rate.current.bytes += words as u64 * 4;
        } else {
            self.errors += 1;
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct ConnectionStats {
    pub backend: String,
    pub mode: AttachMode,
    pub requested: SwdSpeed,
    pub speed_khz: u32,
    pub batch_active: bool,
    /// The open device is a simulated board, not a probe.
    pub simulated: bool,
    pub reads: Arc<Mutex<Reads>>,
}

impl Session {
    /// Snapshot local counters without taking the probe lock or generating traffic.
    /// Layout previews, mock targets and closed sessions have no live diagnostics.
    pub fn probe_diagnostics(&self) -> Option<ProbeDiagnostics> {
        let link = self.probe.as_ref()?.connection.as_ref()?;
        let sources = self.shared.probe_sources()?;
        let mut reads = link.reads.lock().expect("probe counters poisoned");
        reads.rate.advance(Instant::now());
        Some(ProbeDiagnostics {
            driver: ProbeDriver::current(),
            backend: link.backend.clone(),
            mode: link.mode,
            requested: link.requested,
            speed_khz: link.speed_khz,
            batch_active: link.batch_active,
            reads: reads.rate.previous,
            read_errors: reads.errors,
            sources,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_busy_time_and_counts_only_successful_payloads() {
        let mut reads = Reads::default();
        let at = |ms| reads.rate.start + Duration::from_millis(ms);
        let [a, b, c, d, e, f] = [900, 1100, 1150, 1200, 2000, 4500].map(at);
        reads.record(a, b, 3, true);
        assert_eq!(
            reads.rate.previous,
            Some(ReadStats {
                busy_us: 100_000,
                bytes: 0
            })
        );
        reads.record(c, d, 4, false);
        reads.rate.advance(e);
        assert_eq!(
            reads.rate.previous,
            Some(ReadStats {
                busy_us: 150_000,
                bytes: 12
            })
        );
        assert_eq!(reads.errors, 1);
        reads.rate.advance(f);
        assert_eq!(reads.rate.previous, Some(ReadStats::default()));
    }

    #[test]
    fn counts_missing_slots_and_expires_the_rate_without_losing_totals() {
        let mut samples = Samples::default();
        samples.publish(1, false);
        samples.publish(7, true);
        let start = samples.rate.start;
        let mut snapshot =
            |s| samples.snapshot("x".parse().unwrap(), 100, start + Duration::from_secs(s));
        assert_eq!(snapshot(0).effective_hz, None);
        assert_eq!(snapshot(1).effective_hz, Some(1));
        assert_eq!(snapshot(1).missed, 7);
        assert_eq!(snapshot(4).effective_hz, Some(0));
        assert_eq!(snapshot(4).samples, 1);
    }
}
