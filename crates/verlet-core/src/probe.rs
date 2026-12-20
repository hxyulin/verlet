//! Experimental, opt-in SWD reads for single-core Cortex-M targets.
//!
//! Pick an attachment explicitly. Neither mode guarantees uninterrupted execution.
//! The caller supplies the RAM layout for the running firmware and drives polling
//! with [`ProbeTarget::sample_due`]. No background thread or automatic reconnect.

use std::num::NonZeroU32;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use probe_rs::config::{MemoryRange, MemoryRegion, Registry};
use probe_rs::probe::{DebugProbeSelector, Probe, WireProtocol, list::Lister};
use probe_rs_target::{ApAddress, CoreAccessOptions};

use crate::owner::SessionOwner;
use crate::provider::{Driver, Plan, Sampler};
use crate::{
    Acquisition, Availability, Binding, Capability, CapabilityId, ClockSource, Connection,
    Descriptor, Device, Error, Interface, Operation, Role, ScalarType, Session, Signature, Source,
    SourceError, SubscriptionSpec, Target, TargetId, Transport, Unit, Value,
};

mod link;
use link::Link;

/// How to establish access to the same RAM. There is no fallback between modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttachMode {
    /// Open the Arm memory port without initializing core debugging.
    MemAp,
    /// Allow probe-rs to halt cores and clear breakpoints on attach and drop.
    Debug,
}

/// A probe interface found during enumeration. This identifies no particular board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeSelector(DebugProbeSelector);

impl ProbeSelector {
    /// Enumerate probes without attaching to a target.
    pub fn list() -> Vec<Self> {
        Lister::new()
            .list_all()
            .into_iter()
            .map(|info| Self(info.into()))
            .collect()
    }

    fn open(&self) -> Result<Probe, Error> {
        let probes = Lister::new().list_all();
        let mut matches = probes.iter().filter(|info| self.0.matches_probe(info));
        let info = matches
            .next()
            .ok_or(Error::Source(SourceError::Disconnected))?;
        if matches.next().is_some() {
            return Err(failed("ambiguous probe selector"));
        }
        if self.0 != DebugProbeSelector::from(info) {
            return Err(failed("probe identity changed since enumeration"));
        }
        info.open().map_err(failed)
    }
}

impl std::fmt::Display for ProbeSelector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// A single aligned, little-endian IEEE 754 word in the running image.
/// The memory map can verify RAM bounds but cannot establish the firmware type.
#[derive(Debug, Clone)]
pub struct F32Signal {
    /// Stable capability identity.
    pub id: CapabilityId,
    /// Byte address of the four-byte word.
    pub address: u64,
    /// Unit of the decoded value.
    pub unit: Unit,
    /// Expose polling up to this rate. `None` exposes only one-shot reads.
    pub max_rate_hz: Option<u32>,
}

/// The sole owner of an SWD connection. Clone sessions to share it.
#[derive(Debug)]
pub struct ProbeTarget {
    owner: SessionOwner,
    speed_khz: u32,
}

fn failed(error: impl std::fmt::Display) -> Error {
    Error::Source(SourceError::Failed(error.to_string()))
}

impl ProbeTarget {
    /// Open one selected interface. Validate every declaration before opening it.
    ///
    /// Use only with a known chip and matching firmware layout. Debug mode can
    /// interrupt the firmware even if no client ever calls [`Session::read`].
    ///
    /// # Example
    ///
    /// ```no_run
    /// use verlet_core::{TargetId, Unit};
    /// use verlet_core::probe::{AttachMode, F32Signal, ProbeSelector, ProbeTarget};
    ///
    /// fn observe(probe: &ProbeSelector, board: TargetId, chip: &str, address: u64)
    ///     -> Result<(), verlet_core::Error>
    /// {
    ///     let signal = F32Signal {
    ///         id: "encoder.speed".parse()?,
    ///         address,
    ///         unit: Unit::RadiansPerSecond,
    ///         max_rate_hz: Some(100),
    ///     };
    ///     let id = signal.id.clone();
    ///     let mut target = ProbeTarget::attach(
    ///         board, probe, chip, std::num::NonZeroU32::new(1_000).expect("nonzero SWD speed"), AttachMode::MemAp, vec![signal],
    ///     )?;
    ///     let session = target.open()?;
    ///     let mut watch = session.watch(&id, 10)?;
    ///     target.sample_due();
    ///     println!("{:?}", watch.poll()?);
    ///     Ok(())
    /// }
    /// ```
    ///
    /// # Errors
    /// Rejects unsupported chips, invalid RAM layouts, ambiguous or busy probes
    /// and attachment failures. Verlet never retries in a different mode.
    pub fn attach(
        id: TargetId,
        selector: &ProbeSelector,
        chip: &str,
        speed_khz: NonZeroU32,
        mode: AttachMode,
        signals: Vec<F32Signal>,
    ) -> Result<Self, Error> {
        Self::connect(id, selector, chip, speed_khz, mode, signals, || {
            selector.open()
        })
    }

    fn connect(
        id: TargetId,
        selector: &ProbeSelector,
        target_name: &str,
        speed_khz: NonZeroU32,
        mode: AttachMode,
        signals: Vec<F32Signal>,
        open: impl FnOnce() -> Result<Probe, Error>,
    ) -> Result<Self, Error> {
        let chip = Registry::from_builtin_families()
            .get_target_by_name(target_name)
            .map_err(failed)?;
        if !chip.name.eq_ignore_ascii_case(target_name) {
            return Err(Error::InvalidMetadata("exact chip name"));
        }
        let [core] = chip.cores.as_slice() else {
            return Err(Error::InvalidMetadata("single-core target"));
        };
        let CoreAccessOptions::Arm(options) = &core.core_access_options else {
            return Err(Error::InvalidMetadata("Arm access options"));
        };
        let ApAddress::V1(port) = options.ap else {
            return Err(Error::InvalidMetadata("APv1 memory port"));
        };
        if !core.core_type.is_cortex_m() || options.targetsel.is_some() {
            return Err(Error::InvalidMetadata("single-drop Cortex-M"));
        }
        if signals.is_empty() {
            return Err(Error::InvalidMetadata("empty memory layout"));
        }
        let target = Target {
            id,
            connection: Connection {
                device: Device::Probe,
                interface: Interface::Debug,
                transport: Transport::Swd,
            },
        };
        let mut owner = SessionOwner::new(target, Driver::Uncached(Instant::now()));
        // Only live plans hold this link. In-flight observations may finish
        // after the owner closes. Catalog snapshots cannot keep the probe open.
        let link = Arc::new(Mutex::new(None::<Link>));
        for signal in signals {
            let address = signal.address;
            let end = address
                .checked_add(4)
                .ok_or(Error::InvalidMetadata("RAM word end"))?;
            let in_ram = chip
                .memory_map
                .iter()
                .filter_map(MemoryRegion::as_ram_region)
                .any(|ram| {
                    ram.is_readable()
                        && ram.accessible_by(&core.name)
                        && ram.range.contains_range(&(address..end))
                });
            if !address.is_multiple_of(4) || !in_ram {
                return Err(Error::InvalidMetadata("aligned word in readable RAM"));
            }
            let link = Arc::clone(&link);
            signal.register(&mut owner, move || {
                let mut guard = link.lock().map_err(|_| SourceError::Disconnected)?;
                let access = guard.as_mut().ok_or(SourceError::Disconnected)?;
                let result = access.read_word(address);
                if matches!(result, Err(SourceError::Disconnected)) {
                    *guard = None;
                }
                result
            })?;
        }
        let lease = link::Lease::reserve(selector)?;
        let mut probe = open()?;
        probe.select_protocol(WireProtocol::Swd).map_err(failed)?;
        let speed_khz = probe.set_speed(speed_khz.get()).map_err(failed)?;
        let access = Link::attach(lease, probe, chip, port, mode)?;
        *link.lock().map_err(|_| failed("probe lock poisoned"))? = Some(access);
        Ok(Self { owner, speed_khz })
    }

    /// Actual SWD clock selected by the probe, independent of the poll rate.
    pub fn speed_khz(&self) -> u32 {
        self.speed_khz
    }

    /// Share this connection and its catalog with another client.
    ///
    /// # Errors
    /// Returns a disconnect error if the probe has gone away.
    pub fn open(&self) -> Result<Session, Error> {
        self.owner.open()
    }

    /// Time until the next poll, or `None` when no watches are due or scheduled.
    ///
    /// Recheck after adding a watch, which can bring the deadline forward.
    pub fn next_poll_in(&self) -> Option<Duration> {
        let due = self.owner.next_due_us()?;
        let now = self
            .owner
            .session
            .shared
            .with_driver(|driver| Ok(driver.now()))
            .ok()?;
        Some(Duration::from_micros(due.saturating_sub(now)))
    }

    /// Perform one synchronous polling pass for all readers.
    pub fn sample_due(&mut self) {
        self.owner.sample_due();
    }
}

impl F32Signal {
    fn register(
        self,
        owner: &mut SessionOwner,
        read_word: impl Fn() -> Result<u32, SourceError> + Send + Sync + 'static,
    ) -> Result<(), Error> {
        let sample: Sampler =
            Arc::new(move |_| read_word().map(|bits| Value::F32(f32::from_bits(bits))));
        let descriptor = Descriptor::scalar(ScalarType::F32).with_unit(self.unit);
        let read = Binding {
            id: "swd".parse()?,
            source: Source::Memory,
            operation: Operation::Read,
            status: Availability::Available,
            subscription: None,
        };
        let clock = ClockSource::Host;
        let mut operations = vec![Signature::Read(descriptor.clone())];
        let mut routes = vec![(
            read.clone(),
            Plan::Read {
                clock,
                sample: Arc::clone(&sample),
            },
        )];
        if let Some(max_rate_hz) = self.max_rate_hz {
            operations.push(Signature::Subscribe(descriptor));
            let poll = Binding {
                operation: Operation::Subscribe,
                subscription: Some(SubscriptionSpec {
                    acquisition: Acquisition::Poll,
                    clock,
                    max_rate_hz,
                }),
                ..read
            };
            routes.push((poll, Plan::Poll(sample)));
        }
        owner.register(
            Capability::new(self.id, vec![Role::Signal], operations),
            routes,
        )
    }
}

#[cfg(test)]
mod tests;
