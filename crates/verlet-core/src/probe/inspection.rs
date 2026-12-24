//! Read registers, memory, fault status and call stacks of one Cortex-M core.
//!
//! An [`Inspector`] owns a free probe exclusively and always uses the MEM-AP.
//! Attaching never halts the core. Only [`Inspector::capture`] can, and only
//! with [`Halt::Allow`]. It resumes the core before returning, even on failure,
//! and never resumes a core that something else had stopped.
//!
//! A full probe-rs session is unsuitable here. It clears breakpoints on attach
//! and detach. Its status check clears DFSR, and its default detach clears
//! `C_DEBUGEN`, which lets a stopped core run.

mod core;
mod fault;
#[cfg(test)]
mod tests;

use std::ops::Range;

use probe_rs::config::MemoryRegion;
use probe_rs::probe::WireProtocol;
use probe_rs_target::CoreType;

use super::{
    AttachMode, Memory, MemoryDevice, ProbeMemory, ProbeSelector, SourceError, SwdSpeed, failed,
    link::{Lease, Link},
};

pub use crate::probe_types::inspection::*;

/// Peripherals and the private peripheral bus. RAM and flash use
/// [`Inspector::read_memory`].
const REGISTERS: [Range<u64>; 2] = [0x4000_0000..0x6000_0000, 0xe000_0000..0xe010_0000];

/// Memory that debug reads cannot disturb, from the probe-rs chip definition.
#[derive(Debug, Clone)]
struct Regions {
    ram: Vec<Range<u64>>,
    flash: Vec<Range<u64>>,
}

impl Regions {
    fn new(chip: &probe_rs::config::Target) -> Self {
        let core = &chip.cores[0].name;
        let mut regions = Self {
            ram: Vec::new(),
            flash: Vec::new(),
        };
        for region in &chip.memory_map {
            match region {
                MemoryRegion::Ram(r) if r.is_readable() && r.accessible_by(core) => {
                    regions.ram.push(r.range.clone());
                }
                MemoryRegion::Nvm(r) if r.is_readable() && r.accessible_by(core) => {
                    regions.flash.push(r.range.clone());
                }
                _ => {}
            }
        }
        regions
    }

    /// The end of the region holding this whole range.
    fn end(regions: &[Range<u64>], address: u64, length: usize) -> Option<u64> {
        let end = address.checked_add(length as u64)?;
        regions
            .iter()
            .find(|r| r.contains(&address) && end <= r.end)
            .map(|r| r.end)
    }

    fn readable(&self, address: u64, length: usize) -> bool {
        Self::end(&self.ram, address, length)
            .or_else(|| Self::end(&self.flash, address, length))
            .is_some()
    }
}

/// Copy bytes with aligned word reads. The caller has checked the region,
/// whose bounds are word aligned.
fn copy(memory: &mut dyn Memory, address: u64, length: usize) -> Result<Vec<u8>, SourceError> {
    let start = address & !3;
    let skip = (address - start) as usize;
    let mut words = vec![0; (skip + length).div_ceil(4)];
    memory.read(start, &mut words)?;
    let bytes = words.into_iter().flat_map(u32::to_le_bytes);
    Ok(bytes.skip(skip).take(length).collect())
}

pub(super) fn read_register(
    device: &mut dyn MemoryDevice,
    address: u64,
    width: RegisterWidth,
) -> Result<u32, Error> {
    if !address.is_multiple_of(width.bytes()) || !REGISTERS.iter().any(|r| r.contains(&address)) {
        return Err(Error::InvalidRegister(address));
    }
    let mut memory = device.open()?;
    Ok(match width {
        RegisterWidth::Word => memory.read_word(address)?,
        _ => memory.read_narrow(address, width)?,
    })
}

/// What inspection needs to know about a chip. A live session keeps one beside
/// its catalog.
#[derive(Debug, Clone)]
pub(super) struct Layout {
    regions: Regions,
    core: CoreType,
}

impl Layout {
    pub(super) fn new(chip: &probe_rs::config::Target) -> Self {
        Self {
            regions: Regions::new(chip),
            core: chip.cores[0].core_type,
        }
    }

    /// The chip's readable flash.
    pub(super) fn flash(&self) -> &[Range<u64>] {
        &self.regions.flash
    }

    /// The checks of [`Inspector::read_memory`], before any transfer.
    pub(super) fn check_range(&self, address: u64, length: usize) -> Result<(), Error> {
        if !(1..=MAX_MEMORY_BYTES).contains(&length) {
            return Err(Error::TooLong(MAX_MEMORY_BYTES));
        }
        if !self.regions.readable(address, length) {
            return Err(Error::OutsideMemory { address, length });
        }
        Ok(())
    }

    pub(super) fn read_memory(
        &self,
        device: &mut dyn MemoryDevice,
        address: u64,
        length: usize,
    ) -> Result<Vec<u8>, Error> {
        self.check_range(address, length)?;
        Ok(copy(&mut *device.open()?, address, length)?)
    }

    pub(super) fn faults(&self, device: &mut dyn MemoryDevice) -> Result<FaultReport, Error> {
        Ok(fault::read(&mut *device.open()?, self.core)?)
    }

    pub(super) fn capture(
        &self,
        device: &mut dyn MemoryDevice,
        halt: Halt,
        stack_bytes: usize,
    ) -> Result<CoreSnapshot, Error> {
        core::capture(device, &self.regions, self.core, halt, stack_bytes)
    }

    #[cfg(feature = "elf")]
    pub(super) fn check_image(
        &self,
        image: &DebugImage,
        read: impl FnMut(u64, usize) -> Result<Vec<u8>, Error>,
    ) -> Result<ImageMatch, Error> {
        image.check_with(self.flash(), read)
    }
}

/// Exclusive, read-only access to one core. Dropping it releases the probe.
///
/// Every call blocks until its transfers finish. No call writes RAM, flash or
/// a peripheral. [`Self::capture`] writes only the core's debug registers.
pub struct Inspector {
    link: Box<dyn MemoryDevice + Send>,
    layout: Layout,
    speed_khz: u32,
}

impl std::fmt::Debug for Inspector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Inspector")
            .field("core", &self.layout.core)
            .field("speed_khz", &self.speed_khz)
            .finish_non_exhaustive()
    }
}

impl Inspector {
    /// Take a free probe and open its MEM-AP without touching the core.
    ///
    /// # Errors
    /// Rejects unsupported chips before opening USB. Returns `probe_busy` while
    /// a session or another operation holds the probe.
    pub fn attach(
        selector: &ProbeSelector,
        chip: &str,
        speed: impl Into<SwdSpeed>,
    ) -> Result<Self, Error> {
        Self::connect(selector, chip, speed.into(), || selector.open())
    }

    fn connect(
        selector: &ProbeSelector,
        chip: &str,
        speed: SwdSpeed,
        open: impl FnOnce() -> Result<probe_rs::probe::Probe, crate::Error>,
    ) -> Result<Self, Error> {
        let ProbeMemory { chip, port, .. } = ProbeMemory::new(chip)?;
        speed.check()?;
        let layout = Layout::new(&chip);
        let lease = Lease::reserve(selector)?;
        let mut probe = open()?;
        probe.select_protocol(WireProtocol::Swd).map_err(failed)?;
        let speed_khz = speed.configure(|khz| probe.set_speed(khz))?;
        Ok(Self {
            link: Box::new(Link::attach(lease, probe, chip, port, AttachMode::MemAp)?),
            layout,
            speed_khz,
        })
    }

    #[cfg(feature = "mock")]
    pub(super) fn simulated(
        chip: &str,
        device: impl MemoryDevice + Send + 'static,
    ) -> Result<Self, Error> {
        let chip = ProbeMemory::new(chip)?.chip;
        Ok(Self {
            link: Box::new(device),
            layout: Layout::new(&chip),
            speed_khz: 0,
        })
    }

    /// Driver-reported SWD clock, or zero for a simulated board.
    pub fn speed_khz(&self) -> u32 {
        self.speed_khz
    }

    /// Copy a range that lies inside one RAM or flash region, without halting.
    /// A running core can change the bytes between transfers.
    ///
    /// # Errors
    /// Rejects empty, long and unmapped ranges before any transfer.
    pub fn read_memory(&mut self, address: u64, length: usize) -> Result<Vec<u8>, Error> {
        self.layout.read_memory(&mut *self.link, address, length)
    }

    /// Read one memory-mapped register at its exact width, without halting.
    ///
    /// The read reaches the peripheral. It can clear a flag or take data from a
    /// FIFO, just as a firmware read would. A peripheral without a clock can
    /// return zero or a bus error.
    ///
    /// # Errors
    /// Rejects misaligned addresses and addresses outside the peripheral buses.
    pub fn read_register(&mut self, address: u64, width: RegisterWidth) -> Result<u32, Error> {
        read_register(&mut *self.link, address, width)
    }

    /// Decode the fault status registers without halting.
    ///
    /// # Errors
    /// Returns transfer failures.
    pub fn faults(&mut self) -> Result<FaultReport, Error> {
        self.layout.faults(&mut *self.link)
    }

    /// Copy the core registers, the fault status and up to `stack_bytes` from
    /// the top of each stack while the core is stopped.
    ///
    /// With [`Halt::Allow`] a running core stops for the duration of the copy.
    /// Peripherals such as timers and PWM outputs keep running, and a watchdog
    /// can expire. A core that was already stopped stays stopped.
    ///
    /// # Errors
    /// Returns [`Error::HaltRequired`] before any write if the core is running
    /// and `halt` is [`Halt::Never`]. [`Error::NotReleased`] means that the core
    /// may still be halted.
    pub fn capture(&mut self, halt: Halt, stack_bytes: usize) -> Result<CoreSnapshot, Error> {
        self.layout.capture(&mut *self.link, halt, stack_bytes)
    }

    /// Compare samples of the image's code with the target's flash, without
    /// halting. Call this before a backtrace. Another build gives a plausible
    /// but wrong trace.
    ///
    /// # Errors
    /// Returns `artifact_mismatch` if any sampled byte differs.
    #[cfg(feature = "elf")]
    pub fn check_image(&mut self, image: &DebugImage) -> Result<ImageMatch, Error> {
        let mut memory = self.link.open()?;
        self.layout.check_image(image, |address, length| {
            Ok(copy(&mut *memory, address, length)?)
        })
    }
}
