//! Raw signals address the immutable discovery tree or file catalog.
//! Derived IDs belong to this tab. Undo holds no readers or samples.
mod calculations;
mod color;
mod formulas;
use crate::measure::{Metric, Selection};
pub use calculations::Frame;
pub(crate) use color::{Kind as ColorKind, NAMES as COLOR_NAMES, TraceColor};
pub use formulas::{Definition, Input, Inputs, Plan, Sampling};
use std::collections::{HashSet, VecDeque};
use verlet_core::{ClockSource, Unit};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Left,
    Right,
}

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
    pub height: u8,
}

impl Chart {
    pub fn name(&self) -> String {
        if self.title.is_empty() {
            format!("Chart {}", self.id.0)
        } else {
            self.title.clone()
        }
    }

    fn shows(&self, id: SignalId) -> bool {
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

    fn remove(&mut self, id: SignalId) {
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Menu {
    Add(Option<ChartId>),
    Chart(ChartId),
    Trace(ChartId, SignalId),
    Transform(ChartId, SignalId),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Layout {
    charts: Vec<Chart>,
    maximized: Option<ChartId>,
    plan: Option<std::sync::Arc<Plan>>,
}

/// Main area of a tab. Workspace files do not store it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Charts,
    States,
    Model,
}

#[derive(Default)]
pub struct Charts {
    layout: Layout,
    history: VecDeque<Layout>,
    next_id: usize,
    next_derived: usize,
    cache: std::cell::RefCell<calculations::Cache>,
    pub document: crate::workspace::Document,
    pub selection: Option<Selection>,
    pub cursor: Option<(ClockSource, f64, Option<ChartId>)>,
    /// A source time held until the tab follows live data, plays or seeks.
    pub pinned: Option<(ClockSource, u64)>,
    pub page: Page,
    pub states: crate::states::States,
    pub menu: Option<Menu>,
    pub input: String,
    /// Draft text of the open trace menu's color field.
    pub color_input: String,
    pub error: Option<String>,
    pub rig: crate::rig::Rig,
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
    Pin(ChartId, SignalId, Metric),
    Remove(ChartId, SignalId),
    Duplicate(ChartId),
    Reorder(ChartId, isize),
    Resize(ChartId, u8),
    Maximize(ChartId),
    Close(ChartId),
}

impl Charts {
    pub fn restore(
        charts: Vec<Chart>,
        document: crate::workspace::Document,
    ) -> Result<Self, String> {
        let next_id = charts.len();
        let layout = Layout {
            charts,
            maximized: None,
            plan: None,
        };
        layout.check_limits()?;
        Ok(Self {
            layout,
            document,
            next_id,
            ..Self::default()
        })
    }

    pub fn new(sources: impl IntoIterator<Item = Source>) -> Self {
        let mut charts = Self::default();
        for source in sources {
            charts.add(source, None);
        }
        charts
    }

    fn add(&mut self, source: Source, original: Option<Trace>) {
        self.next_id += 1;
        self.layout.maximized = None;
        self.layout.charts.push(Chart {
            id: ChartId(self.next_id),
            title: String::new(),
            clock: source.clock,
            height: 1,
            solo: None,
            traces: vec![Trace::new(source, original, Side::Left)],
        });
    }

    pub fn list(&self) -> &[Chart] {
        &self.layout.charts
    }

    pub fn maximized(&self) -> Option<ChartId> {
        self.layout.maximized
    }

    pub fn visible(&self, id: SignalId) -> bool {
        self.list().iter().any(|c| c.shows(id))
    }

    pub fn can_undo(&self) -> bool {
        self.history
            .iter()
            .rev()
            .any(|layout| layout != &self.layout)
    }

    pub fn undo(&mut self) {
        while let Some(layout) = self.history.pop_back() {
            if self.layout == layout {
                continue;
            }
            if self.layout.plan != layout.plan {
                self.selection = None;
                self.invalidate();
            }
            self.layout = layout;
            self.check_focus();
            self.menu = None;
            self.error = None;
            self.cursor = None;
            break;
        }
    }

    // Removing a reader or changing its time base invalidates references
    // even in layouts that are currently only reachable through undo.
    pub fn forget(&mut self, id: SignalId) {
        self.selection = None;
        self.invalidate();
        for layout in self.history.iter_mut().chain([&mut self.layout]) {
            let mut removed = Vec::new();
            if let Some(plan) = &layout.plan
                && plan.sources.values().any(|s| s.id == id)
            {
                layout.plan = plan.without(id, &mut removed);
            }
            for c in &mut layout.charts {
                for &derived in &removed {
                    c.remove(derived);
                }
                c.remove(id);
            }
            layout.prune();
        }
        self.menu = None;
        self.cursor = None;
        self.error = None;
    }

    pub fn validate_clock(&self, id: SignalId, clock: ClockSource) -> Result<(), String> {
        if self.list().iter().any(|c| {
            c.clock != clock
                && c.traces.iter().any(|t| self.driver(t.signal) == id.raw())
                && c.traces.iter().any(|t| self.driver(t.signal) != id.raw())
        }) {
            return Err("Split the trace into its own chart before changing clocks".into());
        }
        Ok(())
    }

    pub fn rebind(&mut self, id: SignalId, clock: ClockSource) {
        self.history.clear();
        self.invalidate();
        let affected: Vec<_> = self
            .derived_ids()
            .filter(|&i| self.driver(i) == id.raw())
            .collect();
        for c in &mut self.layout.charts {
            if c.traces
                .iter()
                .any(|t| t.signal == id || affected.contains(&t.signal))
            {
                c.clock = clock;
            }
        }
    }

    fn check_focus(&mut self) {
        if let Some(s) = &self.selection
            && !self.list().iter().any(|c| {
                c.id == s.focus.chart
                    && c.shows(s.focus.signal)
                    && self.maximized().is_none_or(|id| id == c.id)
            })
        {
            self.selection = None;
        }
    }

    // Build all placements on a private layout so one selection is a single undo step.
    fn with_plots(&self, sources: Vec<Source>, target: Option<ChartId>) -> Result<Self, String> {
        let mut draft = Self {
            layout: self.layout.clone(),
            next_id: self.next_id,
            ..Self::default()
        };
        let start = draft.list().len();
        for source in sources {
            let destination = target.or_else(|| {
                draft.list()[start..]
                    .iter()
                    .find(|c| {
                        source.unit.is_some()
                            && c.clock == source.clock
                            && c.traces[0].unit == source.unit
                    })
                    .map(|c| c.id)
            });
            draft.place(source, None, destination)?;
        }
        draft.layout.check_limits()?;
        Ok(draft)
    }

    pub fn check_plots(&self, sources: Vec<Source>, target: Option<ChartId>) -> Result<(), String> {
        self.with_plots(sources, target).map(|_| ())
    }

    pub fn plot_many(
        &mut self,
        sources: Vec<Source>,
        target: Option<ChartId>,
    ) -> Result<(), String> {
        let draft = self.with_plots(sources, target)?;
        self.next_id = draft.next_id;
        let before = std::mem::replace(&mut self.layout, draft.layout);
        self.finish_edit(before, Ok(()))
    }

    pub fn edit(&mut self, edit: Edit) -> Result<(), String> {
        let before = self.layout.clone();
        let result = self.apply(edit);
        self.finish_edit(before, result)
    }

    fn finish_edit(&mut self, before: Layout, result: Result<(), &str>) -> Result<(), String> {
        let result = result.and_then(|_| self.layout.check_limits());
        if let Err(error) = result {
            self.layout = before;
            return Err(error.into());
        }
        if before.plan != self.layout.plan {
            self.invalidate();
            self.selection = None;
        }
        if before != self.layout {
            if self.history.len() == 64 {
                self.history.pop_front();
            }
            self.history.push_back(before);
            self.check_focus();
        }
        self.menu = None;
        self.error = None;
        Ok(())
    }

    fn place(
        &mut self,
        source: Source,
        original: Option<Trace>,
        to: Option<ChartId>,
    ) -> Result<(), &'static str> {
        if let Some(to) = to {
            let chart = self.layout.chart(to)?;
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
            if self.layout.maximized.is_some() {
                self.layout.maximized = Some(to);
            }
        } else {
            self.add(source, original);
        }
        Ok(())
    }

    fn apply(&mut self, edit: Edit) -> Result<(), &'static str> {
        use Edit::*;
        let layout = &mut self.layout;
        match edit {
            Rename(c, signal, name) => {
                let name = name.trim().chars().take(80).collect();
                if let Some(id) = signal {
                    layout.trace(c, id)?.label = name;
                } else {
                    layout.chart(c)?.title = name;
                }
            }
            Plot(ref s) | ToggleSignal(ref s) => {
                if matches!(edit, Plot(_)) && self.visible(s.id) {
                    if !self
                        .list()
                        .iter()
                        .any(|c| Some(c.id) == self.maximized() && c.shows(s.id))
                    {
                        self.layout.maximized = None;
                    }
                    return Ok(());
                }
                let hide = matches!(edit, ToggleSignal(_)) && self.visible(s.id);
                let mut found = false;
                for c in &mut self.layout.charts {
                    if let Some(t) = c.traces.iter_mut().find(|t| t.signal == s.id) {
                        found = true;
                        c.solo = None;
                        t.hidden = hide;
                    }
                }
                if !found {
                    self.add(s.clone(), None);
                } else if !hide {
                    self.layout.maximized = None;
                }
            }
            Place(source, to) => self.place(source, None, to)?,
            Move(from, id, to) | Copy(from, id, to) => {
                let trace = layout.trace(from, id)?.clone();
                let source = Source {
                    id,
                    clock: layout.chart(from)?.clock,
                    unit: trace.unit.clone(),
                };
                self.place(source, Some(trace), to)?;
                if matches!(edit, Move(..)) {
                    self.layout.chart(from)?.remove(id);
                }
            }
            Visibility(c, id, visible) => {
                layout.chart(c)?.solo = None;
                layout.trace(c, id)?.hidden = !visible;
            }
            Toggle(c, id) => {
                let chart = layout.chart(c)?;
                let visible = chart.solo;
                chart.solo = None;
                let t = layout.trace(c, id)?;
                t.hidden = visible.map_or(!t.hidden, |solo| solo == id);
            }
            Solo(c, id) => {
                layout.trace(c, id)?;
                let chart = layout.chart(c)?;
                chart.solo = (chart.solo != Some(id)).then_some(id);
            }
            Pin(c, id, metric) => {
                let pins = &mut layout.trace(c, id)?.pins;
                if pins.contains(&metric) {
                    pins.retain(|m| *m != metric);
                } else {
                    pins.push(metric);
                }
            }
            Color(c, id, color) => layout.trace(c, id)?.color = color,
            Remove(c, id) => layout.chart(c)?.remove(id),
            Duplicate(id) => {
                let mut copy = layout.chart(id)?.clone();
                self.next_id += 1;
                copy.id = ChartId(self.next_id);
                layout.maximized = None;
                layout.charts.push(copy);
            }
            Reorder(id, delta) => {
                let i = layout
                    .charts
                    .iter()
                    .position(|c| c.id == id)
                    .ok_or("Chart removed")?;
                let j = i.saturating_add_signed(delta).min(layout.charts.len() - 1);
                layout.charts.swap(i, j);
            }
            Resize(id, height) => layout.chart(id)?.height = height.clamp(1, 4),
            Maximize(id) => {
                layout.chart(id)?;
                layout.maximized = (layout.maximized != Some(id)).then_some(id);
            }
            Close(id) => layout.charts.retain(|c| c.id != id),
        }
        self.layout.prune();
        Ok(())
    }
}

impl Layout {
    fn chart(&mut self, id: ChartId) -> Result<&mut Chart, &'static str> {
        self.charts
            .iter_mut()
            .find(|c| c.id == id)
            .ok_or("Chart removed")
    }

    fn trace(&mut self, chart: ChartId, id: SignalId) -> Result<&mut Trace, &'static str> {
        self.chart(chart)?
            .traces
            .iter_mut()
            .find(|t| t.signal == id)
            .ok_or("Trace removed")
    }

    fn prune(&mut self) {
        self.charts.retain(|c| !c.traces.is_empty());
        if !self.charts.iter().any(|c| Some(c.id) == self.maximized) {
            self.maximized = None;
        }
    }

    fn check_limits(&self) -> Result<(), &'static str> {
        if self.charts.len() > 32 || self.charts.iter().map(|c| c.traces.len()).sum::<usize>() > 64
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
        if visible.len() > crate::model::MAX_ROWS {
            return Err("Hide a signal first (32 visible signals per tab)");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Edit::*;

    fn source(i: usize, unit: &str) -> Source {
        Source {
            id: SignalId::Raw(i),
            clock: ClockSource::Target,
            unit: unit.parse().ok(),
        }
    }

    #[test]
    fn a_rejected_move_keeps_both_charts_and_undo_intact() {
        let mut book = Charts::new([source(0, "A"), source(1, "rad/s"), source(2, "V")]);
        let [a, b, c] = std::array::from_fn(|i| book.list()[i].id);
        book.edit(Move(b, SignalId::Raw(1), Some(a))).unwrap();
        book.edit(Place(source(3, "rad/s"), Some(a))).unwrap();
        assert_eq!(book.list()[0].traces[2].side, Side::Right);
        let snapshot = book.layout.clone();
        assert!(book.edit(Move(c, SignalId::Raw(2), Some(a))).is_err());
        assert!(book.edit(Place(source(0, "A"), Some(a))).is_err());
        assert_eq!(book.layout, snapshot);
        book.undo();
        assert_eq!(book.list()[0].traces.len(), 2);
        book.edit(Remove(a, SignalId::Raw(0))).unwrap();
        assert_eq!(book.list()[0].traces[0].side, Side::Left);
        assert_eq!(book.list()[1].id, c);
    }

    #[test]
    fn unknown_units_do_not_silently_share_a_scale() {
        let mut book = Charts::new([source(0, "")]);
        let chart = book.list()[0].id;
        book.edit(Place(source(1, ""), Some(chart))).unwrap();
        assert_eq!(book.list()[0].traces[1].side, Side::Right);
        assert!(book.edit(Place(source(2, ""), Some(chart))).is_err());
    }

    #[test]
    fn local_edits_and_undo_never_resurrect_removed_signals() {
        let mut book = Charts::new([source(0, "A")]);
        let a = book.list()[0].id;
        let id = SignalId::Raw(0);
        book.edit(Place(source(1, "A"), Some(a))).unwrap();
        book.edit(Rename(a, Some(id), "Phase A".into())).unwrap();
        book.edit(Copy(a, id, None)).unwrap();
        let b = book.list()[1].id;
        assert_eq!(book.list()[1].traces[0].label, "Phase A");
        book.edit(Toggle(a, id)).unwrap();
        assert!(book.visible(id));
        book.edit(Solo(a, id)).unwrap();
        assert!(!book.visible(SignalId::Raw(1)));
        book.edit(Solo(a, id)).unwrap();
        assert!(!book.list()[0].visible(&book.list()[0].traces[0]));
        book.edit(Reorder(b, -1)).unwrap();
        book.edit(Maximize(b)).unwrap();
        book.edit(Resize(b, 3)).unwrap();
        book.edit(Duplicate(b)).unwrap();
        assert_eq!(book.list()[2].height, 3);
        book.forget(id);
        assert_eq!(book.maximized(), None);
        assert_eq!(book.list().len(), 1);
        while book.can_undo() {
            book.undo();
            assert!(
                book.list()
                    .iter()
                    .flat_map(|c| &c.traces)
                    .all(|t| t.signal != id)
            );
        }
    }
}
