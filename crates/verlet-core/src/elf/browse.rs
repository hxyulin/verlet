//! Offline browsing keeps the physical selectors alongside each display path.
use super::{
    ElfIndex, Encoding, Error, Inspection, MAX_DEPTH, Problem, Symbol, SymbolId, SymbolQuery, TAG,
};
use crate::{Selector, short_labels};
use std::collections::HashMap;

/// A physical selection in one ELF. No memory was read to produce this result.
#[derive(Debug)]
pub struct Member<'a> {
    /// Static definition owning the selected bytes.
    pub root: &'a Symbol,
    /// Exact steps to supply to [`ElfIndex::resolve_leaf`], including union arms.
    pub path: Vec<Selector>,
    /// Physical layout, presentation and any binding problem.
    pub info: Inspection,
}

// Position lists keep row order independent of hash iteration.
fn collisions(labels: &[String]) -> Vec<Vec<usize>> {
    let mut groups = HashMap::<&str, Vec<usize>>::new();
    for (i, label) in labels.iter().enumerate() {
        groups.entry(label).or_default().push(i);
    }
    groups
        .into_values()
        .filter(|group| group.len() > 1)
        .collect()
}

fn scoped(root: &Symbol, path: &str) -> String {
    let mut name = String::new();
    for scope in &root.names.scopes {
        name.push_str(&super::escaped(scope));
        name.push('.');
    }
    name + path
}

impl Member<'_> {
    /// Compact labels for this result set, in row order. Repeated spellings
    /// expand to enclosing scopes, then source sites and finally exact identities.
    pub fn labels(rows: &[Self]) -> Vec<String> {
        let paths: Vec<_> = rows
            .iter()
            .map(|row| row.info.display_path.as_str())
            .collect();
        let mut labels: Vec<_> = short_labels(&paths)
            .into_iter()
            .zip(&paths)
            .map(|(label, path)| {
                // A bare tag step says nothing about the enum that owns it.
                let owner = path.strip_suffix(&format!(".{TAG}"));
                match owner.and_then(|o| o.rsplit('.').next()) {
                    Some(owner) if label == TAG => format!("{owner}.{TAG}"),
                    _ => label.to_owned(),
                }
            })
            .collect();
        for group in collisions(&labels) {
            let names: Vec<_> = group
                .iter()
                .map(|&i| scoped(rows[i].root, paths[i]))
                .collect();
            let names: Vec<_> = names.iter().map(String::as_str).collect();
            for (i, name) in group.into_iter().zip(short_labels(&names)) {
                labels[i] = name.to_owned();
            }
        }
        for group in collisions(&labels) {
            for i in group {
                let root = rows[i].root;
                if let (Some(file), Some(line)) = (&root.file, root.line) {
                    labels[i] = format!("{} · {file}:{line}", paths[i]);
                }
            }
        }
        for group in collisions(&labels) {
            for i in group {
                let row = &rows[i];
                labels[i] = format!("{} · {}", row.root.full_path(&row.path), row.root.id);
            }
        }
        labels
    }
}

impl ElfIndex {
    /// Browse static scalar fields by physical spelling or compact display path.
    ///
    /// Pass a root ID to restrict the walk. Arrays above 64 elements, pointer
    /// targets and unsupported layouts are left for explicit inspection. Union
    /// alternatives are listed as candidates without claiming that any is active.
    /// Variant payloads carry their [`super::Guard`]s and cannot be bound. The query
    /// also matches names of enum tags and variants.
    ///
    /// # Errors
    /// Returns an error for a stale or unknown root, or if traversal or output
    /// exceeds the discovery budgets. No partial results are returned on failure.
    pub fn search_members(
        &self,
        within: Option<SymbolId>,
        query: &str,
    ) -> Result<Vec<Member<'_>>, Error> {
        self.search_with(within, query, false)
    }

    /// Case-insensitive member search for interactive filtering.
    ///
    /// # Errors
    /// Uses the same traversal limits and identity checks as [`Self::search_members`].
    pub fn filter_members(
        &self,
        within: Option<SymbolId>,
        query: &str,
    ) -> Result<Vec<Member<'_>>, Error> {
        self.search_with(within, &query.to_lowercase(), true)
    }

    fn search_with(
        &self,
        within: Option<SymbolId>,
        query: &str,
        fold: bool,
    ) -> Result<Vec<Member<'_>>, Error> {
        let roots = match within {
            Some(id) => std::slice::from_ref(self.resolve(SymbolQuery::Id(id))?),
            None => &self.roots,
        };
        let mut search = Search {
            index: self,
            query,
            fold,
            rows: Vec::new(),
            remaining: 65_536,
            bytes: 32 << 20,
        };
        for root in roots {
            if root.address.is_some() && root.ty.is_some() && root.problem.is_none() {
                search.visit(
                    root,
                    &mut Vec::new(),
                    query.is_empty()
                        || if fold {
                            root.names.matches_lowercase(query)
                        } else {
                            root.names.matches(query)
                        },
                )?;
            }
        }
        Ok(search.rows)
    }
}

struct Search<'a, 'q> {
    index: &'a ElfIndex,
    query: &'q str,
    fold: bool,
    rows: Vec<Member<'a>>,
    remaining: usize,
    bytes: usize,
}

impl<'a> Search<'a, '_> {
    fn visit(
        &mut self,
        root: &'a Symbol,
        path: &mut Vec<Selector>,
        root_match: bool,
    ) -> Result<(), Error> {
        self.remaining = self.remaining.checked_sub(1).ok_or(Error::Limit)?;
        if path.len() > MAX_DEPTH {
            return Err(Error::Limit);
        }
        let info = match self.index.inspect(root.id, path) {
            Ok(info) => info,
            // One unsupported member must not hide its siblings.
            Err(Error::Binding(_)) => return Ok(()),
            Err(e) => return Err(e),
        };
        let Some(ty) = &info.ty else { return Ok(()) };
        match ty.encoding {
            Encoding::Record | Encoding::Union | Encoding::Variants => {
                for field in info.fields {
                    if field.offset.is_none()
                        || field.ty.is_none()
                        || field.name.is_empty()
                        || field.name.contains(['.', '[', ']'])
                    {
                        continue;
                    }
                    path.push(Selector::Field(field.name));
                    self.visit(root, path, root_match)?;
                    path.pop();
                }
            }
            Encoding::Array => {
                if let Some(count @ 1..=64) = ty.count {
                    for i in 0..count {
                        path.push(Selector::Index(i as usize));
                        self.visit(root, path, root_match)?;
                        path.pop();
                    }
                }
            }
            _ if ty.memory_type().is_some()
                && !matches!(info.problem, Some(Problem::OutsideStorage)) =>
            {
                let full = root.full_path(path);
                let matches = |s: &str| {
                    if self.fold {
                        s.to_lowercase().contains(self.query)
                    } else {
                        s.contains(self.query)
                    }
                };
                if root_match
                    || matches(&info.display_path)
                    || matches(&full)
                    || matches(&scoped(root, &info.display_path))
                    || info.alternatives.iter().any(|a| matches(&a.name))
                {
                    if self.rows.len() >= 10_000 {
                        return Err(Error::Limit);
                    }
                    self.bytes = self
                        .bytes
                        .checked_sub(
                            info.alternatives
                                .iter()
                                .chain(info.guards.iter().map(|g| &g.variant))
                                .map(|a| a.name.len())
                                .chain([full.len(), info.display_path.len(), ty.name.len()])
                                .sum(),
                        )
                        .ok_or(Error::Limit)?;
                    self.rows.push(Member {
                        root,
                        path: path.clone(),
                        info,
                    });
                }
            }
            _ => {}
        }
        Ok(())
    }
}
