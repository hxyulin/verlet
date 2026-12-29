//! What one flash operation writes and erases. Planning it needs the chip's
//! memory map, which the probe driver has.

use std::ops::Range;

#[cfg(any(feature = "elf", feature = "probe-rs"))]
use object::read::elf::{ElfFile32, ProgramHeader as _};
#[cfg(any(feature = "elf", feature = "probe-rs"))]
use object::{Endianness, Object as _, ObjectSection as _};

use super::{BoardError, BoardId, BootImpact, Sector};

/// Small enough to leave a live session room for its polls.
const COMPARE_BYTES: usize = 1024;

/// The exact image and sectors of one flash operation.
///
/// It owns the image, so a rebuild cannot change what the user reviewed.
#[derive(Clone, PartialEq, Eq)]
pub struct FlashPlan {
    pub(crate) chip: String,
    pub(crate) board: Option<BoardId>,
    pub(crate) data: Vec<(u64, Vec<u8>)>,
    pub(crate) sectors: Vec<Sector>,
    pub(crate) boot: BootImpact,
    pub(crate) vector_warning: Option<String>,
    pub(crate) warnings: Vec<String>,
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

#[cfg(any(feature = "elf", feature = "probe-rs"))]
pub(crate) fn image(reason: impl Into<String>) -> BoardError {
    BoardError::Image(reason.into())
}

impl FlashPlan {
    /// A plan that another process made for these image bytes. That process
    /// checks it again before it erases anything.
    pub fn planned(
        chip: String,
        data: Vec<(u64, Vec<u8>)>,
        sectors: Vec<Sector>,
        boot: BootImpact,
        vector_warning: Option<String>,
        warnings: Vec<String>,
    ) -> Self {
        Self {
            chip,
            board: None,
            data,
            sectors,
            boot,
            vector_warning,
            warnings,
        }
    }

    /// Exact chip name that the plan was made for.
    pub fn chip(&self) -> &str {
        &self.chip
    }

    /// Flash only the board with this ID. Every flash operation reads the ID of
    /// the connected board first, and refuses any other before it erases.
    #[must_use]
    pub fn for_board(mut self, board: BoardId) -> Self {
        self.board = Some(board);
        self
    }

    /// The only board that the plan may flash, or `None` for any board.
    pub fn board(&self) -> Option<BoardId> {
        self.board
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

    /// The image in short pieces to compare with flash, as address and bytes.
    pub fn pieces(&self) -> impl Iterator<Item = (u64, &[u8])> + '_ {
        self.data.iter().flat_map(|(start, bytes)| {
            (*start..)
                .step_by(COMPARE_BYTES)
                .zip(bytes.chunks(COMPARE_BYTES))
        })
    }

    /// Compare one of the [`Self::pieces`] with what flash holds there.
    ///
    /// # Errors
    /// Reports the first differing byte and a short read.
    pub fn compare(address: u64, expected: &[u8], found: &[u8]) -> Result<(), BoardError> {
        if found.len() != expected.len() {
            return Err(BoardError::Access(
                "flash read returned too few bytes".into(),
            ));
        }
        match expected.iter().zip(found).position(|(a, b)| a != b) {
            None => Ok(()),
            Some(at) => Err(BoardError::Mismatch {
                address: address + at as u64,
                expected: expected[at],
                found: found[at],
            }),
        }
    }

    /// The bytes of an ELF that a programmer must store, by physical address.
    ///
    /// # Errors
    /// Rejects anything but a little-endian Arm executable.
    #[cfg(any(feature = "elf", feature = "probe-rs"))]
    pub fn image_segments(elf: &[u8]) -> Result<Vec<(u64, Vec<u8>)>, BoardError> {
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
}
