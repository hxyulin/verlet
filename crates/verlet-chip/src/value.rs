//! Locate one register element and split its value into fields.

use crate::{Array, Description, Error, Peripheral, Register, invalid};

/// One field of a register value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldValue {
    /// The field name, with an index if the field repeats.
    pub name: String,
    /// Inclusive low and high bit of each piece, lowest piece first.
    pub ranges: Vec<(u32, u32)>,
    pub value: u64,
    /// The named value, if the description has one for these bits.
    pub variant: Option<String>,
}

impl Array {
    /// Distance of one element from the first, in the unit of the array.
    fn element(&self, index: u32) -> Option<u32> {
        match self {
            Self::Regular { len, stride } if index < *len => index.checked_mul(*stride),
            Self::Regular { .. } => None,
            Self::Offsets { offsets } => offsets.get(index as usize).copied(),
        }
    }
}

/// Split `ST[2].CR` into `ST.CR` and its indices by the length of the name
/// that each one follows.
fn split(path: &str) -> Option<(String, Vec<(usize, u32)>)> {
    let mut name = String::new();
    let mut indices = Vec::new();
    let mut rest = path;
    while let Some((before, after)) = rest.split_once('[') {
        let (index, after) = after.split_once(']')?;
        name.push_str(before);
        indices.push((name.len(), index.parse().ok()?));
        rest = after;
    }
    name.push_str(rest);
    Some((name, indices))
}

impl Description {
    /// One register and its address, from a path such as `CR1`, `AFR[1]` or
    /// `ST[2].CR`. Names ignore case.
    ///
    /// # Errors
    /// Returns `register_index` unless the path indexes every array in range.
    pub fn locate(&self, peripheral: &Peripheral, path: &str) -> Result<(Register, u64), Error> {
        let (name, indices) = split(path).ok_or_else(|| Error::UnknownRegister {
            peripheral: peripheral.name.clone(),
            register: path.to_owned(),
        })?;
        let register = self.register(peripheral, &name)?;
        let unindexed = || Error::RegisterIndex {
            register: format!("{}.{}", peripheral.name, register.label()),
        };
        if indices.len() != register.arrays.len() {
            return Err(unindexed());
        }
        let mut address = peripheral.address + u64::from(register.offset);
        for ((at, index), (prefix, array)) in indices.into_iter().zip(&register.arrays) {
            let distance = array
                .element(index)
                .filter(|_| at == prefix.len())
                .ok_or_else(unindexed)?;
            address += u64::from(distance);
        }
        Ok((register, address))
    }

    /// Split a register value into fields by ascending bit position. Bits that
    /// no field covers are left out.
    ///
    /// # Errors
    /// Returns `invalid_description` for a malformed layout.
    pub fn decode(
        &self,
        peripheral: &Peripheral,
        register: &Register,
        value: u64,
    ) -> Result<Vec<FieldValue>, Error> {
        let mut out = Vec::new();
        for field in self.fields(peripheral, register)? {
            let count = field.array.as_ref().map_or(1, Array::len);
            for index in 0..count as u32 {
                let shift = match &field.array {
                    Some(array) => array
                        .element(index)
                        .ok_or_else(|| invalid("field array offset"))?,
                    None => 0,
                };
                let mut bits = 0;
                let mut width = 0;
                let mut ranges = Vec::new();
                for &(low, high) in &field.ranges {
                    let (low, high) = (low + shift, high + shift);
                    if high >= register.bits.min(64) || low > high {
                        return Err(invalid(format_args!(
                            "{}.{}: bit position",
                            register.name, field.name
                        )));
                    }
                    let length = high - low + 1;
                    bits |= (value >> low & (u64::MAX >> (64 - length))) << width;
                    width += length;
                    ranges.push((low, high));
                }
                let variant = field.enumeration.as_ref().and_then(|e| {
                    let variant = e.variants.iter().find(|v| v.value == bits)?;
                    Some(variant.name.clone())
                });
                out.push(FieldValue {
                    name: match field.array {
                        Some(_) => format!("{}[{index}]", field.name),
                        None => field.name.clone(),
                    },
                    ranges,
                    value: bits,
                    variant,
                });
            }
        }
        out.sort_by_key(|f| f.ranges.first().map(|r| r.0));
        Ok(out)
    }
}
