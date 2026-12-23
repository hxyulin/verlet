//! Versioned SDK metadata is evidence of intent, never permission to write RAM.
use super::{ElfIndex, Error, Problem, SymbolId, SymbolQuery};
use crate::{
    Capability, Descriptor, Limits, MemoryRead, MemoryType, Operation, Role, Selector, Signature,
};
use object::{Object, ObjectSection, ObjectSegment, ObjectSymbol};
use serde::Deserialize;
use std::collections::HashSet;
use verlet_firmware::swd::wire;

const MAX_SECTION: u64 = 4 << 20;
const MAX_LINE: usize = 16 << 10;
const MAX_DECLARATIONS: usize = 4096;

/// A complete declaration, including operations with no memory route.
#[derive(Debug)]
pub struct FirmwareCapability {
    pub(crate) declaration: Capability,
    route: Option<ReadRoute>,
    pub(crate) mailbox: Option<u64>,
    #[cfg(feature = "probe-rs")]
    pub(crate) identity: Option<crate::Identity>,
}

impl FirmwareCapability {
    pub fn declaration(&self) -> &Capability {
        &self.declaration
    }

    /// A checked write route separate from the read-only mirror.
    pub fn swd_mailbox(&self) -> Option<u64> {
        self.mailbox
    }

    /// Only a published slot, including checked parameters.
    pub fn mirror(&self) -> Option<&Mirror> {
        self.read_binding()
            .filter(|b| b.source == SignalSource::Mirror)
    }

    /// The scalar and physical path used for both read and subscribe.
    pub fn read_binding(&self) -> Option<&FirmwareRead> {
        match self.route.as_ref()? {
            ReadRoute::Resolved(read) => Some(read),
            ReadRoute::Unavailable { .. } => None,
        }
    }

    /// Operations that the firmware requested but this image cannot resolve.
    pub fn unavailable(&self) -> Option<(&[Operation], &str)> {
        match self.route.as_ref()? {
            ReadRoute::Unavailable { operations, reason } => Some((operations, reason)),
            ReadRoute::Resolved(_) => None,
        }
    }
}

#[derive(Debug)]
enum ReadRoute {
    Resolved(FirmwareRead),
    Unavailable {
        operations: Vec<Operation>,
        reason: String,
    },
}

/// How an SDK signal obtains its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SignalSource {
    /// A slot explicitly published by firmware.
    Mirror,
    /// Existing storage selected through the linked DWARF layout.
    Direct,
}

/// A published scalar. See [FirmwareCapability::mirror].
pub type Mirror = FirmwareRead;

/// Validated storage and the operations exposed by one SDK signal.
#[derive(Debug)]
pub struct FirmwareRead {
    pub source: SignalSource,
    pub symbol: SymbolId,
    pub path: Vec<Selector>,
    pub read: MemoryRead,
    pub operations: Vec<Operation>,
}

impl ElfIndex {
    /// SDK declarations in ID order. A legacy ELF has an empty catalog.
    ///
    /// # Errors
    /// Rejects malformed metadata. A direct field missing from a particular
    /// build stays in the catalog with an [unavailable](FirmwareCapability::unavailable) route.
    pub fn firmware(&self) -> Result<&[FirmwareCapability], Error> {
        self.firmware
            .as_deref()
            .map_err(|e| Error::Invalid(e.clone()))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    v: u32,
    id: String,
    #[serde(rename = "type")]
    ty: String,
    unit: Option<String>,
    roles: Vec<String>,
    operations: Vec<String>,
    mirror: Option<Exposure>,
    direct: Option<Direct>,
    swd: Option<String>,
    limits: Option<WriteLimits>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum WriteLimits {
    RangeBits([u32; 2]),
    EitherBits([u32; 2]),
}

impl WriteLimits {
    fn decode(self) -> Limits {
        match self {
            Self::RangeBits([a, b]) => Limits::F32(f32::from_bits(a), f32::from_bits(b)),
            Self::EitherBits([a, b]) => Limits::F32Either(f32::from_bits(a), f32::from_bits(b)),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Exposure {
    symbol: String,
    operations: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Direct {
    root: String,
    path: Vec<DirectStep>,
    operations: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum DirectStep {
    Field(String),
    Index(u32),
}

impl Direct {
    fn resolve(
        self,
        index: &ElfIndex,
        cap: &Capability,
        ty: MemoryType,
    ) -> Result<ReadRoute, Error> {
        let valid = |s: &str| {
            !s.is_empty()
                && !s.contains(['.', '[', ']', ':'])
                && !s.contains(char::is_whitespace)
                && !s.contains(char::is_control)
        };
        if !self.root.contains("::")
            || !self.root.split("::").all(valid)
            || self.path.len() > super::MAX_DEPTH
            || self
                .path
                .iter()
                .any(|s| matches!(s, DirectStep::Field(f) if !valid(f)))
            || cap.roles != [Role::Signal]
            || cap.signature(Operation::Write).is_some()
        {
            return Err(Error::Malformed("invalid direct signal"));
        }
        let operations = read_operations(self.operations, cap)?;
        let logical = self
            .path
            .into_iter()
            .map(|s| match s {
                DirectStep::Field(f) => Selector::Field(f),
                DirectStep::Index(i) => Selector::Index(i as usize),
            })
            .collect::<Vec<_>>();
        let resolve = || -> Result<_, Error> {
            let root = index.resolve(SymbolQuery::Qualified(&self.root))?;
            if root.names.language != Some(super::Language::Rust)
                || root.names.qualified.as_deref() != Some(&self.root)
            {
                return Err(Error::Malformed("expected a qualified Rust static"));
            }
            let path = index
                .debug
                .direct_path(root.ty.ok_or(Problem::Untyped)?, &logical)?;
            let read = index.resolve_read(root.id, &path, None, None)?;
            if read.ty != ty || !read.guards().is_empty() {
                return Err(Error::Malformed(
                    "direct scalar type differs from declaration",
                ));
            }
            Ok((root.id, path, read))
        };
        Ok(match resolve() {
            Ok((symbol, path, read)) => ReadRoute::Resolved(FirmwareRead {
                source: SignalSource::Direct,
                symbol,
                path,
                read,
                operations,
            }),
            Err(error) => ReadRoute::Unavailable {
                operations,
                reason: format!("{}: {error}", self.root),
            },
        })
    }
}

fn read_operations(names: Vec<String>, cap: &Capability) -> Result<Vec<Operation>, Error> {
    if names.is_empty() {
        return Err(Error::Malformed("empty SDK exposure"));
    }
    let mut operations = Vec::new();
    for name in names {
        let op = name.parse().map_err(Error::Plan)?;
        if !matches!(op, Operation::Read | Operation::Subscribe)
            || operations.contains(&op)
            || cap.signature(op).is_none()
        {
            return Err(Error::Malformed("invalid SDK read operation"));
        }
        operations.push(op);
    }
    Ok(operations)
}

/// The address of one word-aligned static of exactly this size in writable,
/// allocated storage. `None` if the image does not define the symbol.
pub(super) fn writable_static(
    file: &object::File<'_>,
    name: &str,
    size: u64,
) -> Result<Option<u64>, ()> {
    use object::{SectionFlags, elf};
    let mut symbols = file
        .symbols()
        .filter(|s| s.name_bytes().ok() == Some(name.as_bytes()));
    let Some(symbol) = symbols.next() else {
        return Ok(None);
    };
    let address = symbol.address();
    let section = file
        .section_by_index(symbol.section_index().ok_or(())?)
        .map_err(drop)?;
    if symbols.next().is_some()
        || !file.is_little_endian()
        || file.is_64()
        || file.kind() != object::ObjectKind::Executable
        || symbol.kind() != object::SymbolKind::Data
        || symbol.size() != size
        || !address.is_multiple_of(4)
        || address > (1u64 << 32) - size
        || address < section.address()
        || address + size > section.address() + section.size()
        || !matches!(section.flags(), SectionFlags::Elf {sh_flags,sh_type:elf::SHT_PROGBITS|elf::SHT_NOBITS}
            if sh_flags.contains(elf::SHF_ALLOC | elf::SHF_WRITE) && !sh_flags.contains(elf::SHF_TLS))
    {
        return Err(());
    }
    Ok(Some(address))
}

/// The exported storage opts in, even when the selected route is raw DWARF.
/// Require one exact, loadable GNU note. An arbitrary build-id byte string
/// from a debug file cannot establish which note the initializer copies.
pub(super) fn identity(file: &object::File<'_>) -> Result<Option<crate::Identity>, Error> {
    use object::{SectionFlags, elf};
    let size = (wire::IDENTITY_WORDS * 4) as u64;
    let Some(address) = writable_static(file, wire::IDENTITY_SYMBOL, size)
        .map_err(|()| Error::Malformed("invalid firmware identity block"))?
    else {
        return Ok(None);
    };
    let invalid = || Error::Malformed("expected one loadable GNU SHA-1 build ID");
    let mut notes = file
        .sections()
        .filter(|s| s.name().ok() == Some(".note.gnu.build-id"));
    let note = notes.next().ok_or_else(invalid)?;
    let data = note.data()?;
    let start = note.address();
    let end = start.checked_add(36).ok_or_else(invalid)?;
    if notes.next().is_some()
        || !start.is_multiple_of(4)
        || !matches!(note.flags(), SectionFlags::Elf { sh_flags, sh_type:elf::SHT_NOTE }
            if sh_flags.contains(elf::SHF_ALLOC))
        || data.len() != 36
        || &data[..16] != b"\x04\0\0\0\x14\0\0\0\x03\0\0\0GNU\0"
        || file.build_id()? != Some(&data[16..])
        || !file
            .segments()
            .any(|s| s.data_range(start, 36).ok().flatten() == Some(data))
        || file.sections().any(|s| {
            s.name().ok() == Some(".vector_table")
                && s.address() < end
                && start < s.address().saturating_add(s.size())
        })
    {
        return Err(invalid());
    }
    Ok(Some(crate::Identity {
        address,
        build_id: data[16..].try_into().expect("20-byte descriptor"),
    }))
}

pub(super) fn load(
    file: &object::File<'_>,
    index: &ElfIndex,
) -> Result<Vec<FirmwareCapability>, Error> {
    let mut sections = file
        .sections()
        .filter(|s| s.name_bytes().ok() == Some(b".verlet"));
    let Some(section) = sections.next() else {
        return Ok(vec![]);
    };
    if sections.next().is_some() {
        return Err(Error::Malformed("duplicate .verlet sections"));
    }
    if section.size() > MAX_SECTION {
        return Err(Error::Limit);
    }
    let data = std::str::from_utf8(section.data()?)
        .map_err(|_| Error::Malformed("invalid .verlet UTF-8"))?;
    parse(index, data)
}

fn parse(index: &ElfIndex, data: &str) -> Result<Vec<FirmwareCapability>, Error> {
    let mut entries = Vec::new();
    let mut ids = HashSet::new();
    let mut selectors = HashSet::new();
    for (i, line) in data.lines().enumerate() {
        if i >= MAX_DECLARATIONS || line.len() > MAX_LINE {
            return Err(Error::Limit);
        }
        let context = |e: Error| Error::Invalid(format!(".verlet line {}: {e}", i + 1));
        let row: Row =
            serde_json::from_str(line).map_err(|e| context(Error::Invalid(e.to_string())))?;
        if !ids.insert(row.id.clone()) {
            return Err(context(Error::Malformed("duplicate capability ID")));
        }
        if row.swd.is_some() && !selectors.insert(wire::key(&row.id)) {
            return Err(context(Error::Malformed("duplicate SWD selector")));
        }
        entries.push(row.resolve(index).map_err(context)?);
    }
    validate_storage(index, &entries)?;
    entries.sort_unstable_by(|a, b| a.declaration.id.as_str().cmp(b.declaration.id.as_str()));
    // A leaf cannot also be a group. Separate macro calls meet only here.
    for (i, entry) in entries.iter().enumerate() {
        let id = entry.declaration.id.as_str();
        // `-` sorts between an ID and its dotted children, so scan the run
        // that shares the prefix.
        if let Some(child) = entries[i + 1..]
            .iter()
            .map(|e| e.declaration.id.as_str())
            .take_while(|other| other.starts_with(id))
            .find(|other| other.as_bytes()[id.len()] == b'.')
        {
            return Err(Error::Invalid(format!(
                "SDK capability ID {id} is also a prefix of {child}: rename one, \
                 for example to {id}.value"
            )));
        }
    }
    Ok(entries)
}

fn validate_storage(index: &ElfIndex, entries: &[FirmwareCapability]) -> Result<(), Error> {
    let identity = index.artifact.identity();
    let mailbox = entries.iter().find_map(|e| e.mailbox);
    let mut storage = crate::sdk_storage::Storage::default();
    if let Some(id) = identity {
        storage.identity(id);
    }
    if let Some(base) = mailbox {
        storage.mailbox(base, identity.is_some());
    }
    for entry in entries {
        if let Some(binding) = entry.read_binding() {
            storage.signal(
                &binding.read,
                entry.mailbox.is_some(),
                binding.source == SignalSource::Direct,
            );
        }
    }
    if !storage.valid() {
        return Err(Error::Malformed("overlapping SDK storage"));
    }
    Ok(())
}

impl Row {
    fn resolve(self, index: &ElfIndex) -> Result<FirmwareCapability, Error> {
        if (self.direct.is_some() != (self.v == 4))
            || (self.direct.is_some() && self.mirror.is_some())
        {
            return Err(Error::Malformed("invalid direct signal version or source"));
        }
        if !matches!(
            (
                self.v,
                self.swd.as_deref(),
                index.artifact.identity().is_some()
            ),
            (1 | 4, None, _) | (2, Some(wire::SYMBOL), false) | (3, Some(wire::SYMBOL_V2), true)
        ) {
            return Err(Error::Invalid(format!(
                "unsupported .verlet version {}",
                self.v
            )));
        }
        // The SDK exports `verlet.<id>` and places `.bss.verlet.<id>`. General
        // capability IDs from other providers keep their wider alphabet.
        if !self
            .id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        {
            return Err(Error::Malformed(
                "an SDK capability ID uses ASCII letters, digits, `_`, `-` and `.` only",
            ));
        }
        let id = self.id.parse().map_err(Error::Plan)?;
        let ty: MemoryType = self.ty.parse().map_err(Error::Plan)?;
        let mut descriptor = Descriptor::scalar(ty.into());
        descriptor.unit = self
            .unit
            .as_deref()
            .map(str::parse)
            .transpose()
            .map_err(Error::Plan)?;
        let mut roles = Vec::new();
        for name in self.roles {
            let role = name.parse().map_err(Error::Plan)?;
            if !matches!(role, Role::Signal | Role::Parameter) || roles.contains(&role) {
                return Err(Error::Malformed("invalid or repeated scalar role"));
            }
            roles.push(role);
        }
        if self.limits.is_some() && self.swd.is_none() {
            return Err(Error::Malformed("write limits require an SWD parameter"));
        }
        let limits = self.limits.map(WriteLimits::decode);
        let mut signatures = Vec::new();
        for op in self.operations {
            signatures.push(match op.parse().map_err(Error::Plan)? {
                Operation::Read => Signature::Read(descriptor.clone()),
                Operation::Subscribe => Signature::Subscribe(descriptor.clone()),
                Operation::Write => Signature::Write(Descriptor {
                    limits,
                    ..descriptor.clone()
                }),
                Operation::Invoke => return Err(Error::Malformed("invalid scalar operation")),
            });
        }
        let declaration = Capability::new(id, roles, signatures);
        declaration.validate().map_err(Error::Plan)?;
        let mailbox = if self.swd.is_some() {
            if ty != MemoryType::F32
                || !declaration.roles.contains(&Role::Parameter)
                || declaration.signature(Operation::Write).is_none()
                || self
                    .mirror
                    .as_ref()
                    .is_none_or(|m| !m.operations.iter().any(|op| op == "read"))
            {
                return Err(Error::Malformed(
                    "expected a readable, writable f32 parameter",
                ));
            }
            let symbol = self.swd.as_deref().expect("checked above");
            let root = index.resolve(SymbolQuery::Linkage(symbol.as_bytes()))?;
            let words = if self.v == 3 {
                wire::WORDS_V2
            } else {
                wire::WORDS
            };
            let size = (words * 4) as u64;
            let address = root.address.ok_or(Problem::DynamicLocation)?;
            if root.problem.is_some()
                || root.section.is_none()
                || root.size != Some(size)
                || !address.is_multiple_of(4)
                || address > (1u64 << 32) - size
            {
                return Err(Error::Malformed("invalid SWD mailbox"));
            }
            Some(address)
        } else {
            None
        };
        let route = if let Some(direct) = self.direct {
            Some(direct.resolve(index, &declaration, ty)?)
        } else {
            self.mirror
                .map(|m| {
                    m.resolve(index, &declaration, ty, mailbox.is_some())
                        .map(ReadRoute::Resolved)
                })
                .transpose()?
        };
        Ok(FirmwareCapability {
            declaration,
            route,
            mailbox,
            #[cfg(feature = "probe-rs")]
            identity: index.artifact.identity(),
        })
    }
}

impl Exposure {
    fn resolve(
        self,
        index: &ElfIndex,
        cap: &Capability,
        ty: MemoryType,
        swd: bool,
    ) -> Result<Mirror, Error> {
        if self.symbol != format!("verlet.{}", cap.id) || self.operations.is_empty() {
            return Err(Error::Malformed("invalid SDK mirror"));
        }
        let operations = read_operations(self.operations, cap)?;
        let root = index.resolve(SymbolQuery::Linkage(self.symbol.as_bytes()))?;
        if root.size != Some(if swd { 12 } else { ty.width() }) {
            return Err(Error::Malformed("mirror size differs from declaration"));
        }
        let mut fields = index.search_members(Some(root.id), "")?;
        if swd {
            let base = root.address.ok_or(Problem::DynamicLocation)?;
            if !base.is_multiple_of(4) || base > (1u64 << 32) - 12 || fields.len() != 3 {
                return Err(Error::Malformed("invalid SWD parameter layout"));
            }
            fields.sort_by_key(|f| f.info.address);
            for (i, name) in ["active", "revision", "key"].iter().enumerate() {
                let field = &fields[i];
                let read = field.info.memory_read()?;
                if field.path.first() != Some(&Selector::Field((*name).into()))
                    || read.address != base + 4 * i as u64
                    || read.ty
                        != if i == 0 {
                            MemoryType::F32
                        } else {
                            MemoryType::U32
                        }
                    || !read.guards().is_empty()
                    || !field.info.union_steps.is_empty()
                {
                    return Err(Error::Malformed("invalid SWD parameter fields"));
                }
            }
            fields.truncate(1);
        }
        if fields.len() != 1 {
            return Err(Error::Malformed("expected one SDK mirror scalar"));
        }
        let field = fields.remove(0);
        let read = index.resolve_read(root.id, &field.path, None, None)?;
        if !read.guards().is_empty()
            || read.ty != ty
            || Some(read.address) != root.address
            || !field.info.union_steps.is_empty()
        {
            return Err(Error::Malformed(
                "mirror type or address differs from declaration",
            ));
        }
        Ok(Mirror {
            source: SignalSource::Mirror,
            symbol: root.id,
            path: field.path,
            read,
            operations,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOTOR: &[u8] = include_bytes!("../../../verlet-firmware/tests/fixtures/motor.elf");
    const SPEED: &str = r#"{"v":1,"id":"motor.speed","type":"f32","roles":["signal"],"operations":["read","subscribe"],"mirror":{"symbol":"verlet.motor.speed","operations":["subscribe"]}}"#;

    #[test]
    fn direct_enum_signals_infer_open_names_without_an_explicit_table() {
        let bytes = include_bytes!("../../tests/fixtures/elf/enums/enums.elf");
        let index = ElfIndex::from_bytes(bytes).unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        let mut rows = parse(&index, r#"{"v":4,"id":"drive.mode","type":"u8","roles":["signal"],"operations":["read","subscribe"],"direct":{"root":"commands::MODE","path":[],"operations":["read","subscribe"]}}"#).unwrap();
        assert!(
            rows[0].read_binding().is_some(),
            "{:?}",
            rows[0].unavailable()
        );
        assert!(super::super::variants::load(&file, &index, &mut rows).is_empty());
        let table = rows[0].declaration().operations[0]
            .output()
            .unwrap()
            .variants
            .as_deref()
            .unwrap();
        assert_eq!(table.policy(), crate::VariantPolicy::Open);
        assert_eq!(table.name(7), Some("Fault"));
    }

    #[test]
    fn identity_images_require_the_loadable_note_and_never_fall_back_to_v1() {
        let bytes = include_bytes!("../../../verlet-firmware/tests/fixtures/identity.elf");
        let index = ElfIndex::from_bytes(bytes).unwrap();
        let id = index.artifact.identity().unwrap();
        assert_eq!(Some(&id.build_id[..]), index.artifact.build_id.as_deref());
        let file = object::File::parse(bytes.as_slice()).unwrap();
        let note = file.section_by_name(".note.gnu.build-id").unwrap();
        let offset = note.file_range().unwrap().0 as usize;
        for field in [0, 4, 8, 12] {
            let mut invalid = bytes.to_vec();
            invalid[offset + field] ^= 1;
            assert!(ElfIndex::from_bytes(&invalid).is_err());
        }
        let data = file.section_by_name(".verlet").unwrap().data().unwrap();
        let text = std::str::from_utf8(data).unwrap();
        assert_eq!(parse(&index, text).unwrap().len(), 2);
        let legacy = text
            .replace("\"v\":3", "\"v\":2")
            .replace("swd-v2", "swd-v1");
        assert!(parse(&index, &legacy).is_err());
        let mut overlap = ElfIndex::from_bytes(bytes).unwrap();
        overlap.artifact.identity.as_mut().unwrap().address =
            index.firmware().unwrap()[0].mailbox.unwrap() + 40;
        assert!(matches!(
            parse(&overlap, text),
            Err(Error::Malformed("overlapping SDK storage"))
        ));
    }

    #[test]
    fn a_write_route_needs_versioned_evidence_and_a_matching_layout() {
        let image = include_bytes!("../../../verlet-firmware/tests/fixtures/swd.elf");
        let index = ElfIndex::from_bytes(image).unwrap();
        let file = object::File::parse(image.as_slice()).unwrap();
        let data = file.section_by_name(".verlet").unwrap().data().unwrap();
        let text = std::str::from_utf8(data).unwrap();
        assert!(parse(&index, text).is_ok());
        for bad in [
            text.replace("\"v\":2", "\"v\":1"),
            text.replace("swd-v1", "swd-v2"),
            text.replace("f32", "u32"),
            text.replace(",\"write\"", ""),
            text.replace("\"parameter\",", ""),
            text.replace("\"subscribe\"]}", "\"write\"]}"),
        ] {
            assert!(parse(&index, &bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn unbounded_swd_rows_stay_writable_and_malformed_limits_fail_closed() {
        use serde_json::json;
        let image = include_bytes!("../../../verlet-firmware/tests/fixtures/swd.elf");
        let index = ElfIndex::from_bytes(image).unwrap();
        let file = object::File::parse(image.as_slice()).unwrap();
        let data = file.section_by_name(".verlet").unwrap().data().unwrap();
        let line = std::str::from_utf8(data).unwrap().lines().next().unwrap();
        let mut row: serde_json::Value = serde_json::from_str(line).unwrap();
        row.as_object_mut().unwrap().remove("limits");
        let old = parse(&index, &row.to_string()).unwrap();
        let write = old[0].declaration().signature(Operation::Write).unwrap();
        assert!(write.input().unwrap().limits.is_none());
        for invalid in [
            json!({"range_bits":[1,0]}),
            json!({"range_bits":[0,f32::INFINITY.to_bits()]}),
            json!({"either_bits":[0,(-0.0f32).to_bits()]}),
            json!({"either_bits":[0,f32::NAN.to_bits()]}),
            json!({"either_bits":[1]}),
            json!({"range_bits":[0,1], "either_bits":[0,1]}),
        ] {
            row["limits"] = invalid;
            assert!(parse(&index, &row.to_string()).is_err(), "{row}");
        }
        let mut legacy: serde_json::Value = serde_json::from_str(SPEED).unwrap();
        legacy["limits"] = json!({"range_bits":[0,1]});
        assert!(parse(&ElfIndex::from_bytes(MOTOR).unwrap(), &legacy.to_string()).is_err());
    }

    #[test]
    fn rejects_ambiguous_or_inconsistent_exposure() {
        let index = ElfIndex::from_bytes(MOTOR).unwrap();
        let entry = parse(&index, SPEED).unwrap().remove(0);
        assert_eq!(entry.mirror().unwrap().operations, [Operation::Subscribe]);
        for bad in [
            SPEED.replace("\"v\":1", "\"v\":2"),
            SPEED.replace("f32", "u32"),
            SPEED.replace("signal", "signal\",\"signal"),
            SPEED.replace("subscribe", "write"),
            SPEED.replace("verlet.motor.speed", "verlet.motor.kp"),
            SPEED.replace("\"read\",\"subscribe\"", "\"read\""),
            SPEED.replace("\"read\",\"subscribe\"", "\"read\",\"read\""),
            format!("{SPEED}\n{SPEED}"),
            " ".repeat(MAX_LINE + 1),
        ] {
            assert!(parse(&index, &bad).is_err(), "{bad}");
        }
        let mut malformed = MOTOR.to_vec();
        let i = malformed.windows(5).position(|w| w == b"\"v\":1").unwrap();
        malformed[i + 4] = b'2';
        let index = ElfIndex::from_bytes(&malformed).unwrap();
        assert!(
            index
                .firmware()
                .unwrap_err()
                .to_string()
                .contains("version 2")
        );
        assert!(
            index
                .resolve(SymbolQuery::Linkage(b"verlet.motor.speed"))
                .is_ok()
        );
    }

    const DIRECT: &str = r#"{"v":4,"id":"axis.angle","type":"f32","roles":["signal"],"operations":["read","subscribe"],"direct":{"root":"app::wrappers::STEERING","path":[{"field":"angle"}],"operations":["read","subscribe"]}}"#;

    #[test]
    fn direct_rows_expand_cell_and_quantity_layers_without_losing_the_union() {
        let index =
            ElfIndex::from_bytes(include_bytes!("../../tests/fixtures/elf/app.elf")).unwrap();
        let rows = parse(&index, DIRECT).unwrap();
        let entry = &rows[0];
        assert!(entry.mirror().is_none());
        let b = entry.read_binding().unwrap();
        assert_eq!(b.source, SignalSource::Direct);
        let info = index.inspect(b.symbol, &b.path).unwrap();
        assert_eq!(info.union_steps, [2]);
        assert_eq!(info.display_path, "STEERING.angle");
        assert_eq!(info.memory_read().unwrap(), b.read);
        let mount = DIRECT.replace("STEERING", "MOUNT").replace(
            r#"{"field":"angle"}"#,
            r#"{"field":"yaw"},{"field":"angle"}"#,
        );
        assert!(parse(&index, &mount).unwrap()[0].read_binding().is_some());
    }

    #[test]
    fn unresolved_fields_only_block_their_own_operations() {
        let index =
            ElfIndex::from_bytes(include_bytes!("../../tests/fixtures/elf/app.elf")).unwrap();
        for bad in [
            DIRECT.replace("STEERING", "MISSING"),
            DIRECT.replace("f32", "u32"),
            DIRECT.replace(r#""angle""#, r#""missing""#),
            DIRECT.replace(r#"{"field":"angle"}"#, r#"{"index":0}"#),
        ] {
            let rows = parse(
                &index,
                &format!("{DIRECT}\n{}", bad.replace("axis.angle", "axis.other")),
            )
            .unwrap();
            assert!(rows[0].read_binding().is_some());
            assert!(rows[1].read_binding().is_none());
            let (ops, reason) = rows[1].unavailable().unwrap();
            assert_eq!(ops, [Operation::Read, Operation::Subscribe]);
            assert!(!reason.is_empty());
        }
    }

    #[test]
    fn direct_storage_cannot_claim_a_mirror() {
        let index = ElfIndex::from_bytes(include_bytes!(
            "../../../verlet-firmware/tests/fixtures/signals.elf"
        ))
        .unwrap();
        let mut rows = parse(&index, r#"{"v":4,"id":"count","type":"u32","roles":["signal"],"operations":["read"],"direct":{"root":"motor::COUNTERS","path":[{"index":79}],"operations":["read"]}}"#).unwrap();
        let mirror = index.firmware().unwrap()[1].mirror().unwrap();
        let Some(ReadRoute::Resolved(read)) = &mut rows[0].route else {
            panic!()
        };
        read.read.address = mirror.read.address;
        let mut mirror_row = parse(&index, r#"{"v":1,"id":"motor.error","type":"f32","roles":["signal"],"operations":["read"],"mirror":{"symbol":"verlet.motor.error","operations":["read"]}}"#).unwrap();
        rows.append(&mut mirror_row);
        assert!(validate_storage(&index, &rows).is_err());
    }

    #[test]
    fn invalid_direct_metadata_rejects_the_catalog() {
        let index = ElfIndex::from_bytes(MOTOR).unwrap();
        for bad in [
            DIRECT.replace("4,", "1,"),
            DIRECT.replace("subscribe", "write"),
            DIRECT.replace("signal", "parameter"),
            DIRECT.replace("app::wrappers::", ""),
            DIRECT.replace(r#""angle""#, r#""angle.value""#),
            DIRECT.replace(
                r#""direct""#,
                r#""mirror":{"symbol":"verlet.axis.angle","operations":["read"]},"direct""#,
            ),
            DIRECT.replace(r#""direct""#, r#""swd":"verlet.swd-v2","direct""#),
            format!("{DIRECT}\n{DIRECT}"),
        ] {
            assert!(parse(&index, &bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn sdk_ids_are_safe_symbol_names_and_never_both_leaf_and_group() {
        let index = ElfIndex::from_bytes(MOTOR).unwrap();
        let row = |id: &str| {
            format!(
                r#"{{"v":1,"id":"{id}","type":"f32","roles":["signal"],"operations":["read"]}}"#
            )
        };
        let catalog = |ids: &[&str]| {
            let text = ids.iter().map(|id| row(id)).collect::<Vec<_>>().join("\n");
            parse(&index, &text).map(|rows| rows.len())
        };
        assert_eq!(
            catalog(&[
                "Motor-1.kp_2",
                "motor.kp",
                "motor.kp2",
                "motor.kp-max",
                "motors"
            ])
            .unwrap(),
            5
        );
        for id in [
            "motor/kp", "motor*", "motor[0]", "motor,kp", "motor:kp", "°C",
        ] {
            let error = catalog(&[id]).unwrap_err().to_string();
            assert!(
                error.contains("line 1") && error.contains("letters, digits"),
                "{error}"
            );
        }
        for id in ["motor..kp", ".motor", "motor."] {
            assert!(catalog(&[id]).is_err(), "{id}");
        }
        // The sibling `motor-x` sorts between the two conflicting IDs.
        for ids in [
            &["motor", "motor.kp"][..],
            &["motor.kp", "motor-x", "motor"],
            &["a.b.c", "a.b"],
        ] {
            let error = catalog(ids).unwrap_err().to_string();
            assert!(error.contains("is also a prefix of"), "{error}");
        }
        let error = catalog(&["motor.kp", "motor"]).unwrap_err().to_string();
        assert!(
            error.contains("ID motor is also a prefix of motor.kp"),
            "{error}"
        );
        // Other providers keep the general alphabet.
        assert!("adc/0:raw".parse::<crate::CapabilityId>().is_ok());
    }

    #[test]
    fn legacy_and_declaration_only_images_need_no_probe() {
        let baseline = ElfIndex::from_bytes(include_bytes!(
            "../../../verlet-firmware/tests/fixtures/baseline.elf"
        ))
        .unwrap();
        assert!(baseline.firmware().unwrap().is_empty());
        let image = ElfIndex::from_bytes(include_bytes!(
            "../../../verlet-firmware/tests/fixtures/declarations.elf"
        ))
        .unwrap();
        let entries = image.firmware().unwrap();
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().all(|e| e.mirror().is_none()));
    }
}
