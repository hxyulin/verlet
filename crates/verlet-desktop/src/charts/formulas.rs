//! A workspace key belongs to a signal, independently of trace labels or placement.
use super::{Chart, ChartId, Charts, Side, SignalId, Source};
use indexmap::IndexMap;
use std::sync::Arc;
use verlet_core::{ClockSource, Descriptor};
use verlet_desktop::derived::Program;

pub struct Input {
    pub id: SignalId,
    pub descriptor: Descriptor,
    pub clock: ClockSource,
}

pub type Inputs = IndexMap<String, Input>;

#[derive(Clone, Debug)]
pub struct Definition {
    pub id: SignalId,
    pub key: String,
    pub expression: String,
}

pub struct Plan {
    pub program: Arc<Program>,
    definitions: Vec<Definition>,
    pub sources: IndexMap<String, Source>,
}

impl Plan {
    pub fn compile(inputs: &Inputs, definitions: Vec<Definition>) -> Result<Self, String> {
        let raw: Vec<_> = inputs
            .iter()
            .map(|(k, v)| (k.as_str(), &v.descriptor))
            .collect();
        let formulas: Vec<_> = definitions
            .iter()
            .map(|d| (d.key.as_str(), d.expression.as_str()))
            .collect();
        let program = Arc::new(Program::compile(&raw, &formulas).map_err(|e| e.to_string())?);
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

    fn groups(self) -> Vec<Arc<Group>> {
        let mut groups = IndexMap::new();
        for d in self.definitions {
            let input = &self.program.output(&d.key).unwrap().driver;
            let raw = self.sources[input].id;
            groups
                .entry(raw)
                .or_insert_with(|| Group {
                    raw,
                    input: input.clone(),
                    program: self.program.clone(),
                    outputs: vec![],
                })
                .outputs
                .push(d);
        }
        groups.into_values().map(Arc::new).collect()
    }
}

#[derive(Debug)]
pub(super) struct Group {
    pub raw: SignalId,
    pub input: String,
    pub outputs: Vec<Definition>,
    pub program: Arc<Program>,
}

impl Group {
    pub fn ids(&self) -> impl Iterator<Item = SignalId> + '_ {
        self.outputs.iter().map(|d| d.id)
    }
}
impl PartialEq for Group {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}
impl Eq for Group {}

impl Charts {
    fn group(&self, id: SignalId) -> Option<&Group> {
        self.layout
            .groups
            .iter()
            .find(|g| g.ids().any(|i| i == id))
            .map(AsRef::as_ref)
    }

    pub fn definitions(&self) -> impl Iterator<Item = &Definition> {
        self.layout.groups.iter().flat_map(|g| &g.outputs)
    }

    pub fn derived_ids(&self) -> impl Iterator<Item = SignalId> + '_ {
        self.definitions().map(|d| d.id)
    }

    pub fn derived_name(&self, id: SignalId) -> Option<&str> {
        self.definitions()
            .find(|d| d.id == id)
            .map(|d| d.key.as_str())
    }

    pub fn drivers(&self) -> impl Iterator<Item = (SignalId, &str)> {
        self.layout.groups.iter().map(|g| (g.raw, g.input.as_str()))
    }

    pub fn driver(&self, id: SignalId) -> Option<usize> {
        id.raw().or_else(|| self.group(id)?.raw.raw())
    }

    pub fn missing(&self, id: SignalId) -> Option<(&str, &str)> {
        let raw = self.group(id).map_or(id, |g| g.raw);
        let (key, why) = self.document.missing.get(&raw)?;
        Some((key, why))
    }

    pub fn source_for(&self, id: SignalId, mut raw: Source) -> Source {
        if let Some(group) = self.group(id) {
            raw.id = id;
            raw.unit = group
                .program
                .output(self.derived_name(id).unwrap())
                .unwrap()
                .unit
                .clone();
        }
        raw
    }

    pub fn next_formula(&self) -> SignalId {
        SignalId::Derived(self.next_derived)
    }

    pub fn restore_plan(&mut self, plan: Plan) {
        self.next_derived = plan.definitions.len();
        self.layout.groups = plan.groups();
    }

    // List transitive uses, including dependents that have no placement.
    pub fn uses(&self, id: SignalId) -> Vec<String> {
        let Some(group) = self.group(id) else {
            return vec![];
        };
        let mut keys = vec![self.derived_name(id).unwrap()];
        let mut affected = vec![id];
        loop {
            let n = keys.len();
            for d in &group.outputs {
                if !affected.contains(&d.id)
                    && group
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
        self.layout.groups = plan.groups();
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
        candidate.groups = plan.groups();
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
