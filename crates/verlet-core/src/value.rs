use crate::{Error, Selector};
use std::{collections::BTreeMap, fmt};

/// The logical type of a scalar value, independent of how a binding encodes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScalarType {
    /// 32-bit floating point.
    F32,
    /// Unsigned 64-bit integer.
    U64,
}

impl fmt::Display for ScalarType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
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
