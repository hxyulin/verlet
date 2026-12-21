//! Validate every physical transfer, including dynamically selected addresses.

use crate::{MemoryRead, MemoryType, SourceError, Value};
use probe_rs::config::{MemoryRegion, Target};
use std::{ops::Range, sync::Arc};

#[derive(Clone)]
pub(super) struct Ram(Arc<[Range<u64>]>);

impl Ram {
    pub(super) fn new(chip: &Target) -> Self {
        Self(
            chip.memory_map
                .iter()
                .filter_map(MemoryRegion::as_ram_region)
                .filter(|ram| ram.is_readable() && ram.accessible_by(&chip.cores[0].name))
                .map(|ram| ram.range.clone())
                .collect(),
        )
    }

    pub(super) fn contains_word(&self, address: u64) -> bool {
        address <= u64::from(u32::MAX) - 3
            && self
                .0
                .iter()
                .any(|r| r.contains(&address) && address + 4 <= r.end)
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
        let bits = transfer(word)? >> ((address - word) * 8);
        Ok(match read.ty {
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
}
