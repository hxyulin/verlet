//! Offline discovery of static data in a single ELF snapshot.
//!
//! Names and addresses are evidence, never persistent capability identities.
//! Resolve an exact definition before walking its physical layout.
//!
//! ```
//! use verlet_core::{Selector, elf::{ElfIndex, SymbolQuery}};
//!
//! # fn main() -> Result<(), verlet_core::elf::Error> {
//! let index = ElfIndex::open("tests/fixtures/elf/app.elf")?;
//! let symbol = index.resolve(SymbolQuery::Qualified("app::control::GIMBAL"))?;
//! let word = index.resolve_leaf(symbol.id, &[
//!     Selector::Field("motors".into()),
//!     Selector::Index(1),
//!     Selector::Field("current".into()),
//! ])?;
//! assert_eq!(word.f32_address()?, 0x2400_000c);
//! # Ok(())
//! # }
//! ```

mod browse;
mod can;
mod dwarf;
mod ext;
mod firmware;
pub use firmware::{FirmwareCapability, FirmwareRead, Mirror, SignalSource};
mod layout;
mod names;
mod stm32;
mod storage;
mod tags;
#[cfg(test)]
mod tests;
mod variants;

use object::{Object, ObjectSegment};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, fmt, fs::File, io::Read, ops::Range, path::Path, str::FromStr};

pub use browse::Member;
use dwarf::{DebugInfo, Key};
pub use layout::{Encoding, FieldInfo, Inspection, ResolvedLeaf, TypeInfo};
pub use names::{Language, Names, escaped};
pub use tags::{Alternative, Guard, TAG, Tag};

pub(crate) const MAX_FILE: u64 = 256 << 20;
const MAX_ENTRIES: usize = 1_000_000;
const MAX_NAME: usize = 16_384;
const MAX_DEPTH: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    Untyped,
    DynamicLocation,
    Conflict,
    UnsupportedType,
    OutsideStorage,
    UnsupportedImage,
    Unaligned,
    OutsideRam,
    MemberRequired,
    InvalidMember,
    /// The selected bytes are valid only for some values of a stored tag.
    GuardedPayload,
    Overflow,
}

impl Problem {
    pub fn code(self) -> &'static str {
        match self {
            Self::Untyped => "untyped",
            Self::DynamicLocation => "dynamic_location",
            Self::Conflict => "conflicting_evidence",
            Self::UnsupportedType => "unsupported_type",
            Self::OutsideStorage => "outside_storage",
            Self::UnsupportedImage => "unsupported_image",
            Self::Unaligned => "unaligned",
            Self::OutsideRam => "outside_ram",
            Self::MemberRequired => "member_required",
            Self::InvalidMember => "invalid_member",
            Self::GuardedPayload => "guarded_payload",
            Self::Overflow => "address_overflow",
        }
    }
}

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Plan(crate::Error),
    Invalid(String),
    Malformed(&'static str),
    Limit,
    Unknown,
    Ambiguous(Vec<Candidate>),
    Stale,
    Mismatch,
    Binding(Problem),
}

impl Error {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Plan(e) => e.code(),
            Self::Io(_) => "io_error",
            Self::Invalid(_) | Self::Malformed(_) => "invalid_elf",
            Self::Limit => "elf_limit",
            Self::Unknown => "unknown_symbol",
            Self::Ambiguous(_) => "ambiguous_symbol",
            Self::Stale => "stale_symbol",
            Self::Mismatch => "artifact_mismatch",
            Self::Binding(Problem::Untyped) => "missing_debug_info",
            Self::Binding(problem) => problem.code(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Plan(e) => e.fmt(f),
            Self::Io(e) => e.fmt(f),
            Self::Invalid(e) => f.write_str(e),
            Self::Malformed(e) => f.write_str(e),
            Self::Limit => f.write_str("ELF index resource limit exceeded"),
            Self::Unknown => f.write_str("no matching symbol"),
            Self::Ambiguous(candidates) => {
                f.write_str("ambiguous symbol, select by --symbol-id")?;
                for c in candidates {
                    let status = c.problem.map_or("resolved", Problem::code);
                    write!(f, " {} {} ({} {status})", c.id, c.name, c.location)?;
                }
                Ok(())
            }
            Self::Stale => f.write_str("symbol ID belongs to another artifact"),
            Self::Mismatch => f.write_str("firmware and ELF build IDs differ"),
            Self::Binding(Problem::MemberRequired) => {
                f.write_str("select a field or index with --member")
            }
            Self::Binding(Problem::GuardedPayload) => f.write_str(
                "this access cannot check every variant guard. Select the variant's @tag instead",
            ),
            Self::Binding(p) => write!(f, "cannot resolve memory signal ({})", p.code()),
        }
    }
}

impl std::error::Error for Error {}
impl From<gimli::Error> for Error {
    fn from(e: gimli::Error) -> Self {
        Self::Invalid(e.to_string())
    }
}
impl From<object::Error> for Error {
    fn from(e: object::Error) -> Self {
        Self::Invalid(e.to_string())
    }
}
impl From<Problem> for Error {
    fn from(p: Problem) -> Self {
        Self::Binding(p)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Definition {
    DebugInfo(usize),
    Symtab(usize),
}

/// Opaque outside its originating snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SymbolId([u8; 32], Definition);

impl SymbolId {
    fn debug(hash: [u8; 32], key: Key) -> Self {
        Self(hash, Definition::DebugInfo(key))
    }
}

impl fmt::Display for SymbolId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-", hex(&self.0))?;
        match self.1 {
            Definition::DebugInfo(i) => write!(f, "d{i:x}"),
            Definition::Symtab(i) => write!(f, "s{i:x}"),
        }
    }
}

impl FromStr for SymbolId {
    type Err = &'static str;
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let bad = "expected a symbol ID from 'verlet symbols'";
        let (hash, def) = text.split_once('-').ok_or(bad)?;
        if hash.len() != 64 || !text.is_ascii() {
            return Err(bad);
        }
        let mut bytes = [0; 32];
        for (index, b) in bytes.iter_mut().enumerate() {
            *b = u8::from_str_radix(&hash[index * 2..index * 2 + 2], 16).map_err(|_| bad)?;
        }
        let (kind, value) = def.split_at_checked(1).ok_or(bad)?;
        let value = usize::from_str_radix(value, 16).map_err(|_| bad)?;
        Ok(Self(
            bytes,
            match kind {
                "d" => Definition::DebugInfo(value),
                "s" => Definition::Symtab(value),
                _ => return Err(bad),
            },
        ))
    }
}

pub fn hex(bytes: &[u8]) -> String {
    use fmt::Write;
    let mut text = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        write!(text, "{b:02x}").expect("writing hex digits to a String cannot fail");
    }
    text
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Machine {
    Arm,
    Other(u16),
}

#[derive(Debug)]
pub struct Artifact {
    identity: Option<crate::Identity>,
    fingerprint: [u8; 32],
    pub build_id: Option<Vec<u8>>,
    pub machine: Machine,
    pub little_endian: bool,
    pub address_bits: u8,
    pub executable: bool,
    pub loads: Vec<Range<u64>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Match {
    Unverified,
    Verified,
}

impl Artifact {
    /// A live probe must verify this publication before using the image.
    pub fn identity(&self) -> Option<crate::Identity> {
        self.identity
    }

    pub fn fingerprint(&self) -> String {
        hex(&self.fingerprint)
    }
    pub fn check_build_id(&self, running: Option<&[u8]>) -> Result<Match, Error> {
        match (self.build_id.as_deref(), running) {
            (Some(a), Some(b)) if a != b => Err(Error::Mismatch),
            (Some(_), Some(_)) => Ok(Match::Verified),
            _ => Ok(Match::Unverified),
        }
    }
}

#[derive(Debug)]
pub struct Symbol {
    pub id: SymbolId,
    pub names: Names,
    pub file: Option<String>,
    pub line: Option<u64>,
    pub address: Option<u64>,
    pub section: Option<String>,
    pub size: Option<u64>,
    ty: Option<Key>,
    problem: Option<Problem>,
}

#[derive(Debug)]
pub struct Candidate {
    pub id: SymbolId,
    pub location: String,
    pub name: String,
    pub problem: Option<Problem>,
}

impl Symbol {
    pub fn location(&self) -> String {
        let mut text = self.file.clone().unwrap_or_default();
        if let Some(line) = self.line {
            text.push_str(&format!(":{line}"));
        }
        if let Some(addr) = self.address {
            text.push_str(&format!(" @ {addr:#x}"));
        }
        text
    }
}

#[derive(Clone, Copy, Debug)]
pub enum SymbolQuery<'a> {
    Qualified(&'a str),
    Linkage(&'a [u8]),
    Id(SymbolId),
}

pub struct ElfIndex {
    artifact: Artifact,
    debug: DebugInfo,
    roots: Vec<Symbol>,
    firmware: Result<Vec<FirmwareCapability>, String>,
    variant_problems: Vec<String>,
    stm32: crate::stm32::Associations,
    can: crate::can::Observers,
    definitions: HashMap<Definition, usize>,
    qualified: HashMap<String, Vec<usize>>,
    linkage: HashMap<Vec<u8>, Vec<usize>>,
}

impl std::fmt::Debug for ElfIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ElfIndex")
            .field("artifact", &self.artifact)
            .field("symbols", &self.roots.len())
            .finish_non_exhaustive()
    }
}

fn extent(start: u64, len: u64) -> Result<Range<u64>, Error> {
    Ok(start..start.checked_add(len).ok_or(Problem::Overflow)?)
}

/// SHA-256 of a complete file, including its debug information.
pub fn image_digest(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// Read one bounded image for clients that also need the original ELF bytes.
pub fn read_image(path: impl AsRef<Path>) -> Result<Vec<u8>, Error> {
    read_image_from(File::open(path).map_err(Error::Io)?)
}

/// As [`read_image`], for a file that is already open.
pub fn read_image_from(file: impl Read) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    file.take(MAX_FILE + 1)
        .read_to_end(&mut bytes)
        .map_err(Error::Io)?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(Error::Limit);
    }
    Ok(bytes)
}

/// Resolve the RTT control block without requiring DWARF or scanning target RAM.
/// A missing symbol requires an explicit address from the caller.
pub fn rtt_address(image: &[u8]) -> Result<Option<u64>, Error> {
    use object::ObjectSymbol;
    let file = object::File::parse(image)?;
    if !matches!(file, object::File::Elf32(_))
        || !file.is_little_endian()
        || file.architecture() != object::Architecture::Arm
        || file.kind() != object::ObjectKind::Executable
    {
        return Err(Error::Malformed(
            "RTT requires a 32-bit little-endian Arm executable",
        ));
    }
    let mut symbols = file
        .symbols()
        .filter(|s| !s.is_undefined() && s.name_bytes().ok() == Some(b"_SEGGER_RTT"));
    let Some(symbol) = symbols.next() else {
        return Ok(None);
    };
    if symbols.next().is_some()
        || !symbol.address().is_multiple_of(4)
        || !matches!(
            symbol.kind(),
            object::SymbolKind::Data | object::SymbolKind::Unknown
        )
        || (symbol.size() != 0 && symbol.size() < 48)
    {
        return Err(Error::Malformed(
            "ambiguous or invalid _SEGGER_RTT definition",
        ));
    }
    Ok(Some(symbol.address()))
}

impl ElfIndex {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
        Self::from_bytes(&read_image(path)?)
    }

    /// Parse a snapshot in memory. The index owns its metadata and retains no file handles.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() as u64 > MAX_FILE {
            return Err(Error::Limit);
        }
        let file = object::File::parse(bytes)?;
        use object::read::elf::FileHeader;
        let machine = match &file {
            object::File::Elf32(f) => f.elf_header().e_machine(f.endian()),
            object::File::Elf64(f) => f.elf_header().e_machine(f.endian()),
            _ => return Err(Error::Malformed("expected an ELF image")),
        };
        let fingerprint = Sha256::digest(bytes).into();
        let artifact = Artifact {
            identity: firmware::identity(&file)?,
            fingerprint,
            build_id: file.build_id()?.map(<[u8]>::to_vec),
            machine: if machine == object::elf::EM_ARM {
                Machine::Arm
            } else {
                Machine::Other(machine.0)
            },
            little_endian: file.is_little_endian(),
            address_bits: if file.is_64() { 64 } else { 32 },
            executable: file.kind() == object::ObjectKind::Executable,
            loads: file
                .segments()
                .map(|s| {
                    s.data()?;
                    extent(s.address(), s.size())
                })
                .collect::<Result<_, _>>()?,
        };
        let debug = DebugInfo::load(&file)?;
        let mut roots = debug.roots(fingerprint)?;
        storage::reconcile(&file, &artifact, &debug, &mut roots)?;
        let mut index = Self {
            artifact,
            debug,
            roots,
            firmware: Ok(Vec::new()),
            variant_problems: Vec::new(),
            stm32: Default::default(),
            can: Default::default(),
            definitions: HashMap::new(),
            qualified: HashMap::new(),
            linkage: HashMap::new(),
        };
        let mut budget = MAX_FILE as usize;
        for (i, symbol) in index.roots.iter_mut().enumerate() {
            symbol.names.render()?;
            index.definitions.insert(symbol.id.1, i);
            for raw in symbol
                .names
                .linkage
                .iter()
                .chain(&symbol.names.debug_linkage)
            {
                budget = budget.checked_sub(raw.len()).ok_or(Error::Limit)?;
                index.linkage.entry(raw.clone()).or_default().push(i);
            }
            for name in symbol
                .names
                .qualified_names()
                .chain(symbol.names.alternative.as_deref())
            {
                budget = budget.checked_sub(name.len()).ok_or(Error::Limit)?;
                let ids = index.qualified.entry(name.to_owned()).or_default();
                if ids.last() != Some(&i) {
                    ids.push(i);
                }
            }
        }
        // Raw DWARF browsing remains independent of SDK metadata.
        let mut catalog = firmware::load(&file, &index).map_err(|e| e.to_string());
        if let Ok(entries) = &mut catalog {
            index.variant_problems = variants::load(&file, &index, entries);
        }
        index.firmware = catalog;
        index.stm32 = stm32::load(&file, &index);
        index.can = can::load(&file, &index);
        Ok(index)
    }

    pub fn artifact(&self) -> &Artifact {
        &self.artifact
    }
    /// Browse a substring without choosing one of several matching definitions.
    pub fn search<'a>(&'a self, substring: &'a str) -> impl Iterator<Item = &'a Symbol> {
        self.roots
            .iter()
            .filter(move |s| substring.is_empty() || s.names.matches(substring))
    }

    /// Resolve exactly one definition. Readability never breaks a tie.
    pub fn resolve(&self, query: SymbolQuery) -> Result<&Symbol, Error> {
        let ids = match query {
            SymbolQuery::Id(id) => {
                if id.0 != self.artifact.fingerprint {
                    return Err(Error::Stale);
                }
                return self
                    .definitions
                    .get(&id.1)
                    .map(|&i| &self.roots[i])
                    .ok_or(Error::Unknown);
            }
            SymbolQuery::Linkage(raw) => self.linkage.get(raw),
            SymbolQuery::Qualified(name) => self.qualified.get(name),
        }
        .ok_or(Error::Unknown)?;
        if let [id] = ids.as_slice()
            && (!matches!(query, SymbolQuery::Qualified(_))
                || self.roots[*id].names.alternative.is_none())
        {
            return Ok(&self.roots[*id]);
        }
        Err(Error::Ambiguous(
            ids.iter()
                .map(|&i| {
                    let root = &self.roots[i];
                    Candidate {
                        id: root.id,
                        location: root.location(),
                        name: root.names.display(),
                        problem: self.summary(root.id).ok().and_then(|info| info.problem),
                    }
                })
                .collect(),
        ))
    }
}
