//! Physical scalar reads on little-endian, 32-bit targets.

use crate::{Error, ScalarType};
use std::{fmt, str::FromStr};

/// Representations that fit in one naturally aligned memory transfer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryType {
    U8,
    U16,
    U32,
    I8,
    I16,
    I32,
    F32,
    Bool,
}

impl MemoryType {
    /// Size and required alignment in bytes.
    pub fn width(self) -> u64 {
        match self {
            Self::U8 | Self::I8 | Self::Bool => 1,
            Self::U16 | Self::I16 => 2,
            Self::U32 | Self::I32 | Self::F32 => 4,
        }
    }
}

impl From<MemoryType> for ScalarType {
    fn from(ty: MemoryType) -> Self {
        match ty {
            MemoryType::U8 => Self::U8,
            MemoryType::U16 => Self::U16,
            MemoryType::U32 => Self::U32,
            MemoryType::I8 => Self::I8,
            MemoryType::I16 => Self::I16,
            MemoryType::I32 => Self::I32,
            MemoryType::F32 => Self::F32,
            MemoryType::Bool => Self::Bool,
        }
    }
}

impl fmt::Display for MemoryType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        ScalarType::from(*self).fmt(f)
    }
}

impl FromStr for MemoryType {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Error> {
        match text {
            "u8" => Ok(Self::U8),
            "u16" => Ok(Self::U16),
            "u32" => Ok(Self::U32),
            "i8" => Ok(Self::I8),
            "i16" => Ok(Self::I16),
            "i32" => Ok(Self::I32),
            "f32" => Ok(Self::F32),
            "bool" => Ok(Self::Bool),
            _ => Err(Error::InvalidMetadata(
                "expected u8, u16, u32, i8, i16, i32, f32 or bool",
            )),
        }
    }
}

/// Read a scalar directly or follow one 32-bit pointer per signed byte offset.
/// The base is fixed when binding. Every pointer is read again on each sample.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryRead {
    /// Address of the scalar or the first pointer slot.
    pub address: u64,
    /// Final scalar interpretation after all pointer loads.
    pub ty: MemoryType,
    /// Ordered byte offsets applied after each pointer load.
    pub deref_offsets: Vec<i32>,
}

impl MemoryRead {
    /// An explicit interpretation of the bytes at this address.
    pub fn at(address: u64, ty: MemoryType) -> Self {
        Self {
            address,
            ty,
            deref_offsets: Vec::new(),
        }
    }

    /// Alignment of the first transfer's selected value or pointer.
    pub fn base_alignment(&self) -> u64 {
        if self.deref_offsets.is_empty() {
            self.ty.width()
        } else {
            4
        }
    }

    /// Move the static base before evaluating any pointers.
    ///
    /// # Errors
    /// Rejects overflowing 32-bit address arithmetic.
    pub fn offset(mut self, bytes: i32) -> Result<Self, Error> {
        self.address = u32::try_from(self.address)
            .ok()
            .and_then(|base| base.checked_add_signed(bytes))
            .map(u64::from)
            .ok_or(Error::InvalidMetadata("32-bit address overflow"))?;
        Ok(self)
    }

    /// Add a pointer load and a signed byte displacement from its destination.
    #[must_use]
    pub fn dereference(mut self, bytes: i32) -> Self {
        self.deref_offsets.push(bytes);
        self
    }
}
