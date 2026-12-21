use crate::{Error, Selector};
use std::{collections::BTreeMap, fmt};

/// The logical type of a scalar value, independent of how a binding encodes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScalarType {
    U8,
    U16,
    U32,
    I8,
    I16,
    I32,
    Bool,
    /// 32-bit floating point.
    F32,
    /// Unsigned 64-bit integer.
    U64,
}

impl ScalarType {
    /// Parse a finite scalar at its exact width for a user-supplied edit.
    pub fn parse_input(self, text: &str) -> Option<Value> {
        let s = text.trim();
        Some(match self {
            ScalarType::U8 => Value::U8(s.parse().ok()?),
            ScalarType::U16 => Value::U16(s.parse().ok()?),
            ScalarType::U32 => Value::U32(s.parse().ok()?),
            ScalarType::U64 => Value::U64(s.parse().ok()?),
            ScalarType::I8 => Value::I8(s.parse().ok()?),
            ScalarType::I16 => Value::I16(s.parse().ok()?),
            ScalarType::I32 => Value::I32(s.parse().ok()?),
            ScalarType::Bool => Value::Bool(s.parse().ok()?),
            ScalarType::F32 => {
                let v: f32 = s.parse().ok()?;
                if !v.is_finite() {
                    return None;
                }
                Value::F32(v)
            }
        })
    }
}

impl fmt::Display for ScalarType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Self::U8 => "u8",
            Self::U16 => "u16",
            Self::U32 => "u32",
            Self::I8 => "i8",
            Self::I16 => "i16",
            Self::I32 => "i32",
            Self::Bool => "bool",
            Self::F32 => "f32",
            Self::U64 => "u64",
        })
    }
}

/// A decoded value at its original width.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// 32-bit floating point.
    F32(f32),
    U8(u8),
    U16(u16),
    U32(u32),
    I8(i8),
    I16(i16),
    I32(i32),
    Bool(bool),
    /// Unsigned 64-bit integer.
    U64(u64),
    /// Identifier of an accepted asynchronous procedure.
    InvocationId(u64),
    /// Record fields indexed by schema name.
    Record(BTreeMap<String, Value>),
    /// Array elements in index order.
    Array(Vec<Value>),
}

impl Value {
    /// Compare observations at their original widths, including float sign and NaN bits.
    pub fn identical(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::F32(a), Self::F32(b)) => a.to_bits() == b.to_bits(),
            (Self::Record(a), Self::Record(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .all(|(k, v)| b.get(k).is_some_and(|w| v.identical(w)))
            }
            (Self::Array(a), Self::Array(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(v, w)| v.identical(w))
            }
            _ => self == other,
        }
    }

    /// Follows a field or index path on an observed value.
    ///
    /// # Errors
    /// Returns [`Error::ElementAbsent`] for an index past the observed length.
    /// Missing fields and incompatible steps return [`Error::InvalidSelection`].
    pub fn select(&self, path: &[Selector]) -> Result<&Self, Error> {
        let mut value = self;
        for step in path {
            value = match (value, step) {
                (Self::Record(fields), Selector::Field(name)) => fields
                    .get(name)
                    .ok_or_else(|| Error::InvalidSelection(step.clone()))?,
                (Self::Array(items), Selector::Index(index)) => {
                    items.get(*index).ok_or(Error::ElementAbsent {
                        index: *index,
                        len: items.len(),
                    })?
                }
                _ => return Err(Error::InvalidSelection(step.clone())),
            };
        }
        Ok(value)
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::U8(value) => value.fmt(f),
            Self::U16(value) => value.fmt(f),
            Self::U32(value) => value.fmt(f),
            Self::I8(value) => value.fmt(f),
            Self::I16(value) => value.fmt(f),
            Self::I32(value) => value.fmt(f),
            Self::Bool(value) => value.fmt(f),
            Self::F32(value) => value.fmt(f),
            Self::U64(value) | Self::InvocationId(value) => value.fmt(f),
            Self::Record(fields) => {
                f.write_str("{")?;
                for (i, (name, value)) in fields.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{name}: {value}")?;
                }
                f.write_str("}")
            }
            Self::Array(items) => {
                f.write_str("[")?;
                for (i, value) in items.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    value.fmt(f)?;
                }
                f.write_str("]")
            }
        }
    }
}
