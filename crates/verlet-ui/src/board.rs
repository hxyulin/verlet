//! The chart workspace of one recording: several charts, each with traces
//! on a left and a right axis, the trace and chart menus, the A/B
//! measurement and the frequency analysis. The host supplies the playhead
//! and mounts the board inside its own view.
mod analysis;
mod measure;
mod menus;

use crate::{
    Side, chart,
    history::{Event, History},
    layout::{Chart, ChartId, Edit, Layout, SignalId, Source, Trace, view as tiles},
    measure::{Focus, Selection},
    plot::{Plot, Series, Window, held, nearest, visible},
    style::{self, grow, heading, line, mono, panel, quiet, rule, small, spacer},
    tracks::{Track, Tracks},
};
pub use analysis::Inspection;
use rxui::{
    AnchorHandle, Element, HoverEvent, Icon, IntoElement, KeyInput, KeyboardKey, Listener,
    PointerButton, PointerInput, TextOverflow, ThemeColor as C, ViewContext, WheelInput, column,
    icon, icon_button,
    taffy::prelude::{FlexWrap, JustifyContent},
};
use std::{cell::Cell, collections::VecDeque, rc::Rc};
use verlet_core::{ClockSource, ScalarType, Type, WatchEvent};

const MIN_SPAN: u64 = 10_000;
const MAX_SPAN: u64 = 9_999_000;
/// Layouts kept for undo.
const UNDO: usize = 64;

/// The view that mounts a [`Board`].
pub trait Host: Sized + 'static {
    /// `None` drops the event, for a listener that outlives its board.
    fn board(&mut self) -> Option<&mut Board>;
    /// Space on a focused chart plays or pauses.
    fn toggle_play(&mut self);
    /// Hold the playhead. A measurement keeps the window it started in.
    fn pause(&mut self);
}

/// The open popover.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Menu {
    Add(Option<ChartId>),
    Chart(ChartId),
    Trace(ChartId, SignalId, crate::layout::trace::Page),
}

#[derive(Clone, Copy)]
struct Viewport {
    window: Window,
    /// Source time of the newest observation at the playhead.
    playhead: Option<u64>,
}

impl<V: Host> tiles::Host for V {
    fn moving(&mut self) -> Option<&mut Option<tiles::Moving>> {
        self.board().map(|b| &mut b.moving)
    }

    fn resize(&mut self, step: crate::layout::rows::Resize) {
        if let Some(board) = self.board()
            && let Some(before) = board.resizing.apply(&mut board.layout, step)
        {
            board.remember(before);
        }
    }

    fn trace_inputs(&mut self) -> Option<(&mut String, &mut String)> {
        let board = self.board()?;
        Some((&mut board.input, &mut board.color_input))
    }

    fn arrange(&mut self, edit: Edit) {
        if let Some(board) = self.board() {
            let _ = board.edit(edit);
        }
    }
}

impl<V: Host> crate::drag::Host for V {
    fn trace_drag(&mut self) -> Option<&mut crate::drag::TraceDrag> {
        self.board().map(|b| &mut b.trace_drag)
    }

    fn drop_trace(&mut self, edit: Edit) {
        if let Some(board) = self.board() {
            let _ = board.edit(edit);
        }
    }
}

pub struct Board {
    trace_drag: crate::drag::TraceDrag,
    moving: Option<tiles::Moving>,
    stack: rxui::ScrollHandle,
    tracks: Rc<Tracks>,
    layout: Layout,
    history: VecDeque<Layout>,
    resizing: crate::layout::rows::Resizing<()>,
    next_id: usize,
    /// Recorder elapsed time of the playhead. The host sets it while it
    /// draws each frame.
    position: Cell<u64>,
    span: u64,
    selection: Option<Selection>,
    /// The pointer as a fraction of the plot width, on one clock.
    cursor: Option<(ClockSource, f64)>,
    menu: Option<Menu>,
    /// Draft text of the open menu: a search or a new name.
    input: String,
    color_input: String,
    error: Option<String>,
    analysis: Option<Inspection>,
}

impl Board {
    /// Plot the first two signals. Signals with one unit share a chart.
    pub fn open(tracks: Rc<Tracks>) -> Self {
        let span = tracks.recording.duration_us().clamp(100_000, 5_000_000);
        let mut board = Self {
            tracks,
            layout: Layout::default(),
            trace_drag: Default::default(),
            moving: None,
            stack: rxui::ScrollHandle::new(),
            history: VecDeque::new(),
            resizing: Default::default(),
            next_id: 0,
            position: Cell::new(0),
            span,
            selection: None,
            cursor: None,
            menu: None,
            input: String::new(),
            color_input: String::new(),
            error: None,
            analysis: None,
        };
        for track in 0..board.tracks.tracks.len().min(2) {
            let source = board.source(track);
            let to = board
                .layout
                .charts
                .iter()
                .find(|c| c.placement(&source).is_ok_and(|side| side == Side::Left))
                .map(|c| c.id);
            let _ = board.layout.place(&mut board.next_id, source, None, to);
        }
        board
    }

    pub fn tracks(&self) -> &Rc<Tracks> {
        &self.tracks
    }

    pub fn source(&self, track: usize) -> Source {
        let t = &self.tracks.tracks[track];
        Source {
            id: SignalId::Raw(track),
            clock: self.tracks.clock(t),
            unit: t.descriptor.unit.clone(),
        }
    }

    pub fn charts(&self) -> &[Chart] {
        &self.layout.charts
    }

    pub fn maximized(&self) -> Option<ChartId> {
        self.layout.maximized
    }

    /// A chart shows this recorded signal.
    pub fn visible(&self, track: usize) -> bool {
        self.layout.visible(SignalId::Raw(track))
    }

    /// The first trace of a signal, for the color of its rows elsewhere.
    pub fn trace(&self, track: usize) -> Option<&Trace> {
        self.layout
            .charts
            .iter()
            .flat_map(|c| &c.traces)
            .find(|t| t.signal == SignalId::Raw(track))
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn selection(&self) -> Option<&Selection> {
        self.selection.as_ref()
    }

    pub fn span(&self) -> u64 {
        self.span
    }

    /// Move the playhead to a recorder elapsed time.
    pub fn seek(&self, us: u64) {
        self.position
            .set(us.min(self.tracks.recording.duration_us()));
    }

    /// Apply one edit as one undo step. A rejected edit changes nothing
    /// and reports why above the charts.
    pub fn edit(&mut self, edit: Edit) -> Result<(), String> {
        self.finish_resize();
        let before = self.layout.clone();
        let result = self
            .layout
            .apply(&mut self.next_id, edit)
            .and_then(|()| self.layout.check_limits());
        self.menu = None;
        if let Err(error) = result {
            self.layout = before;
            self.error = Some(error.into());
            return Err(error.into());
        }
        if before != self.layout {
            self.remember(before);
            self.check_focus();
            self.release_hidden();
        }
        self.error = None;
        Ok(())
    }

    fn remember(&mut self, before: Layout) {
        if self.history.len() == UNDO {
            self.history.pop_front();
        }
        self.history.push_back(before);
    }

    fn finish_resize(&mut self) {
        if let Some(before) = self.resizing.finish(&self.layout) {
            self.remember(before);
        }
    }

    pub fn can_undo(&self) -> bool {
        self.resizing.changed(&self.layout)
            || self.history.iter().any(|layout| layout != &self.layout)
    }

    pub fn undo(&mut self) {
        self.finish_resize();
        while let Some(layout) = self.history.pop_back() {
            if self.layout == layout {
                continue;
            }
            self.layout = layout;
            self.check_focus();
            self.release_hidden();
            self.menu = None;
            self.error = None;
            self.cursor = None;
            break;
        }
    }

    /// Show a hidden signal, hide a shown one or plot a new one.
    pub fn toggle(&mut self, track: usize) {
        let _ = self.edit(Edit::ToggleSignal(self.source(track)));
    }

    /// Show a signal. One that no chart holds gets a new chart.
    pub fn plot(&mut self, track: usize) {
        let _ = self.edit(Edit::Plot(self.source(track)));
    }

    fn release_hidden(&self) {
        self.tracks.release(|i| self.visible(i));
    }

    /// End a measurement whose trace is gone or hidden.
    fn check_focus(&mut self) {
        if let Some(s) = &self.selection
            && !self
                .shown()
                .any(|c| c.id == s.focus.chart && c.shows(s.focus.signal))
        {
            self.selection = None;
        }
    }

    fn zoom(&mut self, factor: f64) {
        self.span = (self.span as f64 * factor).clamp(MIN_SPAN as f64, MAX_SPAN as f64) as u64;
    }

    fn shown(&self) -> impl Iterator<Item = &Chart> {
        self.layout
            .charts
            .iter()
            .filter(|c| self.layout.maximized.is_none_or(|id| id == c.id))
    }

    fn viewport(&self, clock: ClockSource) -> Viewport {
        let (window, playhead) = self.tracks.window(clock, self.position.get(), self.span);
        Viewport { window, playhead }
    }

    fn track(&self, id: SignalId) -> &Track {
        &self.tracks.tracks[id.raw().expect("a recording has raw signals only")]
    }

    fn data(&self, id: SignalId, window: Window) -> History {
        History::Raw(self.tracks.history(self.track(id), window))
    }

    fn trace_label<'a>(&'a self, t: &'a Trace) -> &'a str {
        if t.label.is_empty() {
            &self.track(t.signal).label
        } else {
            &t.label
        }
    }

    /// The source time that readouts on this clock refer to. The pointer
    /// wins, then the active measurement cursor. `None` reads at the playhead.
    fn inspected(&self, clock: ClockSource, window: Window) -> Option<u64> {
        self.cursor
            .filter(|(c, _)| *c == clock)
            .map(|(_, x)| window.at(x))
            .or_else(|| {
                self.selection
                    .as_ref()
                    .filter(|s| s.focus.clock == clock)
                    .map(|s| s.at[s.active])
            })
    }

    /// The last observation of a recorded signal at the cursor or, without
    /// one, at the playhead.
    pub fn reading(&self, track: usize) -> Option<WatchEvent> {
        let t = &self.tracks.tracks[track];
        let view = self.viewport(self.tracks.clock(t));
        let at = self
            .inspected(self.tracks.clock(t), view.window)
            .or(view.playhead)?;
        self.tracks.event_at(t, at)
    }

    fn readout<'h>(data: &'h History, view: Viewport, inspected: Option<u64>) -> Option<Event<'h>> {
        match inspected {
            Some(us) => nearest(data.events(), us),
            None => view
                .playhead
                .and_then(|us| held(visible(data, view.window), us)),
        }
    }
}

/// The host view while one frame is built.
struct Ui<'a, 'b, V: Host> {
    cx: &'a ViewContext<'b, V>,
}

impl<V: Host> Ui<'_, '_, V> {
    fn on<E: 'static>(&self, act: impl Fn(&mut Board, &E) + 'static) -> Listener<E> {
        self.cx.listener(move |host: &mut V, event: &E, _| {
            if let Some(board) = host.board() {
                act(board, event);
            }
        })
    }

    fn edit<E: 'static>(&self, edit: Edit) -> Listener<E> {
        self.on(move |board, _| drop(board.edit(edit.clone())))
    }

    fn theme(&self) -> rxui::Theme {
        self.cx.theme()
    }
}

fn unit(t: &Trace) -> String {
    t.unit
        .as_ref()
        .map_or_else(|| "?".into(), ToString::to_string)
}

fn clock_tag(clock: ClockSource) -> Element {
    line()
        .gap(4.)
        .flex_shrink(0.)
        .child(
            icon(style::CLOCK.clone())
                .size(13., 13.)
                .color(C::TextMuted),
        )
        .child(small(format!("{clock} clock")))
}

impl Board {
    /// Render the charts at the playhead set by [`Self::seek`].
    pub fn view<V: Host>(&self, cx: &ViewContext<'_, V>) -> Element {
        let cx = &Ui { cx };
        let anchor = AnchorHandle::new();
        let measuring = self.selection.is_some();
        let mut toolbar = line()
            .fill_width()
            .height(38.)
            .padding_x(12.)
            .flex_shrink(0.)
            .scroll_x()
            .key("chart-toolbar")
            .child(heading("Replay"))
            .child(spacer());
        // One shared clock is stated once. Only a mixed stack labels each chart.
        let mut clocks = self.shown().map(|c| c.clock);
        let shared = clocks
            .next()
            .filter(|first| clocks.all(|clock| clock == *first));
        if let Some(clock) = shared {
            toolbar = toolbar.child(clock_tag(clock));
        }
        toolbar = toolbar
            .child(small(chart::span_label(self.span)).flex_shrink(0.))
            .child(
                quiet(if measuring { "Done" } else { "Measure" })
                    .leading_icon(style::MEASURE.clone())
                    .padding_x(5.)
                    .flex_shrink(0.)
                    .key("measure")
                    .disabled(!measuring && self.layout.charts.is_empty())
                    .on_click(cx.cx.listener(move |host: &mut V, _, _| {
                        if !measuring {
                            host.pause();
                        }
                        if let Some(board) = host.board() {
                            if measuring {
                                board.selection = None;
                            } else {
                                board.start_measure(None, None);
                            }
                        }
                    })),
            )
            .child(
                icon_button(Icon::ROTATE_CCW)
                    .key("undo-chart")
                    .flex_shrink(0.)
                    .accessibility_label("Undo chart edit")
                    .disabled(!self.can_undo())
                    .on_click(cx.on(|board, _| board.undo())),
            )
            .child(
                self.trigger(
                    cx,
                    &anchor,
                    Menu::Add(None),
                    self.trace_drag.add_button(
                        cx.cx,
                        quiet("+ Chart")
                            .padding_x(5.)
                            .flex_shrink(0.)
                            .key("add-chart"),
                    ),
                ),
            );
        let mut root = panel().background(C::Background).child(toolbar);
        if let Some(error) = &self.error {
            root = root.child(
                small(error.clone())
                    .key("chart-error")
                    .padding_x(16.)
                    .color(C::Danger),
            );
        }
        if let Some(selection) = &self.selection {
            root = root.child(self.strip(selection, cx));
            if selection.more {
                root = root.child(style::dialog(self.details(selection, cx), &cx.theme()));
            }
        }
        let mut stack = grow(
            column()
                .key("chart-stack")
                .fill_width()
                .scroll_y()
                .scroll_handle(self.stack.clone())
                .padding_x(12.)
                .padding_y(4.),
        );
        if self.layout.charts.is_empty() {
            stack = self
                .trace_drag
                .new_chart(cx.cx, stack)
                .justify_content(JustifyContent::CENTER)
                .child(heading("No charts"))
                .child(small("Drag a signal here or choose + Chart."));
        }
        let right = self.shown().any(|c| c.axis(Side::Right).is_some());
        let rows = if self.maximized().is_some() {
            self.shown().map(std::slice::from_ref).collect()
        } else {
            self.layout.rows()
        };
        let pieces = self
            .shown()
            .map(|c| {
                self.chart(
                    cx,
                    c,
                    self.viewport(c.clock),
                    right,
                    shared.is_none(),
                    &anchor,
                )
            })
            .collect();
        let space = self
            .stack
            .state(cx.cx)
            .map(|s| [s.viewport[0] - 24., s.viewport[1] - 8.]);
        stack = stack.children(tiles::arrange(cx.cx, &rows, pieces, space));
        root = root
            .child(stack)
            .children(self.trace_drag.cursor(&self.layout.charts))
            .children(self.moving.and_then(|m| m.cursor(&self.layout.charts)));
        if let Some(menu) = self.menu {
            root = root.child(self.popup(cx, anchor, menu));
        }
        if let Some(analysis) = &self.analysis {
            root = root.child(style::dialog(analysis.dialog(cx), &cx.theme()));
        }
        root
    }

    fn chart<V: Host>(
        &self,
        cx: &Ui<'_, '_, V>,
        c: &Chart,
        view: Viewport,
        right: bool,
        tag: bool,
        anchor: &AnchorHandle,
    ) -> tiles::Piece {
        let theme = cx.theme();
        let (id, clock, window) = (c.id, c.clock, view.window);
        let hover = self.cursor.filter(|(d, _)| *d == clock).map(|(_, x)| x);
        let linked = self.linked(c).is_some();
        let inspected = self.inspected(clock, window);
        let cursor = hover.or_else(|| {
            view.playhead
                .filter(|_| !linked)
                .map(|us| us.saturating_sub(window.start) as f64 / window.span as f64)
        });
        let dual = c.axis(Side::Right).is_some();
        let compact = c.traces.iter().filter(|t| c.visible(t)).count() <= 4;
        let mut legend = grow(line().height(28.).gap(8.).scroll_x());
        let mut series = Vec::new();
        let mut names = Vec::new();
        let mut readout = hover
            .filter(|_| self.selection.is_none() && compact)
            .map(|x| chart::readout(window.at(x)));
        for t in &c.traces {
            let signal = t.signal;
            let shown = c.visible(t);
            let name = self.trace_label(t);
            let color = t.color.ink(&theme);
            let name_button = style::name_button(name)
                .key(format!("trace-{}-{signal}", id.0))
                .max_width(196.)
                .color(if shown { C::Text } else { C::TextDisabled });
            // While measuring, a name moves the focus instead of opening its menu.
            let name_button = if let Some(selection) = &self.selection
                && shown
            {
                let focus = Focus {
                    chart: id,
                    signal,
                    clock,
                    isolated: None,
                };
                name_button
                    .color(if selection.focus == focus {
                        color
                    } else {
                        theme.color(C::Text)
                    })
                    .on_click(cx.on(move |board, _| {
                        if let Some(s) = &mut board.selection
                            && s.focus.clock == clock
                            && s.stats(signal).is_some()
                        {
                            s.select(focus);
                        } else {
                            board.start_measure(Some((id, signal)), None);
                        }
                    }))
            } else {
                self.trigger(
                    cx,
                    anchor,
                    Menu::Trace(id, signal, crate::layout::trace::Page::Actions),
                    name_button,
                )
            };
            let name_button = crate::drag::legend(cx.cx, name_button, c, t, name);
            let mut entry = line().gap(2.).height(24.).flex_shrink(0.).child(
                style::swatch(
                    22.,
                    if shown {
                        color
                    } else {
                        theme.color(C::TextMuted)
                    },
                )
                .key(format!("swatch-{}-{signal}", id.0))
                .accessibility_label(format!("{} {name}", if shown { "Hide" } else { "Show" }))
                .on_click(cx.edit(Edit::Toggle(id, signal))),
            );
            let mut detail = format!("{} · {clock} clock", self.track(signal).detail());
            let mut note = None;
            if shown {
                let data = self.data(signal, window);
                match Self::readout(&data, view, inspected) {
                    Some(Event::Sample(v)) => {
                        detail.push_str(&format!(" · {} {} @ {} µs", v.value, unit(t), v.time_us));
                        let value = chart::value(v.value, color);
                        match readout.take() {
                            Some(panel) => {
                                readout = Some(panel.child(chart::reading(name, color, value)));
                            }
                            None => note = Some(value),
                        }
                    }
                    Some(Event::Gap { count, reason, .. }) => {
                        detail.push_str(&format!(" · {reason}"));
                        note = Some(small(format!("Gap ×{count}")).color(C::Warning));
                    }
                    Some(Event::WarmingUp { .. }) => note = Some(small("Warming up")),
                    Some(Event::Invalid { reason, .. }) => {
                        detail.push_str(&format!(" · {reason}"));
                        note = Some(small("Invalid").color(C::Warning));
                    }
                    None => note = Some(small("—")),
                }
                names.push(name);
                series.push(Series {
                    data,
                    ink: color,
                    side: t.side,
                    step: matches!(
                        self.track(signal).descriptor.ty,
                        Type::Scalar(ScalarType::Bool)
                    ),
                });
            } else {
                detail.push_str(" · Hidden");
            }
            entry = entry
                .child(rxui::tooltip(cx.cx, name_button, detail))
                .children(note);
            if dual {
                entry = entry.child(small(match t.side {
                    Side::Left => "L",
                    Side::Right => "R",
                }));
            }
            legend = legend.child(entry);
        }
        let mut plot = Plot::new(
            series,
            window,
            theme.color(C::Divider),
            theme.color(C::Warning),
            cursor,
        );
        plot.guides = self.guides(c, &plot, &theme);
        let chart_name = c.name();
        let mut title = line()
            .gap(7.)
            .height(36.)
            .flex_basis(if dual { 426. } else { 350. })
            .flex_grow(1.)
            .child(tiles::title(
                cx.cx,
                id,
                heading(chart_name.clone())
                    .font_size(17.)
                    .max_width(148.)
                    .text_overflow(TextOverflow::Ellipsis),
            ));
        let mut offsets = Vec::new();
        for (side, axis) in [(Side::Left, plot.left), (Side::Right, plot.right)] {
            if let Some(trace) = c.axis(side) {
                let side = match side {
                    Side::Left => "L",
                    Side::Right => "R",
                };
                title = title.child(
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
            title = title.child(clock_tag(clock));
        }
        let title = title.child(rule()).child(legend);
        let mut actions = line().gap(4.).height(36.);
        if self.layout.maximized == Some(id) {
            actions = actions.child(
                quiet("Restore")
                    .key("restore-chart")
                    .on_click(cx.edit(Edit::Maximize(id))),
            );
        }
        actions = actions
            .child(
                self.trigger(
                    cx,
                    anchor,
                    Menu::Add(Some(id)),
                    quiet("+ Trace")
                        .accessibility_label(format!("Add trace to {chart_name}"))
                        .padding_x(4.)
                        .key(format!("add-trace-{}", id.0)),
                ),
            )
            .child(
                self.trigger(
                    cx,
                    anchor,
                    Menu::Chart(id),
                    icon_button(Icon::ELLIPSIS)
                        .key(format!("menu-{}", id.0))
                        .accessibility_label(format!("Chart actions for {chart_name}")),
                ),
            );
        let header = line()
            .fill_width()
            .padding_y(3.)
            .gap(2.)
            .layout(|style| style.flex_wrap = FlexWrap::Wrap)
            .child(title)
            .child(actions);
        let description = format!(
            "{}. {} ms, {clock} clock. Space toggles playback.",
            if names.is_empty() {
                "No visible traces".to_owned()
            } else {
                names.join(", ")
            },
            window.span as f64 / 1000.,
        );
        let active = |side| c.traces.iter().any(|t| t.side == side && c.visible(t));
        let primary = c.traces.iter().find(|t| c.visible(t)).map(|t| t.signal);
        let body = chart::body(
            plot,
            [active(Side::Left), active(Side::Right)],
            !right,
            hover.zip(readout),
            |graph| {
                let graph = graph
                    .key(format!("chart-{}", id.0))
                    .accessibility_role(rxui::SemanticRole::Image)
                    .accessibility_label(format!("{chart_name} over time"))
                    .accessibility_description(description);
                self.interact(cx, graph, id, clock, window, primary)
            },
        );
        let pins = self.pins(c, view, cx);
        let extra = if offsets.is_empty() { 0. } else { 18. };
        let mut chart = column()
            .fill_width()
            .min_height(0.)
            .gap(3.)
            .key(format!("group-{}", id.0))
            .child(header);
        if !offsets.is_empty() {
            chart = chart.child(
                mono(offsets.join("    "))
                    .color(C::TextMuted)
                    .selectable(true),
            );
        }
        let chart = chart.child(body).child(chart::ticks(window));
        // The footer depends on pins and trace count, never on the pointer,
        // so hovering cannot change the height of a chart.
        let piece = |element: Element, content: f32| tiles::Piece {
            element: self.trace_drag.chart(
                cx.cx,
                id,
                element.children(tiles::zones(cx.cx, self.moving, &self.layout, id)),
            ),
            base: 0.,
            content: content + extra,
        };
        if pins.is_none() && compact {
            return piece(chart, 146.);
        }
        let mut footer = line()
            .height(26.)
            .fill_width()
            .border_top(1.)
            .border_color(C::Divider);
        footer = match pins {
            Some(pins) => footer
                .child(icon(style::PIN.clone()).size(14., 14.).color(C::TextMuted))
                .child(grow(pins)),
            None => footer.child(spacer()),
        };
        if !compact && let Some(x) = hover {
            footer = footer.child(mono(format!("{} µs", window.at(x))));
        }
        piece(chart.child(footer), 172.)
    }

    fn interact<V: Host>(
        &self,
        cx: &Ui<'_, '_, V>,
        graph: Element,
        chart: ChartId,
        clock: ClockSource,
        window: Window,
        primary: Option<SignalId>,
    ) -> Element {
        graph
            .on_key_down(cx.cx.listener(move |host: &mut V, e: &KeyInput, _| {
                let Some(board) = host.board() else { return };
                if let Some(s) = board.selection.as_mut().filter(|s| s.focus.clock == clock) {
                    match e.event.key {
                        KeyboardKey::ArrowLeft | KeyboardKey::ArrowRight => {
                            s.step(e.event.key == KeyboardKey::ArrowRight);
                            e.prevent_default();
                            return;
                        }
                        KeyboardKey::Escape => {
                            board.selection = None;
                            e.prevent_default();
                            return;
                        }
                        _ => {}
                    }
                }
                if e.event.key == KeyboardKey::Space && !e.event.repeat {
                    host.toggle_play();
                    e.prevent_default();
                }
            }))
            .on_pointer_move(cx.on(move |board, e: &PointerInput| {
                let x = chart::fraction(e);
                if let Some(s) = board.selection.as_mut().filter(|s| s.focus.clock == clock) {
                    s.drag_to(window.at(x));
                }
                board.cursor = Some((clock, x));
            }))
            .on_hover(cx.on(|board, e: &HoverEvent| {
                if !e.hovered {
                    board.cursor = None;
                }
            }))
            .on_wheel(cx.on(|board, e: &WheelInput| {
                if e.delta[1] != 0. {
                    board.zoom((f64::from(e.delta[1]) * 0.005).exp());
                    e.prevent_default();
                }
            }))
            .on_pointer_down(cx.cx.listener(move |host: &mut V, e: &PointerInput, _| {
                if e.button != Some(PointerButton::Primary) {
                    return;
                }
                e.capture_pointer();
                e.focus();
                let us = window.at(chart::fraction(e));
                if e.modifiers.shift {
                    host.pause();
                }
                let Some(board) = host.board() else { return };
                let selection = board.selection.as_mut().filter(|s| s.focus.clock == clock);
                if e.modifiers.shift {
                    if let Some(signal) = primary {
                        let signal = selection
                            .filter(|s| s.focus.chart == chart)
                            .map_or(signal, |s| s.focus.signal);
                        board.start_measure(Some((chart, signal)), Some(us));
                    }
                } else if let Some(s) = selection {
                    let tolerance =
                        (window.span as f64 * 8. / f64::from(e.bounds.width.max(1.))) as u64;
                    s.press(us, tolerance);
                }
            }))
            .on_pointer_up(cx.on(|board, _| board.end_drag()))
            .on_pointer_cancel(cx.on(|board, _| board.end_drag()))
    }
}

#[cfg(test)]
mod tests;
