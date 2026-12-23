use super::*;
use crate::reader::Pump;
use std::collections::HashSet;
use verlet_core::{Selector, tree::NodeRef};

pub enum Destination {
    Live(Workspace),
    Replay(Playback),
}

/// Where a workspace input comes from. A live field has no slot until
/// the workspace is restored.
#[derive(Clone, PartialEq, Eq, Hash)]
pub enum Field {
    Live(NodeRef),
    Replay(usize),
}

#[cfg(test)]
impl Field {
    /// The track of a recording.
    pub fn raw(&self) -> Option<usize> {
        match self {
            Self::Replay(i) => Some(*i),
            Self::Live(_) => None,
        }
    }
}

/// Manual choices listed for one input of a live tab.
const ALTERNATIVES: usize = 256;

#[derive(Clone)]
pub struct Candidate {
    pub id: Field,
    pub label: String,
    request: Request,
    exact: bool,
}

pub struct Match {
    pub affected: Vec<String>,
    pub choice: Result<Candidate, String>,
}

pub struct Preview {
    pub loaded: Loaded,
    pub target: Destination,
    pub matches: Vec<Match>,
}

impl Destination {
    fn run(&self) -> Run {
        match self {
            Self::Live(w) => w.id.run(),
            Self::Replay(p) => p.run,
        }
    }

    pub fn name(&self) -> String {
        match self {
            Self::Live(w) => format!("{} / {}", w.session.target().id, w.id),
            Self::Replay(p) => p.name.clone(),
        }
    }
    // Manual choices may change the field or acquisition settings. The value
    // type, unit and time domain must always match the existing chart.
    fn candidates(&self, s: &Request, search: Option<&str>) -> Result<Vec<Candidate>, String> {
        let manual = search.is_some();
        let mut choices = vec![];
        let mut reason = "Field unavailable".to_string();
        let options = s.options()?;
        let fields = match self {
            // The saved ID and selectors name the field. No row has to be
            // open, and no other field is considered.
            Self::Live(_) if !manual => s
                .capability
                .parse()
                .ok()
                .map(|capability| {
                    Field::Live(NodeRef::Value {
                        capability,
                        select: s.select.iter().map(Selector::from).collect(),
                    })
                })
                .into_iter()
                .collect(),
            Self::Live(w) => {
                let fits = |d: &verlet_core::Descriptor| {
                    d.ty.to_string() == s.ty && d.unit.as_ref().map(ToString::to_string) == s.unit
                };
                let found = w.subscriptions(
                    search.unwrap_or_default(),
                    0,
                    ALTERNATIVES,
                    Some(s.domain()?),
                    fits,
                );
                found.into_iter().map(Field::Live).collect()
            }
            Self::Replay(p) => (0..p.tracks.len()).map(Field::Replay).collect::<Vec<_>>(),
        };
        for field in fields {
            let (mut actual, label, exact) = match (self, &field) {
                (Self::Live(w), Field::Live(at)) => {
                    let Some(node) = w.signal_at(at) else {
                        continue;
                    };
                    let sig = node.signal.as_ref().expect("resolved scalar");
                    let mut request = Request::new(
                        &sig.id,
                        &sig.descriptor,
                        sig.selection.iter().cloned(),
                        s.domain()?,
                        &options,
                    );
                    let bindings = w.tree_index().bindings(&sig.id);
                    let path = if w.signals_at(&node.path).len() > 1 {
                        format!("{} · {}", node.path, sig.id)
                    } else {
                        node.path
                    };
                    if manual {
                        for binding in bindings {
                            let Some(spec) = binding.subscription else {
                                continue;
                            };
                            let rate = options.rate_hz.min(spec.max_rate_hz);
                            let opt = WatchOptions::new(rate)
                                .clock(s.domain()?)
                                .binding(binding.id.clone());
                            if opt.resolve(&sig.id, bindings).is_err() {
                                continue;
                            }
                            request.binding = Some(binding.id.to_string());
                            request.rate_hz = rate;
                            request.source = s.source.clone();
                            choices.push(Candidate {
                                id: field.clone(),
                                label: format!("{path} · {rate} Hz · {}", binding.id),
                                request: request.clone(),
                                exact: true,
                            });
                        }
                        continue;
                    }
                    let route = match options.resolve(&sig.id, bindings) {
                        Ok(b) => b,
                        Err(e) => {
                            reason = e.to_string();
                            continue;
                        }
                    };
                    request.binding = Some(route.id.to_string());
                    (
                        request,
                        format!("{path} · {} Hz · {}", s.rate_hz, route.id),
                        true,
                    )
                }
                (Self::Replay(p), Field::Replay(i)) => {
                    let t = &p.tracks[*i];
                    let stream = &p.recording.streams()[t.stream];
                    if !manual && stream.id.as_str() != s.capability {
                        continue;
                    }
                    let request = p.request(t);
                    if !manual && request.select != s.select {
                        continue;
                    }
                    (
                        request,
                        format!(
                            "{} · {} Hz · {} · stream {}",
                            t.name,
                            stream.rate_hz,
                            stream.binding,
                            t.stream + 1
                        ),
                        t.selection.is_empty(),
                    )
                }
                _ => continue,
            };
            if s.ty != actual.ty || s.unit != actual.unit || s.clock != actual.clock {
                reason = format!(
                    "Found {} {} on {} clock",
                    actual.ty,
                    actual.unit.as_deref().unwrap_or(""),
                    actual.clock
                );
                continue;
            }
            if !manual
                && (s.rate_hz != actual.rate_hz
                    || s.binding.is_some() && s.binding != actual.binding)
            {
                reason = format!("Different rate or binding · {label}");
                continue;
            }
            actual.source = s.source.clone();
            if !manual || s.memory.is_some() {
                actual = s.clone();
            }
            choices.push(Candidate {
                id: field,
                label,
                request: actual,
                exact,
            });
        }
        if choices.is_empty() {
            return Err(reason);
        }
        Ok(choices)
    }
    fn resolve(&self, s: &Request) -> Result<Candidate, String> {
        let mut candidates = self.candidates(s, None)?;
        if candidates.iter().any(|c| c.exact) {
            candidates.retain(|c| c.exact);
        }
        if candidates.len() != 1 {
            return Err(format!("{} matching streams", candidates.len()));
        }
        Ok(candidates.remove(0))
    }
}

impl Preview {
    pub fn new(loaded: Loaded, target: Destination) -> Result<Self, String> {
        if loaded.file.sources[0].hardware.is_some() && matches!(target, Destination::Live(_)) {
            return Err("Review the physical declarations before connecting".into());
        }
        Self::matching(loaded, target, &[])
    }

    pub(super) fn matching(
        loaded: Loaded,
        target: Destination,
        skipped: &[Option<String>],
    ) -> Result<Self, String> {
        let plan = loaded.file.plan(target.run(), |i, _| SignalId::Raw(i))?;
        let mut used = HashSet::new();
        let matches = loaded
            .file
            .signals
            .iter()
            .enumerate()
            .map(|(i, (name, s))| {
                let choice = if let Some(Some(reason)) = skipped.get(i) {
                    Err(reason.clone())
                } else {
                    target.resolve(s).and_then(|c| {
                        if used.insert(c.id.clone()) {
                            Ok(c)
                        } else {
                            Err("Field already bound".into())
                        }
                    })
                };
                let affected = loaded
                    .file
                    .derived
                    .keys()
                    .filter(|key| {
                        plan.program
                            .output(key)
                            .is_some_and(|out| out.inputs.contains(name))
                    })
                    .cloned()
                    .collect();
                Match { choice, affected }
            })
            .collect();
        Ok(Self {
            loaded,
            target,
            matches,
        })
    }

    pub fn alternatives(&self, i: usize, query: &str) -> Vec<Candidate> {
        let mut choices = self
            .target
            .candidates(&self.loaded.file.signals[i], Some(query))
            .unwrap_or_default();
        if matches!(self.target, Destination::Replay(_)) {
            choices.retain(|c| c.label.to_lowercase().contains(query));
        }
        choices.retain(|c| {
            !self
                .matches
                .iter()
                .enumerate()
                .any(|(j, m)| j != i && m.choice.as_ref().is_ok_and(|v| v.id == c.id))
        });
        choices
    }

    pub fn restore(&mut self, pump: &Pump, remaining: usize) -> Result<(), String> {
        let count = self.matches.iter().filter(|m| m.choice.is_ok()).count();
        if matches!(self.target, Destination::Live(_)) && count > remaining {
            return Err(format!("Need {count} watches, {remaining} available"));
        }
        let mode = match self.target {
            Destination::Live(_) => crate::docking::Mode::Live,
            Destination::Replay(_) => crate::docking::Mode::Replay,
        };
        let mut dock = crate::docking::Panels::load(mode, &self.loaded.file.extensions);
        if let Destination::Replay(p) = &self.target {
            dock.set_tuning(p.has_writes());
        }
        let mut doc = Document {
            dock,
            ..Document::default()
        };
        let mut signals = HashMap::new();
        let mut loaded = self.loaded.clone();
        let mut watches = vec![];
        for (i, ((name, spec), m)) in loaded
            .file
            .signals
            .iter_mut()
            .zip(&self.matches)
            .enumerate()
        {
            let id = match &m.choice {
                Ok(c) => {
                    *spec = c.request.clone();
                    // The chosen field gets its slot here, whether or not
                    // the browser ever listed it.
                    let raw = match (&c.id, &mut self.target) {
                        (Field::Live(at), Destination::Live(w)) => {
                            let raw = w.ensure_signal(at).ok_or("Field unavailable")?;
                            watches.push((raw, spec.options()?));
                            raw
                        }
                        (Field::Replay(track), _) => *track,
                        (Field::Live(_), Destination::Replay(_)) => {
                            return Err("Field unavailable".into());
                        }
                    };
                    SignalId::Raw(raw)
                }
                Err(reason) => {
                    let id = SignalId::Missing(i);
                    doc.missing.insert(id, (name.clone(), reason.clone()));
                    id
                }
            };
            doc.names.insert(id, name.clone());
            signals.insert(name.clone(), id);
        }
        let plan = loaded
            .file
            .plan(self.target.run(), |_, name| signals[name])?;
        let mut list = vec![];
        for (i, panel) in loaded.file.charts.iter().enumerate() {
            let id = ChartId(i + 1);
            doc.panels.insert(id, panel.id.clone());
            let mut traces = vec![];
            for t in &panel.traces {
                let s = &plan.sources[&t.signal];
                traces.push(Trace {
                    signal: s.id,
                    unit: s.unit.clone(),
                    side: t.axis,
                    color: t.color.parse()?,
                    label: t.label.clone(),
                    hidden: !t.visible,
                    pins: panel
                        .measurements
                        .iter()
                        .find(|m| m.signal == t.signal)
                        .map(|m| m.metrics.clone())
                        .unwrap_or_default(),
                });
            }
            let clock = plan.sources[&panel.traces[0].signal].clock;
            list.push(Chart {
                id,
                title: panel.title.clone(),
                clock,
                traces,
                solo: None,
                height: panel.height,
                weight: u16::from(panel.height) * verlet_ui::layout::rows::UNIT,
                beside: None,
            });
        }
        let ids: Vec<_> = loaded.file.charts.iter().map(|p| p.id.as_str()).collect();
        rows::load(&ids, &mut list, &loaded.file.extensions);
        let span = loaded.file.time_groups[0].span_us;
        doc.loaded = Some(loaded);
        let mut charts = Charts::restore(list, doc)?;
        charts.restore_plan(plan);
        match &mut self.target {
            Destination::Live(w) => {
                for (node, options) in watches {
                    if let Err(e) = w.watch(node, options, false, pump) {
                        w.rows.clear();
                        return Err(e);
                    }
                }
                w.charts = charts;
                w.span = span;
            }
            Destination::Replay(p) => {
                p.charts = charts;
                p.span = span;
            }
        }
        Ok(())
    }
}
