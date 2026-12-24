//! Experimental, opt-in SWD access for single-core Cortex-M targets.
//!
//! MEM-AP is the default attachment. Neither mode guarantees uninterrupted execution.
//! Supply the RAM layout for the running firmware. Use [`Runtime::attach_probe`]
//! for automatic polling or [`ProbeTarget::sample_due`] for manual operation.

use std::num::NonZeroU32;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use probe_rs::config::Registry;
use probe_rs::probe::{DebugProbeError, DebugProbeSelector, Probe, WireProtocol, list::Lister};
use probe_rs_target::{ApAddress, CoreAccessOptions};

use crate::owner::{Registration, SessionOwner};
use crate::provider::{Driver, Plan};
use crate::{
    Acquisition, Availability, Binding, Capability, CapabilityId, ClockSource, Connection,
    Descriptor, Device, Error, GuardMode, Interface, MemoryGuard, MemoryRead, MemoryType,
    Operation, Role, Runtime, RuntimeError, Selector, Session, SessionId, Signature, Source,
    SourceError, SubscriptionSpec, Target, TargetId, Transport, Unit, Value, WatchOptions,
};

pub mod board;
mod can;
pub(crate) use can::CanStreams;
mod diagnostics;
pub(crate) use diagnostics::Samples;
pub use diagnostics::{ProbeDiagnostics, ProbeDriver, ReadStats, SampleStats};
mod sdk;
pub use sdk::SdkSignal;
mod identity;
pub use crate::Identity;
pub(crate) use identity::BootCheck;
use identity::Monitor;
pub use identity::{FirmwareIdentity, FirmwareStatus, Health};
pub mod inspection;
mod link;
pub mod live;
mod mailbox;
pub(crate) use mailbox::Port as SdkPort;
mod ram;
mod rtt;
pub(crate) use link::Link;
use ram::Ram;
pub(crate) use ram::{Batch, Block, MAX_SCATTER_WORDS};
pub use rtt::RttChunk;
pub(crate) use rtt::RttStreams;

/// Word access through one open memory interface.
pub(crate) trait Memory {
    /// Fill `words` from consecutive addresses. After an error the interface
    /// may hold stale register state, so drop it and open another.
    fn read(&mut self, address: u64, words: &mut [u32]) -> Result<(), SourceError>;

    /// Issue and flush exactly one scalar store. Never widen it or retry it.
    fn write(&mut self, _address: u64, _value: &Value) -> Result<(), SourceError> {
        Err(SourceError::Failed("memory writes unavailable".into()))
    }

    /// Read one byte or halfword without touching its neighbors.
    fn read_narrow(
        &mut self,
        _address: u64,
        _width: inspection::RegisterWidth,
    ) -> Result<u32, SourceError> {
        Err(SourceError::Failed("narrow reads unavailable".into()))
    }

    fn read_word(&mut self, address: u64) -> Result<u32, SourceError> {
        let mut word = [0];
        self.read(address, &mut word)?;
        Ok(word[0])
    }

    /// Only for independent, prevalidated RAM words. Discard all values on failure.
    fn read_scattered(&mut self, words: &mut [(u64, u32)]) -> Result<(), SourceError> {
        for (address, word) in words {
            *word = self.read_word(*address)?;
        }
        Ok(())
    }
}

/// A connection that lends its memory interface. The loan ends before teardown.
pub(crate) trait MemoryDevice {
    fn open(&mut self) -> Result<Box<dyn Memory + '_>, SourceError>;

    /// Reset, halt or resume the core behind this device.
    fn control(&mut self, _: board::Action) -> Result<board::CoreState, board::BoardError> {
        Err(board::BoardError::Access(
            "board control unavailable".into(),
        ))
    }

    /// The simulated board, if this device has no hardware behind it.
    #[cfg(feature = "mock")]
    fn simulated(&mut self) -> Option<&mut board::Simulated> {
        None
    }
}

type SharedLink = Arc<Mutex<Option<Link>>>;

/// A validated read, kept as data so that a worker can run it on the interface
/// it already holds and combine it with other reads due at the same time.
pub(crate) struct RamRead {
    read: MemoryRead,
    ram: Ram,
    link: SharedLink,
}

impl RamRead {
    /// Open an interface for this read alone, on the calling thread.
    pub fn sample(&self) -> Result<Value, SourceError> {
        let mut guard = self.link.lock().map_err(|_| SourceError::Disconnected)?;
        let link = guard.as_mut().ok_or(SourceError::Disconnected)?;
        let result = link
            .open()
            .and_then(|mut memory| self.sample_with(&mut *memory));
        if matches!(result, Err(SourceError::Disconnected)) {
            *guard = None;
        }
        result
    }

    pub fn sample_with(&self, memory: &mut dyn Memory) -> Result<Value, SourceError> {
        if let Some(word) = self.direct_word() {
            let raw = if self.external_guards().is_empty() {
                memory.read_word(word)?
            } else {
                self.read_batch(&Batch::Block(Block::word(word)), memory)?[0]
            };
            return self.decode(raw);
        }
        self.ram
            .sample(&self.read, |address| memory.read_word(address))
    }

    /// The aligned word holding the value. A pointer chain has no fixed word.
    pub fn direct_word(&self) -> Option<u64> {
        self.read
            .deref_offsets
            .is_empty()
            .then_some(self.read.address & !3)
    }

    // Inline conditions use each lane's own word, so they need no shared checks.
    fn external_guards(&self) -> &[MemoryGuard] {
        if self.read.guard_mode() == Some(GuardMode::BestEffort) {
            self.read.guards()
        } else {
            &[]
        }
    }

    pub fn compatible(&self, other: &Self) -> bool {
        self.external_guards() == other.external_guards()
    }

    /// One bounded worker turn. Check outer tags first and last. Compare
    /// the stored values, including niche codes, but ignore unrelated lanes.
    pub fn read_batch(
        &self,
        batch: &Batch,
        memory: &mut dyn Memory,
    ) -> Result<Vec<u32>, SourceError> {
        let guards = self.external_guards();
        if guards.is_empty() {
            return batch.read(memory);
        }
        let mut before = Vec::with_capacity(guards.len());
        for guard in guards {
            let address = guard.address & !3;
            let word = match before.iter().find(|(a, _)| *a == address) {
                Some(&(_, word)) => word,
                None => {
                    let word = memory.read_word(address)?;
                    before.push((address, word));
                    word
                }
            };
            ram::check_guard(guard, word)?;
        }
        let words = batch.read(memory)?;
        for (address, old) in before.into_iter().rev() {
            let new = memory.read_word(address)?;
            for guard in guards.iter().filter(|g| g.address & !3 == address) {
                let stored = |word| ram::tag_value(guard, word);
                // A nested tag may also occupy a lane in a requested payload word.
                if stored(old) != stored(new)
                    || batch
                        .index(address)
                        .is_some_and(|i| stored(words[i]) != stored(old))
                {
                    return Err(SourceError::Gap("variant_changed".into()));
                }
            }
        }
        Ok(words)
    }

    /// Interpret the contents of [`Self::direct_word`].
    pub fn decode(&self, word: u32) -> Result<Value, SourceError> {
        if self.read.guard_mode() == Some(GuardMode::SingleWord) {
            for guard in self.read.guards() {
                ram::check_guard(guard, word)?;
            }
        }
        ram::decode(self.read.ty, self.read.address, word)
    }

    pub fn batch(&self, anchor: u64, due: impl Iterator<Item = u64>, scatter: bool) -> Batch {
        self.ram.batch(anchor, due, scatter)
    }
}

/// How to establish access to the same RAM. There is no fallback between modes.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum AttachMode {
    /// Open the Arm memory port without initializing core debugging.
    #[default]
    MemAp,
    /// Allow probe-rs to halt cores and clear breakpoints on attach and drop.
    Debug,
}

/// Requested SWD clock. Only an explicit rejection before attachment permits retry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SwdSpeed {
    /// Try 4 MHz, then 2 MHz, 1 MHz and 400 kHz on slower adapters.
    #[default]
    Auto,
    /// Request this clock alone. The driver may report a rounded value.
    Khz(NonZeroU32),
}

impl From<NonZeroU32> for SwdSpeed {
    fn from(speed: NonZeroU32) -> Self {
        Self::Khz(speed)
    }
}

impl SwdSpeed {
    /// CMSIS-DAP encodes its maximum clock as a 32-bit frequency in Hz.
    fn check(self) -> Result<(), Error> {
        match self {
            Self::Khz(khz) if khz.get().checked_mul(1000).is_none() => Err(Error::InvalidMetadata(
                "SWD speed exceeds a 32-bit frequency",
            )),
            _ => Ok(()),
        }
    }

    fn configure(
        self,
        mut set: impl FnMut(u32) -> Result<u32, DebugProbeError>,
    ) -> Result<u32, Error> {
        if let Self::Khz(speed) = self {
            return set(speed.get()).map_err(failed);
        }
        for khz in [4000, 2000, 1000] {
            match set(khz) {
                Err(DebugProbeError::UnsupportedSpeed(_)) => continue,
                result => return result.map_err(failed),
            }
        }
        set(400).map_err(failed)
    }
}

/// Maximum number of distinct declarations retained until disconnect.
pub const MAX_PROBE_SIGNALS: usize = 4096;

#[derive(Debug, Clone)]
pub(crate) struct ProbeCatalog {
    rtt: Option<u64>,
    /// What RTT reads have observed. Every catalog snapshot of one
    /// attachment shares it, and a new attachment starts empty.
    rtt_seen: Arc<Mutex<crate::RttAccess>>,
    monitor: Option<Arc<Monitor>>,
    ram: Ram,
    link: std::sync::Weak<Mutex<Option<Link>>>,
    connection: Option<diagnostics::ConnectionStats>,
    signals: Vec<ProbeEntry>,
    board: Arc<live::ProbeBoard>,
    pub(crate) chip: String,
    pub(crate) stm32: Arc<crate::stm32::Associations>,
    pub(crate) can: Arc<crate::can::Observers>,
}

fn block_boot_write(binding: &mut Binding) {
    if binding.operation == Operation::Write && binding.id.as_str() == "swd-parameter" {
        binding.status = Availability::Blocked("Boot ID unavailable".into());
    }
}

impl Session {
    /// SWD clock reported by the probe driver after connection.
    pub fn probe_speed_khz(&self) -> Option<u32> {
        Some(self.probe.as_ref()?.connection.as_ref()?.speed_khz)
    }

    pub(crate) fn append_memory(
        &mut self,
        signals: Vec<ProbeEntry>,
        reuse: bool,
    ) -> Result<(), Error> {
        let catalog = self
            .probe
            .as_ref()
            .ok_or(Error::InvalidMetadata("expected a probe session"))?;
        let live = self.firmware_identity();
        let mut registrations = Vec::new();
        let mut additions = Vec::new();
        for signal in signals {
            if let Some(id) = signal.identity {
                let monitor = catalog.monitor.as_ref().ok_or(Error::IdentityUnavailable)?;
                if id != monitor.expected {
                    return Err(Error::ArtifactMismatch);
                }
                if catalog.connection.is_some() && live.is_none() {
                    return Err(Error::IdentityUnavailable);
                }
            }
            if let Some(old) = catalog
                .signals
                .iter()
                .find(|s| s.capability.id == signal.capability.id)
            {
                if reuse && (old == &signal || old.includes_signal(&signal)) {
                    continue;
                }
                return Err(Error::DuplicateCapability(signal.capability.id));
            }
            if catalog.signals.len() + additions.len() >= MAX_PROBE_SIGNALS {
                return Err(Error::InvalidMetadata("probe signal limit reached"));
            }
            let read = &signal.read;
            if !catalog.ram.accepts(read) {
                return Err(Error::InvalidMetadata(
                    "naturally aligned read in accessible RAM",
                ));
            }
            if signal
                .port
                .is_some_and(|port| !port.accessible(&catalog.ram))
            {
                return Err(Error::InvalidMetadata("SDK mailbox outside accessible RAM"));
            }
            if signal.editable() {
                if !read.guards().is_empty()
                    || !read.deref_offsets.is_empty()
                    || !catalog.ram.writable(read.address, read.ty.width())
                {
                    return Err(Error::InvalidMetadata("direct scalar in writable RAM"));
                }
                if let Some(monitor) = &catalog.monitor {
                    let base = monitor.expected.address;
                    if signal.port.is_some_and(|p| p.identity.is_none())
                        || (read.address
                            < base + (verlet_firmware::swd::wire::IDENTITY_WORDS * 4) as u64
                            && base < read.address + read.ty.width())
                    {
                        return Err(Error::InvalidMetadata(
                            "edit conflicts with firmware identity",
                        ));
                    }
                }
                if catalog
                    .can
                    .observers()
                    .iter()
                    .any(|observer| signal.writes_to(&observer.range()))
                {
                    return Err(Error::InvalidMetadata("edit conflicts with a CAN observer"));
                }
                // Cooperating writers are serialized by ID. Never allow a second
                // writable ID for any of the same bytes.
                if catalog.signals.iter().chain(&additions).any(|old| {
                    old.editable()
                        && (old.read.address < read.address + read.ty.width()
                            && read.address < old.read.address + old.read.ty.width()
                            || old
                                .port
                                .is_some_and(|p| p.overlaps(read.address, read.ty.width()))
                            || signal
                                .port
                                .is_some_and(|p| p.overlaps(old.read.address, old.read.ty.width())))
                }) {
                    return Err(Error::InvalidMetadata("overlapping RAM edits"));
                }
            }
            let read = Arc::new(RamRead {
                read: read.clone(),
                ram: catalog.ram.clone(),
                link: catalog
                    .link
                    .upgrade()
                    .ok_or(Error::Source(SourceError::Disconnected))?,
            });
            let mut registration = signal
                .clone()
                .registration(Plan::MemoryRead(Arc::clone(&read)), Plan::MemoryPoll(read));
            if live.is_some_and(|id| id.boot_id == 0) {
                for (binding, _) in &mut registration.routes {
                    block_boot_write(binding);
                }
            }
            registrations.push(registration);
            additions.push(signal);
        }
        if !additions.is_empty() {
            SessionOwner::register_batch(self, registrations)?;
            Arc::make_mut(self.probe.as_mut().expect("probe layout"))
                .signals
                .extend(additions);
        }
        Ok(())
    }
}

/// A probe interface found during enumeration. This identifies no particular board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeSelector(DebugProbeSelector);

impl ProbeSelector {
    /// The adapter serial number, when the probe reports one.
    pub fn serial_number(&self) -> Option<&str> {
        self.0
            .serial_number
            .as_deref()
            .filter(|s| !s.trim().is_empty())
    }

    /// Enumerate probes without attaching to a target.
    pub fn list() -> Vec<Self> {
        Lister::new()
            .list_all()
            .into_iter()
            .map(|info| Self(info.into()))
            .collect()
    }

    /// Open the interface under a lease that the caller already holds.
    fn open(&self) -> Result<Probe, Error> {
        link::exclude_processes(self)?;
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

impl std::str::FromStr for ProbeSelector {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Error> {
        text.parse()
            .map(Self)
            .map_err(|_| Error::InvalidMetadata("probe selector"))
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
        ProbeLayout::new(id, target_name, signals)?.connect(
            selector,
            speed_khz,
            mode,
            open,
            &|| false,
        )
    }

    /// Driver-reported SWD clock, independent of the poll rate.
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

/// Validated signal definitions and memory map. Building this does no USB I/O.
pub struct ProbeLayout {
    #[cfg(feature = "mock")]
    mock_ram: Vec<(u64, u32)>,
    owner: SessionOwner,
    chip: probe_rs::config::Target,
    port: u8,
    link: SharedLink,
}

impl std::fmt::Debug for ProbeLayout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeLayout")
            .field("target", self.target())
            .field("chip", &self.chip.name)
            .finish_non_exhaustive()
    }
}

impl ProbeLayout {
    /// Seed the sparse memory of a fake probe with address/word pairs.
    /// A physical probe rejects a seeded layout before opening USB.
    #[cfg(feature = "mock")]
    pub fn with_mock_ram(mut self, words: Vec<(u64, u32)>) -> Self {
        self.mock_ram = words;
        self
    }

    /// Drive the declared reads against a simulated [`MemoryDevice`].
    #[cfg(test)]
    pub(crate) fn into_owner(self) -> SessionOwner {
        self.owner
    }

    /// Check the chip, every RAM word and every operation before attaching.
    ///
    /// # Errors
    /// Rejects unsupported chips, invalid addresses, rates and duplicate IDs.
    pub fn new(id: TargetId, target_name: &str, signals: Vec<F32Signal>) -> Result<Self, Error> {
        ProbeMemory::new(target_name)?
            .layout(id, signals.into_iter().map(MemorySignal::from).collect())
    }
}

/// A chip and core selected from the probe registry, without a USB connection.
pub struct ProbeMemory {
    rtt: Option<u64>,
    can: crate::can::Observers,
    ram: Ram,
    chip: probe_rs::config::Target,
    port: u8,
}

impl std::fmt::Debug for ProbeMemory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeMemory")
            .field("chip", &self.chip.name)
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

impl ProbeMemory {
    pub fn new(target_name: &str) -> Result<Self, Error> {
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
        Ok(Self {
            ram: Ram::new(&chip),
            rtt: None,
            can: crate::can::Observers::default(),
            chip,
            port,
        })
    }

    /// Whether the full four-byte range starting here lies in readable RAM.
    pub fn contains_word(&self, address: u64) -> bool {
        self.ram.contains_word(address)
    }

    /// Whether the aligned transfer containing this byte fits in readable RAM.
    pub fn contains_byte(&self, address: u64) -> bool {
        self.contains_word(address & !3)
    }

    /// Check every fixed transfer, including variant tags.
    pub fn accepts(&self, read: &MemoryRead) -> bool {
        self.ram.accepts(read)
    }

    /// Bind a single inferred scalar. The polling rate is a host request.
    #[cfg(feature = "elf")]
    pub fn bind_elf(
        self,
        target: TargetId,
        id: CapabilityId,
        leaf: &crate::elf::ResolvedLeaf<'_>,
        running_build_id: Option<&[u8]>,
        unit: Option<Unit>,
        rate_hz: Option<u32>,
    ) -> Result<ProbeLayout, crate::elf::Error> {
        leaf.artifact().check_build_id(running_build_id)?;
        let read = leaf.memory_read()?;
        if let Some(rate) = rate_hz
            && !(1..=crate::session::MAX_RATE_HZ).contains(&rate)
        {
            return Err(crate::elf::Error::Plan(Error::InvalidRate(rate)));
        }
        if !self.contains_byte(read.address) {
            return Err(crate::elf::Problem::OutsideRam.into());
        }
        self.layout_entries(
            target,
            vec![
                ProbeEntry::from(MemorySignal {
                    id,
                    read,
                    unit,
                    max_rate_hz: rate_hz,
                })
                .with_identity(leaf.artifact().identity()),
            ],
        )
        .map_err(crate::elf::Error::Plan)
    }

    /// Build one session layout from any mix of manual and ELF reads.
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use verlet_core::{MemoryRead, MemoryType, probe::{MemorySignal, ProbeMemory}};
    ///
    /// let counter = MemorySignal {
    ///     id: "ticks".parse()?,
    ///     read: MemoryRead::at(0x2001_0000, MemoryType::U32),
    ///     unit: None,
    ///     max_rate_hz: Some(100),
    /// };
    /// let error = MemorySignal {
    ///     id: "error".parse()?,
    ///     read: MemoryRead::at(0x2001_0004, MemoryType::F32).dereference(8),
    ///     unit: None,
    ///     max_rate_hz: None,
    /// };
    /// let memory = ProbeMemory::new("STM32H723VG")?;
    /// let layout = memory.layout("board".parse()?, vec![counter, error])?;
    /// assert_eq!(layout.discovery().count(), 2);
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    /// Rejects duplicate IDs, invalid rates, misalignment and bases outside
    /// readable RAM. An empty layout needs RTT or a CAN observer. Pointer
    /// destinations are checked at sample time.
    pub fn layout(self, id: TargetId, signals: Vec<MemorySignal>) -> Result<ProbeLayout, Error> {
        self.layout_entries(id, signals.into_iter().map(Into::into).collect())
    }

    /// Validate a mix of ordinary signals, SDK mirrors and explicit debugger edits.
    ///
    /// # Errors
    /// Rejects invalid reads, conflicting entries and writes outside writable RAM.
    pub fn layout_entries(
        self,
        id: TargetId,
        signals: Vec<ProbeEntry>,
    ) -> Result<ProbeLayout, Error> {
        let can = self.shared_can(&signals);
        if signals.is_empty() && self.rtt.is_none() && can.observers().is_empty() {
            return Err(Error::InvalidMetadata("empty memory layout"));
        }
        let identity = signals
            .iter()
            .find_map(|s| s.identity)
            .or(can.identity().filter(|_| !can.observers().is_empty()));
        self.make_layout(id, signals, can, identity)
    }

    /// Attach before choosing any signals. An ELF identity still guards the
    /// session so later additions must match the running firmware.
    ///
    /// # Errors
    /// Rejects inaccessible identity storage and a pending CAN catalog.
    pub fn idle_layout(
        self,
        id: TargetId,
        identity: Option<Identity>,
    ) -> Result<ProbeLayout, Error> {
        if !self.can.is_empty() {
            return Err(Error::InvalidMetadata("use a CAN layout for observers"));
        }
        self.make_layout(id, Vec::new(), Default::default(), identity)
    }

    fn make_layout(
        self,
        id: TargetId,
        signals: Vec<ProbeEntry>,
        can: crate::can::Observers,
        identity: Option<Identity>,
    ) -> Result<ProbeLayout, Error> {
        let target = Target {
            id,
            connection: Connection {
                device: Device::Probe,
                interface: Interface::Debug,
                transport: Transport::Swd,
            },
        };
        let mut owner = SessionOwner::new(target, Driver::Uncached(Instant::now()));
        // Catalog snapshots never hold the link. The managed worker also
        // retains it until teardown so clients cannot close the USB handle.
        let link = Arc::new(Mutex::new(None::<Link>));
        if identity.is_some_and(|id| !id.accessible(&self.ram)) {
            return Err(Error::InvalidMetadata(
                "firmware identity outside accessible RAM",
            ));
        }
        owner.session.probe = Some(Arc::new(ProbeCatalog {
            rtt: self.rtt,
            rtt_seen: Arc::default(),
            monitor: identity.map(|id| Arc::new(Monitor::new(id))),
            ram: self.ram,
            link: Arc::downgrade(&link),
            connection: None,
            board: Arc::new(live::ProbeBoard::new(&self.chip)),
            signals: Vec::new(),
            chip: self.chip.name.clone(),
            stm32: Arc::default(),
            can: Arc::new(can),
        }));
        owner.session.append_memory(signals, false)?;
        Ok(ProbeLayout {
            #[cfg(feature = "mock")]
            mock_ram: Vec::new(),
            owner,
            chip: self.chip,
            port: self.port,
            link,
        })
    }
}

impl ProbeLayout {
    /// Attach the peripherals that the same image declares. They are checked
    /// again here, against this chip and catalog, and cannot fail the layout.
    #[must_use]
    pub fn with_stm32(mut self, associations: crate::stm32::Associations) -> Self {
        let session = &mut self.owner.session;
        let checked = associations
            .check_chip(&self.chip.name)
            .check_signals(|id| session.entry(id).ok().map(|e| &e.capability));
        Arc::make_mut(session.probe.as_mut().expect("probe layout")).stm32 = Arc::new(checked);
        self
    }

    /// The host's description of this target. This cannot verify firmware identity.
    pub fn target(&self) -> &Target {
        self.owner.session.target()
    }

    /// Inspect the declared capabilities and bindings without opening a probe.
    pub fn discovery(&self) -> impl Iterator<Item = (&Capability, &[Binding])> {
        self.owner.session.discovery()
    }

    /// Validate a read or watch before an attachment can interrupt firmware.
    ///
    /// # Errors
    /// Rejects unknown IDs, invalid selections and unsupported watch options.
    pub fn validate_request(
        &self,
        id: &CapabilityId,
        path: &[Selector],
        watch: Option<WatchOptions>,
    ) -> Result<(), Error> {
        let entry = self.owner.session.entry(id)?;
        let operation = if let Some(options) = watch {
            options.resolve(id, &entry.bindings)?;
            Operation::Subscribe
        } else {
            Operation::Read
        };
        entry.output(operation)?.select(path)?;
        Ok(())
    }

    fn connect(
        mut self,
        selector: &ProbeSelector,
        speed_khz: impl Into<SwdSpeed>,
        mode: AttachMode,
        open: impl FnOnce() -> Result<Probe, Error>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<ProbeTarget, Error> {
        let check = || {
            if cancelled() {
                Err(Error::Source(SourceError::Disconnected))
            } else {
                Ok(())
            }
        };
        let speed_khz = speed_khz.into();
        speed_khz.check()?;
        let lease = link::Lease::reserve(selector)?;
        check()?;
        let mut probe = open()?;
        check()?;
        probe.select_protocol(WireProtocol::Swd).map_err(failed)?;
        let requested = speed_khz;
        let speed_khz = requested.configure(|khz| probe.set_speed(khz))?;
        let backend = probe.get_name();
        check()?;
        let mut access = Link::attach(lease, probe, self.chip, self.port, mode)?;
        #[cfg(feature = "mock")]
        let simulated = access.simulated.is_some();
        #[cfg(not(feature = "mock"))]
        let simulated = false;
        #[cfg(feature = "mock")]
        if let Some(board) = &mut access.simulated {
            board.seed(self.mock_ram);
        }
        Arc::make_mut(self.owner.session.probe.as_mut().expect("probe layout")).connection =
            Some(diagnostics::ConnectionStats {
                backend,
                mode,
                requested,
                speed_khz,
                batch_active: access.scatter,
                simulated,
                reads: Arc::clone(&access.reads),
            });
        if let Some(monitor) = self
            .owner
            .session
            .probe
            .as_ref()
            .and_then(|c| c.monitor.as_ref())
        {
            monitor.attach(&mut access, cancelled)?;
            if self
                .owner
                .session
                .firmware_identity()
                .is_some_and(|id| id.boot_id == 0)
            {
                // No handle exists yet. All clients must see this route as read-only.
                for entry in
                    Arc::get_mut(&mut self.owner.session.entries).expect("unpublished catalog")
                {
                    for binding in &mut Arc::get_mut(entry).expect("unpublished entry").bindings {
                        block_boot_write(binding);
                    }
                }
            }
        }
        check()?;
        *self
            .link
            .lock()
            .map_err(|_| failed("probe lock poisoned"))? = Some(access);
        self.owner.session.shared.with_driver(|driver| {
            *driver = Driver::Uncached(Instant::now());
            Ok(())
        })?;
        Ok(ProbeTarget {
            owner: self.owner,
            speed_khz,
        })
    }
}

impl Runtime {
    /// Open an exclusive SWD attachment on its own worker. The explicit mode
    /// applies through teardown. Debug mode may interrupt running firmware.
    ///
    /// # Example
    ///
    /// ```no_run
    /// use std::{num::NonZeroU32, time::Duration};
    /// use verlet_core::{Runtime, Unit};
    /// use verlet_core::probe::{AttachMode, F32Signal, ProbeLayout, ProbeSelector};
    ///
    /// fn capture(probe: ProbeSelector, chip: &str, address: u64, speed: NonZeroU32)
    ///     -> Result<(), Box<dyn std::error::Error>> {
    ///     let signal = F32Signal {
    ///         id: "encoder.speed".parse()?,
    ///         unit: Unit::RadiansPerSecond,
    ///         address,
    ///         max_rate_hz: Some(100),
    ///     };
    ///     let id = signal.id.clone();
    ///     let layout = ProbeLayout::new("bench".parse()?, chip, vec![signal])?;
    ///     let runtime = Runtime::new();
    ///     let sid = runtime.attach_probe(layout, probe, speed, AttachMode::MemAp)?;
    ///     let mut watch = runtime.client().open(sid)?.watch(&id, 10)?;
    ///     let event = watch.recv_timeout(Duration::from_secs(1))?;
    ///     runtime.shutdown()?;
    ///     println!("{event:?}");
    ///     Ok(())
    /// }
    /// ```
    ///
    /// # Errors
    /// Reports setup, ownership and worker failures. No attachment is published
    /// on failure. Reconnect by attaching a new layout and reopening its ID.
    pub fn attach_probe(
        &self,
        layout: ProbeLayout,
        selector: ProbeSelector,
        speed_khz: impl Into<SwdSpeed>,
        mode: AttachMode,
    ) -> Result<SessionId, RuntimeError> {
        #[cfg(feature = "mock")]
        if !layout.mock_ram.is_empty() {
            return Err(Error::InvalidMetadata("mock RAM on physical probe").into());
        }
        self.attach_with(layout, selector, speed_khz, mode, ProbeSelector::open)
    }

    /// Exercise the SWD worker with probe-rs's simulated core and no USB access.
    /// The selector names a lease, so concurrent tests should use distinct names.
    ///
    /// # Errors
    /// Reports lease, setup and worker failures as for [`Self::attach_probe`].
    #[cfg(feature = "mock")]
    pub fn attach_mock_probe(
        &self,
        layout: ProbeLayout,
        selector: ProbeSelector,
        speed: SwdSpeed,
        mode: AttachMode,
    ) -> Result<SessionId, RuntimeError> {
        self.attach_with(layout, selector, speed, mode, |_| {
            Ok(probe_rs::probe::fake_probe::FakeProbe::with_mocked_core().into_probe())
        })
    }

    fn attach_with(
        &self,
        layout: ProbeLayout,
        selector: ProbeSelector,
        speed_khz: impl Into<SwdSpeed>,
        mode: AttachMode,
        open: impl FnOnce(&ProbeSelector) -> Result<Probe, Error> + Send + 'static,
    ) -> Result<SessionId, RuntimeError> {
        let speed_khz = speed_khz.into();
        self.start_worker(move |cancelled| {
            let guard = WorkerLink(Arc::clone(&layout.link));
            let target =
                layout.connect(&selector, speed_khz, mode, || open(&selector), cancelled)?;
            let mut link = guard
                .take()
                .ok_or(Error::Source(SourceError::Disconnected))?;
            let session = target.owner.enable_queue(link.scatter)?;
            Ok((session, move || {
                // Until the first read is added, only the worker keeps the
                // catalog's weak link alive. The USB handle stays in `link`.
                let _guard = guard;
                // Client requests only queue, so the worker needs no lock. The
                // owner disconnects clients before the link closes.
                if let Some(ending) = target.owner.run_probe(&mut link) {
                    ending(link);
                }
            }))
        })
    }
}

// A client can disconnect and drop the live routes concurrently. Always take
// the physical link on the worker, even on unwinding or cancelled publication.
struct WorkerLink(SharedLink);

impl WorkerLink {
    fn take(&self) -> Option<Link> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).take()
    }
}

impl Drop for WorkerLink {
    fn drop(&mut self) {
        drop(self.take());
    }
}

/// A named memory read in a probe session. Omit the rate for read-only access.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemorySignal {
    pub id: CapabilityId,
    pub read: MemoryRead,
    pub unit: Option<Unit>,
    pub max_rate_hz: Option<u32>,
}

impl From<F32Signal> for MemorySignal {
    fn from(s: F32Signal) -> Self {
        Self {
            id: s.id,
            read: MemoryRead::at(s.address, MemoryType::F32),
            unit: Some(s.unit),
            max_rate_hz: s.max_rate_hz,
        }
    }
}

impl MemorySignal {
    /// Replace the physical read with a callback.
    #[cfg(test)]
    fn register(
        self,
        session: &mut Session,
        acquire: impl Fn(&MemoryRead) -> Result<Value, SourceError> + Send + Sync + 'static,
    ) -> Result<(), Error> {
        let read = self.read.clone();
        let sample: crate::provider::Sampler = Arc::new(move |_| acquire(&read));
        let plan = Plan::Read {
            clock: ClockSource::Host,
            sample: Arc::clone(&sample),
        };
        SessionOwner::register_batch(
            session,
            vec![ProbeEntry::from(self).registration(plan, Plan::Poll(sample))],
        )
    }

    /// Opt in to checked, direct RAM replacements for this one session.
    /// The firmware does not validate, acknowledge or persist these changes.
    pub fn into_debug_parameter(self) -> ProbeEntry {
        let mut entry = ProbeEntry::from(self);
        let read = entry
            .capability
            .signature(Operation::Read)
            .and_then(Signature::output)
            .expect("memory signal has a read");
        entry
            .capability
            .operations
            .push(Signature::Write(read.clone()));
        entry.capability.roles.push(Role::Parameter);
        entry
    }
}

/// One validated source of operations for a probe layout. Ordinary
/// [`MemorySignal`]s never expose a write binding.
#[derive(Debug, Clone, PartialEq)]
pub struct ProbeEntry {
    identity: Option<Identity>,
    port: Option<SdkPort>,
    capability: Capability,
    read: MemoryRead,
    max_rate_hz: Option<u32>,
}

impl From<MemorySignal> for ProbeEntry {
    fn from(signal: MemorySignal) -> Self {
        let mut descriptor = Descriptor::scalar(signal.read.ty.into());
        descriptor.unit = signal.unit;
        let mut operations = vec![Signature::Read(descriptor.clone())];
        if signal.max_rate_hz.is_some() {
            operations.push(Signature::Subscribe(descriptor));
        }
        Self {
            port: None,
            identity: None,
            capability: Capability::new(signal.id, vec![Role::Signal], operations),
            read: signal.read,
            max_rate_hz: signal.max_rate_hz,
        }
    }
}

#[cfg(feature = "elf")]
impl crate::elf::FirmwareCapability {
    /// Inspect all SDK routes, including direct fields missing from this build.
    pub fn probe_bindings(&self, chip: Option<&ProbeMemory>) -> Vec<Binding> {
        if let Some((operations, reason)) = self.unavailable() {
            return operations
                .iter()
                .map(|&op| {
                    let mut binding = memory_binding(op, Some(crate::MAX_RATE_HZ), false);
                    binding.status = Availability::Unsupported(reason.into());
                    binding
                })
                .collect();
        }
        let Some(entry) = self.probe_entry() else {
            return vec![];
        };
        let mut bindings = entry.bindings();
        if let Some(chip) = chip {
            for binding in &mut bindings {
                binding.status = if entry.fits(chip) {
                    Availability::Available
                } else {
                    Availability::Blocked("outside accessible RAM".into())
                };
            }
        }
        bindings
    }

    /// Only a published operation becomes a live route. A declared write
    /// cannot turn a mirror into a debugger parameter.
    pub fn probe_entry(&self) -> Option<ProbeEntry> {
        Some(self.sdk_signal()?.entry())
    }

    /// Resolved, exposed SDK operations suitable for a remote attachment.
    /// Unavailable declarations and catalog-only entries have no live signal.
    pub fn sdk_signal(&self) -> Option<SdkSignal> {
        let binding = self.read_binding()?;
        let mut operations = binding.operations.clone();
        if self.mailbox.is_some() {
            operations.push(Operation::Write);
        }
        Some(SdkSignal {
            identity: self.identity,
            mailbox: self.mailbox,
            capability: self.declaration.subset(&operations).ok()?,
            address: binding.read.address,
            ty: binding.read.ty,
            direct: binding.source == crate::elf::SignalSource::Direct,
        })
    }
}

fn memory_binding(operation: Operation, rate: Option<u32>, mailbox: bool) -> Binding {
    Binding {
        id: if operation == Operation::Write {
            if mailbox {
                "swd-parameter"
            } else {
                "debug-ram"
            }
        } else {
            "swd"
        }
        .parse()
        .expect("fixed binding ID"),
        source: Source::Memory,
        operation,
        status: Availability::Unknown,
        subscription: (operation == Operation::Subscribe).then(|| SubscriptionSpec {
            acquisition: Acquisition::Poll,
            clock: ClockSource::Host,
            max_rate_hz: rate.expect("poll rate"),
        }),
    }
}

impl ProbeEntry {
    /// Recover a plain RAM declaration for a service connection. SDK routes
    /// and debugger writes must never be silently converted to memory reads.
    pub fn memory_signal(&self) -> Option<(MemorySignal, Option<Identity>)> {
        let signal = MemorySignal {
            id: self.capability.id.clone(),
            read: self.read.clone(),
            unit: self
                .capability
                .signature(Operation::Read)?
                .output()?
                .unit
                .clone(),
            max_rate_hz: self.max_rate_hz,
        };
        (Self::from(signal.clone()).with_identity(self.identity) == *self)
            .then_some((signal, self.identity))
    }

    /// Carry the image contract when constructing an explicit DWARF view.
    /// An SDK entry always retains its own contract.
    #[must_use]
    pub fn with_identity(mut self, identity: Option<Identity>) -> Self {
        if self.port.is_none() && self.identity.is_none() {
            self.identity = identity;
        }
        self
    }

    // A restored watch may reuse a live parameter. A watch can never
    // acquire a write route by reopening a workspace.
    fn includes_signal(&self, requested: &Self) -> bool {
        self.editable()
            && !requested.editable()
            && self.read == requested.read
            && self.max_rate_hz == requested.max_rate_hz
            && requested
                .capability
                .operations
                .iter()
                .all(|op| self.capability.operations.contains(op))
    }

    /// Whether a write through this entry can change one of these bytes.
    fn writes_to(&self, range: &std::ops::Range<u64>) -> bool {
        let value = self.read.address..self.read.address + self.read.ty.width();
        self.editable()
            && (crate::can::meets(&value, range)
                || self
                    .port
                    .is_some_and(|p| p.overlaps(range.start, range.end - range.start)))
    }

    fn editable(&self) -> bool {
        self.capability.signature(Operation::Write).is_some()
    }

    /// Check all transfers used by the declared operations before opening a probe.
    pub fn fits(&self, chip: &ProbeMemory) -> bool {
        self.identity.is_none_or(|id| id.accessible(&chip.ram))
            && chip.accepts(&self.read)
            && self.port.is_none_or(|p| p.accessible(&chip.ram))
    }

    /// Inspect potential bindings offline, before validating the selected chip.
    pub fn bindings(&self) -> Vec<Binding> {
        self.capability
            .operations
            .iter()
            .map(|sig| memory_binding(sig.operation(), self.max_rate_hz, self.port.is_some()))
            .collect()
    }

    fn registration(self, read_plan: Plan, poll_plan: Plan) -> Registration {
        let routes = self
            .bindings()
            .into_iter()
            .map(|mut binding| {
                binding.status = Availability::Available;
                let plan = match binding.operation {
                    Operation::Read => read_plan.clone(),
                    Operation::Subscribe => poll_plan.clone(),
                    Operation::Write => self
                        .port
                        .map_or(Plan::MemoryWrite(self.read.address), Plan::ParameterWrite),
                    Operation::Invoke => unreachable!("no procedures in RAM layouts"),
                };
                (binding, plan)
            })
            .collect();
        Registration {
            capability: self.capability,
            routes,
        }
    }
}

#[cfg(test)]
mod tests;
