//! Reconcile definitions with linked storage before indexing any spelling.

use super::{
    Artifact, DebugInfo, Definition, Error, Language, MAX_ENTRIES, MAX_FILE, MAX_NAME, Names,
    Problem, Symbol, SymbolId, extent,
};
use object::{Object, ObjectSection, ObjectSymbol, elf};
use std::collections::{HashMap, HashSet};
use std::ops::Range;

struct Storage {
    name: String,
    range: Range<u64>,
}

struct DataObject<'a> {
    index: usize,
    raw: &'a [u8],
    section: usize,
    size: u64,
    local: bool,
    claims: Vec<usize>,
}

/// Only remove known numeric suffixes for comparison. Retain the table spelling for lookup.
fn unsuffixed(raw: &[u8]) -> &[u8] {
    let Some(dot) = raw.iter().rposition(|&b| b == b'.') else {
        return raw;
    };
    if dot + 1 == raw.len() || !raw[dot + 1..].iter().all(u8::is_ascii_digit) {
        return raw;
    }
    raw[..dot]
        .strip_suffix(b".llvm")
        .or_else(|| raw[..dot].strip_suffix(b".lto_priv"))
        .unwrap_or(raw)
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Evidence {
    Scoped,
    CompilerSuffix,
    Exact,
}

fn local_name_matches(names: &Names, rendered: &str) -> bool {
    let Some((function, variable)) = rendered.rsplit_once("::") else {
        return false;
    };
    if names.source.as_deref() != Some(variable.as_bytes()) {
        return false;
    }
    let Some(scope) = names.scopes.last() else {
        return false;
    };
    if scope == b"<unknown function>" {
        return true;
    }
    let Some((name, _)) = function.split_once('(') else {
        return false;
    };
    names
        .qualified
        .as_deref()
        .and_then(|q| q.rsplit_once("::"))
        .is_some_and(|(s, _)| s == name)
}

impl DataObject<'_> {
    fn coalesced(&self, debug: &DebugInfo, roots: &[Symbol], first: usize) -> bool {
        let base = &roots[first];
        let mut units = HashSet::new();
        !self.local
            && self.claims.iter().all(|&i| {
                let root = &roots[i];
                let Definition::DebugInfo(key) = root.id.1 else {
                    return false;
                };
                root.problem.is_none()
                    && units.insert(debug.unit(key))
                    && root.names.language == base.names.language
                    && root.names.debug_linkage == base.names.debug_linkage
                    && root.names.qualified == base.names.qualified
                    && debug.equivalent(root.ty, base.ty)
            })
    }

    fn claim(&mut self, i: usize, root: &mut Symbol) {
        self.claims.push(i);
        if root.size.is_some_and(|size| size != self.size) {
            root.problem = Some(Problem::Conflict);
        }
        root.size = Some(self.size);
        if let Some(original) = root.names.linkage.replace(self.raw.to_vec())
            && original != self.raw
        {
            root.names.debug_linkage = Some(original);
        }
        // Clang's function.name spelling can fill a missing C scope.
        if root.names.language == Some(Language::C)
            && root.names.local
            && let Some(last) = root.names.scopes.last_mut()
            && last == b"<unknown function>"
            && let Some(source) = root.names.source.as_deref()
            && let Some(scope) = unsuffixed(self.raw)
                .strip_suffix(source)
                .and_then(|s| s.strip_suffix(b"."))
        {
            *last = scope.to_vec();
        }
    }

    fn evidence(&self, names: &Names) -> Result<Option<Evidence>, Error> {
        let expected = names.object_name();
        let base = unsuffixed(self.raw);
        if let Some(expected) = expected {
            if self.raw == expected {
                return Ok(Some(Evidence::Exact));
            }
            if base == expected {
                return Ok(Some(Evidence::CompilerSuffix));
            }
        }
        // Never substitute a different linkage name supplied by DWARF.
        if names.linkage.is_some() {
            return Ok(None);
        }
        if names.language == Some(Language::Cpp) && base.starts_with(b"_Z") {
            let mut cpp = Names {
                language: Some(Language::Cpp),
                linkage: Some(base.to_vec()),
                ..Default::default()
            };
            cpp.render()?;
            if let Some(rendered) = cpp.demangled.as_deref() {
                // Clang sometimes emits an empty enclosing subprogram. An
                // Itanium local name still identifies the complete function.
                let function_local =
                    names.local && base.starts_with(b"_ZZ") && local_name_matches(names, rendered);
                if function_local || (self.local && Some(rendered) == names.qualified.as_deref()) {
                    return Ok(Some(Evidence::Scoped));
                }
            }
        }
        if self.local
            && names.local
            && names.language == Some(Language::C)
            && let Some(source) = names.source.as_deref()
            && let Some(dot) = base.iter().rposition(|&b| b == b'.')
        {
            let (prefix, tail) = (&base[..dot], &base[dot + 1..]);
            // GCC numbers local statics. Clang qualifies them with the function.
            let numbered =
                prefix == source && !tail.is_empty() && tail.iter().all(u8::is_ascii_digit);
            let scoped = tail == source
                && !prefix.is_empty()
                && names
                    .scopes
                    .last()
                    .is_some_and(|s| s == prefix || s == b"<unknown function>");
            if numbered || scoped {
                return Ok(Some(Evidence::Scoped));
            }
        }
        Ok(None)
    }
}

fn sections(file: &object::File) -> Result<HashMap<usize, Storage>, Error> {
    let mut result = HashMap::new();
    let mut budget = MAX_FILE as usize;
    for section in file.sections() {
        // A linker can place RAM functions and objects in the same output section.
        // The object's STT_OBJECT tag distinguishes it from a function.
        if !matches!(section.flags(),
            object::SectionFlags::Elf {sh_flags,sh_type:elf::SHT_PROGBITS|elf::SHT_NOBITS}
                if sh_flags.contains(elf::SHF_ALLOC) && !sh_flags.contains(elf::SHF_TLS)
        ) {
            continue;
        }
        section.data()?;
        let name = section.name_bytes()?;
        if name.len() > MAX_NAME || result.len() >= 65536 {
            return Err(Error::Limit);
        }
        budget = budget.checked_sub(name.len()).ok_or(Error::Limit)?;
        result.insert(
            section.index().0,
            Storage {
                name: super::escaped(name),
                range: extent(section.address(), section.size())?,
            },
        );
    }
    Ok(result)
}

fn select(objects: &[DataObject], names: &Names) -> Result<Option<(usize, Evidence)>, Error> {
    let mut best = None;
    let mut tied = false;
    for (i, obj) in objects.iter().enumerate() {
        let Some(evidence) = obj.evidence(names)? else {
            continue;
        };
        match best {
            Some((_, previous)) if previous > evidence => {}
            Some((_, previous)) if previous == evidence => tied = true,
            _ => {
                best = Some((i, evidence));
                tied = false;
            }
        }
    }
    if tied {
        return Err(Problem::Conflict.into());
    }
    Ok(best)
}

type ObjectTable<'a> = HashMap<u64, Vec<DataObject<'a>>>;

fn finish_claims(
    artifact: &Artifact,
    debug: &DebugInfo,
    sections: &HashMap<usize, Storage>,
    objects: ObjectTable,
    roots: &mut Vec<Symbol>,
) -> Result<(), Error> {
    let mut budget = MAX_FILE as usize;
    let mut redundant = HashSet::new();
    for (address, group) in objects {
        for obj in group {
            if let Some((&first, others)) = obj.claims.split_first() {
                if !others.is_empty() {
                    if obj.coalesced(debug, roots, first) {
                        redundant.extend(others.iter().map(|&i| roots[i].id));
                    } else {
                        for i in obj.claims {
                            roots[i].problem = Some(Problem::Conflict);
                        }
                    }
                }
                continue;
            }
            let storage = &sections[&obj.section];
            let section = &storage.name;
            let allocated = address.checked_add(obj.size.max(1)).is_some_and(|end| {
                let covers = |range: &Range<u64>| range.contains(&address) && end <= range.end;
                covers(&storage.range) && artifact.loads.iter().any(covers)
            });
            budget = budget.checked_sub(section.len()).ok_or(Error::Limit)?;
            roots.push(Symbol {
                id: SymbolId(artifact.fingerprint, Definition::Symtab(obj.index)),
                names: Names {
                    linkage: Some(obj.raw.to_vec()),
                    ..Default::default()
                },
                file: None,
                line: None,
                ty: None,
                address: Some(address),
                size: Some(obj.size),
                problem: Some(if allocated {
                    Problem::Untyped
                } else {
                    Problem::OutsideStorage
                }),
                section: Some(section.clone()),
            });
        }
    }
    roots.retain(|s| !redundant.contains(&s.id));
    roots.sort_by_key(|s| match s.id.1 {
        Definition::DebugInfo(i) => (0, i),
        Definition::Symtab(i) => (1, i),
    });
    Ok(())
}

pub(super) fn reconcile(
    file: &object::File,
    artifact: &Artifact,
    debug: &DebugInfo,
    roots: &mut Vec<Symbol>,
) -> Result<(), Error> {
    let sections = sections(file)?;
    let mut objects: ObjectTable = HashMap::new();
    let mut defined = HashSet::new();
    let mut budget = MAX_FILE as usize;
    for (n, sym) in file.symbols().enumerate() {
        if n >= MAX_ENTRIES {
            return Err(Error::Limit);
        }
        if !sym.is_definition() {
            continue;
        }
        let raw = sym.name_bytes()?;
        if raw.len() > MAX_NAME {
            return Err(Error::Limit);
        }
        budget = budget.checked_sub(raw.len()).ok_or(Error::Limit)?;
        // Keep contrary evidence even for symbols outside allocated storage.
        defined.insert(raw);
        let Some(section) = sym.section_index() else {
            continue;
        };
        if sym.kind() != object::SymbolKind::Data || !sections.contains_key(&section.0) {
            continue;
        }
        objects.entry(sym.address()).or_default().push(DataObject {
            index: sym.index().0,
            raw,
            section: section.0,
            size: sym.size(),
            local: sym.is_local(),
            claims: Vec::new(),
        });
    }

    let stripped = file.symbol_table().is_none();
    let max_address = if artifact.address_bits == 32 {
        u64::from(u32::MAX)
    } else {
        u64::MAX
    };
    let mut comparisons = MAX_ENTRIES * 8;
    for (i, root) in roots.iter_mut().enumerate() {
        let Some(address) = root.address else {
            continue;
        };
        root.names.qualify()?;
        root.size = root
            .ty
            .and_then(|k| debug.layout(k).ok())
            .and_then(|t| t.size);
        let Some(end) = address.checked_add(root.size.unwrap_or(1)) else {
            root.problem = Some(Problem::Overflow);
            continue;
        };
        let contains = |range: &Range<u64>| range.contains(&address) && end <= range.end;
        let sentinel = address == 0 || address >= max_address - 1;
        // A deleted variable can retain a DWARF address of zero even when
        // unrelated data is mapped there. Section coverage alone proves nothing.
        let at_address = objects
            .get_mut(&address)
            .map(Vec::as_mut_slice)
            .unwrap_or_default();
        comparisons = comparisons
            .checked_sub(at_address.len())
            .ok_or(Error::Limit)?;
        let selected = match select(at_address, &root.names) {
            Ok(candidate) => candidate,
            Err(Error::Binding(problem)) => {
                root.problem = Some(problem);
                continue;
            }
            Err(error) => return Err(error),
        };
        let storage = match selected {
            Some((index, evidence)) if !sentinel || evidence == Evidence::Exact => {
                let obj = &mut at_address[index];
                if sentinel && root.size.is_none() {
                    root.problem = Some(Problem::Conflict);
                }
                obj.claim(i, root);
                &sections[&obj.section]
            }
            None if stripped && !sentinel => {
                comparisons = comparisons
                    .checked_sub(sections.len())
                    .ok_or(Error::Limit)?;
                let mut matches = sections.values().filter(|s| contains(&s.range));
                let Some(section) = matches.next() else {
                    root.problem = Some(Problem::OutsideStorage);
                    continue;
                };
                if matches.next().is_some() {
                    root.problem = Some(Problem::Conflict);
                }
                section
            }
            _ => {
                let name = root.names.object_name();
                root.problem
                    .get_or_insert(if name.is_some_and(|n| defined.contains(n)) {
                        Problem::Conflict
                    } else {
                        Problem::OutsideStorage
                    });
                continue;
            }
        };
        if !contains(&storage.range) {
            root.problem = Some(Problem::Conflict);
        }
        if !artifact.loads.iter().any(contains) {
            root.problem.get_or_insert(Problem::OutsideStorage);
        }
        budget = budget.checked_sub(storage.name.len()).ok_or(Error::Limit)?;
        root.section = Some(storage.name.clone());
    }

    finish_claims(artifact, debug, &sections, objects, roots)
}
