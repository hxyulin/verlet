//! Saved values are portable. Only an explicit, tab-local review can create a write plan.
use crate::shell;
mod actions;
mod apply;
use apply::{Evidence, Progress};
pub use apply::{Purpose, Report, Review};
mod remote;
pub(super) use remote::Batches;
#[cfg(test)]
mod tests;

use super::*;
pub use actions::FileAction;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use verlet_inspect::sets::{Content, Source};
pub use verlet_inspect::sets::{Document, Entry, Field, MAX_ROWS};

#[derive(Default)]
pub struct Sets {
    /// Changes confined to the panel or its current review.
    pub revision: rxui::Value<u64>,
    /// Snapshot of the worker counter at the last wake.
    pub written: usize,
    pub show: bool,
    pub selecting: bool,
    pub selected: BTreeSet<String>,
    pub name: String,
    pub search: String,
    pub changed_only: bool,
    pub expanded: Option<String>,
    /// Shows the probe and build behind a review.
    pub details: bool,
    /// Review column widths that the user changed.
    pub widths: HashMap<String, f32>,
    pub baseline: Option<Document>,
    pub opened: Option<Document>,
    pub partial: Option<Observations>,
    pub comparison: Option<Observations>,
    pub message: Option<String>,
    pub review: Option<Review>,
    pub report: Option<Report>,
    pub results: bool,
    pub progress: Option<Arc<Progress>>,
    task: Option<rxui::Task>,
    dialog: Option<shell::DialogTask>,
}

impl Sets {
    pub fn changed(&self) {
        self.revision.update(|n| *n = n.wrapping_add(1));
    }

    pub fn busy(&self) -> bool {
        self.task.is_some() || self.dialog.is_some()
    }

    /// A review, its progress or its results take a window of their own.
    pub fn modal(&self) -> bool {
        self.review.is_some() || self.results || self.progress.is_some()
    }

    pub fn leave_review(&mut self) {
        self.results = false;
        self.review = None;
        self.message = None;
        self.changed_only = false;
        self.search.clear();
        self.expanded = None;
        self.details = false;
    }

    pub fn current(&self) -> Option<&Document> {
        self.opened.as_ref().or(self.baseline.as_ref())
    }

    pub fn choose(&mut self, opened: Option<Document>) {
        self.opened = opened;
        self.comparison = None;
        self.selecting = false;
        self.expanded = None;
        self.changed_only = false;
        self.search.clear();
        self.message = None;
    }

    fn captured(&mut self, result: Observations) {
        if result.errors.is_empty() {
            self.baseline = Some(result.doc);
            self.choose(None);
            self.partial = None;
            self.message = Some(format!(
                "Captured in {} ms",
                result.elapsed.unwrap_or_default().as_millis()
            ));
        } else {
            self.partial = Some(result);
        }
    }
}

pub struct Observations {
    pub doc: Document,
    pub elapsed: Option<Duration>,
    pub errors: BTreeMap<String, String>,
    outside: HashSet<String>,
    evidence: HashMap<String, Evidence>,
}

impl Observations {
    pub fn offline(doc: Document) -> Self {
        Self {
            doc,
            elapsed: None,
            errors: BTreeMap::new(),
            outside: HashSet::new(),
            evidence: HashMap::new(),
        }
    }
}

impl Spec {
    pub fn set_problem(&self) -> Option<&str> {
        if self.info.write_binding.as_deref() == Some("debug-ram") {
            Some("Direct RAM excluded")
        } else {
            self.info.read_only.as_deref()
        }
    }

    pub(super) fn observed(&self, value: &Value) -> Result<Entry, String> {
        let field = |name: Option<String>, d: &Descriptor, v: &Value| {
            let Type::Scalar(ty) = d.ty else {
                return Err("Unsupported field".to_owned());
            };
            if !d.accepts(v) || matches!(v, Value::F32(x) if !x.is_finite()) {
                return Err("Invalid observation".to_owned());
            }
            Ok(Field {
                name,
                ty,
                unit: d.unit.as_ref().map(ToString::to_string),
                value: v.clone(),
                limits: d.limits,
            })
        };
        let content = match (&self.descriptor.ty, value) {
            (Type::Record { fields, .. }, Value::Record(values))
                if fields.len() == values.len() =>
            {
                Content::Record {
                    fields: fields
                        .iter()
                        .map(|f| {
                            let v = values.get(&f.name).ok_or("Missing field")?;
                            field(Some(f.name.clone()), &f.value, v)
                        })
                        .collect::<Result<_, String>>()?,
                }
            }
            _ => Content::Scalar(field(None, &self.descriptor, value)?),
        };
        Ok(Entry {
            id: self.info.id.clone(),
            content,
        })
    }
}

async fn observe(
    session: &Session,
    elf_sha256: Option<String>,
    name: String,
    ids: &[String],
    proposals: Option<&Document>,
) -> Result<Observations, String> {
    if !(1..=MAX_ROWS).contains(&ids.len()) {
        return Err(format!("Choose 1 to {MAX_ROWS} parameters"));
    }
    let before = session.firmware_identity();
    if before.is_none() && session.firmware_status().is_some() {
        return Err(verlet_core::Error::IdentityUnavailable.to_string());
    }
    let source = Source {
        target: Some(session.target().id.to_string()),
        elf_sha256,
        build_id: before.map(|f| verlet_core::elf::hex(&f.build_id)),
    };
    let mut result = Observations::offline(Document {
        version: 1,
        name,
        source: Some(source),
        parameters: Vec::new(),
    });
    let specs = discover(session);
    let start = Instant::now();
    for id in ids {
        let Some(spec) = specs.iter().find(|s| &s.info.id == id) else {
            if proposals.is_none() {
                result.errors.insert(id.clone(), "Missing".into());
            }
            continue;
        };
        if let Some(reason) = spec.set_problem() {
            result
                .errors
                .insert(id.clone(), format!("Read only · {reason}"));
            continue;
        }
        match session.read_parameter(&spec.id).await {
            Err(e)
                if matches!(
                    e.code(),
                    "disconnected"
                        | "artifact_mismatch"
                        | "identity_unavailable"
                        | "stream_closed"
                        | "unknown_session"
                ) =>
            {
                return Err("Target disconnected during read".into());
            }
            Err(e) => {
                result.errors.insert(id.clone(), e.to_string());
            }
            Ok(snapshot) => {
                if snapshot.firmware_identity() != before {
                    return Err("Firmware restarted during read".into());
                }
                match spec.observed(snapshot.value()) {
                    Ok(entry) => {
                        if proposals
                            .and_then(|p| p.find(id))
                            .is_some_and(|p| !spec.descriptor.accepts_input(&p.value()))
                        {
                            result.outside.insert(id.clone());
                        }
                        if proposals.is_some() {
                            result.evidence.insert(
                                id.clone(),
                                Evidence {
                                    spec: spec.clone(),
                                    snapshot,
                                },
                            );
                        }
                        result.doc.parameters.push(entry);
                    }
                    Err(reason) => {
                        result.errors.insert(id.clone(), reason);
                    }
                }
            }
        }
    }
    if session.firmware_identity() != before {
        return Err("Firmware changed during read".into());
    }
    result.elapsed = Some(start.elapsed());
    Ok(result)
}

pub struct Diff<'a> {
    pub id: &'a str,
    pub saved: Option<&'a Entry>,
    pub other: Option<&'a Entry>,
    pub decision: Decision<'a>,
    pub bounds_changed: bool,
}

impl Diff<'_> {
    pub fn unchanged(&self) -> bool {
        self.decision == Decision::Unchanged && !self.bounds_changed
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decision<'a> {
    Uncompared,
    Unchanged,
    Changed,
    Missing,
    OnlyInComparison,
    Incompatible,
    UnitChanged,
    OutsideLimits,
    Unavailable(&'a str),
}

fn compare_entry(saved: &Entry, other: &Entry, outside: bool) -> (Decision<'static>, bool) {
    if saved.fields().len() != other.fields().len() {
        return (Decision::Incompatible, false);
    }
    let mut changed = false;
    let mut bounds = false;
    let mut units = false;
    for field in saved.fields() {
        let Some(other) = other
            .fields()
            .iter()
            .find(|f| f.name == field.name && f.ty == field.ty)
        else {
            return (Decision::Incompatible, false);
        };
        units |= field.unit != other.unit;
        bounds |= field.limits != other.limits;
        changed |= !field.value.identical(&other.value);
    }
    let decision = if units {
        Decision::UnitChanged
    } else if outside {
        Decision::OutsideLimits
    } else if changed {
        Decision::Changed
    } else {
        Decision::Unchanged
    };
    (decision, bounds)
}

pub trait Compare {
    fn compare<'a>(&'a self, comparison: Option<&'a Observations>) -> Vec<Diff<'a>>;
}
impl Compare for Document {
    fn compare<'a>(&'a self, comparison: Option<&'a Observations>) -> Vec<Diff<'a>> {
        let mut rows = Vec::new();
        for saved in &self.parameters {
            let id = saved.id.as_str();
            let other = comparison.and_then(|r| r.doc.find(id));
            let (decision, bounds_changed) = match (comparison, other) {
                (None, _) => (Decision::Uncompared, false),
                (Some(c), Some(_)) if c.errors.contains_key(id) => {
                    (Decision::Unavailable(&c.errors[id]), false)
                }
                (Some(c), Some(entry)) => compare_entry(saved, entry, c.outside.contains(id)),
                (Some(c), None) => (
                    c.errors
                        .get(id)
                        .map_or(Decision::Missing, |reason| Decision::Unavailable(reason)),
                    false,
                ),
            };
            rows.push(Diff {
                id,
                saved: Some(saved),
                other,
                decision,
                bounds_changed,
            });
        }
        if let Some(c) = comparison {
            for other in &c.doc.parameters {
                if self.find(&other.id).is_none() {
                    rows.push(Diff {
                        id: &other.id,
                        saved: None,
                        other: Some(other),
                        decision: Decision::OnlyInComparison,
                        bounds_changed: false,
                    });
                }
            }
        }
        rows
    }
}

fn save_as(doc: &Document, path: &Path) -> Result<(), String> {
    let text = toml::to_string(doc).map_err(|e| e.to_string())?;
    Document::parse(&text)?;
    crate::workspace::save_copy(path, &text)
}
