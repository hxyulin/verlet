//! Register blocks, fields and named values of one peripheral version.

use serde::Deserialize;

use crate::{BlockRef, Error, invalid};

/// Inheritance and nesting deeper than this is treated as a cycle.
const MAX_DEPTH: usize = 8;
const MAX_REGISTERS: usize = 4096;

pub(crate) fn key(block: &BlockRef) -> String {
    format!("{}/{}", block.kind, block.version)
}

/// What the description says software may do with a register. It does not
/// describe side effects: a read can still clear a flag or take FIFO data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Access {
    Read,
    Write,
    ReadWrite,
}

impl Access {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::ReadWrite => "read-write",
        }
    }
}

/// Repetition of a register, a nested block or a field.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum Array {
    /// Element `i` sits `i * stride` after the first. Bytes for registers
    /// and blocks, bits for fields.
    Regular { len: u32, stride: u32 },
    /// Each element's distance from the item's own offset.
    Offsets { offsets: Vec<u32> },
}

impl Array {
    pub fn len(&self) -> usize {
        match self {
            Self::Regular { len, .. } => *len as usize,
            Self::Offsets { offsets } => offsets.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Debug, Deserialize)]
struct RawItem {
    name: String,
    description: Option<String>,
    offset: u32,
    array: Option<Array>,
    access: Option<Access>,
    bits: Option<u32>,
    fieldset: Option<String>,
    block: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawBlock {
    name: String,
    extends: Option<String>,
    #[serde(default)]
    items: Vec<RawItem>,
}

#[derive(Debug, Deserialize)]
struct RawField {
    name: String,
    description: Option<String>,
    offset: Option<u32>,
    ranges: Option<Vec<(u32, u32)>>,
    bits: u32,
    array: Option<Array>,
    #[serde(rename = "enum")]
    enumeration: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawFieldSet {
    name: String,
    extends: Option<String>,
    #[serde(default)]
    fields: Vec<RawField>,
}

/// One named value of a field.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Variant {
    pub name: String,
    pub description: Option<String>,
    pub value: u64,
}

/// The named values of a field. Other values are not errors.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Enum {
    pub name: String,
    pub description: Option<String>,
    pub bits: u32,
    #[serde(default)]
    pub variants: Vec<Variant>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Layout {
    kind: String,
    version: String,
    #[serde(default)]
    blocks: Vec<RawBlock>,
    #[serde(default)]
    fieldsets: Vec<RawFieldSet>,
    #[serde(default)]
    enums: Vec<Enum>,
}

/// One register of an instance. Nested blocks give dotted names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Register {
    /// Dotted path without indices, such as `CR1` or `ST.CR`.
    pub name: String,
    pub description: Option<String>,
    /// Bytes from the instance base to the first element.
    pub offset: u32,
    /// Repetition of each enclosing block and of the register, outermost first.
    pub arrays: Vec<(String, Array)>,
    pub access: Access,
    /// Width in bits.
    pub bits: u32,
    pub fieldset: Option<String>,
}

impl Register {
    /// The name with element counts, such as `ST[8].CR` or `AFR[2]`.
    pub fn label(&self) -> String {
        let mut label = String::new();
        let mut rest = self.name.as_str();
        for (prefix, array) in &self.arrays {
            // Each prefix extends the previous one along the dotted path.
            let cut = prefix.len() - (self.name.len() - rest.len());
            label.push_str(&rest[..cut]);
            label.push_str(&format!("[{}]", array.len()));
            rest = &rest[cut..];
        }
        label + rest
    }
}

/// One field of a register.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    pub description: Option<String>,
    /// Inclusive low and high bit of each piece, lowest piece first. Almost
    /// every field has one piece.
    pub ranges: Vec<(u32, u32)>,
    /// Width in bits.
    pub bits: u32,
    /// Repetition in bits, for a field that occurs several times.
    pub array: Option<Array>,
    pub enumeration: Option<Enum>,
}

impl Field {
    /// The lowest bit of the first element.
    pub fn low(&self) -> u32 {
        self.ranges.first().map_or(0, |r| r.0)
    }
}

impl Layout {
    pub(crate) fn parse(line: &str, key: &str) -> Result<Self, Error> {
        let layout: Self = serde_json::from_str(line).map_err(invalid)?;
        let found = format!("{}/{}", layout.kind, layout.version);
        if found != key {
            return Err(invalid(format_args!(
                "layout {found} where {key} is listed"
            )));
        }
        Ok(layout)
    }

    /// Items of a block after its parents, with a child replacing a parent's
    /// item of the same name.
    fn items(&self, name: &str, depth: usize) -> Result<Vec<&RawItem>, Error> {
        let block = self
            .blocks
            .iter()
            .find(|b| b.name == name)
            .ok_or_else(|| invalid(format_args!("{}: no block {name}", self.kind)))?;
        let mut items = match &block.extends {
            Some(_) if depth >= MAX_DEPTH => return Err(invalid("block inheritance too deep")),
            Some(parent) => self.items(parent, depth + 1)?,
            None => Vec::new(),
        };
        for item in &block.items {
            match items.iter_mut().find(|i| i.name == item.name) {
                Some(slot) => *slot = item,
                None => items.push(item),
            }
        }
        Ok(items)
    }

    pub(crate) fn registers(&self, block: &str) -> Result<Vec<Register>, Error> {
        let mut out = Vec::new();
        self.flatten(block, "", 0, &[], 0, &mut out)?;
        out.sort_by(|a, b| a.offset.cmp(&b.offset).then_with(|| a.name.cmp(&b.name)));
        Ok(out)
    }

    fn flatten(
        &self,
        block: &str,
        prefix: &str,
        base: u32,
        arrays: &[(String, Array)],
        depth: usize,
        out: &mut Vec<Register>,
    ) -> Result<(), Error> {
        if depth >= MAX_DEPTH {
            return Err(invalid("register blocks nested too deep"));
        }
        for item in self.items(block, 0)? {
            let name = format!("{prefix}{}", item.name);
            let offset = base
                .checked_add(item.offset)
                .ok_or_else(|| invalid("register offset overflow"))?;
            let mut arrays = arrays.to_vec();
            if let Some(array) = &item.array {
                arrays.push((name.clone(), array.clone()));
            }
            if let Some(inner) = &item.block {
                self.flatten(inner, &format!("{name}."), offset, &arrays, depth + 1, out)?;
                continue;
            }
            let (Some(access), Some(bits)) = (item.access, item.bits) else {
                return Err(invalid(format_args!("{name}: neither register nor block")));
            };
            if out.len() >= MAX_REGISTERS {
                return Err(invalid("too many registers"));
            }
            out.push(Register {
                name,
                description: item.description.clone(),
                offset,
                arrays,
                access,
                bits,
                fieldset: item.fieldset.clone(),
            });
        }
        Ok(())
    }

    fn raw_fields(&self, name: &str, depth: usize) -> Result<Vec<&RawField>, Error> {
        let set = self
            .fieldsets
            .iter()
            .find(|s| s.name == name)
            .ok_or_else(|| invalid(format_args!("{}: no fieldset {name}", self.kind)))?;
        let mut fields = match &set.extends {
            Some(_) if depth >= MAX_DEPTH => return Err(invalid("fieldset inheritance too deep")),
            Some(parent) => self.raw_fields(parent, depth + 1)?,
            None => Vec::new(),
        };
        for field in &set.fields {
            match fields.iter_mut().find(|f| f.name == field.name) {
                Some(slot) => *slot = field,
                None => fields.push(field),
            }
        }
        Ok(fields)
    }

    pub(crate) fn fields(&self, fieldset: &str) -> Result<Vec<Field>, Error> {
        let mut out = Vec::new();
        for raw in self.raw_fields(fieldset, 0)? {
            let ranges = match (&raw.ranges, raw.offset) {
                (Some(ranges), None) if !ranges.is_empty() => ranges.clone(),
                (None, Some(low)) if raw.bits > 0 => {
                    let high = low
                        .checked_add(raw.bits - 1)
                        .ok_or_else(|| invalid("field bit position overflow"))?;
                    vec![(low, high)]
                }
                _ => {
                    return Err(invalid(format_args!(
                        "{fieldset}.{}: bit position",
                        raw.name
                    )));
                }
            };
            let enumeration = match &raw.enumeration {
                None => None,
                Some(name) => Some(
                    self.enums
                        .iter()
                        .find(|e| e.name == *name)
                        .ok_or_else(|| invalid(format_args!("{}: no enum {name}", self.kind)))?
                        .clone(),
                ),
            };
            out.push(Field {
                name: raw.name.clone(),
                description: raw.description.clone(),
                ranges,
                bits: raw.bits,
                array: raw.array.clone(),
                enumeration,
            });
        }
        out.sort_by_key(Field::low);
        Ok(out)
    }
}
