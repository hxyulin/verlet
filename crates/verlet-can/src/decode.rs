//! Turns frames into typed records according to descriptions.
use crate::{
    CanId, Description, DescriptionError, Frame,
    description::{Endian, Field, Layout, Message, Place, RawType, Signal},
};
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
};

/// The most descriptions one decoder combines.
pub const MAX_DESCRIPTIONS: usize = 8;

/// One decoded field value.
#[derive(Clone, Copy, Debug, PartialEq)]
#[allow(missing_docs)]
pub enum Value {
    U8(u8),
    U16(u16),
    U32(u32),
    U64(u64),
    I8(i8),
    I16(i16),
    I32(i32),
    /// A scaled field.
    F32(f32),
}

/// What one frame decoded to.
#[derive(Clone, Debug, PartialEq)]
pub enum Decoded {
    /// One observation of a signal.
    Record {
        /// Index into [`Decoder::signals`].
        signal: usize,
        /// One value per field, in the signal's field order.
        values: Vec<Value>,
    },
    /// The frame had the wrong length. Nothing was decoded. Each signal of
    /// the message has a gap with reason `length_mismatch`.
    LengthMismatch {
        /// The message's signals, as indices into [`Decoder::signals`].
        signals: Range<usize>,
        /// The data length the frame had.
        actual: usize,
    },
}

/// Frame counts since the decoder was created.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DecodeStats {
    /// Frames that produced a record.
    pub records: u64,
    /// Frames with a described identifier and another data length.
    pub length_mismatches: u64,
    /// Multiplexed frames whose selector value has no case.
    pub unknown_selectors: u64,
}

struct Slot {
    message: Message,
    /// Index of the message's first signal in `Decoder::signals`.
    first: usize,
}

/// Decodes the frames that a set of descriptions names. Other frames pass
/// through untouched: [`decode`](Self::decode) returns `None` for them.
pub struct Decoder {
    slots: HashMap<CanId, Slot>,
    signals: Vec<Signal>,
    stats: DecodeStats,
}

impl std::fmt::Debug for Decoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Decoder")
            .field("signals", &self.signals.len())
            .field("stats", &self.stats)
            .finish_non_exhaustive()
    }
}

fn extract(place: &Place, data: &[u8]) -> u64 {
    let start = usize::from(place.byte);
    let bytes = &data[start..start + usize::from(place.ty.bytes())];
    let join = |raw: u64, byte: &u8| raw << 8 | u64::from(*byte);
    let whole = match place.endian {
        Endian::Big => bytes.iter().fold(0, join),
        Endian::Little => bytes.iter().rev().fold(0, join),
    };
    let field = whole >> place.bit;
    if place.bits < 64 {
        field & ((1 << place.bits) - 1)
    } else {
        field
    }
}

fn value(field: &Field, data: &[u8]) -> Value {
    let place = &field.place;
    let raw = extract(place, data);
    // Move the field's top bit to bit 63 and back to extend its sign.
    let signed = ((raw << (64 - place.bits)) as i64) >> (64 - place.bits);
    if let Some(scale) = field.scale {
        let number = if place.ty.is_signed() {
            signed as f64
        } else {
            raw as f64
        };
        return Value::F32((number * scale) as f32);
    }
    // The field has at most as many bits as its type, so each cast is exact.
    match place.ty {
        RawType::U8 => Value::U8(raw as u8),
        RawType::U16 => Value::U16(raw as u16),
        RawType::U32 => Value::U32(raw as u32),
        RawType::U64 => Value::U64(raw),
        RawType::I8 => Value::I8(signed as i8),
        RawType::I16 => Value::I16(signed as i16),
        RawType::I32 => Value::I32(signed as i32),
    }
}

impl Decoder {
    /// A decoder for the messages of up to [`MAX_DESCRIPTIONS`] descriptions.
    ///
    /// # Errors
    /// Rejects too many descriptions, and an identifier or capability that
    /// two descriptions both describe.
    pub fn new(descriptions: &[Description]) -> Result<Self, DescriptionError> {
        if descriptions.len() > MAX_DESCRIPTIONS {
            return Err(DescriptionError::Invalid(format!(
                "more than {MAX_DESCRIPTIONS} descriptions"
            )));
        }
        let mut slots = HashMap::new();
        let mut capabilities = HashSet::new();
        let mut signals = vec![];
        for message in descriptions.iter().flat_map(Description::messages) {
            let first = signals.len();
            for signal in message.signals() {
                if !capabilities.insert(&signal.capability) {
                    return Err(DescriptionError::Invalid(format!(
                        "capability {} is described twice",
                        signal.capability
                    )));
                }
                signals.push(signal.clone());
            }
            let slot = Slot {
                message: message.clone(),
                first,
            };
            if slots.insert(message.id, slot).is_some() {
                return Err(DescriptionError::Invalid(format!(
                    "identifier {} is described twice",
                    message.id
                )));
            }
        }
        Ok(Self {
            slots,
            signals,
            stats: DecodeStats::default(),
        })
    }

    /// Every signal the decoder can produce. The index is stable for the
    /// decoder's lifetime.
    pub fn signals(&self) -> &[Signal] {
        &self.signals
    }

    /// Frame counts since the decoder was created.
    pub fn stats(&self) -> DecodeStats {
        self.stats
    }

    /// Decodes one data frame. Returns `None` for a remote frame, an
    /// identifier no description names and a selector value without a case.
    pub fn decode(&mut self, frame: &Frame) -> Option<Decoded> {
        if frame.is_remote() {
            return None;
        }
        let slot = self.slots.get(&frame.id())?;
        let data = frame.data();
        if data.len() != usize::from(slot.message.length) {
            self.stats.length_mismatches += 1;
            return Some(Decoded::LengthMismatch {
                signals: slot.first..slot.first + slot.message.signals().count(),
                actual: data.len(),
            });
        }
        let (index, signal) = match &slot.message.layout {
            Layout::Plain(signal) => (0, signal),
            Layout::Multiplexed { selector, cases } => {
                let chosen = extract(selector, data);
                let Some(index) = cases.iter().position(|(value, _)| *value == chosen) else {
                    self.stats.unknown_selectors += 1;
                    return None;
                };
                (index, &cases[index].1)
            }
        };
        self.stats.records += 1;
        Some(Decoded::Record {
            signal: slot.first + index,
            values: signal.fields.iter().map(|f| value(f, data)).collect(),
        })
    }
}
