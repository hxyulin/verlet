//! Raw signals address the immutable discovery tree or file catalog.
//! Derived IDs belong to this tab. Undo holds no readers or samples.
mod calculations;
mod formulas;
use crate::measure::Selection;
pub use calculations::Frame;
pub use formulas::{Definition, Input, Inputs, Plan, Sampling};
use std::collections::VecDeque;
use verlet_core::ClockSource;
pub(crate) use verlet_ui::color::TraceColor;

pub use verlet_ui::{
    Side,
    layout::{
        Chart, ChartId, Edit, SignalId, Source, Trace,
        rows::{Resize, Resizing},
        view::Moving,
    },
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Menu {
    Add(Option<ChartId>),
    Chart(ChartId),
    Trace(ChartId, SignalId, verlet_ui::layout::trace::Page),
    Transform(ChartId, SignalId),
}

type Layout = verlet_ui::layout::Layout<Option<std::sync::Arc<Plan>>>;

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
    pub trace_drag: verlet_ui::drag::TraceDrag,
    /// A chart held by its title.
    pub moving: Option<Moving>,
    resizing: Resizing<Option<std::sync::Arc<Plan>>>,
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

impl Charts {
    pub fn restore(
        charts: Vec<Chart>,
        document: crate::workspace::Document,
    ) -> Result<Self, String> {
        let next_id = charts.len();
        let mut layout = Layout {
            charts,
            maximized: None,
            plan: None,
        };
        layout.normalize();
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
        self.layout.add(&mut self.next_id, source, original);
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

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// One step of a divider drag. The whole drag is one undo step.
    pub fn resize(&mut self, step: Resize) {
        let done = self.resizing.apply(&mut self.layout, step);
        self.record(done);
    }

    /// Finish an open divider drag, so that its undo step comes first.
    fn settle(&mut self) {
        let done = self.resizing.finish(&self.layout);
        self.record(done);
    }

    fn record(&mut self, before: Option<Layout>) {
        if let Some(before) = before {
            if self.history.len() == 64 {
                self.history.pop_front();
            }
            self.history.push_back(before);
        }
    }

    pub fn can_undo(&self) -> bool {
        self.resizing.changed(&self.layout)
            || self
                .history
                .iter()
                .rev()
                .any(|layout| layout != &self.layout)
    }

    pub fn undo(&mut self) {
        self.settle();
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
        self.settle();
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
        self.settle();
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
            let resized = self.resizing.finish(&before);
            self.record(resized);
            self.record(Some(before));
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
        self.layout.place(&mut self.next_id, source, original, to)
    }

    fn apply(&mut self, edit: Edit) -> Result<(), &'static str> {
        self.layout.apply(&mut self.next_id, edit)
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
