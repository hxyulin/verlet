//! The versioned, portable subset. No session, tree or stream indices cross this boundary.
use super::*;
use crate::charts::{Sampling, TraceColor};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use verlet_core::{BindingId, CapabilityId, Descriptor, MAX_RATE_HZ, ScalarType, Selector, Unit};
use verlet_desktop::derived::Alignment;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct File {
    pub version: u32,
    pub name: String,
    pub sources: IndexMap<String, Origin>,
    #[serde(default)]
    pub signals: IndexMap<String, Request>,
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub derived: IndexMap<String, Formula>,
    pub time_groups: IndexMap<String, TimeGroup>,
    #[serde(default)]
    pub charts: Vec<Panel>,
    #[serde(default, skip_serializing_if = "toml::Table::is_empty")]
    pub extensions: toml::Table,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Formula {
    pub expression: String,
    pub driver: Option<String>,
    align: Option<IndexMap<String, Policy>>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "mode", rename_all = "lowercase", deny_unknown_fields)]
enum Policy {
    Exact {},
    Previous { max_age_us: u64 },
}

impl From<&Definition> for Formula {
    fn from(d: &Definition) -> Self {
        let sampling = d.sampling.as_ref();
        let align = sampling.filter(|s| !s.align.is_empty()).map(|s| {
            s.align
                .iter()
                .map(|(key, policy)| {
                    let policy = match *policy {
                        Alignment::Exact => Policy::Exact {},
                        Alignment::Previous { max_age_us } => Policy::Previous { max_age_us },
                    };
                    (key.clone(), policy)
                })
                .collect()
        });
        Self {
            expression: d.expression.clone(),
            driver: sampling.map(|s| s.driver.clone()),
            align,
        }
    }
}

impl Formula {
    fn sampling(&self) -> Option<Sampling> {
        let driver = self.driver.clone()?;
        let align = self
            .align
            .iter()
            .flatten()
            .map(|(key, policy)| {
                let policy = match *policy {
                    Policy::Exact {} => Alignment::Exact,
                    Policy::Previous { max_age_us } => Alignment::Previous { max_age_us },
                };
                (key.clone(), policy)
            })
            .collect();
        Some(Sampling { driver, align })
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Origin {
    pub target: Option<String>,
    pub recording: Option<String>,
    pub start_ns: Option<u64>,
    pub hardware: Option<bench::Hardware>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TimeGroup {
    pub span_us: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub source: String,
    pub capability: String,
    #[serde(default)]
    pub select: Vec<Step>,
    #[serde(rename = "type")]
    pub ty: String,
    pub unit: Option<String>,
    pub clock: String,
    pub rate_hz: u32,
    pub binding: Option<String>,
    pub memory: Option<crate::hardware::Memory>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Step {
    Field(String),
    Index(usize),
}

impl From<&Selector> for Step {
    fn from(s: &Selector) -> Self {
        match s {
            Selector::Field(f) => Self::Field(f.clone()),
            Selector::Index(i) => Self::Index(*i),
        }
    }
}

impl From<&Step> for Selector {
    fn from(s: &Step) -> Self {
        match s {
            Step::Field(f) => Self::Field(f.clone()),
            Step::Index(i) => Self::Index(*i),
        }
    }
}

impl Request {
    pub fn new(
        id: &CapabilityId,
        desc: &Descriptor,
        selection: impl Iterator<Item = Selector>,
        clock: ClockSource,
        options: &WatchOptions,
    ) -> Self {
        Self {
            source: String::new(),
            memory: None,
            capability: id.to_string(),
            select: selection.map(|s| Step::from(&s)).collect(),
            ty: desc.ty.to_string(),
            unit: desc.unit.as_ref().map(ToString::to_string),
            clock: clock.to_string(),
            rate_hz: options.rate_hz,
            binding: options.binding.as_ref().map(ToString::to_string),
        }
    }
    pub fn domain(&self) -> Result<ClockSource, String> {
        self.clock
            .parse()
            .map_err(|_| "expected host or target clock".into())
    }
    pub fn options(&self) -> Result<WatchOptions, String> {
        Ok(WatchOptions {
            rate_hz: self.rate_hz,
            binding: self
                .binding
                .as_deref()
                .map(str::parse::<BindingId>)
                .transpose()
                .map_err(|e| e.to_string())?,
            clock: Some(self.domain()?),
        })
    }
    pub fn descriptor(&self) -> Result<Descriptor, String> {
        let mut desc = Descriptor::scalar(match self.ty.as_str() {
            "bool" => ScalarType::Bool,
            "u8" => ScalarType::U8,
            "u16" => ScalarType::U16,
            "u32" => ScalarType::U32,
            "u64" => ScalarType::U64,
            "i8" => ScalarType::I8,
            "i16" => ScalarType::I16,
            "i32" => ScalarType::I32,
            "f32" => ScalarType::F32,
            _ => return Err("unknown scalar type".into()),
        });
        desc.unit = self
            .unit
            .as_deref()
            .map(str::parse::<Unit>)
            .transpose()
            .map_err(|e| e.to_string())?;
        Ok(desc)
    }
    pub(super) fn validate(&self) -> Result<(), String> {
        self.capability
            .parse::<CapabilityId>()
            .map_err(|e| e.to_string())?;
        self.options()?;
        self.descriptor()?;
        if !(1..=MAX_RATE_HZ).contains(&self.rate_hz) {
            return Err("invalid rate_hz".into());
        }
        if self
            .select
            .iter()
            .any(|s| matches!(s,Step::Field(f) if f.trim().is_empty()))
        {
            return Err("empty field selector".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Panel {
    pub id: String,
    #[serde(default)]
    pub title: String,
    pub time_group: String,
    pub height: u8,
    pub left: Axis,
    pub right: Option<Axis>,
    pub traces: Vec<Placement>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub measurements: Vec<Pins>,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Pins {
    pub signal: String,
    pub metrics: Vec<crate::measure::Metric>,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Axis {
    pub unit: Option<String>,
    pub range: String,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    pub signal: String,
    #[serde(default)]
    pub label: String,
    pub axis: Side,
    /// A palette name or a CSS color. Saving writes the name or `#rrggbb`.
    pub color: String,
    #[serde(default = "yes")]
    pub visible: bool,
}
fn yes() -> bool {
    true
}

impl File {
    pub fn parse(text: &str) -> Result<Self, String> {
        let file: Self = toml::from_str(text).map_err(|e: toml::de::Error| e.to_string())?;
        file.validate()?;
        Ok(file)
    }
    pub fn plan(
        &self,
        run: Run,
        mut binding: impl FnMut(usize, &str) -> SignalId,
    ) -> Result<Plan, String> {
        let mut inputs = Inputs::new();
        for (i, (key, s)) in self.signals.iter().enumerate() {
            inputs.insert(
                key.clone(),
                Input {
                    run,
                    id: binding(i, key),
                    descriptor: s.descriptor()?,
                    clock: s.domain()?,
                },
            );
        }
        let definitions = self
            .derived
            .iter()
            .enumerate()
            .map(|(i, (key, d))| Definition {
                sampling: d.sampling(),
                id: SignalId::Derived(i),
                key: key.clone(),
                expression: d.expression.clone(),
            })
            .collect();
        Plan::compile(&inputs, definitions)
    }
    pub fn validate(&self) -> Result<(), String> {
        if !matches!(self.version, 1..=4) {
            return Err(format!("Unsupported workspace version {}", self.version));
        }
        if self.version == 1 && !self.derived.is_empty() {
            return Err("Derived signals require workspace version 2".into());
        }
        for (key, formula) in &self.derived {
            if self.version < 3 && (formula.driver.is_some() || formula.align.is_some()) {
                return Err(format!(
                    "derived.{key} needs workspace version 3 for alignment"
                ));
            }
            if formula.align.is_some() && formula.driver.is_none() {
                return Err(format!("derived.{key} needs a driver for alignment"));
            }
        }
        if self.sources.len() != 1 || self.time_groups.len() != 1 {
            return Err("A workspace needs one source and one time group".into());
        }
        bench::validate(self)?;
        if self.name.trim().is_empty()
            || self
                .sources
                .keys()
                .chain(self.time_groups.keys())
                .chain(self.signals.keys())
                .any(|s| s.trim().is_empty())
        {
            return Err("Empty workspace name or identifier".into());
        }
        if !(100_000..=10_000_000).contains(&self.time_groups[0].span_us) {
            return Err("time_groups span_us must be 100000 through 10000000".into());
        }
        if self.signals.len() > 64
            || self.charts.len() > 32
            || self.charts.iter().map(|c| c.traces.len()).sum::<usize>() > 64
        {
            return Err("Workspace exceeds 32 charts, 64 signals or 64 traces".into());
        }
        for (name, s) in &self.signals {
            if !self.sources.contains_key(&s.source) {
                return Err(format!(
                    "signals.{name} references unknown source {}",
                    s.source
                ));
            }
            s.validate().map_err(|e| format!("signals.{name}: {e}"))?;
        }
        // All requests belong to one source. Capture zero is reserved for
        // validation only. Restore compiles against the selected run.
        let plan = self.plan(Run::Recording(0), |i, _| SignalId::Raw(i))?;
        let mut ids = HashSet::new();
        let mut visible = HashSet::new();
        for (i, c) in self.charts.iter().enumerate() {
            let at = format!("charts[{i}] ({})", c.id);
            if c.id.trim().is_empty() || !ids.insert(&c.id) {
                return Err(format!("{at}: duplicate or empty chart ID"));
            }
            if !self.time_groups.contains_key(&c.time_group) || !(1..=4).contains(&c.height) {
                return Err(format!("{at}: invalid time group or height"));
            }
            let mut seen = HashSet::new();
            let mut clock = None;
            for (j, t) in c.traces.iter().enumerate() {
                let at = format!("{at}.traces[{j}]");
                let s = plan
                    .sources
                    .get(&t.signal)
                    .ok_or_else(|| format!("{at}: unknown signal {}", t.signal))?;
                if !seen.insert(&t.signal) {
                    return Err(format!("{at}: duplicate signal"));
                }
                if let Err(error) = t.color.parse::<TraceColor>() {
                    return Err(format!("{at}: color {:?}: {error}", t.color));
                }
                if clock.replace(s.clock).is_some_and(|prev| prev != s.clock) {
                    return Err(format!("{at}: mixed clock domains"));
                }
                let axis = match t.axis {
                    Side::Left => Some(&c.left),
                    Side::Right => c.right.as_ref(),
                };
                if axis.is_none_or(|a| {
                    a.unit != s.unit.as_ref().map(ToString::to_string) || a.range != "auto"
                }) {
                    return Err(format!(
                        "{at}: missing axis, unit mismatch or unsupported range"
                    ));
                }
                if t.visible {
                    visible.insert(&t.signal);
                }
            }
            let mut pinned = HashSet::new();
            for (j, pin) in c.measurements.iter().enumerate() {
                if !seen.contains(&pin.signal)
                    || !pinned.insert(&pin.signal)
                    || pin.metrics.is_empty()
                    || pin
                        .metrics
                        .iter()
                        .enumerate()
                        .any(|(k, m)| pin.metrics[..k].contains(m))
                {
                    return Err(format!(
                        "{at}.measurements[{j}]: expected one list of unique metrics for an existing trace"
                    ));
                }
            }
            for side in [Side::Left, Side::Right] {
                let count = c.traces.iter().filter(|t| t.axis == side).count();
                let axis = if side == Side::Left {
                    Some(&c.left)
                } else {
                    c.right.as_ref()
                };
                if axis.is_some_and(|a| count == 0 || (count > 1 && a.unit.is_none())) {
                    return Err(format!("{at}: empty axis or shared unknown unit"));
                }
            }
        }
        if visible.len() > MAX_ROWS {
            return Err("More than 32 visible signals".into());
        }
        Ok(())
    }
}
