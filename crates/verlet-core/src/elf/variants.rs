//! Link optional enum labels after resolving the scalar catalog. A malformed
//! extension cannot remove an otherwise usable integer signal.
use super::{ElfIndex, FirmwareCapability, SignalSource, Tag, ext};
use crate::{MemoryType, Role, Signature, Type, VariantPolicy, VariantTable};
use serde::Deserialize;
use std::{collections::HashMap, sync::Arc};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    #[serde(rename = "domain")]
    _domain: String,
    v: u32,
    id: String,
    #[serde(rename = "type")]
    ty: String,
    policy: String,
    tags: Vec<(i64, String)>,
}

impl ElfIndex {
    /// Diagnostics for ignored variant declarations. Raw observations remain available.
    pub fn variant_problems(&self) -> &[String] {
        &self.variant_problems
    }
}

pub(super) fn load(
    file: &object::File<'_>,
    index: &ElfIndex,
    entries: &mut [FirmwareCapability],
) -> Vec<String> {
    let mut problems = Vec::new();
    let data = ext::section(file).unwrap_or_else(|e| {
        problems.push(format!("{}: {e}", ext::SECTION));
        None
    });
    let mut tables = HashMap::new();
    for (line, bytes) in ext::records(data.as_deref().unwrap_or_default()) {
        if ext::domain(bytes).as_deref() != Some("variants") {
            continue;
        }
        let record: Record = match serde_json::from_slice(bytes) {
            Ok(r) => r,
            Err(e) => {
                problems.push(format!("variants record {line}: {e}"));
                continue;
            }
        };
        let id = record.id.as_str();
        let Ok(i) = entries.binary_search_by_key(&id, |c| c.declaration.id.as_str()) else {
            problems.push(format!("variants record {line}: no SDK signal {id}"));
            continue;
        };
        if tables.insert(i, Some(record)).is_some() {
            tables.insert(i, None);
            problems.push(format!(
                "duplicate variant table for {}",
                entries[i].declaration.id
            ));
        }
    }
    for (i, entry) in entries.iter_mut().enumerate() {
        let table = match tables.remove(&i) {
            Some(Some(record)) => match record.resolve(entry) {
                Ok(table) => table,
                Err(e) => {
                    problems.push(format!("variants for {}: {e}", entry.declaration.id));
                    continue;
                }
            },
            Some(None) => continue,
            None => {
                let Some(table) = dwarf(index, entry) else {
                    continue;
                };
                table
            }
        };
        let table = Arc::new(table);
        for sig in &mut entry.declaration.operations {
            if let Signature::Read(d) | Signature::Subscribe(d) = sig {
                d.variants = Some(table.clone());
            }
        }
    }
    problems
}

impl Record {
    fn resolve(self, entry: &FirmwareCapability) -> Result<VariantTable, String> {
        if self.v != 1 {
            return Err(format!("unsupported version {}", self.v));
        }
        let policy = match self.policy.as_str() {
            "open" => VariantPolicy::Open,
            "closed" => VariantPolicy::Closed,
            _ => return Err("expected open or closed".into()),
        };
        let ty = self
            .ty
            .parse::<MemoryType>()
            .map_err(|e| e.to_string())?
            .into();
        let cap = &entry.declaration;
        if !cap.roles.contains(&Role::Signal)
            || cap
                .operations
                .iter()
                .any(|s| s.output().is_none_or(|d| d.ty != Type::Scalar(ty)))
        {
            return Err(format!("expected a read-only {} signal", self.ty));
        }
        VariantTable::new(ty, policy, self.tags).map_err(|e| e.to_string())
    }
}

// Without an explicit policy DWARF tells us only the known names.
fn dwarf(index: &ElfIndex, entry: &FirmwareCapability) -> Option<VariantTable> {
    let binding = entry.read_binding()?;
    if binding.source != SignalSource::Direct {
        return None;
    }
    let info = index.member_summary(binding.symbol, &binding.path).ok()?;
    if info.alternatives.is_empty() {
        return None;
    }
    let tags = info
        .alternatives
        .into_iter()
        .map(|a| match a.tag {
            Tag::Is(n) => Some((i64::try_from(n).ok()?, a.name)),
            Tag::Except(_) => None,
        })
        .collect::<Option<Vec<_>>>()?;
    VariantTable::new(binding.read.ty.into(), VariantPolicy::Open, tags).ok()
}
