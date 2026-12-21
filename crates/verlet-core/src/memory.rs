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

/// The stored tag values that select one alternative.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tag {
    /// Exactly this value, with the sign of the stored tag type.
    Is(i128),
    /// Any value outside this list. Niche layouts describe the variant that
    /// owns the payload this way. An empty list always matches.
    Except(Vec<i128>),
}

impl Tag {
    pub fn matches(&self, stored: impl Into<i128>) -> bool {
        let stored = stored.into();
        match self {
            Self::Is(value) => stored == *value,
            Self::Except(values) => !values.contains(&stored),
        }
    }
}

/// One condition on a stored integer discriminant, in outer-to-inner order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryGuard {
    pub address: u64,
    pub ty: MemoryType,
    pub tag: Tag,
}

impl MemoryGuard {
    fn valid(&self) -> bool {
        let fits = |n: i128| match self.ty {
            MemoryType::U8 => u8::try_from(n).is_ok(),
            MemoryType::U16 => u16::try_from(n).is_ok(),
            MemoryType::U32 => u32::try_from(n).is_ok(),
            MemoryType::I8 => i8::try_from(n).is_ok(),
            MemoryType::I16 => i16::try_from(n).is_ok(),
            MemoryType::I32 => i32::try_from(n).is_ok(),
            MemoryType::Bool | MemoryType::F32 => false,
        };
        self.address <= u64::from(u32::MAX)
            && self.address.is_multiple_of(self.ty.width())
            && !matches!(self.ty, MemoryType::Bool | MemoryType::F32)
            && match &self.tag {
                Tag::Is(n) => fits(*n),
                Tag::Except(ns) => ns.len() <= 4096 && ns.iter().copied().all(fits),
            }
    }
}

/// How the probe checks a variant payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardMode {
    /// All conditions and the scalar come from the same aligned word.
    SingleWord,
    /// Read the tags before and after the payload. Changes can go undetected.
    BestEffort,
}

impl GuardMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SingleWord => "single_word",
            Self::BestEffort => "best_effort",
        }
    }
}

impl fmt::Display for GuardMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::SingleWord => "single word",
            Self::BestEffort => "best effort",
        })
    }
}

pub(crate) const MAX_GUARDS: usize = 8;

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
    guards: Vec<MemoryGuard>,
}

impl MemoryRead {
    /// An explicit interpretation of the bytes at this address.
    pub fn at(address: u64, ty: MemoryType) -> Self {
        Self {
            address,
            ty,
            deref_offsets: Vec::new(),
            guards: Vec::new(),
        }
    }

    /// Require a stored tag to select the payload. Nested conditions are cumulative.
    ///
    /// # Errors
    /// Rejects pointers, invalid integer tags and more than eight nested conditions.
    pub fn guarded_by(mut self, guard: MemoryGuard) -> Result<Self, Error> {
        if !self.deref_offsets.is_empty() || self.guards.len() >= MAX_GUARDS || !guard.valid() {
            return Err(Error::InvalidMetadata("invalid variant guard"));
        }
        self.guards.push(guard);
        Ok(self)
    }

    pub fn guards(&self) -> &[MemoryGuard] {
        &self.guards
    }

    pub fn guard_mode(&self) -> Option<GuardMode> {
        if self.guards.is_empty() {
            None
        } else if self
            .guards
            .iter()
            .all(|g| g.address / 4 == self.address / 4)
        {
            Some(GuardMode::SingleWord)
        } else {
            Some(GuardMode::BestEffort)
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
    /// Rejects displacement of guarded payloads and overflowing 32-bit arithmetic.
    pub fn offset(mut self, bytes: i32) -> Result<Self, Error> {
        if bytes != 0 && !self.guards.is_empty() {
            return Err(Error::InvalidMetadata("cannot offset a guarded payload"));
        }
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
