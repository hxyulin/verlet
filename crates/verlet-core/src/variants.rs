//! Integer labels live on descriptors, never in the stream of samples.
use crate::{Descriptor, Error, ScalarType, Type, Value};
use std::{collections::HashSet, sync::Arc};

/// How a reader should interpret an unlisted tag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VariantPolicy {
    /// Other codes may be defined by the producer.
    Open,
    /// The producer claims the list is exhaustive.
    Closed,
}

impl VariantPolicy {
    /// Stable spelling used in ELF metadata and CLI output.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Closed => "closed",
        }
    }
}

/// Ordered names for a scalar signal. Several names may denote the same tag.
#[derive(Debug, PartialEq, Eq)]
pub struct VariantTable {
    ty: ScalarType,
    policy: VariantPolicy,
    tags: Vec<(i64, String)>,
}

impl VariantTable {
    /// Build a table for an exact integer representation.
    ///
    /// # Errors
    /// Rejects an unsupported representation, out-of-range tags, empty or duplicate
    /// names, control characters, names over 128 bytes and tables outside 1–256 names.
    pub fn new(
        ty: ScalarType,
        policy: VariantPolicy,
        tags: Vec<(i64, String)>,
    ) -> Result<Self, Error> {
        if !(1..=256).contains(&tags.len()) {
            return Err(Error::InvalidMetadata("expected 1 to 256 variant names"));
        }
        let mut names = HashSet::new();
        for (tag, name) in &tags {
            let fits = match ty {
                ScalarType::I8 => i8::try_from(*tag).is_ok(),
                ScalarType::I16 => i16::try_from(*tag).is_ok(),
                ScalarType::I32 => i32::try_from(*tag).is_ok(),
                ScalarType::U8 => u8::try_from(*tag).is_ok(),
                ScalarType::U16 => u16::try_from(*tag).is_ok(),
                ScalarType::U32 => u32::try_from(*tag).is_ok(),
                _ => false,
            };
            if !fits {
                return Err(Error::InvalidMetadata(
                    "variant tag outside integer storage type",
                ));
            }
            if name.trim().is_empty()
                || name.len() > 128
                || name.contains(char::is_control)
                || !names.insert(name)
            {
                return Err(Error::InvalidMetadata("invalid or duplicate variant name"));
            }
        }
        Ok(Self { ty, policy, tags })
    }

    /// Representation checked when attaching this table to a descriptor.
    pub fn ty(&self) -> ScalarType {
        self.ty
    }

    /// Whether the table lists every expected tag.
    pub fn policy(&self) -> VariantPolicy {
        self.policy
    }

    /// Every name, including aliases, in declaration order.
    pub fn tags(&self) -> &[(i64, String)] {
        &self.tags
    }

    /// First declared name for this code.
    pub fn name(&self, tag: i64) -> Option<&str> {
        self.tags
            .iter()
            .find(|(n, _)| *n == tag)
            .map(|(_, s)| s.as_str())
    }

    /// Keep the raw tag visible, including unexpected observations.
    pub fn display(&self, tag: i64) -> String {
        let label = self.name(tag).unwrap_or(match self.policy {
            VariantPolicy::Open => "Unknown",
            VariantPolicy::Closed => "Invalid",
        });
        format!("{label} ({tag})")
    }
}

impl Descriptor {
    /// Attach names to an integer observation without changing its wire type.
    ///
    /// # Errors
    /// The table must match the descriptor's exact scalar type.
    pub fn with_variants(mut self, table: VariantTable) -> Result<Self, Error> {
        if self.ty != Type::Scalar(table.ty) {
            return Err(Error::InvalidMetadata(
                "variant representation differs from signal",
            ));
        }
        self.variants = Some(Arc::new(table));
        Ok(self)
    }

    /// Format a scalar for a human, keeping its exact value and unit.
    pub fn display_value(&self, value: &Value) -> String {
        let tag = match value {
            Value::I8(v) => Some(i64::from(*v)),
            Value::I16(v) => Some(i64::from(*v)),
            Value::I32(v) => Some(i64::from(*v)),
            Value::U8(v) => Some(i64::from(*v)),
            Value::U16(v) => Some(i64::from(*v)),
            Value::U32(v) => Some(i64::from(*v)),
            _ => None,
        };
        let text = match (&self.variants, tag) {
            (Some(table), Some(tag)) => table.display(tag),
            _ => value.to_string(),
        };
        match &self.unit {
            Some(unit) => format!("{text} {unit}"),
            None => text,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_and_unknowns_keep_exact_samples() {
        for (policy, expected) in [
            (VariantPolicy::Closed, "Invalid (7)"),
            (VariantPolicy::Open, "Unknown (7)"),
        ] {
            let table = VariantTable::new(
                ScalarType::I8,
                policy,
                vec![(-1, "Reverse".into()), (-1, "Back".into())],
            )
            .unwrap();
            let d = Descriptor::scalar(ScalarType::I8)
                .with_variants(table)
                .unwrap();
            assert_eq!(d.display_value(&Value::I8(-1)), "Reverse (-1)");
            assert!(d.accepts(&Value::I8(7)));
            assert_eq!(d.display_value(&Value::I8(7)), expected);
        }
        assert!(
            VariantTable::new(
                ScalarType::U8,
                VariantPolicy::Open,
                vec![(-1, "Bad".into())]
            )
            .is_err()
        );
    }
}
