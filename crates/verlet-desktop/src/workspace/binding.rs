use super::*;
use crate::reader::Pump;
use std::collections::HashSet;

pub enum Destination {
    Live(Workspace),
    Replay(Playback),
}

#[derive(Clone)]
pub struct Candidate {
    pub id: SignalId,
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
            Self::Live(w) => Run::Live(w.id),
            Self::Replay(p) => p.run,
        }
    }

    pub fn name(&self) -> String {
        match self {
            Self::Live(w) => format!("{} / {}", w.session.target().id, w.id),
            Self::Replay(p) => p.name.clone(),
        }
    }
    fn size(&self) -> usize {
        match self {
            Self::Live(w) => w.nodes.len(),
            Self::Replay(p) => p.tracks.len(),
        }
    }
    // Manual choices may change the field or acquisition settings. The value
    // type, unit and time domain must always match the existing chart.
    fn candidates(&self, s: &Request, manual: bool) -> Result<Vec<Candidate>, String> {
        let mut choices = vec![];
        let mut reason = "Field unavailable".to_string();
        let options = s.options()?;
        for i in 0..self.size() {
            let (mut actual, label, exact) = match self {
                Self::Live(w) => {
                    let node = &w.nodes[i];
                    let Some(sig) = &node.signal else { continue };
                    if !manual && sig.id.as_str() != s.capability {
                        continue;
                    }
                    let mut request = Request::new(
                        &sig.id,
                        &sig.descriptor,
                        sig.selection.iter().cloned(),
                        s.domain()?,
                        &options,
                    );
                    if !manual && request.select != s.select {
                        continue;
                    }
                    let bindings = w.session.bindings(&sig.id);
                    if manual {
                        if s.ty != request.ty || s.unit != request.unit {
                            continue;
                        }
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
                                id: SignalId::Raw(i),
                                label: format!("{} · {rate} Hz · {}", node.path, binding.id),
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
                        format!("{} · {} Hz · {}", node.path, s.rate_hz, route.id),
                        true,
                    )
                }
                Self::Replay(p) => {
                    let t = &p.tracks[i];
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
                id: SignalId::Raw(i),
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
        let mut candidates = self.candidates(s, false)?;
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
                        if used.insert(c.id) {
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

    pub fn alternatives(&self, i: usize) -> Vec<Candidate> {
        let mut choices = self
            .target
            .candidates(&self.loaded.file.signals[i], true)
            .unwrap_or_default();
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
        let mut doc = Document {
            dock: crate::docking::Panels::load(mode, &self.loaded.file.extensions),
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
                    watches.push((c.id.raw().expect("matched raw input"), spec.options()?));
                    c.id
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
                    color: COLORS
                        .iter()
                        .position(|c| *c == t.color)
                        .ok_or("Unknown color")?,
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
            });
        }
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
