//! Enum tags and the variant parts they select, as recorded by the compiler.
use super::{
    Error, Language, MAX_DEPTH, Problem, TypeInfo,
    dwarf::{Constant, DebugInfo, Key, Node},
    escaped,
    layout::Encoding,
};
use gimli as g;

/// Member step that selects the stored tag of a type with [`Encoding::Variants`].
/// No C, C++ or Rust field can have this name.
pub const TAG: &str = "@tag";

const MAX_ALTERNATIVES: usize = 4096;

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

/// One named tag of a fieldless enum, or one variant of a data-carrying enum.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alternative {
    pub name: String,
    pub tag: Tag,
}

/// A condition on the stored tag. The selected payload is valid only while it holds.
#[derive(Debug)]
pub struct Guard {
    /// Zero-based selector position that chose the variant. The tag path is
    /// the preceding steps followed by [`TAG`].
    pub step: usize,
    pub variant: Alternative,
    pub address: Option<u64>,
    /// Integer type of the stored tag.
    pub ty: TypeInfo,
}

pub(super) struct Arm<'a> {
    pub member: &'a Node,
    pub alternative: Alternative,
}

pub(super) struct Variants<'a> {
    /// Absent when the type has only one possible variant.
    pub tag: Option<(&'a Node, TypeInfo)>,
    pub arms: Vec<Arm<'a>>,
}

impl Variants<'_> {
    pub fn alternatives(&self) -> Vec<Alternative> {
        self.arms.iter().map(|a| a.alternative.clone()).collect()
    }
}

/// Signedness and byte width of an integer tag.
fn integer(ty: &TypeInfo) -> Result<(bool, u32), Problem> {
    let signed = match ty.encoding {
        Encoding::Signed | Encoding::Enum { signed: true } => true,
        Encoding::Unsigned | Encoding::Enum { signed: false } => false,
        _ => return Err(Problem::UnsupportedType),
    };
    match ty.size {
        Some(size @ (1 | 2 | 4 | 8)) => Ok((signed, size as u32)),
        _ => Err(Problem::UnsupportedType),
    }
}

/// How a producer shortens a signed value whose fixed-size form has its top
/// bit set. DWARF leaves this to the producer.
#[derive(Clone, Copy)]
enum Shortened {
    /// GCC writes negative enumerators as `sdata`, so a fixed form is positive.
    Zero,
    /// LLVM picks the narrowest signed form for a variant tag.
    Sign,
    Unknown,
}

impl Constant {
    /// Recover the exact value for an integer type, or refuse an encoding
    /// whose sign or width does not fit it.
    fn value(self, (signed, size): (bool, u32), short: Shortened) -> Result<i128, Problem> {
        let bits = size * 8;
        let value = match self {
            Self::Signed(v) => v.into(),
            Self::Unsigned(v) => v.into(),
            Self::Fixed(v, width) => {
                let top = signed && v >> (width * 8 - 1) & 1 == 1;
                match short {
                    _ if !top => v.into(),
                    Shortened::Unknown if width != size => return Err(Problem::Conflict),
                    Shortened::Zero if width != size => v.into(),
                    _ => i128::from(v) - (1 << (width * 8)),
                }
            }
        };
        let range = if signed {
            -(1i128 << (bits - 1))..1 << (bits - 1)
        } else {
            0..1 << bits
        };
        range
            .contains(&value)
            .then_some(value)
            .ok_or(Problem::Conflict)
    }
}

fn name(node: &Node) -> Result<String, Problem> {
    node.name
        .as_deref()
        .map(escaped)
        .ok_or(Problem::UnsupportedType)
}

impl DebugInfo {
    fn enumerators(&self, node: &Node, ty: &TypeInfo) -> Result<Vec<Alternative>, Problem> {
        if node.children.is_empty() {
            return Ok(Vec::new());
        }
        if node.children.len() > MAX_ALTERNATIVES {
            return Err(Problem::UnsupportedType);
        }
        let integer = integer(ty)?;
        node.children
            .iter()
            .map(|key| {
                let node = &self.nodes[key];
                let value = node.constant.ok_or(Problem::UnsupportedType)?;
                Ok(Alternative {
                    name: name(node)?,
                    tag: Tag::Is(value.value(integer, Shortened::Zero)?),
                })
            })
            .collect()
    }

    /// Read a structure's variant part. Reject a part that leaves the active
    /// variant unproven for any stored tag.
    pub(super) fn variants(&self, node: &Node, depth: usize) -> Result<Variants<'_>, Problem> {
        let part = &self.nodes[&node.variant_part.ok_or(Problem::UnsupportedType)?];
        if depth >= MAX_DEPTH || part.unsupported || part.children.len() > MAX_ALTERNATIVES {
            return Err(Problem::UnsupportedType);
        }
        let tag = part
            .discriminant
            .map(|key| {
                let tag = self.nodes.get(&key).ok_or(Problem::Untyped)?;
                if tag.unsupported || tag.tag != g::DW_TAG_member {
                    return Err(Problem::UnsupportedType);
                }
                let ty = self.describe(tag.ty.ok_or(Problem::Untyped)?, depth + 1)?;
                let end = tag
                    .offset
                    .and_then(|o| o.checked_add(ty.size?))
                    .ok_or(Problem::UnsupportedType)?;
                if node.size.is_none_or(|size| end > size) {
                    return Err(Problem::Conflict);
                }
                Ok((tag, ty))
            })
            .transpose()?;
        let integer = tag.as_ref().map(|(_, ty)| integer(ty)).transpose()?;
        if integer.is_none() && part.children.len() != 1 {
            return Err(Problem::UnsupportedType);
        }
        let mut arms = Vec::with_capacity(part.children.len());
        let mut listed = Vec::new();
        let short = match node.language {
            Some(Language::Rust) => Shortened::Sign,
            _ => Shortened::Unknown,
        };
        let mut default = None;
        for key in &part.children {
            let variant = &self.nodes[key];
            let [member] = variant.children.as_slice() else {
                return Err(Problem::UnsupportedType);
            };
            let member = &self.nodes[member];
            if variant.unsupported || variant.variant_part.is_some() {
                return Err(Problem::UnsupportedType);
            }
            let tag = match (variant.constant, integer) {
                (Some(value), Some(integer)) => {
                    let value = value.value(integer, short)?;
                    listed.push(value);
                    Tag::Is(value)
                }
                (Some(_), None) => return Err(Problem::UnsupportedType),
                (None, _) if default.is_some() => return Err(Problem::Conflict),
                (None, _) => {
                    default = Some(arms.len());
                    Tag::Except(Vec::new())
                }
            };
            arms.push(Arm {
                member,
                alternative: Alternative {
                    name: name(member)?,
                    tag,
                },
            });
        }
        listed.sort_unstable();
        if listed.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(Problem::Conflict);
        }
        if let Some(i) = default {
            arms[i].alternative.tag = Tag::Except(listed);
        }
        Ok(Variants { tag, arms })
    }

    /// Tags declared by a type itself. Other types have none.
    pub(super) fn alternatives(
        &self,
        key: Key,
        ty: &TypeInfo,
    ) -> Result<Vec<Alternative>, Problem> {
        match ty.encoding {
            Encoding::Enum { .. } => self.enumerators(self.underlying(key)?, ty),
            Encoding::Variants => Ok(self.variants(self.underlying(key)?, 0)?.alternatives()),
            _ => Ok(Vec::new()),
        }
    }
}

impl super::Inspection {
    /// Alternatives selected by a stored tag. C enums can give one value
    /// several names. No result means that the tag is unknown to this build.
    pub fn matching(&self, stored: impl Into<i128>) -> impl Iterator<Item = &Alternative> {
        let stored = stored.into();
        self.alternatives
            .iter()
            .filter(move |a| a.tag.matches(stored))
    }
}

/// A payload read cannot check its tag, so a value could belong to another variant.
pub(super) fn unguarded(guards: &[Guard]) -> Result<(), Error> {
    if guards.is_empty() {
        Ok(())
    } else {
        Err(Problem::GuardedPayload.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_keep_their_sign_or_refuse_an_ambiguous_form() {
        use Constant::{Fixed, Signed, Unsigned};
        let (i8s, i32s, u8s, u64s) = ((true, 1), (true, 4), (false, 1), (false, 8));
        for (constant, integer, short, expected) in [
            (Signed(-2), i8s, Shortened::Zero, Some(-2)),
            (Fixed(0xfe, 1), i8s, Shortened::Unknown, Some(-2)),
            (Fixed(0xfe, 1), u8s, Shortened::Unknown, Some(254)),
            (Fixed(0xfe, 1), i32s, Shortened::Zero, Some(254)),
            (Fixed(0xfe, 1), i32s, Shortened::Sign, Some(-2)),
            (Fixed(0xfe, 1), i32s, Shortened::Unknown, None),
            (Fixed(0x7e, 1), i32s, Shortened::Unknown, Some(126)),
            (
                Fixed(u64::MAX, 8),
                u64s,
                Shortened::Unknown,
                Some(u64::MAX.into()),
            ),
            (
                Unsigned(u64::MAX),
                u64s,
                Shortened::Zero,
                Some(u64::MAX.into()),
            ),
            (Unsigned(256), u8s, Shortened::Zero, None),
            (Signed(-1), u8s, Shortened::Zero, None),
            (Signed(128), i8s, Shortened::Zero, None),
        ] {
            assert_eq!(
                constant.value(integer, short).ok(),
                expected,
                "{constant:?}"
            );
        }
    }
}
