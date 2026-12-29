//! How to plan a flash without a probe. The sector choice mirrors probe-rs, and a test compares
//! the two for the pinned revision.

use std::ops::Range;

use probe_rs::config::Target;
use probe_rs::flashing::{FlashAlgorithm, FlashError, FlashLoader};
use probe_rs_target::{MemoryRange as _, MemoryRegion, NvmRegion, RawFlashAlgorithm};

use super::{BoardError, BootImpact, FlashPlan, Sector, chain};
use crate::probe_types::board::plan::image;

impl FlashPlan {
    pub(super) fn new(chip: &Target, elf: &[u8]) -> Result<Self, BoardError> {
        Self::from_segments(chip, FlashPlan::image_segments(elf)?)
    }

    pub(super) fn from_segments(
        chip: &Target,
        mut data: Vec<(u64, Vec<u8>)>,
    ) -> Result<Self, BoardError> {
        data.retain(|(_, bytes)| !bytes.is_empty());
        if data.is_empty() {
            return Err(image("it has no loadable data"));
        }
        data.sort_by_key(|(address, _)| *address);
        if data
            .windows(2)
            .any(|pair| pair[0].0.saturating_add(pair[0].1.len() as u64) > pair[1].0)
            || data
                .last()
                .is_some_and(|(a, b)| a.checked_add(b.len() as u64).is_none())
        {
            return Err(image("its segments overlap"));
        }
        let flash: Vec<_> = chip
            .memory_map
            .iter()
            .filter_map(MemoryRegion::as_nvm_region)
            .collect();
        for (address, bytes) in &data {
            covered(&flash, *address..address + bytes.len() as u64)?;
        }
        let mut sectors = Vec::new();
        for region in &flash {
            if data.iter().any(|(a, b)| overlaps(&region.range, *a, b)) {
                erased(chip, region, &data, &mut sectors)?;
            }
        }
        sectors.sort_by_key(|s: &Sector| s.address);
        sectors.dedup();
        if data
            .iter()
            .any(|(a, b)| !contains(&sectors, *a..*a + b.len() as u64))
        {
            return Err(image("the flash algorithm does not cover every image byte"));
        }

        let starts = |region: &&&NvmRegion| {
            region.access.as_ref().is_some_and(|a| a.boot) && !region.is_alias
        };
        let boot = match flash.iter().find(starts).map(|r| r.range.start) {
            None => BootImpact::Unknown,
            Some(address) if data.iter().any(|(a, b)| byte(*a, b, address).is_some()) => {
                BootImpact::Replaced { address }
            }
            Some(address) if sectors.iter().any(|s| s.range().contains(&address)) => {
                return Err(image(format!(
                    "it starts above {address:#010x} but shares that boot sector. \
                     Erasing the sector would leave the chip unable to start"
                )));
            }
            Some(address) => BootImpact::Kept { address },
        };
        let mut plan = Self {
            chip: chip.name.clone(),
            board: None,
            data,
            sectors,
            boot,
            vector_warning: None,
            warnings: Vec::new(),
        };
        if let BootImpact::Replaced { address } = boot {
            plan.vector_warning = plan.vector_problem(chip, address);
        }
        plan.warnings = plan.review();
        Ok(plan)
    }

    fn review(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        match self.boot {
            BootImpact::Replaced { address } => {
                warnings.push(format!(
                    "Replaces the code at the boot address {address:#010x}. \
                     Any bootloader there is lost."
                ));
                if let Some(problem) = &self.vector_warning {
                    warnings.push(problem.clone());
                }
            }
            BootImpact::Kept { address } => warnings.push(format!(
                "Keeps the code at the boot address {address:#010x}, which runs first after \
                 a reset. This image starts only if a bootloader there hands over to it."
            )),
            BootImpact::Unknown => {
                warnings.push("The chip definition does not say where the chip boots.".into());
            }
        }
        let lost = self.erased_bytes() - self.image_bytes();
        if lost > 0 {
            warnings.push(format!(
                "The erased sectors hold {lost} bytes outside the image. \
                 Any settings or data there are lost."
            ));
        }
        warnings
    }

    /// Check the two words that a Cortex-M loads before its first instruction.
    fn vector_problem(&self, chip: &Target, address: u64) -> Option<String> {
        let word = |at: u64| {
            let mut bytes = [0; 4];
            for (i, value) in bytes.iter_mut().enumerate() {
                *value = self.byte(at + i as u64)?;
            }
            Some(u32::from_le_bytes(bytes))
        };
        let (Some(stack), Some(entry)) = (word(address), word(address + 4)) else {
            return Some(format!(
                "The vector table at {address:#010x} is incomplete."
            ));
        };
        let in_ram = chip.memory_map.iter().any(|region| {
            let range = region.address_range();
            region.is_ram() && range.start < stack.into() && u64::from(stack) <= range.end
        });
        if !in_ram {
            return Some(format!(
                "The initial stack pointer {stack:#010x} is outside RAM."
            ));
        }
        (entry & 1 == 0 || self.byte(u64::from(entry & !1)).is_none()).then(|| {
            format!("The reset vector {entry:#010x} does not point at Thumb code in this image.")
        })
    }

    fn byte(&self, address: u64) -> Option<u8> {
        self.data.iter().find_map(|(a, b)| byte(*a, b, address))
    }

    pub(super) fn loader(&self, chip: &Target) -> Result<FlashLoader, FlashError> {
        let mut loader = chip.flash_loader();
        for (address, bytes) in &self.data {
            loader.add_data(*address, bytes)?;
        }
        Ok(loader)
    }
}

fn byte(start: u64, bytes: &[u8], address: u64) -> Option<u8> {
    let index = usize::try_from(address.checked_sub(start)?).ok()?;
    bytes.get(index).copied()
}

fn overlaps(range: &Range<u64>, start: u64, bytes: &[u8]) -> bool {
    start < range.end && range.start < start + bytes.len() as u64
}

fn contains(sectors: &[Sector], range: Range<u64>) -> bool {
    let mut next = range.start;
    for sector in sectors {
        if sector.range().contains(&next) {
            next = sector.range().end;
        }
    }
    next >= range.end
}

fn covered(flash: &[&NvmRegion], range: Range<u64>) -> Result<(), BoardError> {
    let mut next = range.start;
    while next < range.end {
        let Some(region) = flash.iter().find(|r| r.range.contains(&next)) else {
            return Err(image(format!(
                "it loads {:#010x}..{:#010x}, which is not all in this chip's flash",
                range.start, range.end
            )));
        };
        next = region.range.end;
    }
    Ok(())
}

fn algorithm<'a>(
    chip: &'a Target,
    region: &NvmRegion,
) -> Result<&'a RawFlashAlgorithm, BoardError> {
    let name = &chip.cores[0].name;
    let fits: Vec<_> = chip
        .flash_algorithms
        .iter()
        .filter(|a| {
            a.flash_properties
                .address_range
                .contains_range(&region.range)
                && (a.cores.is_empty() || a.cores.contains(name))
        })
        .collect();
    let defaults: Vec<_> = fits.iter().filter(|a| a.default).collect();
    match (fits.as_slice(), defaults.as_slice()) {
        ([only], _) => Ok(only),
        (_, [only]) => Ok(only),
        _ => Err(BoardError::Unsupported(format!(
            "no single flash algorithm for {:#010x}..{:#010x}",
            region.range.start, region.range.end
        ))),
    }
}

/// A sector is erased if it, or the program page at its start, holds data.
fn erased(
    chip: &Target,
    region: &NvmRegion,
    data: &[(u64, Vec<u8>)],
    sectors: &mut Vec<Sector>,
) -> Result<(), BoardError> {
    let algorithm = FlashAlgorithm::assemble_from_raw_with_core(
        algorithm(chip, region)?,
        &chip.cores[0].name,
        chip,
    )
    .map_err(|e| BoardError::Unsupported(chain(&e)))?;
    let used = |range: Range<u64>| data.iter().any(|(a, b)| overlaps(&range, *a, b));
    for sector in algorithm.iter_sectors() {
        let range = sector.address_range();
        let page = algorithm
            .page_info(sector.base_address)
            .map(|page| page.address_range());
        if region.range.contains_range(&range) && (used(range) || page.is_some_and(used)) {
            sectors.push(Sector {
                address: sector.base_address,
                size: sector.size,
            });
        }
    }
    Ok(())
}
