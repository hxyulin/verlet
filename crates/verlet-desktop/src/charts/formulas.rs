//! A workspace key belongs to a signal, independently of trace labels or placement.
use super::{Chart, ChartId, Charts, Side, SignalId, Source};
use indexmap::IndexMap;
use std::sync::Arc;
use verlet_core::{ClockSource, Descriptor};
use verlet_desktop::derived::{Alignment, Domain, Formula, Program, Run};

pub struct Input {
    pub run: Run,
    pub id: SignalId,
    pub descriptor: Descriptor,
    pub clock: ClockSource,
}

pub type Inputs = IndexMap<String, Input>;

#[derive(Clone, Debug)]
pub struct Sampling {
    pub driver: String,
    pub align: Vec<(String, Alignment)>,
}

#[derive(Clone, Debug)]
pub struct Definition {
    pub sampling: Option<Sampling>,
    pub id: SignalId,
    pub key: String,
    pub expression: String,
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub program: Arc<Program>,
    definitions: Vec<Definition>,
    pub sources: IndexMap<String, Source>,
}

impl Plan {
    pub fn compile(inputs: &Inputs, definitions: Vec<Definition>) -> Result<Self, String> {
        let raw: Vec<_> = inputs
            .iter()
            .map(|(key, input)| {
                (
                    key.as_str(),
                    &input.descriptor,
                    Domain {
                        run: input.run,
                        clock: input.clock,
                    },
                )
            })
            .collect();
        let policies: Vec<Vec<_>> = definitions
            .iter()
            .map(|d| {
                d.sampling
                    .iter()
                    .flat_map(|s| &s.align)
                    .map(|(key, policy)| (key.as_str(), *policy))
                    .collect()
            })
            .collect();
        let formulas: Vec<_> = definitions
            .iter()
            .zip(&policies)
            .map(|(d, policies)| {
                let f = Formula::new(&d.key, &d.expression);
                match &d.sampling {
                    Some(s) => f.on(&s.driver, policies),
                    None => f,
                }
            })
            .collect();
        let program = Program::compile_aligned(&raw, &formulas);
        let program = Arc::new(program.map_err(|e| e.to_string())?);
        let mut sources: IndexMap<_, _> = inputs
            .iter()
            .map(|(key, input)| {
                (
                    key.clone(),
                    Source {
                        id: input.id,
                        unit: input.descriptor.unit.clone(),
                        clock: input.clock,
                    },
                )
            })
            .collect();
        for d in &definitions {
            let output = program.output(&d.key).expect("compiled definition");
            sources.insert(
                d.key.clone(),
                Source {
                    id: d.id,
                    clock: inputs[&output.driver].clock,
                    unit: output.unit.clone(),
                },
            );
        }
        Ok(Self {
            program,
            definitions,
            sources,
        })
    }

    // Propagate a shared edit to every placement, including indirect users.
    // Keep axis assignments and reject edits that would mix units or clocks.
    fn update_chart(&self, chart: &mut Chart) -> Result<(), String> {
        let mut clock = None;
        for trace in &mut chart.traces {
            let s = self
                .sources
                .values()
                .find(|s| s.id == trace.signal)
                .ok_or("Input no longer available")?;
            if clock.replace(s.clock).is_some_and(|prev| prev != s.clock) {
                return Err(format!("Different clocks on {}", chart.name()));
            }
            chart.clock = s.clock;
            trace.unit = s.unit.clone();
        }
        for side in [Side::Left, Side::Right] {
            let mut axis = chart.traces.iter().filter(|t| t.side == side);
            if let Some(first) = axis.next()
                && axis.any(|t| t.unit.is_none() || t.unit != first.unit)
            {
                return Err(format!(
                    "Incompatible units on {}. Move the trace to its own chart first.",
                    chart.name()
                ));
            }
        }
        Ok(())
    }

    pub(super) fn inputs_for(&self, key: &str) -> impl Iterator<Item = (&str, SignalId)> {
        self.program
            .output(key)
            .unwrap()
            .inputs
            .iter()
            .map(|name| (name.as_str(), self.sources[name].id))
    }

    // Keep only the sources referenced by this graph in the undo history.
    fn into_layout(mut self) -> Option<Arc<Self>> {
        if self.definitions.is_empty() {
            return None;
        }
        let mut used = std::collections::HashSet::new();
        for d in &self.definitions {
            used.insert(d.id);
            used.extend(self.inputs_for(&d.key).map(|(_, id)| id));
        }
        self.sources.retain(|_, s| used.contains(&s.id));
        Some(Arc::new(self))
    }

    pub(super) fn without(&self, raw: SignalId, removed: &mut Vec<SignalId>) -> Option<Arc<Self>> {
        let mut next = self.clone();
        next.definitions.retain(|d| {
            if self.inputs_for(&d.key).any(|(_, id)| id == raw) {
                removed.push(d.id);
                false
            } else {
                true
            }
        });
        next.into_layout()
    }
}

impl PartialEq for Plan {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.program, &other.program)
            && self
                .definitions
                .iter()
                .map(|d| d.id)
                .eq(other.definitions.iter().map(|d| d.id))
    }
}
impl Eq for Plan {}

impl Charts {
    pub fn definitions(&self) -> impl Iterator<Item = &Definition> {
        self.layout.plan.iter().flat_map(|plan| &plan.definitions)
    }

    pub fn derived_ids(&self) -> impl Iterator<Item = SignalId> + '_ {
        self.definitions().map(|d| d.id)
    }

    pub fn derived_name(&self, id: SignalId) -> Option<&str> {
        self.definitions()
            .find(|d| d.id == id)
            .map(|d| d.key.as_str())
    }

    // An operand that names another formula runs on that result's timeline.
    // Its transitive secondaries keep their own matching policies.
    pub fn timelines(&self, inputs: &Inputs, expression: &str) -> Result<Vec<String>, String> {
        let mut timelines = Vec::new();
        for key in verlet_desktop::derived::references(expression)? {
            let raw = if inputs.contains_key(&key) {
                key
            } else if let Some(output) = self
                .layout
                .plan
                .as_ref()
                .and_then(|p| p.program.output(&key))
            {
                output.driver.clone()
            } else {
                continue; // Compilation reports unknown keys and cycles.
            };
            if !timelines.contains(&raw) {
                timelines.push(raw);
            }
        }
        Ok(timelines)
    }

    pub fn dependencies(&self) -> impl Iterator<Item = (SignalId, &str)> {
        let mut seen = std::collections::HashSet::new();
        self.layout
            .plan
            .iter()
            .flat_map(|plan| {
                plan.definitions
                    .iter()
                    .flat_map(|d| plan.inputs_for(&d.key))
            })
            .filter_map(move |(key, id)| seen.insert(id).then_some((id, key)))
    }

    pub fn depends_on(&self, id: SignalId, raw: SignalId) -> bool {
        id == raw
            || self.derived_name(id).is_some_and(|key| {
                self.layout
                    .plan
                    .as_ref()
                    .unwrap()
                    .inputs_for(key)
                    .any(|(_, input)| input == raw)
            })
    }

    pub fn driver(&self, id: SignalId) -> Option<usize> {
        id.raw().or_else(|| {
            let plan = self.layout.plan.as_ref()?;
            let output = plan.program.output(self.derived_name(id)?)?;
            plan.sources[&output.driver].id.raw()
        })
    }

    pub fn missing(&self, id: SignalId) -> Option<(&str, &str)> {
        let missing = &self.document.missing;
        let (key, why) = match self.derived_name(id) {
            Some(key) => self
                .layout
                .plan
                .as_ref()?
                .inputs_for(key)
                .find_map(|(_, raw)| missing.get(&raw))?,
            None => missing.get(&id)?,
        };
        Some((key, why))
    }

    pub fn source_for(&self, id: SignalId, mut raw: Source) -> Source {
        if let Some(key) = self.derived_name(id) {
            raw.id = id;
            raw.unit = self.layout.plan.as_ref().unwrap().sources[key].unit.clone();
        }
        raw
    }

    pub fn next_formula(&self) -> SignalId {
        SignalId::Derived(self.next_derived)
    }

    pub fn restore_plan(&mut self, plan: Plan) {
        self.next_derived = plan.definitions.len();
        self.replace_plan(plan);
    }

    pub fn replace_plan(&mut self, plan: Plan) {
        self.invalidate();
        self.layout.plan = plan.into_layout();
    }

    // List transitive uses, including dependents that have no placement.
    pub fn uses(&self, id: SignalId) -> Vec<String> {
        let Some(key) = self.derived_name(id) else {
            return vec![];
        };
        let plan = self.layout.plan.as_ref().unwrap();
        let mut keys = vec![key];
        let mut affected = vec![id];
        loop {
            let n = keys.len();
            for d in self.definitions() {
                if !affected.contains(&d.id)
                    && plan
                        .program
                        .output(&d.key)
                        .unwrap()
                        .references
                        .iter()
                        .any(|k| keys.contains(&k.as_str()))
                {
                    keys.push(&d.key);
                    affected.push(d.id);
                }
            }
            if keys.len() == n {
                break;
            }
        }
        let mut uses: Vec<_> = keys.into_iter().skip(1).map(str::to_owned).collect();
        uses.extend(
            self.list()
                .iter()
                .filter(|c| c.traces.iter().any(|t| affected.contains(&t.signal)))
                .map(|c| c.name()),
        );
        uses
    }

    pub fn propose(&self, inputs: &Inputs, draft: Definition) -> Result<Plan, String> {
        let mut definitions: Vec<_> = self.definitions().cloned().collect();
        if let Some(old) = definitions.iter_mut().find(|d| d.id == draft.id) {
            *old = draft;
        } else {
            definitions.push(draft);
        }
        Plan::compile(inputs, definitions)
    }

    pub fn delete_formula(&mut self, inputs: &Inputs, id: SignalId) -> Result<(), String> {
        let uses = self.uses(id);
        if !uses.is_empty() {
            return Err(format!("Used by {}", uses.join(", ")));
        }
        let definitions = self.definitions().filter(|d| d.id != id).cloned().collect();
        let plan = Plan::compile(inputs, definitions)?;
        let before = self.layout.clone();
        self.layout.plan = plan.into_layout();
        self.finish_edit(before, Ok(()))
    }

    pub fn apply_formula(
        &mut self,
        plan: Plan,
        key: &str,
        to: Option<ChartId>,
    ) -> Result<(), String> {
        let source = plan.sources[key].clone();
        let new = source.id == self.next_formula();
        let mut candidate = self.layout.clone();
        if !new {
            for chart in &mut candidate.charts {
                plan.update_chart(chart)?;
            }
        }
        candidate.plan = plan.into_layout();
        let before = std::mem::replace(&mut self.layout, candidate);
        let result = if new {
            self.place(source, None, to)
        } else {
            Ok(())
        };
        self.finish_edit(before, result)?;
        if new {
            self.next_derived += 1;
        }
        Ok(())
    }
}
