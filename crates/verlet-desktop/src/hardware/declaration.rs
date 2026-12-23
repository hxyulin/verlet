//! Portable physical selections and their interpretation in one local image.
use super::{Image, MemoryRead, Selector, SymbolId, SymbolQuery, Tag};
use crate::workspace::Step;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::PathBuf;
use verlet_core::elf::{FirmwareCapability, SignalSource, hex};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum Memory {
    Address { address: u64 },
    Elf(Box<Symbol>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SdkOrigin {
    id: String,
    source: SignalSource,
    unit: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Symbol {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sdk: Option<SdkOrigin>,
    pub image: String,
    #[serde(with = "symbol_id")]
    pub symbol_id: SymbolId,
    pub qualified: String,
    pub linkage_hex: Option<String>,
    #[serde(default)]
    pub member: Vec<Step>,
    pub declared_type: String,
    pub previous_address: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub union_steps: Vec<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    alternatives: Vec<Alternative>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    guards: Vec<Guard>,
}

mod symbol_id {
    use super::SymbolId;
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(id: &SymbolId, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(id)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<SymbolId, D::Error> {
        String::deserialize(d)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

// Supported stored tags are at most 32 bits. Use signed TOML integers for both signs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Alternative {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    tag: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    except: Option<Vec<i64>>,
}

impl TryFrom<verlet_core::elf::Alternative> for Alternative {
    type Error = String;

    fn try_from(a: verlet_core::elf::Alternative) -> Result<Self, Self::Error> {
        let (tag, except) = match a.tag {
            Tag::Is(n) => (Some(i64::try_from(n).map_err(|_| "Invalid tag")?), None),
            Tag::Except(v) => (
                None,
                Some(
                    v.into_iter()
                        .map(i64::try_from)
                        .collect::<Result<_, _>>()
                        .map_err(|_| "Invalid tag")?,
                ),
            ),
        };
        Ok(Self {
            name: a.name,
            tag,
            except,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Guard {
    step: usize,
    address: u64,
    ty: String,
    variant: Alternative,
}

impl Symbol {
    pub fn validate(&self) -> Result<(), String> {
        if self.qualified.is_empty()
            || self.declared_type.is_empty()
            || self.member.len() > 128
            || self
                .member
                .iter()
                .any(|s| matches!(s, Step::Field(f) if f.is_empty()))
            || self.union_steps.iter().any(|&i| i >= self.member.len())
            || self
                .alternatives
                .iter()
                .any(|a| a.tag.is_some() == a.except.is_some())
            || self.guards.iter().any(|g| {
                g.step >= self.member.len() || g.variant.tag.is_some() == g.variant.except.is_some()
            })
            || self.linkage_hex.as_ref().is_some_and(|s| {
                s.is_empty()
                    || !s.len().is_multiple_of(2)
                    || !s.bytes().all(|b| b.is_ascii_hexdigit())
            })
        {
            return Err("Invalid ELF declaration".into());
        }
        Ok(())
    }

    pub fn same_interpretation(&self, other: &Self) -> bool {
        self.sdk == other.sdk
            && self.qualified == other.qualified
            && self.member == other.member
            && self.declared_type == other.declared_type
            && self.union_steps == other.union_steps
            && self.alternatives == other.alternatives
            && self.guards == other.guards
    }
}

#[derive(Clone)]
pub struct Declaration {
    pub read: MemoryRead,
    pub memory: Memory,
    pub details: Option<Details>,
}

#[derive(Clone)]
pub struct Details {
    pub path: PathBuf,
    pub full: String,
    display: String,
    build_id: Option<String>,
    pub fingerprint: String,
    pub identity: Option<verlet_core::Identity>,
}

impl Declaration {
    pub fn sdk_label(&self) -> Option<&'static str> {
        let Memory::Elf(symbol) = &self.memory else {
            return None;
        };
        Some(match symbol.sdk.as_ref()?.source {
            SignalSource::Mirror => "SDK mirror",
            SignalSource::Direct if !symbol.union_steps.is_empty() => {
                "Direct · valid after cell initialization"
            }
            SignalSource::Direct => "Direct",
        })
    }

    pub fn probe_entry(&self, signal: super::MemorySignal, editable: bool) -> super::ProbeEntry {
        let entry = if editable {
            signal.into_debug_parameter()
        } else {
            signal.into()
        };
        entry.with_identity(self.details.as_ref().and_then(|d| d.identity))
    }

    /// After a new build, never infer a new union choice or carry a manual
    /// address over to a different interpretation of RAM.
    pub(crate) fn compatible_with(&self, new: &Self) -> bool {
        if self.read.ty != new.read.ty {
            return false;
        }
        match (&self.memory, &new.memory) {
            (Memory::Elf(a), Memory::Elf(b)) => {
                a.same_interpretation(b) && (a.symbol_id == b.symbol_id || b.union_steps.is_empty())
            }
            _ => self.same_read(new),
        }
    }

    pub fn same_read(&self, other: &Self) -> bool {
        self.read == other.read
            && match (&self.memory, &other.memory) {
                (Memory::Elf(a), Memory::Elf(b)) => {
                    a.symbol_id == b.symbol_id && a.same_interpretation(b)
                }
                (a, b) => a == b,
            }
    }
    pub fn manual(read: MemoryRead) -> Self {
        Self {
            memory: Memory::Address {
                address: read.address,
            },
            read,
            details: None,
        }
    }

    pub fn recording(
        &self,
        firmware: Option<verlet_core::probe::FirmwareIdentity>,
    ) -> serde_json::Value {
        let mut origin = match (&self.memory, &self.details) {
            (Memory::Elf(s), Some(d)) => {
                let mut v = json!({"source":"elf","explicit_type":false,"match":"unverified",
                    "symbol_id":s.symbol_id.to_string(),"name":s.qualified,"member":s.member,
                    "full_path":d.full,"display_path":d.display,"declared_type":s.declared_type,
                    "artifact":{"sha256":d.fingerprint,"match":"unverified","build_id":d.build_id}});
                if let Some(live) = firmware
                    && d.identity
                        .is_some_and(|expected| expected.build_id == live.build_id)
                {
                    v["match"] = json!("verified");
                    v["artifact"]["match"] = json!("verified");
                    v["artifact"]["boot_id"] =
                        json!((live.boot_id != 0).then(|| live.boot_id.to_string()));
                }
                if let Some(sdk) = &s.sdk {
                    v["sdk_source"] = json!(sdk.source);
                    v["sdk_id"] = json!(sdk.id);
                }
                if !s.union_steps.is_empty() {
                    v["union_steps"] = json!(s.union_steps);
                }
                if let Some(mode) = self.read.guard_mode() {
                    v["guard_mode"] = json!(mode.as_str());
                    v["guards"] = s
                        .guards
                        .iter()
                        .map(|g| {
                            let mut row = json!(g.variant);
                            row["step"] = json!(g.step);
                            row["address"] = json!(format!("{:#x}", g.address));
                            row["type"] = json!({"name":g.ty});
                            row
                        })
                        .collect();
                }
                if !s.alternatives.is_empty() {
                    v["alternatives"] = json!(s.alternatives);
                }
                v
            }
            _ => json!({"source":"manual","explicit_type":true,"declared_type":null}),
        };
        origin["address"] = json!(format!("{:#x}", self.read.address));
        origin["type"] = json!(self.read.ty.to_string());
        origin
    }
}

impl Image {
    pub fn declaration(
        &self,
        image: String,
        id: SymbolId,
        path: &[Selector],
    ) -> Result<Declaration, String> {
        let read = self
            .index
            .resolve_read(id, path, None, None)
            .map_err(|e| e.to_string())?;
        let info = self.index.inspect(id, path).map_err(|e| e.to_string())?;
        let root = self
            .index
            .resolve(SymbolQuery::Id(id))
            .map_err(|e| e.to_string())?;
        let artifact = self.index.artifact();
        let alternatives = info
            .alternatives
            .into_iter()
            .map(Alternative::try_from)
            .collect::<Result<_, _>>()?;
        let guards = info
            .guards
            .into_iter()
            .zip(read.guards())
            .map(|(g, check)| {
                Ok::<_, String>(Guard {
                    step: g.step,
                    address: check.address,
                    ty: check.ty.to_string(),
                    variant: g.variant.try_into()?,
                })
            })
            .collect::<Result<_, _>>()?;
        Ok(Declaration {
            memory: Memory::Elf(Box::new(Symbol {
                sdk: None,
                image,
                symbol_id: id,
                qualified: root.names.display(),
                linkage_hex: root.names.linkage.as_deref().map(hex),
                member: path.iter().map(Step::from).collect(),
                previous_address: read.address,
                declared_type: info.ty.ok_or("Missing declared type")?.name,
                union_steps: info.union_steps,
                alternatives,
                guards,
            })),
            read,
            details: Some(Details {
                path: self.path.clone(),
                full: root.full_path(path),
                display: info.display_path,
                build_id: artifact.build_id.as_deref().map(hex),
                fingerprint: artifact.fingerprint(),
                identity: artifact.identity(),
            }),
        })
    }

    pub(super) fn sdk_declaration(
        &self,
        image: String,
        cap: &FirmwareCapability,
    ) -> Result<Declaration, String> {
        let binding = cap.read_binding().ok_or("SDK signal unavailable")?;
        let mut declaration = self.declaration(image, binding.symbol, &binding.path)?;
        let Memory::Elf(symbol) = &mut declaration.memory else {
            unreachable!()
        };
        symbol.sdk = Some(SdkOrigin {
            id: cap.declaration().id.to_string(),
            source: binding.source,
            unit: cap
                .declaration()
                .operations
                .iter()
                .find_map(|s| s.output())
                .and_then(|d| d.unit.as_ref())
                .map(ToString::to_string),
        });
        Ok(declaration)
    }

    pub fn resolve(&self, saved: &Symbol) -> Result<Declaration, String> {
        if let Some(sdk) = &saved.sdk {
            let cap = self
                .firmware()?
                .iter()
                .find(|c| c.declaration().id.as_str() == sdk.id)
                .ok_or_else(|| format!("Missing SDK signal {}", sdk.id))?;
            if let Some((_, reason)) = cap.unavailable() {
                return Err(reason.to_owned());
            }
            if !cap
                .read_binding()
                .is_some_and(|b| b.operations.contains(&verlet_core::Operation::Subscribe))
            {
                return Err(format!("{} no longer supports watches", sdk.id));
            }
            let current = self.sdk_declaration(saved.image.clone(), cap)?;
            if let Memory::Elf(symbol) = &current.memory
                && symbol.sdk != saved.sdk
            {
                return Err(format!("Review changed SDK storage or unit for {}", sdk.id));
            }
            return Ok(current);
        }
        let index = &self.index;
        let (root, same) = match index.resolve(SymbolQuery::Id(saved.symbol_id)) {
            Ok(root) => (root, true),
            Err(verlet_core::elf::Error::Stale) => (
                index
                    .resolve(SymbolQuery::Qualified(&saved.qualified))
                    .map_err(|e| e.to_string())?,
                false,
            ),
            Err(e) => return Err(e.to_string()),
        };
        if !same && let Some(raw) = &saved.linkage_hex {
            let bytes = raw
                .as_bytes()
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| {
                    u8::from_str_radix(std::str::from_utf8(b).map_err(|_| "Invalid linkage")?, 16)
                        .map_err(|_| "Invalid linkage")
                })
                .collect::<Result<Vec<_>, _>>()?;
            match index.resolve(SymbolQuery::Linkage(&bytes)) {
                Ok(other) if other.id == root.id => {}
                Err(verlet_core::elf::Error::Unknown) => {}
                _ => return Err("Conflicting linkage. Select a definition.".into()),
            }
        }
        let path: Vec<_> = saved
            .member
            .iter()
            .map(|s| match s {
                Step::Field(f) => Selector::Field(f.clone()),
                Step::Index(i) => Selector::Index(*i),
            })
            .collect();
        self.declaration(saved.image.clone(), root.id, &path)
    }
}
