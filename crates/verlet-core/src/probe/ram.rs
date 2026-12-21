//! Validate every physical transfer, including dynamically selected addresses.

use crate::{MemoryRead, MemoryType, SourceError, Value};
use probe_rs::config::{MemoryRegion, Target};
use std::{ops::Range, sync::Arc};

// Bound work between queue and cancellation checks. Each scattered word
// needs an address write as well. The driver chooses packet sizes and depth.
const MAX_BLOCK_WORDS: usize = 128;
pub(crate) const MAX_SCATTER_WORDS: usize = 64;

/// The port increments its address only within this range. Crossing a boundary
/// costs a new address write, so a longer block would save nothing.
const PAGE_BYTES: u64 = 0x400;
const PAGE_WORDS: usize = PAGE_BYTES as usize / 4;

/// Consecutive RAM words fetched by a single transfer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Block {
    pub address: u64,
    pub words: usize,
}

impl Block {
    pub fn word(address: u64) -> Self {
        Self { address, words: 1 }
    }

    /// Position of an aligned word in this block.
    pub fn index(self, word: u64) -> Option<usize> {
        let index = usize::try_from(word.checked_sub(self.address)? / 4).ok()?;
        (index < self.words).then_some(index)
    }
}

/// A batch reads each distinct payload word once, even if several lanes are due.
pub(crate) enum Batch {
    Block(Block),
    Scattered(Vec<u64>),
}

impl Batch {
    pub fn index(&self, word: u64) -> Option<usize> {
        match self {
            Self::Block(block) => block.index(word),
            Self::Scattered(addresses) => addresses.binary_search(&word).ok(),
        }
    }

    pub fn is_single(&self) -> bool {
        matches!(self, Self::Block(Block { words: 1, .. }))
    }

    pub fn read(&self, memory: &mut dyn super::Memory) -> Result<Vec<u32>, SourceError> {
        match self {
            Self::Block(block) => {
                let mut words = vec![0; block.words];
                memory.read(block.address, &mut words)?;
                Ok(words)
            }
            Self::Scattered(addresses) => {
                let mut pairs: Vec<_> = addresses.iter().map(|&a| (a, 0)).collect();
                memory.read_scattered(&mut pairs)?;
                Ok(pairs.into_iter().map(|(_, value)| value).collect())
            }
        }
    }
}

/// Readable RAM regions of the selected core.
#[derive(Clone, Debug)]
pub(super) struct Ram {
    readable: Arc<[Range<u64>]>,
    writable: Arc<[Range<u64>]>,
}

impl Ram {
    pub(super) fn new(chip: &Target) -> Self {
        let regions = chip
            .memory_map
            .iter()
            .filter_map(MemoryRegion::as_ram_region)
            .filter(|ram| ram.is_readable() && ram.accessible_by(&chip.cores[0].name));
        Self {
            readable: regions.clone().map(|r| r.range.clone()).collect(),
            writable: regions
                .filter(|r| r.is_writable())
                .map(|r| r.range.clone())
                .collect(),
        }
    }

    pub(super) fn writable(&self, address: u64, width: u64) -> bool {
        self.writable
            .iter()
            .any(|r| r.contains(&address) && width <= r.end - address)
    }

    pub(super) fn contains_word(&self, address: u64) -> bool {
        address <= u64::from(u32::MAX) - 3
            && self
                .readable
                .iter()
                .any(|r| r.contains(&address) && address + 4 <= r.end)
    }

    pub(super) fn accepts(&self, read: &MemoryRead) -> bool {
        read.address.is_multiple_of(read.base_alignment())
            && self.contains_word(read.address & !3)
            && (read.guards().is_empty() || read.deref_offsets.is_empty())
            && read
                .guards()
                .iter()
                .all(|g| self.contains_word(g.address & !3))
    }

    /// Every address comes from a validated direct read in this session. Keep
    /// dense runs as blocks. Pack small mixed layouts or isolated words into
    /// explicit pairs, including when the oldest word is late in address order.
    pub(super) fn batch(
        &self,
        anchor: u64,
        due: impl Iterator<Item = u64>,
        scatter: bool,
    ) -> Batch {
        if !scatter {
            return Batch::Block(self.block(anchor, due));
        }
        let mut words: Vec<_> = due.collect();
        words.sort_unstable();
        words.dedup();
        let block = self.block(anchor, words.iter().copied());
        if block.words == words.len() || (block.words > 1 && words.len() > MAX_SCATTER_WORDS) {
            return Batch::Block(block);
        }
        if words.len() > MAX_SCATTER_WORDS {
            let at = words.binary_search(&anchor).expect("anchor is due");
            let start = at.min(words.len() - MAX_SCATTER_WORDS);
            words.copy_within(start..start + MAX_SCATTER_WORDS, 0);
            words.truncate(MAX_SCATTER_WORDS);
        }
        Batch::Scattered(words)
    }

    /// The run of consecutive due words around `anchor`, cut into bounded blocks.
    /// Only requested words are read, and a block never spans two RAM regions.
    /// Counting blocks from the start of the run keeps later turns from
    /// splitting the remainder into fragments.
    pub(super) fn block(&self, anchor: u64, due: impl Iterator<Item = u64>) -> Block {
        let page = anchor - anchor % PAGE_BYTES;
        let Some(region) = self
            .readable
            .iter()
            .find(|r| r.contains(&anchor) && anchor + 4 <= r.end)
        else {
            return Block::word(anchor);
        };
        let slot = |word: u64| ((word - page) / 4) as usize;
        let mut wanted = [false; PAGE_WORDS];
        for word in due {
            if (page..page + PAGE_BYTES).contains(&word)
                && word >= region.start
                && word + 4 <= region.end
            {
                wanted[slot(word)] = true;
            }
        }
        let at = slot(anchor);
        let first = wanted[..at].iter().rposition(|w| !w).map_or(0, |i| i + 1);
        let end = wanted[at + 1..]
            .iter()
            .position(|w| !w)
            .map_or(PAGE_WORDS, |i| at + 1 + i);
        let start = at - (at - first) % MAX_BLOCK_WORDS;
        Block {
            address: page + start as u64 * 4,
            words: (end - start).min(MAX_BLOCK_WORDS),
        }
    }

    pub(super) fn sample(
        &self,
        read: &MemoryRead,
        mut transfer: impl FnMut(u64) -> Result<u32, SourceError>,
    ) -> Result<Value, SourceError> {
        let mut address = read.address;
        for &offset in &read.deref_offsets {
            if !address.is_multiple_of(4) || !self.contains_word(address) {
                return Err(SourceError::Gap("invalid_pointer_address".into()));
            }
            let pointer = transfer(address)?;
            if pointer == 0 {
                return Err(SourceError::Gap("null_pointer".into()));
            }
            address = pointer
                .checked_add_signed(offset)
                .ok_or_else(|| SourceError::Gap("address_overflow".into()))?
                .into();
        }
        // The port reads one aligned word. Only expose the requested byte lanes.
        let word = address & !3;
        if !address.is_multiple_of(read.ty.width()) || !self.contains_word(word) {
            return Err(SourceError::Gap("invalid_scalar_address".into()));
        }
        decode(read.ty, address, transfer(word)?)
    }
}

pub(super) fn tag_value(guard: &crate::MemoryGuard, word: u32) -> i128 {
    match decode(guard.ty, guard.address, word) {
        Ok(Value::I8(n)) => n.into(),
        Ok(Value::I16(n)) => n.into(),
        Ok(Value::I32(n)) => n.into(),
        Ok(Value::U8(n)) => n.into(),
        Ok(Value::U16(n)) => n.into(),
        Ok(Value::U32(n)) => n.into(),
        _ => unreachable!("only integer tags are admitted"),
    }
}

pub(super) fn check_guard(guard: &crate::MemoryGuard, word: u32) -> Result<(), SourceError> {
    if guard.tag.matches(tag_value(guard, word)) {
        Ok(())
    } else {
        Err(SourceError::Gap("inactive_variant".into()))
    }
}

/// Interpret the bytes at `address` within the aligned word that holds them.
pub(super) fn decode(ty: MemoryType, address: u64, word: u32) -> Result<Value, SourceError> {
    let bits = word >> ((address % 4) * 8);
    Ok(match ty {
        MemoryType::U8 => Value::U8(bits as u8),
        MemoryType::U16 => Value::U16(bits as u16),
        MemoryType::U32 => Value::U32(bits),
        MemoryType::I8 => Value::I8(bits as i8),
        MemoryType::I16 => Value::I16(bits as i16),
        MemoryType::I32 => Value::I32(bits as i32),
        MemoryType::F32 => Value::F32(f32::from_bits(bits)),
        MemoryType::Bool => Value::Bool(match bits as u8 {
            0 => false,
            1 => true,
            _ => return Err(SourceError::Gap("invalid_bool".into())),
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: u64 = 0x2000_0000;

    /// Adjacent regions separated at these byte offsets.
    fn ram(bounds: &[u64]) -> Ram {
        Ram {
            readable: bounds
                .windows(2)
                .map(|b| BASE + b[0]..BASE + b[1])
                .collect(),
            writable: Arc::default(),
        }
    }

    fn words(range: Range<u64>) -> impl Iterator<Item = u64> {
        range.map(|i| BASE + i * 4)
    }

    #[test]
    fn a_block_joins_only_consecutive_requested_words() {
        let ram = ram(&[0, 0x1000]);
        let due = [1, 2, 3, 5, 6, 200, 3].map(|i| BASE + i * 4);
        for (anchor, first, len) in [(1, 1, 3), (3, 1, 3), (5, 5, 2), (200, 200, 1)] {
            assert_eq!(
                ram.block(BASE + anchor * 4, due.into_iter()),
                Block {
                    address: BASE + first * 4,
                    words: len
                },
                "anchor {anchor}"
            );
        }
        let block = ram.block(BASE + 8, due.into_iter());
        assert_eq!(block.index(BASE + 12), Some(2));
        assert_eq!(block.index(BASE + 16), None);
        assert_eq!(block.index(BASE), None);
    }

    #[test]
    fn long_runs_tile_without_fragments_from_any_anchor() {
        let ram = ram(&[0, 0x1000]);
        let mut blocks = Vec::new();
        for anchor in words(0..300) {
            let block = ram.block(anchor, words(0..300));
            assert!(block.index(anchor).is_some());
            assert!(block.words <= MAX_BLOCK_WORDS);
            if !blocks.contains(&block) {
                blocks.push(block);
            }
        }
        // 256 words fill the first page. The other 44 start a new address phase.
        assert_eq!(
            blocks
                .iter()
                .map(|b| ((b.address - BASE) / 4, b.words))
                .collect::<Vec<_>>(),
            [(0, 128), (128, 128), (256, 44)]
        );
    }

    #[test]
    fn scatter_is_bounded_and_always_contains_its_anchor() {
        let ram = ram(&[0, 0x1000]);
        for anchor in [0, 60, 99] {
            let word = BASE + anchor * 8;
            let Batch::Scattered(addresses) = ram.batch(word, words(0..200).step_by(2), true)
            else {
                panic!("sparse layout should use scatter");
            };
            assert_eq!(addresses.len(), MAX_SCATTER_WORDS);
            assert!(addresses.contains(&word));
            assert!(addresses.windows(2).all(|pair| pair[1] == pair[0] + 8));
        }
        assert!(matches!(
            ram.batch(BASE, words(0..200), true),
            Batch::Block(Block {
                address: BASE,
                words: MAX_BLOCK_WORDS
            })
        ));
        assert!(matches!(
            ram.batch(BASE, words(0..32).step_by(2), false),
            Batch::Block(Block {
                address: BASE,
                words: 1
            })
        ));
    }

    #[test]
    fn blocks_stay_inside_one_approved_region() {
        // Two adjacent regions, then unreadable space inside the same page.
        let ram = ram(&[0, 8, 16]);
        for (anchor, first) in [(0, 0), (1, 0), (2, 2), (3, 2)] {
            assert_eq!(
                ram.block(BASE + anchor * 4, words(0..10)),
                Block {
                    address: BASE + first * 4,
                    words: 2
                }
            );
        }
    }
}
