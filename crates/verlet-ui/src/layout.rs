//! Which traces each chart of a tab shows, and the edits that change it.
//! Raw signals address the host's discovery tree or file catalog. A layout
//! holds no readers or samples, so a host can keep old ones for undo.
pub mod rows;
pub mod trace;
pub mod view;

pub use rows::Edge;

use crate::{
    Side,
    color::{Kind as ColorKind, NAMES as COLOR_NAMES, TraceColor},
    measure::Metric,
};
use std::collections::HashSet;
use verlet_core::{ClockSource, Unit};

/// Most charts in one layout.
pub const MAX_CHARTS: usize = 32;
/// Most traces in one layout, shown or hidden.
pub const MAX_TRACES: usize = 64;
/// Most distinct signals that one layout shows at once.
pub const MAX_VISIBLE: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SignalId {
    Raw(usize),
    Derived(usize),
    Missing(usize),
}

impl SignalId {
    pub fn raw(self) -> Option<usize> {
        if let Self::Raw(i) = self {
            Some(i)
        } else {
            None
        }
    }

    fn color(self) -> TraceColor {
        match self {
            Self::Raw(i) | Self::Derived(i) | Self::Missing(i) => TraceColor::palette(i),
        }
    }
}

impl std::fmt::Display for SignalId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Raw(i) => i.fmt(f),
            Self::Derived(i) => write!(f, "d{i}"),
            Self::Missing(i) => write!(f, "m{i}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ChartId(pub usize);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub id: SignalId,
    pub clock: ClockSource,
    pub unit: Option<Unit>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trace {
    pub signal: SignalId,
    pub unit: Option<Unit>,
    pub side: Side,
    pub color: TraceColor,
    pub label: String,
    pub hidden: bool,
    pub pins: Vec<Metric>,
}

impl Trace {
    fn new(source: Source, original: Option<Trace>, side: Side) -> Self {
        let (color, label, pins) = original
            .map(|t| (t.color, t.label, t.pins))
            .unwrap_or_else(|| (source.id.color(), String::new(), vec![]));
        Self {
            signal: source.id,
            unit: source.unit,
            side,
            color,
            label,
            hidden: false,
            pins,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chart {
    pub id: ChartId,
    pub title: String,
    pub clock: ClockSource,
    pub traces: Vec<Trace>,
    pub solo: Option<SignalId>,
    /// Row height in four coarse steps. It follows `weight`.
    pub height: u8,
    /// Row height relative to the other rows, in thousandths.
    pub weight: u16,
    /// This chart is right of the one before it. The value is that chart's
    /// share of the row width, in thousandths.
    pub beside: Option<u16>,
}

impl Chart {
    pub fn name(&self) -> String {
        if self.title.is_empty() {
            format!("Chart {}", self.id.0)
        } else {
            self.title.clone()
        }
    }

    pub fn shows(&self, id: SignalId) -> bool {
        self.traces
            .iter()
            .any(|t| t.signal == id && self.visible(t))
    }

    pub fn visible(&self, trace: &Trace) -> bool {
        self.solo.map_or(!trace.hidden, |id| id == trace.signal)
    }

    pub fn axis(&self, side: Side) -> Option<&Trace> {
        self.traces.iter().find(|t| t.side == side)
    }

    pub fn placement(&self, source: &Source) -> Result<Side, &'static str> {
        if self.clock != source.clock {
            return Err("Different clock");
        }
        if self.traces.iter().any(|t| t.signal == source.id) {
            return Err("Already here");
        }
        // An unspecified unit is never evidence of compatibility. Give it
        // its own labeled axis, chosen explicitly in the placement menu.
        if source.unit.is_some()
            && let Some(t) = self.traces.iter().find(|t| t.unit == source.unit)
        {
            return Ok(t.side);
        }
        if self.axis(Side::Right).is_none() {
            return Ok(Side::Right);
        }
        Err("Both axes in use")
    }

    pub fn remove(&mut self, id: SignalId) {
        self.traces.retain(|t| t.signal != id);
        if self.solo == Some(id) {
            self.solo = None;
        }
        if self.axis(Side::Left).is_none() {
            for t in &mut self.traces {
                t.side = Side::Left;
            }
        }
    }
}

#[derive(Clone)]
pub enum Edit {
    Plot(Source),
    Rename(ChartId, Option<SignalId>, String),
    ToggleSignal(Source),
    Place(Source, Option<ChartId>),
    Move(ChartId, SignalId, Option<ChartId>),
    Copy(ChartId, SignalId, Option<ChartId>),
    Toggle(ChartId, SignalId),
    Visibility(ChartId, SignalId, bool),
    Solo(ChartId, SignalId),
    Color(ChartId, SignalId, TraceColor),
    /// One Apply and one undo for both fields in the style editor.
    Style(ChartId, SignalId, String, TraceColor),
    Pin(ChartId, SignalId, Metric),
    Remove(ChartId, SignalId),
    Duplicate(ChartId),
    Reorder(ChartId, isize),
    Resize(ChartId, u8),
    Maximize(ChartId),
    /// Put the first chart at an edge of the second.
    Arrange(ChartId, ChartId, Edge),
    /// Equal heights for all rows, or equal widths for this chart's pair.
    Equalize(Option<ChartId>),
    Close(ChartId),
}

/// The charts of one tab. `plan` is what else the host undoes with them,
/// such as its formulas.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Layout<P = ()> {
    pub charts: Vec<Chart>,
    pub maximized: Option<ChartId>,
    pub plan: P,
}

impl<P> Layout<P> {
    pub fn chart(&mut self, id: ChartId) -> Result<&mut Chart, &'static str> {
        self.charts
            .iter_mut()
            .find(|c| c.id == id)
            .ok_or("Chart removed")
    }

    pub fn trace(&mut self, chart: ChartId, id: SignalId) -> Result<&mut Trace, &'static str> {
        self.chart(chart)?
            .traces
            .iter_mut()
            .find(|t| t.signal == id)
            .ok_or("Trace removed")
    }

    pub fn visible(&self, id: SignalId) -> bool {
        self.charts.iter().any(|c| c.shows(id))
    }

    pub fn prune(&mut self) {
        self.retain(|c| !c.traces.is_empty());
        if !self.charts.iter().any(|c| Some(c.id) == self.maximized) {
            self.maximized = None;
        }
    }

    pub fn check_limits(&self) -> Result<(), &'static str> {
        if self.charts.len() > MAX_CHARTS
            || self.charts.iter().map(|c| c.traces.len()).sum::<usize>() > MAX_TRACES
        {
            return Err("Remove a chart or trace first (32 charts, 64 traces per tab)");
        }
        let mut visible = HashSet::new();
        for c in &self.charts {
            for t in &c.traces {
                if c.visible(t) {
                    visible.insert(t.signal);
                }
            }
        }
        if visible.len() > MAX_VISIBLE {
            return Err("Hide a signal first (32 visible signals per tab)");
        }
        Ok(())
    }

    /// A new chart with one trace. `next_id` counts every chart the tab ever
    /// had, so an undone chart never lends its ID to another.
    pub fn add(&mut self, next_id: &mut usize, source: Source, original: Option<Trace>) {
        *next_id += 1;
        self.maximized = None;
        self.charts.push(Chart {
            id: ChartId(*next_id),
            title: String::new(),
            clock: source.clock,
            height: 1,
            weight: rows::UNIT,
            beside: None,
            solo: None,
            traces: vec![Trace::new(source, original, Side::Left)],
        });
    }

    /// Add a trace to `to`, or to a new chart.
    pub fn place(
        &mut self,
        next_id: &mut usize,
        source: Source,
        original: Option<Trace>,
        to: Option<ChartId>,
    ) -> Result<(), &'static str> {
        if let Some(to) = to {
            let chart = self.chart(to)?;
            let side = chart.placement(&source)?;
            let mut trace = Trace::new(source, original, side);
            // A custom color is an explicit choice. Only palette entries step aside.
            if let ColorKind::Palette(first) = trace.color.kind() {
                trace.color = (0..COLOR_NAMES.len())
                    .map(|i| TraceColor::palette(first + i))
                    .find(|color| chart.traces.iter().all(|t| t.color != *color))
                    .unwrap_or(trace.color);
            }
            chart.solo = None;
            chart.traces.push(trace);
            if self.maximized.is_some() {
                self.maximized = Some(to);
            }
        } else {
            self.add(next_id, source, original);
        }
        Ok(())
    }

    /// Apply one edit. The caller restores the layout when this fails or
    /// when [`check_limits`](Self::check_limits) rejects the result.
    pub fn apply(&mut self, next_id: &mut usize, edit: Edit) -> Result<(), &'static str> {
        use Edit::*;
        match edit {
            Rename(c, signal, name) => {
                let name = name.trim().chars().take(80).collect();
                if let Some(id) = signal {
                    self.trace(c, id)?.label = name;
                } else {
                    self.chart(c)?.title = name;
                }
            }
            Plot(ref s) | ToggleSignal(ref s) => {
                if matches!(edit, Plot(_)) && self.visible(s.id) {
                    if !self
                        .charts
                        .iter()
                        .any(|c| Some(c.id) == self.maximized && c.shows(s.id))
                    {
                        self.maximized = None;
                    }
                    return Ok(());
                }
                let hide = matches!(edit, ToggleSignal(_)) && self.visible(s.id);
                let mut found = false;
                for c in &mut self.charts {
                    if let Some(t) = c.traces.iter_mut().find(|t| t.signal == s.id) {
                        found = true;
                        c.solo = None;
                        t.hidden = hide;
                    }
                }
                if !found {
                    self.add(next_id, s.clone(), None);
                } else if !hide {
                    self.maximized = None;
                }
            }
            Place(source, to) => self.place(next_id, source, None, to)?,
            Move(from, id, to) | Copy(from, id, to) => {
                let trace = self.trace(from, id)?.clone();
                let source = Source {
                    id,
                    clock: self.chart(from)?.clock,
                    unit: trace.unit.clone(),
                };
                self.place(next_id, source, Some(trace), to)?;
                if matches!(edit, Move(..)) {
                    self.chart(from)?.remove(id);
                }
            }
            Visibility(c, id, visible) => {
                self.chart(c)?.solo = None;
                self.trace(c, id)?.hidden = !visible;
            }
            Toggle(c, id) => {
                let chart = self.chart(c)?;
                let visible = chart.solo;
                chart.solo = None;
                let t = self.trace(c, id)?;
                t.hidden = visible.map_or(!t.hidden, |solo| solo == id);
            }
            Solo(c, id) => {
                self.trace(c, id)?;
                let chart = self.chart(c)?;
                chart.solo = (chart.solo != Some(id)).then_some(id);
            }
            Pin(c, id, metric) => {
                let pins = &mut self.trace(c, id)?.pins;
                if pins.contains(&metric) {
                    pins.retain(|m| *m != metric);
                } else {
                    pins.push(metric);
                }
            }
            Color(c, id, color) => self.trace(c, id)?.color = color,
            Style(c, id, name, color) => {
                let t = self.trace(c, id)?;
                t.label = name.trim().chars().take(80).collect();
                t.color = color;
            }
            Remove(c, id) => self.chart(c)?.remove(id),
            Duplicate(id) => {
                let mut copy = self.chart(id)?.clone();
                *next_id += 1;
                copy.id = ChartId(*next_id);
                copy.beside = None;
                self.maximized = None;
                self.charts.push(copy);
            }
            Reorder(id, delta) => self.reorder(id, delta)?,
            Resize(id, height) => {
                self.set_row_weight(id, u16::from(height.clamp(1, 4)) * rows::UNIT)?
            }
            Arrange(id, target, edge) => self.arrange(id, target, edge)?,
            Equalize(pair) => self.equalize(pair)?,
            Maximize(id) => {
                self.chart(id)?;
                self.maximized = (self.maximized != Some(id)).then_some(id);
            }
            Close(id) => self.retain(|c| c.id != id),
        }
        self.prune();
        Ok(())
    }
}
