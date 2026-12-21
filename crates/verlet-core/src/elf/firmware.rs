//! Versioned SDK metadata is evidence of intent, never permission to write RAM.
use super::{ElfIndex, Error, SymbolId, SymbolQuery};
use crate::{Capability, Descriptor, MemoryRead, MemoryType, Operation, Role, Selector, Signature};
use object::{Object, ObjectSection};
use serde::Deserialize;
use std::collections::HashSet;

const MAX_SECTION: u64 = 4 << 20;
const MAX_LINE: usize = 16 << 10;
const MAX_DECLARATIONS: usize = 4096;

/// A complete declaration, including operations with no memory route.
#[derive(Debug)]
pub struct FirmwareCapability {
    pub(crate) declaration: Capability,
    pub(crate) mirror: Option<Mirror>,
}

impl FirmwareCapability {
    pub fn declaration(&self) -> &Capability {
        &self.declaration
    }

    pub fn mirror(&self) -> Option<&Mirror> {
        self.mirror.as_ref()
    }
}

/// A single published scalar and the exact operations advertised for it.
#[derive(Debug)]
pub struct Mirror {
    pub symbol: SymbolId,
    pub path: Vec<Selector>,
    pub read: MemoryRead,
    pub operations: Vec<Operation>,
}

impl ElfIndex {
    /// SDK declarations in ID order. A legacy ELF has an empty catalog.
    ///
    /// # Errors
    /// Rejects the entire catalog on malformed, ambiguous or inconsistent metadata.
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
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Exposure {
    symbol: String,
    operations: Vec<String>,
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
        entries.push(row.resolve(index).map_err(context)?);
    }
    entries.sort_unstable_by(|a, b| a.declaration.id.as_str().cmp(b.declaration.id.as_str()));
    Ok(entries)
}

impl Row {
    fn resolve(self, index: &ElfIndex) -> Result<FirmwareCapability, Error> {
        if self.v != 1 {
            return Err(Error::Invalid(format!(
                "unsupported .verlet version {}",
                self.v
            )));
        }
        if !self
            .id
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'\\'))
        {
            return Err(Error::Malformed("invalid SDK capability ID"));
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
        let mut signatures = Vec::new();
        for op in self.operations {
            signatures.push(match op.parse().map_err(Error::Plan)? {
                Operation::Read => Signature::Read(descriptor.clone()),
                Operation::Subscribe => Signature::Subscribe(descriptor.clone()),
                Operation::Write => Signature::Write(descriptor.clone()),
                Operation::Invoke => return Err(Error::Malformed("invalid scalar operation")),
            });
        }
        let declaration = Capability::new(id, roles, signatures);
        declaration.validate().map_err(Error::Plan)?;
        let mirror = self
            .mirror
            .map(|m| m.resolve(index, &declaration, ty))
            .transpose()?;
        Ok(FirmwareCapability {
            declaration,
            mirror,
        })
    }
}

impl Exposure {
    fn resolve(self, index: &ElfIndex, cap: &Capability, ty: MemoryType) -> Result<Mirror, Error> {
        if self.symbol != format!("verlet.{}", cap.id) || self.operations.is_empty() {
            return Err(Error::Malformed("invalid SDK mirror"));
        }
        let mut operations = Vec::new();
        for name in self.operations {
            let op = name.parse().map_err(Error::Plan)?;
            if !matches!(op, Operation::Read | Operation::Subscribe)
                || operations.contains(&op)
                || cap.signature(op).is_none()
            {
                return Err(Error::Malformed("invalid SDK mirror operation"));
            }
            operations.push(op);
        }
        let root = index.resolve(SymbolQuery::Linkage(self.symbol.as_bytes()))?;
        if root.size != Some(ty.width()) {
            return Err(Error::Malformed("mirror size differs from declaration"));
        }
        let mut fields = index.search_members(Some(root.id), "")?;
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
