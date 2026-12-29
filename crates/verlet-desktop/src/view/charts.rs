mod plots;
use super::Tab;
use rxui::Cx;
use verlet_ui::{
    layout::view::{self as rows, Piece},
    plot::held,
};
// Shared chart stack. Only the adapters below know how to acquire a window
// from a live watch or an indexed recording.
mod analysis;
mod control;
mod experiment;
pub(crate) use analysis::Inspection;
mod formula;
mod measure;
mod menus;
mod reference;
mod rig;
mod snapshot;
mod states;
mod trigger;
use crate::{
    Desk,
    charts::{Chart, ChartId, Charts, Edit, Menu, Moving, Page, Resize, Side, SignalId, Trace},
    history::{Event, History},
    measure::Focus,
    media::Playback,
    model::Workspace,
    onboarding::{Control, Lesson},
    plot::{Plot, Series, Window, nearest, visible},
    reader::WINDOW_US,
};
pub(crate) use formula::Editor;
use verlet_core::{ClockSource, Descriptor};
pub(super) use verlet_ui::chart::span_label;
use web_time::Instant;
#[derive(Clone, Copy)]
pub(super) enum Board<'a> {
    Live(&'a Workspace),
    Replay(&'a Playback, u64),
}
#[derive(Clone, Copy)]
struct Viewport {
    window: Window,
    end: u64,
    playhead: Option<u64>,
    isolated: Option<ChartId>,
}

impl verlet_ui::drag::Host for Desk {
    fn trace_drag(&mut self) -> Option<&mut verlet_ui::drag::TraceDrag> {
        self.board()?;
        Some(&mut self.charts().trace_drag)
    }
    fn trace_charts(&mut self) -> &[Chart] {
        self.charts().list()
    }
    fn drop_watch(&mut self, index: usize) {
        if self.media.selected.is_none() && self.active().connected {
            let options = self.active().schedule(index);
            self.watch_with_options(index, false, options);
        }
    }
    fn drop_trace(&mut self, edit: Edit) {
        if self.media.selected.is_none()
            && let Edit::Place(ref source, to) = edit
            && let SignalId::Raw(index) = source.id
        {
            self.plot_to(index, to);
        } else {
            self.edit_chart(edit);
        }
    }
}
impl verlet_ui::layout::view::Host for Desk {
    fn moving(&mut self) -> Option<&mut Option<Moving>> {
        self.board()?;
        Some(&mut self.charts().moving)
    }
    fn resize(&mut self, step: Resize) {
        if self.board().is_some() {
            self.charts().resize(step);
        }
    }
    fn trace_inputs(&mut self) -> Option<(&mut String, &mut String)> {
        self.board()?;
        let charts = self.charts();
        Some((&mut charts.input, &mut charts.color_input))
    }
    fn arrange(&mut self, edit: Edit) {
        if self.board().is_some() {
            self.edit_chart(edit);
        }
    }
}
impl Desk {
    fn turn_page(&mut self, page: Page) {
        let charts = self.charts();
        charts.page = page;
        charts.rig.drag = None;
        charts.cursor = None;
        charts.moving = None;
        charts.menu = None;
        charts.states.keep(&[]);
        // Formula inputs only advance on the chart page. Drop the snapshot so
        // that freezing here captures the current histories.
        charts.invalidate();
    }
    fn chart_board(&self) -> Board<'_> {
        use crate::workspace::Active;
        match self.board().expect("active chart") {
            Active::Live(w) => Board::Live(w),
            Active::Replay(p) => Board::Replay(p, p.position(Instant::now())),
        }
    }
    pub(super) fn charts(&mut self) -> &mut Charts {
        if self.media.selected.is_some() {
            &mut self.playback().charts
        } else {
            &mut self.active().work.charts
        }
    }
    pub(super) fn edit_chart(&mut self, edit: Edit) {
        let charts = self.charts();
        charts.menu = None;
        charts.error = charts.edit(edit).err();
        if self.media.selected.is_some() {
            self.playback().release_hidden();
        }
    }
}
impl<'a> Board<'a> {
    fn lesson(self) -> Option<&'a Lesson> {
        match self {
            Self::Live(w) => w.lesson.as_deref(),
            Self::Replay(..) => None,
        }
    }
    fn charts(self) -> &'a Charts {
        match self {
            Self::Live(w) => &w.charts,
            Self::Replay(p, _) => &p.charts,
        }
    }
    fn viewport(self, clock: ClockSource) -> Viewport {
        match self {
            Self::Live(w) => {
                let end = w.latest(clock).unwrap_or_default();
                Viewport {
                    window: Window::new(end, w.span, w.offset(clock)),
                    end,
                    playhead: None,
                    isolated: None,
                }
            }
            Self::Replay(p, pos) => {
                let (window, playhead) = p.window(clock, pos);
                Viewport {
                    window,
                    playhead,
                    end: window.at(1.),
                    isolated: None,
                }
            }
        }
    }
    pub(super) fn selected_time(self, clock: ClockSource) -> Option<u64> {
        self.hovered(clock).or_else(|| self.settled_time(clock))
    }
    fn hovered(self, clock: ClockSource) -> Option<u64> {
        let (_, x, isolated) = self.charts().cursor.filter(|(c, _, _)| *c == clock)?;
        let mut view = self.viewport(clock);
        if let Some(id) = isolated {
            let chart = self.charts().list().iter().find(|c| c.id == id)?;
            view = self.chart_view(chart, view);
        }
        (view.isolated == isolated).then(|| view.window.at(x))
    }
    fn pinned(self, clock: ClockSource) -> Option<u64> {
        self.charts()
            .pinned
            .filter(|(c, _)| *c == clock)
            .map(|(_, us)| us)
    }
    fn settled_time(self, clock: ClockSource) -> Option<u64> {
        self.pinned(clock)
            .or_else(|| {
                self.charts()
                    .selection
                    .as_ref()
                    .filter(|s| s.focus.clock == clock)
                    .map(|s| s.at[s.active])
            })
            .or_else(|| match self {
                Self::Live(w) => w.latest(clock),
                Self::Replay(p, pos) => p.window(clock, pos).1,
            })
    }
    fn driver(self, id: SignalId) -> usize {
        self.charts().driver(id).expect("bound chart signal")
    }
    fn descriptor(self, id: SignalId) -> &'a Descriptor {
        let raw = self.driver(id);
        match self {
            Self::Live(w) => &w.nodes[raw].signal.as_ref().expect("scalar").descriptor,
            Self::Replay(p, _) => &p.tracks[raw].descriptor,
        }
    }
    fn history(self, id: SignalId, window: Window) -> History {
        let Some(raw) = id.raw() else {
            return self
                .charts()
                .calculated(id)
                .unwrap_or_else(|| History::Derived(Default::default()));
        };
        History::Raw(match self {
            Self::Live(w) => w
                .charts
                .display_input(raw)
                .unwrap_or_else(|| w.row(raw).expect("charted watch").visible().clone()),
            Self::Replay(p, _) => p.history(&p.tracks[raw], window),
        })
    }
    fn name(self, id: SignalId) -> &'a str {
        if let Some(name) = self.charts().derived_name(id) {
            return name;
        }
        let raw = self.driver(id);
        match self {
            Self::Live(w) => &w.nodes[raw].path,
            Self::Replay(p, _) => &p.tracks[raw].name,
        }
    }
    fn label(self, id: SignalId) -> &'a str {
        let Some(raw) = id.raw() else {
            return self.name(id);
        };
        match self {
            Self::Live(w) => &w.nodes[raw].signal.as_ref().expect("charted scalar").label,
            Self::Replay(p, _) => &p.tracks[raw].label,
        }
    }
    fn trace_label(self, t: &'a Trace) -> &'a str {
        if t.label.is_empty() {
            self.label(t.signal)
        } else {
            &t.label
        }
    }
    fn detail(self, id: SignalId) -> String {
        match (self, id.raw()) {
            (Self::Replay(p, _), Some(raw)) => p.tracks[raw].detail(),
            _ => self.name(id).to_owned(),
        }
    }
    fn prepare(self) -> bool {
        self.charts().prepare(|raw| self.frame(raw))
    }
    fn frame(self, raw: usize) -> crate::charts::Frame {
        match self {
            Self::Live(w) => w.calculation(raw),
            Self::Replay(p, pos) => p.calculation(raw, pos),
        }
    }
}
fn unit(t: &Trace) -> String {
    t.unit
        .as_ref()
        .map_or_else(|| "?".into(), ToString::to_string)
}

// RXUI03-STUB A Board::view

struct ChartCursor {
    hover: Option<f64>,
    pinned: Option<u64>,
    at: Option<u64>,
}

impl Board<'_> {
    fn inspection(self, clock: ClockSource, view: Viewport) -> ChartCursor {
        let window = view.window;
        let hover = self
            .charts()
            .cursor
            .filter(|(domain, _, isolated)| *domain == clock && *isolated == view.isolated)
            .map(|(_, x, _)| x);
        let pinned = self.pinned(clock).filter(|&us| window.contains(us));
        ChartCursor {
            hover,
            pinned,
            at: hover.map(|x| window.at(x)).or(pinned),
        }
    }

    fn readout<'h>(
        self,
        data: &'h History,
        view: Viewport,
        inspected: Option<u64>,
    ) -> Option<Event<'h>> {
        let events = visible(data, view.window);
        match (inspected, self) {
            (Some(us), _) => nearest(data.events(), us),
            (_, Self::Live(_)) => events.iter().next_back(),
            (_, Self::Replay(..)) => view.playhead.and_then(|us| held(events, us)),
        }
    }
}
