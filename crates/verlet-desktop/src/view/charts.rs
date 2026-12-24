//! Shared chart stack. Only the adapters below know how to acquire a window
//! from a live watch or an indexed recording.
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
use super::{
    C, Ui, grow, heading, ink, line, mono, panel, quiet, small, spacer, status, style, toggle,
    trace_ink,
};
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
use rxui::{
    AnchorHandle, Element, HoverEvent, Icon, IntoElement, KeyInput, KeyboardKey, PointerButton,
    PointerInput, TextOverflow, WheelInput, column, icon, icon_button, row,
    taffy::prelude::JustifyContent,
};
use std::time::Instant;
use verlet_core::{ClockSource, Descriptor};
pub(super) use verlet_ui::chart::span_label;
use verlet_ui::{
    chart::{
        FOOTER, GAP, LINE, body, fitted_ticks, fraction, header, labels, reading, readout, tick,
        ticks,
    },
    layout::view::{self as rows, Piece},
    plot::held,
};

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

#[derive(Clone, Copy)]
pub(super) enum Board<'a> {
    Live(&'a Workspace),
    Replay(&'a Playback, u64),
}

/// Height of the time axis under a chart. Rows with and without one give
/// their plots the same height.
const AXIS: f32 = LINE + GAP;

/// Padding around the chart stack.
const PADDING: [f32; 2] = [12., 4.];

/// Height of a dock header, and of the strip that shares it.
pub(super) const STRIP: f32 = 36.;
/// The Analysis tab in a dock header. It stays in view as the drag handle.
const TAB: f32 = 82.;
/// The page button that the experimental Model page adds.
const MODEL: f32 = if cfg!(feature = "experimental-model") {
    60.
} else {
    0.
};
/// From this width of the pane, the strip fits beside the Analysis tab. A
/// narrower one takes a row of its own.
const MERGED: f32 = 478. + MODEL;
/// The toolbar keeps its captions from this width, beside the tab. Below it, the
/// clock and Measure show only their icons, so that Undo and + Chart stay in view.
const CAPTIONS: f32 = 570. + MODEL;
/// Freeze keeps its caption down to this width, beside the tab.
pub(super) const FREEZE: f32 = 440. + MODEL;
/// What the charts need below the strip. A shorter pane scrolls them.
const SHORT: f32 = 229.;

/// Where a chart sits in the stack.
struct Layout {
    /// Unknown until the first layout.
    width: Option<f32>,
    right: bool,
    tag: bool,
    axis: bool,
    floor: f32,
}

struct ChartCursor {
    hover: Option<f64>,
    pinned: Option<u64>,
    at: Option<u64>,
}

#[derive(Clone, Copy)]
struct Viewport {
    window: Window,
    end: u64,
    playhead: Option<u64>,
    isolated: Option<ChartId>,
}

impl<'a> Board<'a> {
    /// Whether the pages and tools share the row of the Analysis tab. Other
    /// tabs in that row keep it to themselves.
    fn merged(self) -> bool {
        let dock = &self.charts().document.dock;
        let panel = crate::docking::Panel::Analysis;
        dock.alone(panel) && dock.width(panel).is_some_and(|w| w >= MERGED)
    }

    /// The width that the tools have, without the tab beside them.
    pub(super) fn tools_width(self) -> f32 {
        let dock = &self.charts().document.dock;
        let width = dock.width(crate::docking::Panel::Analysis);
        width.unwrap_or_default() - if self.merged() { TAB } else { 0. }
    }

    /// Every page below the same strip. The strip stays when a short pane scrolls.
    fn framed(self, cx: Ui<'_, '_>, toolbar: Element, body: Element) -> Element {
        let merged = self.merged();
        let strip = self.pages(cx, toolbar, if merged { TAB } else { 12. });
        let frame = column().fill_width().min_height(0.).child(strip).child(
            grow(column().fill_width())
                .scroll_y()
                .child(body.min_height(SHORT)),
        );
        if merged {
            // Reaches up into the dock header, which has nothing right of the tab.
            frame.margin_top(-STRIP)
        } else {
            frame.fill_height()
        }
    }

    /// Shared top row. A page switch must not move between one and more charts.
    fn pages(self, cx: Ui<'_, '_>, toolbar: Element, start: f32) -> Element {
        let current = self.charts().page;
        let page = |name: &str, page: Page| {
            toggle(name, current == page)
                .key(format!("page-{}", name.to_lowercase()))
                .on_click(cx.listener(move |app, _, _| app.turn_page(page)))
        };
        line()
            .fill_width()
            .height(STRIP)
            .key("chart-toolbar")
            .scroll_x()
            .padding_left(start)
            .padding_right(10.)
            .flex_shrink(0.)
            .child(
                self.gate(
                    Control::Other,
                    line()
                        .gap(2.)
                        .child(page("Charts", Page::Charts))
                        .child(page("States", Page::States))
                        .children(
                            cfg!(feature = "experimental-model")
                                .then(|| page("Model", Page::Model)),
                        ),
                ),
            )
            .child(spacer())
            .child(toolbar)
    }

    /// The guided task of this workspace.
    fn lesson(self) -> Option<&'a Lesson> {
        match self {
            Self::Live(w) => w.lesson.as_deref(),
            Self::Replay(..) => None,
        }
    }

    fn gate(self, control: Control, element: Element) -> Element {
        match self {
            Self::Live(w) => w.gate(control, element),
            Self::Replay(..) => element,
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

    /// The instant that linked views of this tab share on one source clock.
    /// Hover wins, then a pinned time or the active A/B cursor, then the
    /// playhead or the latest observation. Never compare it across clocks.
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

    /// The selection without the pointer, for keyboard and button steps.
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

    pub(super) fn view(
        self,
        cx: Ui<'_, '_>,
        toolbar: Element,
        changes: &rxui::ScrollHandle,
    ) -> Element {
        let book = self.charts();
        match book.page {
            Page::States => return self.states(cx, toolbar, changes),
            Page::Model => return self.rig_view(cx, toolbar),
            Page::Charts => {}
        }
        if self.prepare() {
            cx.request_animation_frame();
        }
        let anchor = AnchorHandle::new();
        let measuring = book.selection.is_some();
        let icons = self.tools_width() < CAPTIONS;
        let compact = icons && !measuring;
        let measure = if compact {
            icon_button(style::MEASURE.clone()).accessibility_label("Measure")
        } else if icons {
            quiet("Done").padding_x(5.)
        } else {
            quiet(if measuring { "Done" } else { "Measure" })
                .leading_icon(style::MEASURE.clone())
                .padding_x(5.)
        }
        .key("measure")
        .disabled(!measuring && book.list().is_empty())
        .on_click(cx.listener(move |app, _, _| {
            if measuring {
                app.charts().selection = None;
            } else {
                app.start_measure(None, None);
            }
        }));
        let tools = line()
            .gap(3.)
            .flex_shrink(0.)
            .child(if compact {
                rxui::tooltip(cx, measure, "Measure")
            } else {
                measure
            })
            .child(
                icon_button(Icon::ROTATE_CCW)
                    .key("undo-chart")
                    .accessibility_label("Undo chart edit")
                    .disabled(!book.can_undo())
                    .on_click(cx.listener(|app, _, _| {
                        app.charts().undo();
                        if app.media.selected.is_some() {
                            app.playback().release_hidden();
                        }
                    })),
            )
            .child(
                self.trigger(
                    cx,
                    &anchor,
                    Menu::Add(None),
                    book.trace_drag
                        .add_button(cx, quiet("+ Chart").padding_x(5.).key("add-chart")),
                ),
            );
        let toolbar = toolbar.child(self.gate(Control::Other, tools));
        let scroll = cx
            .use_keyed_state("chart-stack", |_| rxui::ScrollHandle::new())
            .read(cx)
            .clone();
        let space = scroll.state(cx).map(|s| {
            [
                s.viewport[0] - 2. * PADDING[0],
                s.viewport[1] - 2. * PADDING[1],
            ]
        });
        let mut stack = grow(
            column()
                .key("chart-stack")
                .scroll_handle(scroll)
                .fill_width()
                .scroll_y()
                .padding_x(PADDING[0])
                .padding_y(PADDING[1]),
        );
        if book.list().is_empty() {
            stack = book
                .trace_drag
                .new_chart(cx, stack)
                .justify_content(JustifyContent::CENTER)
                .align_items(rxui::taffy::prelude::AlignItems::CENTER);
            if let Self::Live(w) = self
                && !w.has_signals()
                && let Some(board) = &w.board
            {
                let (title, hint, action) = if board.image.is_some() {
                    (
                        "No signals declared by the firmware",
                        "Choose a variable in Symbols, then select Watch or Plot.",
                        "Browse symbols",
                    )
                } else {
                    (
                        "No signals yet",
                        "Open a firmware ELF or enter a RAM address.",
                        "Add a signal…",
                    )
                };
                stack = stack.child(heading(title)).child(small(hint)).child(
                    line().child(
                        quiet(action)
                            .key("charts-symbols")
                            .on_click(cx.listener(|app, _, _| app.browse_symbols())),
                    ),
                );
            } else {
                stack = stack
                    .child(heading("No charts"))
                    .child(small("Drag a signal here or choose + Chart."));
            }
        }
        // One shared clock is stated once. Only a mixed stack labels each chart.
        let mut clocks = self.shown().map(|c| c.clock);
        let shared = clocks
            .next()
            .filter(|first| clocks.all(|clock| clock == *first));
        let toolbar = match shared {
            Some(clock) => line()
                .gap(10.)
                .flex_shrink(0.)
                .child(if icons {
                    let text = format!("{clock} clock");
                    rxui::tooltip(cx, clock_icon().accessibility_label(text.clone()), text)
                } else {
                    clock_tag(clock)
                })
                .child(toolbar),
            None => toolbar,
        };
        let mut root = panel();
        let right = self.shown().any(|c| c.axis(Side::Right).is_some());
        let mut host = None;
        let mut target = None;
        let views: Vec<_> = self.shown().collect();
        let shown: Vec<_> = match book.maximized() {
            Some(_) => views.iter().map(|c| std::slice::from_ref(*c)).collect(),
            None => book.layout().rows(),
        };
        let stacked = space.is_some_and(|[width, _]| rows::narrow(width));
        let mut pieces = vec![];
        for (row, charts) in shown.iter().enumerate() {
            let full = |row: usize| stacked || shown.get(row).is_none_or(|r| r.len() == 1);
            for (i, c) in charts.iter().enumerate() {
                let group = match c.clock {
                    ClockSource::Host => &mut host,
                    ClockSource::Target => &mut target,
                };
                let view = self.chart_view(c, *group.get_or_insert_with(|| self.viewport(c.clock)));
                // Neighbours on the same time window share the axis below
                // them. Charts of different widths do not line up.
                let next = views.get(pieces.len() + 1);
                let axis = view.isolated.is_some()
                    || !full(row)
                    || !full(row + 1)
                    || next.is_none_or(|next| {
                        next.clock != c.clock || self.chart_view(next, view).isolated.is_some()
                    });
                let layout = Layout {
                    width: space.map(|[width, _]| rows::chart_width(charts, i, width)),
                    right,
                    tag: shared.is_none(),
                    axis,
                    floor: if views.len() > 3 { 128. } else { 100. },
                };
                let mut piece = self.chart(cx, c, view, layout, &anchor);
                piece.element = book.trace_drag.chart(cx, c.id, piece.element);
                if let Some(lesson) = self.lesson() {
                    let chart = lesson.anchors.chart.clone();
                    piece.element = piece.element.anchor_handle(chart);
                }
                pieces.push(piece);
            }
        }
        stack = stack.children(rows::arrange(cx, &shown, pieces, space));

        if let Some(error) = book.error.as_ref().or(book.calculation_error().as_ref()) {
            root = root.child(small(error.clone()).padding_x(16.).color(C::Danger));
        }
        root = root.children(self.trigger_strip(cx));
        if let Some(selection) = &book.selection {
            root = root.child(self.strip(selection, cx));
            if selection.more {
                root = root.child(style::dialog(self.details(selection, cx), &cx.theme()));
            }
        }
        root = root.child(stack);
        if let Some(menu) = book.menu {
            root = root.child(self.popup(cx, anchor, menu));
        }
        self.framed(cx, toolbar, root)
    }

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

    fn chart(
        self,
        cx: Ui<'_, '_>,
        c: &Chart,
        view: Viewport,
        Layout {
            width,
            right,
            tag,
            axis,
            floor,
        }: Layout,
        anchor: &AnchorHandle,
    ) -> Piece {
        let id = c.id;
        let clock = c.clock;
        let window = view.window;
        let ChartCursor {
            hover,
            pinned,
            at: inspected,
        } = self.inspection(clock, view);
        let cursor = hover
            .or(pinned.map(|us| (us - window.start) as f64 / window.span as f64))
            .or_else(|| {
                if self.linked(c, view).is_some() {
                    return None;
                }
                view.playhead
                    .map(|us| us.saturating_sub(window.start) as f64 / window.span as f64)
            });
        let dual = c.axis(Side::Right).is_some();
        let mut legend = grow(line().height(28.).gap(8.).scroll_x());
        // Paint the reference first so it never obscures a matching live trace.
        let mut series = self.reference_series(c, cx);
        let references = series.len();
        let mut visible_names = Vec::new();
        let chart_name = c.name();
        // A lone trace has the header to itself.
        let alone = c.traces.len() == 1;
        let compact = c.traces.iter().filter(|t| c.visible(t)).count() <= 4;
        let mut readout = hover
            .filter(|_| self.charts().selection.is_none() && compact)
            .map(|x| readout(window.at(x)));
        for t in &c.traces {
            let signal = t.signal;
            if let Some((driver, reason)) = self.charts().missing(signal) {
                let name = self.charts().derived_name(signal).unwrap_or(driver);
                let reason = format!("{driver} unavailable · {reason}");
                let label = if t.label.is_empty() { name } else { &t.label };
                legend = legend.child(rxui::tooltip(
                    cx,
                    quiet(format!("{label} · Rebind"))
                        .key(format!("rebind-{}-{signal}", id.0))
                        .flex_shrink(0.)
                        .color(C::Warning)
                        .on_click(cx.listener(|app, _, cx| app.review_workspace(cx))),
                    reason,
                ));
                continue;
            }
            let shown = c.visible(t);
            let name = self.trace_label(t);
            let color = trace_ink(t.color, cx);
            let name_button = style::name_button(name)
                .key(format!("trace-{}-{}", id.0, signal))
                .max_width(if alone { f32::MAX } else { 196. })
                .min_width(0.)
                .flex_shrink(1.)
                .color(if shown { C::Text } else { C::TextDisabled });
            let name_button = if let Some(selection) = &self.charts().selection
                && shown
            {
                let focus = Focus {
                    chart: id,
                    signal,
                    clock,
                    isolated: view.isolated,
                };
                name_button
                    .color(if selection.focus == focus {
                        color
                    } else {
                        cx.theme().color(C::Text)
                    })
                    .on_click(cx.listener(move |app, _, _| {
                        if let Some(s) = &mut app.charts().selection
                            && s.focus.clock == clock
                            && s.focus.isolated == focus.isolated
                            && s.stats(signal).is_some()
                        {
                            s.select(focus)
                        } else {
                            app.start_measure(Some((id, signal)), None);
                        }
                    }))
            } else {
                self.trigger(
                    cx,
                    anchor,
                    Menu::Trace(id, signal, verlet_ui::layout::trace::Page::Actions),
                    name_button,
                )
            };
            let name_button = verlet_ui::drag::legend(cx, name_button, c, t, name);
            let mut entry = line()
                .gap(2.)
                .height(24.)
                .min_width(0.)
                .flex_shrink(if alone { 1. } else { 0. })
                .child(
                    style::swatch(
                        22.,
                        if shown {
                            color
                        } else {
                            cx.theme().color(C::TextMuted)
                        },
                    )
                    .key(format!("swatch-{}-{}", id.0, signal))
                    .accessibility_label(format!("{} {name}", if shown { "Hide" } else { "Show" }))
                    .on_click(
                        cx.listener(move |app, _, _| app.edit_chart(Edit::Toggle(id, signal))),
                    ),
                );
            let mut detail = format!("{} · {clock} clock", self.detail(signal));
            let mut note = None;
            if let Self::Live(w) = self
                && let Some(r) = w.row(self.driver(signal))
                && !r.running()
            {
                note = Some((
                    status(r),
                    if r.failure.is_some() {
                        C::Danger
                    } else {
                        C::TextMuted
                    },
                ));
            }
            if shown {
                let data = self.history(signal, window);
                let event = self.readout(&data, view, inspected);
                let waiting = data.waiting();
                let incomplete = self.charts().incomplete(signal);
                let state = match event {
                    Some(Event::Sample(v)) => {
                        detail.push_str(&format!(
                            " · {} {}",
                            v.value
                                .variant(self.descriptor(signal))
                                .unwrap_or_else(|| v.value.to_string()),
                            unit(t)
                        ));
                        // The pending tail already reports the last settled timestamp.
                        if waiting.is_none()
                            || data.events().iter().next_back().map(Event::time) != Some(v.time_us)
                        {
                            detail.push_str(&format!(" @ {} µs", v.time_us));
                        }
                        None
                    }
                    Some(Event::Gap { count, reason, .. }) => {
                        detail.push_str(&format!(" · {reason}"));
                        Some((format!("Gap ×{count}"), C::Warning))
                    }
                    Some(Event::WarmingUp { .. }) => Some(("Warming up".into(), C::TextMuted)),
                    Some(Event::Invalid { reason, .. }) => {
                        detail.push_str(&format!(" · {reason}"));
                        Some(("Invalid".into(), C::Warning))
                    }
                    None if waiting.is_some() => Some(("Waiting".into(), C::TextMuted)),
                    None if matches!(signal, SignalId::Derived(_))
                        && self.charts().calculated(signal).is_none() =>
                    {
                        Some(("Calculating…".into(), C::TextMuted))
                    }
                    None => Some(("—".into(), C::TextMuted)),
                };
                note = note.or(state);
                if let Some(waiting) = waiting {
                    detail.push_str(&format!(" · {waiting}"));
                }
                if incomplete > 0 {
                    detail.push_str(&format!(" · {incomplete} incomplete"));
                    note.get_or_insert_with(|| (format!("{incomplete} incomplete"), C::Warning));
                }
                entry = entry.child(rxui::tooltip(cx, name_button, detail));
                if inspected.is_some()
                    && let Some(Event::Sample(v)) = event
                {
                    let value = verlet_ui::chart::value(v.value, color, self.descriptor(signal));
                    if let Some(panel) = readout.take() {
                        readout = Some(panel.child(reading(name, color, value)));
                    } else {
                        entry = entry.child(value);
                    }
                }
                visible_names.push(name);
                series.push(Series {
                    data,
                    ink: color,
                    side: t.side,
                    step: verlet_ui::chart::step(self.descriptor(signal)),
                });
            } else {
                entry = entry.child(rxui::tooltip(cx, name_button, format!("{detail} · Hidden")));
            }
            if let Some((note, tone)) = note {
                entry = entry.child(small(note).color(tone).flex_shrink(0.));
            }
            if dual {
                entry = entry.child(
                    small(match t.side {
                        Side::Left => "L",
                        Side::Right => "R",
                    })
                    .margin_x(3.),
                );
            }
            legend = legend.child(entry);
        }
        // Names and values stay readable in the guide, but have no menus.
        let legend = legend.inert(self.lesson().is_some());
        let mut plot = Plot::new(
            series,
            window,
            cx.theme().color(C::Divider),
            cx.theme().color(C::Warning),
            cursor,
        );
        plot.guides = match self.lesson() {
            Some(lesson) => c
                .traces
                .iter()
                .position(|t| t.signal == SignalId::Raw(lesson.speed))
                .and_then(|speed| lesson.guides(speed)),
            None => self.guides(c, view, &plot, cx),
        };
        if let Some(guides) = &mut plot.guides {
            for (index, _) in &mut guides.points {
                *index += references;
            }
        }
        let (left_axis, right_axis) = (plot.left, plot.right);
        let name = rows::title(
            cx,
            id,
            heading(chart_name.clone())
                .font_size(17.)
                .max_width(148.)
                .text_overflow(TextOverflow::Ellipsis),
        )
        .inert(self.lesson().is_some());
        let mut notes = vec![];
        let mut offsets = Vec::new();
        for (side, axis) in [(Side::Left, left_axis), (Side::Right, right_axis)] {
            if let Some(trace) = c.axis(side) {
                let side = match side {
                    Side::Left => "L",
                    Side::Right => "R",
                };
                notes.push(
                    small(if dual {
                        format!("{side}  {}", unit(trace))
                    } else {
                        unit(trace)
                    })
                    .max_width(80.)
                    .text_overflow(TextOverflow::Ellipsis),
                );
                if axis.base != 0 {
                    offsets.push(format!("{side}   Δ from {}", axis.base));
                }
            }
        }
        if tag {
            notes.push(clock_tag(clock));
        }
        let mut actions = line().gap(4.).height(36.);
        if self.charts().maximized() == Some(id) {
            actions =
                actions
                    .child(quiet("Restore").on_click(
                        cx.listener(move |app, _, _| app.edit_chart(Edit::Maximize(id))),
                    ));
        }
        let mut add = self.trigger(
            cx,
            anchor,
            Menu::Add(Some(id)),
            quiet("+ Trace")
                .accessibility_label(format!("Add trace to {chart_name}"))
                .padding_x(4.)
                .key(format!("add-trace-{}", id.0)),
        );
        if let Some(lesson) = self.lesson() {
            // The picker can have the anchor of the button.
            let button = row()
                .child(add.focus_handle(lesson.add.clone()))
                .anchor_handle(lesson.anchors.add.clone());
            add = self.gate(Control::AddTrace, button);
        }
        let menu = self.trigger(
            cx,
            anchor,
            Menu::Chart(id),
            icon_button(Icon::ELLIPSIS)
                .key(format!("menu-{}", id.0))
                .accessibility_label(format!("Chart actions for {chart_name}")),
        );
        actions = actions.child(add).child(self.gate(Control::Other, menu));
        let header = header(name, notes, legend, actions);
        let describe = |graph: Element| {
            graph
                .key(format!("chart-{}", id.0))
                .accessibility_role(rxui::SemanticRole::Image)
                .accessibility_label(format!("{chart_name} over time"))
                .accessibility_description(format!(
                    "{}. {} ms, {clock} clock.{}",
                    if visible_names.is_empty() {
                        "No visible traces".to_owned()
                    } else {
                        visible_names.join(", ")
                    },
                    window.span as f64 / 1000.,
                    match self {
                        Self::Live(w) if w.lesson.is_some() => "",
                        Self::Live(_) => " Space toggles freeze.",
                        Self::Replay(..) => " Space toggles playback.",
                    },
                ))
        };
        let active = |side| c.traces.iter().any(|t| t.side == side && c.visible(t));
        let primary = c
            .traces
            .iter()
            .find(|t| c.visible(t) && self.charts().missing(t.signal).is_none())
            .map(|t| (c.id, t.signal));
        let body = body(
            cx,
            id.0,
            plot,
            [active(Side::Left), active(Side::Right)],
            !right,
            hover.zip(readout),
            |graph| self.interact(cx, describe(graph), clock, view, hover, primary),
        );
        let ticks = axis.then(|| fitted_ticks(window, width));
        let base = if axis { AXIS } else { 0. };
        let footer =
            verlet_ui::chart::footer(self.pins(c, view, cx), compact, hover.map(|x| window.at(x)));
        let trials = match self.lesson() {
            Some(_) => None,
            None => self.trial_strip(c, cx),
        };
        let below = if footer.is_some() { FOOTER + GAP } else { 0. }
            + if trials.is_some() {
                reference::STRIP
            } else {
                0.
            };
        let mut children = vec![body];
        children.extend(ticks);
        children.extend(trials);
        children.extend(footer);
        children.extend(rows::zones(
            cx,
            self.charts().moving,
            self.charts().layout(),
            id,
        ));
        Piece {
            element: column().fill_width().gap(GAP).key(id.0).child(header),
            offsets,
            children,
            below,
            base,
            content: floor + base,
        }
    }

    fn interact(
        self,
        cx: Ui<'_, '_>,
        graph: Element,
        clock: ClockSource,
        view: Viewport,
        hover: Option<f64>,
        primary: Option<(ChartId, SignalId)>,
    ) -> Element {
        if self.lesson().is_some() {
            return graph.focusable(false);
        }
        let isolated = view.isolated;
        let end = view.end;
        let graph = graph
            .on_key_down(cx.listener(move |app, e: &KeyInput, _| {
                if let Some(s) = &mut app.charts().selection
                    && s.focus.clock == clock
                    && s.focus.isolated == isolated
                {
                    match e.event.key {
                        KeyboardKey::ArrowLeft | KeyboardKey::ArrowRight => {
                            s.step(e.event.key == KeyboardKey::ArrowRight);
                            app.charts().pinned = None;
                            e.prevent_default();
                            return;
                        }
                        KeyboardKey::Escape => {
                            app.charts().selection = None;
                            e.prevent_default();
                            return;
                        }
                        _ => {}
                    }
                }
                if e.event.key == KeyboardKey::Space && !e.event.repeat {
                    if app.media.selected.is_some() {
                        app.playback().toggle(Instant::now());
                    } else {
                        app.active().work.toggle_freeze();
                    }
                    e.prevent_default();
                }
            }))
            .on_pointer_move(cx.listener(move |app, e: &PointerInput, _| {
                if let Some(s) = &mut app.charts().selection
                    && s.focus.clock == clock
                    && s.focus.isolated == isolated
                {
                    s.drag_to(view.window.at(fraction(e)));
                }
                app.charts().cursor = Some((clock, fraction(e), isolated));
                if app.media.selected.is_none() {
                    let w = &mut app.active().work;
                    if let Some(origin) = w.dragging
                        && let Some(delta) = e.drag_delta()
                        && delta[0].abs() > 2.
                    {
                        w.freeze();
                        let shift = (delta[0] / e.bounds.width.max(1.) * w.span as f32) as i64;
                        w.pan(clock, end, origin.saturating_add_signed(shift));
                    }
                }
            }))
            .on_hover(cx.listener(|app, e: &HoverEvent, _| {
                if !e.hovered {
                    app.charts().cursor = None;
                }
            }))
            .on_wheel(cx.listener(move |app, e: &WheelInput, _| {
                if e.delta[1] == 0. {
                    return;
                }
                let factor = (f64::from(e.delta[1]) * 0.005).exp();
                if app.media.selected.is_some() {
                    let p = app.playback();
                    p.charts.invalidate();
                    p.span = (p.span as f64 * factor).clamp(10_000., 9_999_000.) as u64;
                } else {
                    let w = &mut app.active().work;
                    let span = (w.span as f64 * factor).clamp(100_000., WINDOW_US as f64) as u64;
                    w.zoom(clock, end, hover.unwrap_or(0.5), span);
                }
                e.prevent_default();
            }));
        graph
            .on_pointer_down(cx.listener(move |app, e: &PointerInput, _| {
                if e.button != Some(PointerButton::Primary) {
                    return;
                }
                e.capture_pointer();
                e.focus();
                let us = view.window.at(fraction(e));
                let selection = app
                    .charts()
                    .selection
                    .as_mut()
                    .filter(|s| s.focus.clock == clock && s.focus.isolated == isolated);
                if e.modifiers.shift {
                    if let Some((chart, signal)) = primary {
                        let signal = selection
                            .filter(|s| s.focus.chart == chart)
                            .map_or(signal, |s| s.focus.signal);
                        app.start_measure(Some((chart, signal)), Some(us));
                    }
                } else if let Some(s) = selection {
                    let tolerance =
                        (view.window.span as f64 * 8. / f64::from(e.bounds.width.max(1.))) as u64;
                    s.press(us, tolerance);
                    app.charts().pinned = None;
                } else if app.media.selected.is_none() {
                    let w = &mut app.active().work;
                    w.dragging = Some(w.offset(clock));
                    w.charts.cursor = Some((clock, fraction(e), isolated));
                }
            }))
            .on_pointer_up(cx.listener(|app, _, _| app.end_drag()))
            .on_pointer_cancel(cx.listener(|app, _, _| app.end_drag()))
    }
}

fn clock_tag(clock: ClockSource) -> Element {
    line()
        .gap(4.)
        .flex_shrink(0.)
        .child(clock_icon())
        .child(small(format!("{clock} clock")))
}

fn clock_icon() -> Element {
    icon(style::CLOCK.clone())
        .size(13., 13.)
        .color(C::TextMuted)
}

fn unit(t: &Trace) -> String {
    t.unit
        .as_ref()
        .map_or_else(|| "?".into(), ToString::to_string)
}
