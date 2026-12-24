//! Offline flash plans. The sector choice mirrors probe-rs, and a test compares
//! the two for the pinned revision.

use std::ops::Range;

use object::read::elf::{ElfFile32, ProgramHeader as _};
use object::{Endianness, Object as _, ObjectSection as _};
use probe_rs::config::Target;
use probe_rs::flashing::{FlashAlgorithm, FlashError, FlashLoader};
use probe_rs_target::{MemoryRange as _, MemoryRegion, NvmRegion, RawFlashAlgorithm};

use super::{BoardError, chain};

/// Small enough to leave a live session room for its polls.
const COMPARE_BYTES: usize = 1024;

/// A flash sector that the plan erases completely.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sector {
    pub address: u64,
    pub size: u64,
}

impl Sector {
    fn range(self) -> Range<u64> {
        self.address..self.address + self.size
    }
}

/// What the plan does to the flash that the chip starts from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootImpact {
    /// The image replaces the code at this boot address, including any bootloader.
    Replaced { address: u64 },
    /// The code at this boot address stays, and still runs first after a reset.
    Kept { address: u64 },
    /// The chip definition names no boot flash.
    Unknown,
}

/// The exact image and sectors of one flash operation.
///
/// It owns the image, so a rebuild cannot change what the user reviewed.
#[derive(Clone, PartialEq, Eq)]
pub struct FlashPlan {
    chip: String,
    data: Vec<(u64, Vec<u8>)>,
    sectors: Vec<Sector>,
    boot: BootImpact,
    vector_warning: Option<String>,
    warnings: Vec<String>,
}

impl std::fmt::Debug for FlashPlan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FlashPlan")
            .field("chip", &self.chip)
            .field("segments", &self.segments().collect::<Vec<_>>())
            .field("sectors", &self.sectors)
            .field("boot", &self.boot)
            .finish_non_exhaustive()
    }
}

fn image(reason: impl Into<String>) -> BoardError {
    BoardError::Image(reason.into())
}

impl FlashPlan {
    pub(super) fn new(chip: &Target, elf: &[u8]) -> Result<Self, BoardError> {
        Self::from_segments(chip, segments(elf)?)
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

    /// Exact chip name that the plan was made for.
    pub fn chip(&self) -> &str {
        &self.chip
    }

    /// Address ranges that the image writes, in ascending order.
    pub fn segments(&self) -> impl Iterator<Item = Range<u64>> + '_ {
        self.data.iter().map(|(a, b)| *a..*a + b.len() as u64)
    }

    /// Every sector that flashing erases, in ascending order.
    pub fn sectors(&self) -> &[Sector] {
        &self.sectors
    }

    pub fn image_bytes(&self) -> u64 {
        self.data.iter().map(|(_, b)| b.len() as u64).sum()
    }

    pub fn erased_bytes(&self) -> u64 {
        self.sectors.iter().map(|s| s.size).sum()
    }

    pub fn boot(&self) -> BootImpact {
        self.boot
    }

    /// A problem with the initial stack pointer or reset vector in a replacement image.
    pub fn vector_warning(&self) -> Option<&str> {
        self.vector_warning.as_deref()
    }

    /// Consequences that the user should read before confirming.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// The image bytes by address, in ascending order.
    pub fn data(&self) -> &[(u64, Vec<u8>)] {
        &self.data
    }

    /// Compare the image with flash that `read` copies. Returns the bytes
    /// compared.
    ///
    /// # Errors
    /// Reports the first differing byte and any failure of `read`.
    pub fn verify_with<E: From<BoardError>>(
        &self,
        mut read: impl FnMut(u64, usize) -> Result<Vec<u8>, E>,
    ) -> Result<u64, E> {
        for (start, bytes) in &self.data {
            for (offset, expected) in (0..)
                .step_by(COMPARE_BYTES)
                .zip(bytes.chunks(COMPARE_BYTES))
            {
                let address = start + offset;
                let found = read(address, expected.len())?;
                if found.len() != expected.len() {
                    return Err(
                        BoardError::Access("flash read returned too few bytes".into()).into(),
                    );
                }
                let differs = expected.iter().zip(&found).position(|(a, b)| a != b);
                if let Some(at) = differs {
                    return Err(BoardError::Mismatch {
                        address: address + at as u64,
                        expected: expected[at],
                        found: found[at],
                    }
                    .into());
                }
            }
        }
        Ok(self.image_bytes())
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

/// Bytes that a programmer must store, by physical address.
fn segments(elf: &[u8]) -> Result<Vec<(u64, Vec<u8>)>, BoardError> {
    let file = ElfFile32::<Endianness>::parse(elf)
        .map_err(|e| image(format!("expected a 32-bit ELF file ({e})")))?;
    let endian = file.endian();
    if !file.is_little_endian()
        || file.architecture() != object::Architecture::Arm
        || file.kind() != object::ObjectKind::Executable
    {
        return Err(image("expected a little-endian Arm executable"));
    }
    let sections: Vec<_> = file.sections().filter_map(|s| s.file_range()).collect();
    let mut data: Vec<(u64, Vec<u8>)> = Vec::new();
    for header in file.elf_program_headers() {
        let bytes = header
            .data(endian, elf)
            .map_err(|()| image("invalid ELF: truncated segment"))?;
        if header.p_type(endian) != object::elf::PT_LOAD || bytes.is_empty() {
            continue;
        }
        // Linkers can load the ELF headers alone. They are not firmware.
        let (offset, size) = header.file_range(endian);
        if !sections
            .iter()
            .any(|(start, len)| *len > 0 && *start >= offset && start + len <= offset + size)
        {
            continue;
        }
        data.push((header.p_paddr(endian).into(), bytes.to_vec()));
    }
    Ok(data)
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
