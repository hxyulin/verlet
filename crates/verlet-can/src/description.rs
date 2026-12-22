//! The description file: which frames carry which typed fields.
use crate::{CanId, frame::len_dlc};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::HashSet;

/// The most bytes one description file holds.
pub const MAX_SOURCE_BYTES: usize = 256 * 1024;
/// The most messages one description holds.
pub const MAX_MESSAGES: usize = 1024;
/// The most cases one multiplexed message holds.
pub const MAX_CASES: usize = 256;
/// The most fields one signal holds.
pub const MAX_FIELDS: usize = 64;
/// The most bytes a capability or field name holds.
pub const MAX_NAME_BYTES: usize = 128;
/// The most bytes a unit holds.
pub const MAX_UNIT_BYTES: usize = 32;

/// Why a description was rejected.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DescriptionError {
    /// The file is larger than [`MAX_SOURCE_BYTES`].
    #[error("description exceeds {MAX_SOURCE_BYTES} bytes")]
    TooLarge,
    /// The file is not TOML of the expected shape.
    #[error("{0}")]
    Syntax(String),
    /// A message, case or field breaks a rule. The text names it.
    #[error("{0}")]
    Invalid(String),
}

/// The integer a field occupies in the frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RawType {
    /// Unsigned, 1 byte.
    U8,
    /// Unsigned, 2 bytes.
    U16,
    /// Unsigned, 4 bytes.
    U32,
    /// Unsigned, 8 bytes.
    U64,
    /// Two's complement, 1 byte.
    I8,
    /// Two's complement, 2 bytes.
    I16,
    /// Two's complement, 4 bytes.
    I32,
}

impl RawType {
    /// Bytes the integer occupies.
    pub fn bytes(self) -> u8 {
        match self {
            Self::U8 | Self::I8 => 1,
            Self::U16 | Self::I16 => 2,
            Self::U32 | Self::I32 => 4,
            Self::U64 => 8,
        }
    }

    /// Whether the integer is two's complement.
    pub fn is_signed(self) -> bool {
        matches!(self, Self::I8 | Self::I16 | Self::I32)
    }
}

/// Byte order of a field wider than one byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Endian {
    /// Most significant byte first.
    Big,
    /// Least significant byte first.
    Little,
}

/// The type of a decoded field value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FieldType {
    /// The field keeps its integer type.
    Integer(RawType),
    /// A scaled field.
    F32,
}

/// Where an integer sits in the frame data.
///
/// The decoder loads `ty` at `byte` in `endian` order, then takes `bits`
/// bits starting at bit `bit` of that integer. Bit 0 is the least
/// significant. A signed field extends the sign from its top bit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Place {
    /// Offset of the integer's first byte.
    pub byte: u8,
    /// The integer to load.
    pub ty: RawType,
    /// Byte order of the integer.
    pub endian: Endian,
    /// The lowest bit of the field within the integer.
    pub bit: u8,
    /// Width of the field in bits.
    pub bits: u8,
}

/// One named field of a signal.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Field {
    /// Field name, unique within its signal.
    pub name: String,
    /// Where the raw integer sits.
    pub place: Place,
    /// The factor from the raw integer to the value. A scaled field
    /// decodes to `f32`.
    pub scale: Option<f64>,
    /// The unit of the decoded value.
    pub unit: Option<String>,
}

impl Field {
    /// The type of the decoded value.
    pub fn ty(&self) -> FieldType {
        match self.scale {
            Some(_) => FieldType::F32,
            None => FieldType::Integer(self.place.ty),
        }
    }
}

/// One record that a frame decodes to. It becomes one capability.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Signal {
    /// The capability ID.
    pub capability: String,
    /// The record's fields, in declaration order.
    pub fields: Vec<Field>,
}

/// What the data of a message holds.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Layout {
    /// Every frame holds the same signal.
    Plain(Signal),
    /// A selector field picks the signal each frame holds.
    Multiplexed {
        /// Where the selector sits. It is unsigned.
        selector: Place,
        /// The signal for each selector value. Values are unique.
        cases: Vec<(u64, Signal)>,
    },
}

/// One described frame identifier.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Message {
    /// The identifier and its width.
    pub id: CanId,
    /// The data length a frame must have to decode.
    pub length: u8,
    /// The expected period, for reporting a stale signal. It creates no samples.
    pub period_ms: Option<u32>,
    /// The fields.
    pub layout: Layout,
}

impl Message {
    /// The signals this message can produce.
    pub fn signals(&self) -> impl Iterator<Item = &Signal> {
        let (plain, cases) = match &self.layout {
            Layout::Plain(signal) => (Some(signal), &[][..]),
            Layout::Multiplexed { cases, .. } => (None, &cases[..]),
        };
        plain
            .into_iter()
            .chain(cases.iter().map(|(_, signal)| signal))
    }
}

/// A checked description. It keeps its source text, so a recording can
/// store the exact definitions a capture used.
#[derive(Clone, Debug, PartialEq)]
pub struct Description {
    source: String,
    sha256: [u8; 32],
    messages: Vec<Message>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    #[serde(default)]
    message: Vec<RawMessage>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMessage {
    id: u32,
    #[serde(default)]
    extended: bool,
    length: u8,
    period_ms: Option<u32>,
    capability: Option<String>,
    fields: Option<Vec<RawField>>,
    selector: Option<RawPlace>,
    #[serde(default)]
    case: Vec<RawCase>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCase {
    value: u64,
    capability: String,
    fields: Vec<RawField>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPlace {
    byte: u8,
    #[serde(rename = "type")]
    ty: RawType,
    endian: Option<Endian>,
    bit: Option<u8>,
    bits: Option<u8>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawField {
    name: String,
    // The keys of `RawPlace`. serde cannot flatten into a struct that
    // rejects unknown keys.
    byte: u8,
    #[serde(rename = "type")]
    ty: RawType,
    endian: Option<Endian>,
    bit: Option<u8>,
    bits: Option<u8>,
    scale: Option<f64>,
    unit: Option<String>,
}

fn invalid<T>(text: String) -> Result<T, DescriptionError> {
    Err(DescriptionError::Invalid(text))
}

/// Capability IDs exclude whitespace, control characters and empty segments.
fn is_capability(id: &str) -> bool {
    id.len() <= MAX_NAME_BYTES
        && id.split('.').all(|segment| !segment.is_empty())
        && !id.contains(|c: char| c.is_whitespace() || c.is_control())
}

fn place(raw: &RawPlace, length: u8, what: &str) -> Result<Place, DescriptionError> {
    let width = raw.ty.bytes();
    if u16::from(raw.byte) + u16::from(width) > u16::from(length) {
        return invalid(format!("{what} reaches past the message length"));
    }
    let endian = match (raw.endian, width) {
        (Some(endian), _) => endian,
        // One byte has no order.
        (None, 1) => Endian::Big,
        (None, _) => return invalid(format!("{what} needs endian = \"big\" or \"little\"")),
    };
    let bit = raw.bit.unwrap_or(0);
    let bits = match raw.bits {
        Some(bits) => bits,
        None => (width * 8).saturating_sub(bit),
    };
    if bits == 0 || u16::from(bit) + u16::from(bits) > u16::from(width) * 8 {
        return invalid(format!("{what} has bits outside its {width}-byte type"));
    }
    Ok(Place {
        byte: raw.byte,
        ty: raw.ty,
        endian,
        bit,
        bits,
    })
}

fn signal(
    capability: String,
    fields: Vec<RawField>,
    length: u8,
    capabilities: &mut HashSet<String>,
) -> Result<Signal, DescriptionError> {
    if !is_capability(&capability) {
        return invalid(format!("invalid capability ID {capability:?}"));
    }
    if fields.is_empty() || fields.len() > MAX_FIELDS {
        return invalid(format!("{capability} needs 1 to {MAX_FIELDS} fields"));
    }
    if !capabilities.insert(capability.clone()) {
        return invalid(format!("capability {capability} is described twice"));
    }
    let mut names = HashSet::new();
    let fields = fields
        .into_iter()
        .map(|raw| {
            let what = format!("field {} of {capability}", raw.name);
            let name_ok = !raw.name.is_empty()
                && raw.name.len() <= MAX_NAME_BYTES
                && !raw
                    .name
                    .contains(|c: char| c == '.' || c.is_whitespace() || c.is_control());
            if !name_ok {
                return invalid(format!("{what} has an invalid name"));
            }
            if !names.insert(raw.name.clone()) {
                return invalid(format!("{what} is listed twice"));
            }
            if raw.scale.is_some_and(|s| !s.is_finite() || s == 0.) {
                return invalid(format!("{what} needs a finite, nonzero scale"));
            }
            let unit_ok = raw.unit.as_ref().is_none_or(|unit| {
                !unit.is_empty() && unit.len() <= MAX_UNIT_BYTES && !unit.contains(char::is_control)
            });
            if !unit_ok {
                return invalid(format!("{what} has an invalid unit"));
            }
            let raw_place = RawPlace {
                byte: raw.byte,
                ty: raw.ty,
                endian: raw.endian,
                bit: raw.bit,
                bits: raw.bits,
            };
            Ok(Field {
                place: place(&raw_place, length, &what)?,
                name: raw.name,
                scale: raw.scale,
                unit: raw.unit,
            })
        })
        .collect::<Result<_, _>>()?;
    Ok(Signal { capability, fields })
}

impl Description {
    /// Parses and checks a description file.
    ///
    /// # Errors
    /// Rejects a file that is too large, is not TOML of the documented
    /// shape, repeats an identifier, capability, case or field name, or
    /// places a field outside its message.
    pub fn parse(source: &str) -> Result<Self, DescriptionError> {
        if source.len() > MAX_SOURCE_BYTES {
            return Err(DescriptionError::TooLarge);
        }
        let file: RawFile =
            toml::from_str(source).map_err(|e| DescriptionError::Syntax(e.to_string()))?;
        if file.message.len() > MAX_MESSAGES {
            return invalid(format!("more than {MAX_MESSAGES} messages"));
        }
        let mut ids = HashSet::new();
        let mut capabilities = HashSet::new();
        let mut messages = Vec::with_capacity(file.message.len());
        for raw in file.message {
            let Some(id) = CanId::new(raw.id, raw.extended) else {
                return invalid(format!("identifier 0x{:X} does not fit its width", raw.id));
            };
            if !ids.insert(id) {
                return invalid(format!("identifier {id} is described twice"));
            }
            if len_dlc(raw.length.into()).is_none() {
                return invalid(format!("message {id} has no legal frame length"));
            }
            if raw.period_ms == Some(0) {
                return invalid(format!("message {id} has a zero period"));
            }
            let layout = match (raw.capability, raw.fields, raw.selector) {
                (Some(capability), Some(fields), None) if raw.case.is_empty() => {
                    Layout::Plain(signal(capability, fields, raw.length, &mut capabilities)?)
                }
                (None, None, Some(selector)) => {
                    if raw.case.is_empty() || raw.case.len() > MAX_CASES {
                        return invalid(format!("message {id} needs 1 to {MAX_CASES} cases"));
                    }
                    let what = format!("the selector of message {id}");
                    let selector = place(&selector, raw.length, &what)?;
                    if selector.ty.is_signed() {
                        return invalid(format!("{what} must be unsigned"));
                    }
                    let mut values = HashSet::new();
                    let mut cases = Vec::with_capacity(raw.case.len());
                    for case in raw.case {
                        if !values.insert(case.value) {
                            return invalid(format!(
                                "message {id} lists case {} twice",
                                case.value
                            ));
                        }
                        if selector.bits < 64 && case.value >> selector.bits != 0 {
                            return invalid(format!(
                                "case {} of message {id} does not fit the selector",
                                case.value
                            ));
                        }
                        let signal =
                            signal(case.capability, case.fields, raw.length, &mut capabilities)?;
                        cases.push((case.value, signal));
                    }
                    Layout::Multiplexed { selector, cases }
                }
                _ => {
                    return invalid(format!(
                        "message {id} needs either capability and fields, or selector and cases"
                    ));
                }
            };
            messages.push(Message {
                id,
                length: raw.length,
                period_ms: raw.period_ms,
                layout,
            });
        }
        Ok(Self {
            source: source.into(),
            sha256: Sha256::digest(source.as_bytes()).into(),
            messages,
        })
    }

    /// The file text this description was parsed from.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// SHA-256 of the file text.
    pub fn sha256(&self) -> &[u8; 32] {
        &self.sha256
    }

    /// The described messages, in file order.
    pub fn messages(&self) -> &[Message] {
        &self.messages
    }
}
