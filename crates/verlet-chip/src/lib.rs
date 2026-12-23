//! Offline descriptions of a microcontroller's peripherals.
//!
//! A description lists what a part offers: instances, the pins each signal can
//! use, DMA requests, interrupts and register layouts. It says nothing about
//! a board's wiring or a firmware build, and it grants no access to memory.
//! This crate performs no I/O. Nothing here can open a probe or a port.

mod layout;
mod search;
mod value;

use std::{borrow::Cow, collections::BTreeMap, fmt, ops::Range, sync::OnceLock};

use serde::Deserialize;
use sha2::{Digest, Sha256};

pub use layout::{Access, Array, Enum, Field, Register, Variant};
pub use search::{Hit, PAGE, Page};
pub use value::FieldValue;

/// The description format this crate reads.
pub const FORMAT: u32 = 1;

const H723VG: &str = include_str!("../data/stm32h723vg.jsonl");

/// Why a lookup or a description failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// No description is built in for this exact part name.
    UnknownChip(String),
    /// The part has no instance of this name.
    UnknownPeripheral(String),
    /// The instance has no register of this name, or no layout at all.
    UnknownRegister {
        peripheral: String,
        register: String,
    },
    /// The path must index each array of this register, within its length.
    RegisterIndex { register: String },
    /// The description is malformed or uses another format version.
    Invalid(String),
}

impl Error {
    /// Stable code for scripts.
    pub fn code(&self) -> &'static str {
        match self {
            Self::UnknownChip(_) => "unknown_chip",
            Self::UnknownPeripheral(_) => "unknown_peripheral",
            Self::UnknownRegister { .. } => "unknown_register",
            Self::RegisterIndex { .. } => "register_index",
            Self::Invalid(_) => "invalid_description",
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownChip(chip) => write!(
                f,
                "no peripheral description for {chip}. Available: {}",
                Description::BUILTIN.join(", ")
            ),
            Self::UnknownPeripheral(name) => write!(f, "no peripheral named {name}"),
            Self::UnknownRegister {
                peripheral,
                register,
            } => write!(f, "{peripheral} has no register named {register}"),
            Self::RegisterIndex { register } => {
                write!(f, "name one element of {register}, counting from 0")
            }
            Self::Invalid(reason) => write!(f, "invalid chip description: {reason}"),
        }
    }
}

impl std::error::Error for Error {}

fn invalid(reason: impl fmt::Display) -> Error {
    Error::Invalid(reason.to_string())
}

/// The published input a description was converted from.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Source {
    /// Registry package name.
    #[serde(rename = "crate")]
    pub package: String,
    pub version: String,
    /// Registry checksum of that package, as `sha256:<hex>`.
    pub checksum: String,
    pub license: String,
    pub repository: String,
}

/// The register block an instance uses. Instances of one kind and version
/// share a layout.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct BlockRef {
    pub kind: String,
    pub version: String,
    pub block: String,
}

/// One pin a signal can be routed to. The board decides whether it is.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Pin {
    pub signal: String,
    pub pin: String,
    /// Alternate function number. Absent for analog and fixed functions.
    pub af: Option<u8>,
}

/// One DMA request line of a signal. The firmware allocates the channel.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DmaRequest {
    pub signal: String,
    /// Request number on the multiplexer or controller.
    pub request: Option<u32>,
    pub dmamux: Option<String>,
    /// Controller of a fixed mapping.
    pub dma: Option<String>,
    /// Channel of a fixed mapping.
    pub channel: Option<String>,
}

/// One interrupt line a peripheral signal raises.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct InterruptRoute {
    pub signal: String,
    pub interrupt: String,
}

/// One peripheral instance of the part.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Peripheral {
    pub name: String,
    /// Base address. Browsing never reads it.
    pub address: u64,
    pub registers: Option<BlockRef>,
    #[serde(default)]
    pub pins: Vec<Pin>,
    #[serde(default)]
    pub dma: Vec<DmaRequest>,
    #[serde(default)]
    pub interrupts: Vec<InterruptRoute>,
}

#[derive(Deserialize)]
struct Index {
    format: u32,
    chip: String,
    family: String,
    line: String,
    source: Source,
    #[serde(default)]
    interrupts: BTreeMap<String, u32>,
    peripherals: Vec<Peripheral>,
    #[serde(default)]
    layouts: Vec<String>,
}

/// One part. Opening it parses the instance index. A register layout is
/// parsed the first time one of its instances is expanded, then kept.
pub struct Description {
    text: Cow<'static, str>,
    index: Index,
    /// Byte range of each layout line, in the order of `index.layouts`.
    lines: Vec<Range<usize>>,
    layouts: Vec<OnceLock<Result<layout::Layout, Error>>>,
}

impl fmt::Debug for Description {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Description")
            .field("chip", &self.index.chip)
            .field("source", &self.index.source)
            .finish_non_exhaustive()
    }
}

impl Description {
    /// Exact part names with a built-in description.
    pub const BUILTIN: &[&str] = &["STM32H723VG"];

    /// The built-in description of this exact part name, ignoring case.
    ///
    /// # Errors
    /// Returns `unknown_chip` for any other part. A related part never
    /// substitutes for the one requested.
    pub fn builtin(chip: &str) -> Result<Self, Error> {
        if chip.eq_ignore_ascii_case("STM32H723VG") {
            Self::parse(H723VG)
        } else {
            Err(Error::UnknownChip(chip.to_owned()))
        }
    }

    /// Read a description: the index on the first line, then one line per
    /// register layout in the order the index lists them.
    ///
    /// # Errors
    /// Rejects another format version, a malformed index, duplicate instance
    /// names and an instance whose layout is missing.
    pub fn parse(text: impl Into<Cow<'static, str>>) -> Result<Self, Error> {
        let text = text.into();
        let mut lines = Vec::new();
        let mut start = 0;
        for line in text.split_inclusive('\n') {
            let end = start + line.trim_end().len();
            if end > start {
                lines.push(start..end);
            }
            start += line.len();
        }
        let first = lines.first().ok_or_else(|| invalid("empty"))?.clone();
        #[derive(Deserialize)]
        struct Version {
            format: u32,
        }
        let version: Version = serde_json::from_str(&text[first.clone()]).map_err(invalid)?;
        if version.format != FORMAT {
            return Err(invalid(format_args!(
                "format {} where {FORMAT} is supported",
                version.format
            )));
        }
        let index: Index = serde_json::from_str(&text[first]).map_err(invalid)?;
        debug_assert_eq!(index.format, FORMAT);
        lines.remove(0);
        if lines.len() != index.layouts.len() {
            return Err(invalid(format_args!(
                "{} layouts listed, {} present",
                index.layouts.len(),
                lines.len()
            )));
        }
        let mut names: Vec<_> = index.peripherals.iter().map(|p| p.name.as_str()).collect();
        names.sort_unstable();
        if let Some(pair) = names.windows(2).find(|pair| pair[0] == pair[1]) {
            return Err(invalid(format_args!("duplicate peripheral {}", pair[0])));
        }
        for p in &index.peripherals {
            if let Some(r) = &p.registers
                && !index.layouts.contains(&layout::key(r))
            {
                return Err(invalid(format_args!("{} has no layout", p.name)));
            }
        }
        let layouts = lines.iter().map(|_| OnceLock::new()).collect();
        Ok(Self {
            text,
            index,
            lines,
            layouts,
        })
    }

    /// Exact part name.
    pub fn chip(&self) -> &str {
        &self.index.chip
    }

    pub fn family(&self) -> &str {
        &self.index.family
    }

    /// Product line, such as `STM32H723/733`.
    pub fn line(&self) -> &str {
        &self.index.line
    }

    pub fn source(&self) -> &Source {
        &self.index.source
    }

    /// SHA-256 of the whole description, in hex. Identifies this revision.
    pub fn digest(&self) -> String {
        Sha256::digest(self.text.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    /// Instances in the order of the description.
    pub fn peripherals(&self) -> &[Peripheral] {
        &self.index.peripherals
    }

    /// One instance by name, ignoring case.
    ///
    /// # Errors
    /// Returns `unknown_peripheral` when the part has no such instance.
    pub fn peripheral(&self, name: &str) -> Result<&Peripheral, Error> {
        self.index
            .peripherals
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(name))
            .ok_or_else(|| Error::UnknownPeripheral(name.to_owned()))
    }

    /// Vector number of a named interrupt.
    pub fn interrupt_number(&self, name: &str) -> Option<u32> {
        self.index.interrupts.get(name).copied()
    }

    /// Registers of an instance by ascending offset. Empty when the
    /// description has no layout for it.
    ///
    /// # Errors
    /// Returns `invalid_description` for a malformed layout.
    pub fn registers(&self, peripheral: &Peripheral) -> Result<Vec<Register>, Error> {
        match &peripheral.registers {
            None => Ok(Vec::new()),
            Some(r) => self.layout(r)?.registers(&r.block),
        }
    }

    /// One register of an instance by its dotted name, ignoring case.
    ///
    /// # Errors
    /// Returns `unknown_register` when the instance has none of that name.
    pub fn register(&self, peripheral: &Peripheral, name: &str) -> Result<Register, Error> {
        self.registers(peripheral)?
            .into_iter()
            .find(|r| r.name.eq_ignore_ascii_case(name))
            .ok_or_else(|| Error::UnknownRegister {
                peripheral: peripheral.name.clone(),
                register: name.to_owned(),
            })
    }

    /// Fields of a register by ascending bit position, with their named values.
    ///
    /// # Errors
    /// Returns `invalid_description` for a malformed layout.
    pub fn fields(
        &self,
        peripheral: &Peripheral,
        register: &Register,
    ) -> Result<Vec<Field>, Error> {
        match (&peripheral.registers, &register.fieldset) {
            (Some(r), Some(set)) => self.layout(r)?.fields(set),
            _ => Ok(Vec::new()),
        }
    }

    fn layout(&self, block: &BlockRef) -> Result<&layout::Layout, Error> {
        let key = layout::key(block);
        let at = self
            .index
            .layouts
            .iter()
            .position(|k| *k == key)
            .ok_or_else(|| invalid(format_args!("no layout {key}")))?;
        self.layouts[at]
            .get_or_init(|| layout::Layout::parse(&self.text[self.lines[at].clone()], &key))
            .as_ref()
            .map_err(Clone::clone)
    }

    /// How many layouts have been parsed so far.
    #[doc(hidden)]
    pub fn parsed_layouts(&self) -> usize {
        self.layouts.iter().filter(|l| l.get().is_some()).count()
    }
}
