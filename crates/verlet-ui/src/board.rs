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
    style::{self, heading, line, panel, quiet, small},
    tracks::{Track, Tracks},
};
pub use analysis::Inspection;
use rxui::{Cx, Icon, Key, PointerButton, Ui, Value, theme as C};
use std::{cell::Cell, collections::VecDeque, rc::Rc};
use verlet_core::{ClockSource, WatchEvent};

const MIN_SPAN: u64 = 10_000;
const MAX_SPAN: u64 = 9_999_000;
/// Layouts kept for undo.
const UNDO: usize = 64;

/// The view that mounts a [`Board`].
pub trait Host: Sized + 'static {
    /// `None` drops the event, for a listener that outlives its board.
    fn board_ref(&self) -> Option<&Board>;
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

    fn trace_charts(&mut self) -> &[Chart] {
        self.board().map_or(&[], |b| &b.layout.charts)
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
    cursor: chart::Pointer,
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
            cursor: Value::default(),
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
            self.cursor.set(None);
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
            .get()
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

fn on<V: Host>(act: impl Fn(&mut Board) + 'static) -> impl Fn(&mut V, &mut Cx<'_, V>) {
    move |host, cx| {
        if let Some(b) = host.board() {
            act(b);
            cx.notify();
        }
    }
}
fn edit<V: Host>(edit: Edit) -> impl Fn(&mut V, &mut Cx<'_, V>) {
    on(move |b| drop(b.edit(edit.clone())))
}
fn input<V: Host>(
    ui: &mut Ui<'_, V>,
    key: &str,
    name: &str,
    hint: &str,
    text: &str,
    change: impl Fn(&mut Board, String) + 'static,
) {
    let value = ui.keep(key, || Value::new(text.to_owned()));
    value.set(text.to_owned());
    ui.text_input(&value)
        .key(key)
        .accessibility_label(name.to_owned())
        .placeholder(hint)
        .fill_width()
        .on_propose(move |host, text, cx| {
            if let Some(b) = host.board() {
                value.set(text.clone());
                change(b, text);
                cx.notify();
            }
        });
}
pub(crate) fn horizontal<V: 'static>(
    ui: &mut Ui<'_, V>,
    height: f32,
    items: impl FnOnce(&mut Ui<'_, V>),
) {
    ui.scroll()
        .axes(rxui::ScrollAxes::Horizontal)
        .height(height)
        .fill_width()
        .show(|ui| {
            line(ui).height(height).show(items);
        });
}
fn unit(t: &Trace) -> String {
    t.unit
        .as_ref()
        .map_or_else(|| "?".into(), ToString::to_string)
}

fn clock_tag<V: 'static>(ui: &mut Ui<'_, V>, clock: ClockSource) {
    line(ui).gap(4.).show(|ui| {
        ui.icon(*style::CLOCK)
            .width(13.)
            .height(13.)
            .color(C::TEXT_MUTED);
        small(ui, format!("{clock} clock"));
    });
}
impl Board {
    pub fn view<V: Host>(&self, ui: &mut Ui<'_, V>) {
        let measuring = self.selection.is_some();
        let mut clocks = self.shown().map(|c| c.clock);
        let shared = clocks
            .next()
            .filter(|first| clocks.all(|clock| clock == *first));
        panel(ui).background(C::BACKGROUND).show(|ui| {
            ui.scroll()
                .axes(rxui::ScrollAxes::Horizontal)
                .height(38.)
                .key("chart-toolbar")
                .show(|ui| {
                    line(ui)
                        .height(38.)
                        .padding_x(12.)
                        .min_width(self.stack.area_size()[0])
                        .show(|ui| {
                            heading(ui, "Replay");
                            ui.spacer();
                            if let Some(clock) = shared {
                                clock_tag(ui, clock);
                            }
                            small(ui, chart::span_label(self.span));
                            quiet(ui, if measuring { "Done" } else { "Measure" })
                                .leading_icon(*style::MEASURE)
                                .padding_x(5.)
                                .key("measure")
                                .disabled(!measuring && self.layout.charts.is_empty())
                                .on_click(move |host, cx| {
                                    if !measuring {
                                        host.pause();
                                    }
                                    if let Some(b) = host.board() {
                                        if measuring {
                                            b.selection = None;
                                        } else {
                                            b.start_measure(None, None);
                                        }
                                        cx.notify();
                                    }
                                });
                            ui.icon_button(Icon::ROTATE_CCW, "Undo chart edit")
                                .key("undo-chart")
                                .disabled(!self.can_undo())
                                .on_click(on(Board::undo));
                            self.trace_drag
                                .add_button(quiet(ui, "+ Chart").padding_x(5.).key("add-chart"))
                                .on_click(on(|b| b.open_menu(Menu::Add(None))));
                            self.popup(ui, Menu::Add(None));
                        });
                });
            if let Some(error) = &self.error {
                small(ui, error.clone())
                    .key("chart-error")
                    .padding_x(16.)
                    .color(C::DANGER);
            }
            if let Some(selection) = &self.selection {
                self.strip(selection, ui);
            }
            let space = self.stack.area_size();
            let space = [(space[0] - 24.).max(0.), (space[1] - 8.).max(0.)];
            let stack = ui
                .scroll()
                .key("chart-stack")
                .fill()
                .scroll_handle(&self.stack)
                .padding_x(12.)
                .padding_y(4.);
            if self.layout.charts.is_empty() {
                self.trace_drag.new_chart(stack).show(|ui| {
                    ui.column()
                        .height(space[1])
                        .justify(rxui::Justify::Center)
                        .show(|ui| {
                            heading(ui, "No charts");
                            small(ui, "Drag a signal here or choose + Chart.");
                        });
                });
            } else {
                stack.show(|ui| {
                    let right = self.shown().any(|c| c.axis(Side::Right).is_some());
                    let rows: Vec<&[Chart]> = if self.maximized().is_some() {
                        self.shown().map(std::slice::from_ref).collect()
                    } else {
                        self.layout.rows()
                    };
                    let theme = ui.theme();
                    let mut pieces = Vec::new();
                    for row in &rows {
                        for (i, c) in row.iter().enumerate() {
                            pieces.push(self.chart(
                                c,
                                right,
                                shared.is_none(),
                                tiles::chart_width(row, i, space[0]),
                                &theme,
                            ));
                        }
                    }
                    tiles::arrange(ui, &rows, pieces, space);
                });
            }
            let backdrop = style::dialog(&ui.theme());
            if self.selection.as_ref().is_some_and(|s| s.more) {
                ui.dialog(&Value::new(Some(())), |host, _, ui| {
                    if let Some(b) = host.board_ref()
                        && let Some(s) = &b.selection
                    {
                        b.details(s, ui);
                    }
                })
                .backdrop(backdrop)
                .on_close_request(on(|b| {
                    if let Some(s) = &mut b.selection {
                        s.more = false;
                    }
                }));
            }
            if self.analysis.is_some() {
                ui.dialog(&Value::new(Some(())), |host, _, ui| {
                    if let Some(a) = host.board_ref().and_then(Board::analysis) {
                        a.dialog(ui);
                    }
                })
                .backdrop(backdrop)
                .on_close_request(on(|b| b.analysis = None));
            }
        });
    }
    fn chart<'a, V: Host>(
        &'a self,
        c: &'a Chart,
        right: bool,
        tag: bool,
        width: f32,
        theme: &rxui::Theme,
    ) -> tiles::Piece<'a, V> {
        let view = self.viewport(c.clock);
        let (id, clock, window) = (c.id, c.clock, view.window);
        let linked = self.linked(c);
        let inspected = linked.map(|s| s.at[s.active]);
        let cursor = view
            .playhead
            .filter(|_| linked.is_none())
            .map(|us| us.saturating_sub(window.start) as f64 / window.span as f64);
        let dual = c.axis(Side::Right).is_some();
        let compact = c.traces.iter().filter(|t| c.visible(t)).count() <= 4;

        let mut series = Vec::new();
        let mut names = Vec::new();
        let mut entries = Vec::new();
        let floating = self.selection.is_none() && compact;
        let mut probes = Vec::new();
        for t in &c.traces {
            let signal = t.signal;
            let name = self.trace_label(t);
            let shown = c.visible(t);
            let color = t.color.ink(theme);
            let mut detail = format!("{} · {clock} clock", self.track(signal).detail());
            let mut note = None;
            if shown {
                let data = self.data(signal, window);
                match Self::readout(&data, view, inspected) {
                    Some(Event::Sample(v)) => {
                        let d = &self.track(signal).descriptor;
                        let text = v.value.variant(d).unwrap_or_else(|| v.value.to_string());
                        detail.push_str(&format!(" · {text} {} @ {} µs", unit(t), v.time_us));
                    }
                    Some(Event::Gap { reason, .. }) => detail.push_str(&format!(" · {reason}")),
                    Some(Event::Invalid { reason, .. }) => detail.push_str(&format!(" · {reason}")),
                    _ => {}
                }
                let probe = chart::ReadingSource {
                    name: name.to_owned(),
                    ink: color,
                    descriptor: self.track(signal).descriptor.clone(),
                    data: data.clone(),
                };
                probes.push(probe.clone());
                note = Some(probe);
                names.push(name);
                series.push(Series {
                    data,
                    ink: color,
                    side: t.side,
                    step: chart::step(&self.track(signal).descriptor),
                });
            } else {
                detail.push_str(" · Hidden");
            }
            entries.push((t, name, shown, color, detail, note));
        }
        let readout = chart::Hover::linked(&self.cursor, clock, window, probes, floating);
        let hover = readout.x.clone();
        let mut plot = Plot::new(series, window, C::DIVIDER, C::WARNING, cursor);
        plot.guides = self.guides(c, &plot, theme);
        let mut notes = vec![];
        let mut offsets = vec![];
        for (side, axis) in [(Side::Left, plot.left), (Side::Right, plot.right)] {
            if let Some(trace) = c.axis(side) {
                let side = if side == Side::Left { "L" } else { "R" };
                notes.push(if dual {
                    format!("{side}  {}", unit(trace))
                } else {
                    unit(trace)
                });
                if axis.base != 0 {
                    offsets.push(format!("{side}   Δ from {}", axis.base));
                }
            }
        }
        let header = Box::new(move |ui: &mut Ui<'_, V>| {
            chart::header(
                ui,
                |ui| {
                    tiles::title(ui, id, c.name())
                        .font_size(17.)
                        .min_width(40.)
                        .max_width(148.);
                    for note in notes {
                        small(ui, note).max_width(80.);
                    }
                    if tag {
                        clock_tag(ui, clock);
                    }
                    chart::legend(ui, false, |ui| {
                        for (t, name, shown, color, detail, note) in entries {
                            let signal = t.signal;
                            line(ui).gap(2.).height(24.).show(|ui| {
                                style::swatch(ui, 22., if shown { color } else { C::TEXT_MUTED })
                                    .key(format!("swatch-{}-{signal}", id.0))
                                    .accessibility_label(format!(
                                        "{} {name}",
                                        if shown { "Hide" } else { "Show" }
                                    ))
                                    .on_click(edit(Edit::Toggle(id, signal)));
                                let button = crate::drag::legend(
                                    style::name_button(ui, name.to_owned())
                                        .key(format!("trace-{}-{signal}", id.0))
                                        .max_width(196.)
                                        .color(if shown { C::TEXT } else { C::TEXT_DISABLED })
                                        .tooltip(detail),
                                    c,
                                    t,
                                    name,
                                );
                                if let Some(selection) = &self.selection
                                    && shown
                                {
                                    let focus = Focus {
                                        chart: id,
                                        signal,
                                        clock,
                                        isolated: None,
                                    };
                                    button
                                        .color(if selection.focus == focus {
                                            color
                                        } else {
                                            C::TEXT
                                        })
                                        .on_click(on(move |board| {
                                            if let Some(s) = &mut board.selection
                                                && s.focus.clock == clock
                                                && s.stats(signal).is_some()
                                            {
                                                s.select(focus);
                                            } else {
                                                board.start_measure(Some((id, signal)), None);
                                            }
                                        }));
                                } else {
                                    let menu = Menu::Trace(
                                        id,
                                        signal,
                                        crate::layout::trace::Page::Actions,
                                    );
                                    button.on_click(on(move |b| b.open_menu(menu)));
                                    self.popup(ui, menu);
                                }
                                if let Some(probe) = note {
                                    probe.note(
                                        ui,
                                        &hover,
                                        window,
                                        floating,
                                        inspected,
                                        view.playhead,
                                    );
                                }
                                if dual {
                                    small(ui, if t.side == Side::Left { "L" } else { "R" })
                                        .margin_x(3.);
                                }
                            });
                        }
                    });
                },
                |ui| {
                    if self.layout.maximized == Some(id) {
                        quiet(ui, "Restore")
                            .key("restore-chart")
                            .on_click(edit(Edit::Maximize(id)));
                    }
                    quiet(ui, "+ Trace")
                        .accessibility_label(format!("Add trace to {}", c.name()))
                        .padding_x(4.)
                        .key(format!("add-trace-{}", id.0))
                        .on_click(on(move |b| b.open_menu(Menu::Add(Some(id)))));
                    self.popup(ui, Menu::Add(Some(id)));
                    ui.icon_button(Icon::ELLIPSIS, format!("Chart actions for {}", c.name()))
                        .key(format!("menu-{}", id.0))
                        .on_click(on(move |b| b.open_menu(Menu::Chart(id))));
                    self.popup(ui, Menu::Chart(id));
                },
            );
        });
        let description = format!(
            "{}. {} ms, {clock} clock. Space toggles playback.",
            if names.is_empty() {
                "No visible traces".to_owned()
            } else {
                names.join(", ")
            },
            window.span as f64 / 1000.,
        );
        let active = move |side| c.traces.iter().any(|t| t.side == side && c.visible(t));
        let primary = c.traces.iter().find(|t| c.visible(t)).map(|t| t.signal);

        let pins = self.has_pins(c);
        let body = Box::new(move |ui: &mut Ui<'_, V>| {
            let time = readout.x.clone();
            chart::body(
                ui,
                id.0,
                plot,
                [active(Side::Left), active(Side::Right)],
                !right,
                readout,
                |graph| {
                    graph
                        .key(format!("chart-{}", id.0))
                        .accessibility_role(rxui::Role::Image)
                        .accessibility_label(format!("{} over time", c.name()))
                        .accessibility_description(description)
                        .on_key(move |host, e, cx| {
                            let Some(board) = host.board() else { return };
                            if let Some(s) =
                                board.selection.as_mut().filter(|s| s.focus.clock == clock)
                            {
                                match e.key {
                                    Key::Left | Key::Right => {
                                        s.step(e.key == Key::Right);
                                        cx.prevent_default();
                                        cx.notify();
                                        return;
                                    }
                                    Key::Escape => {
                                        board.selection = None;
                                        cx.prevent_default();
                                        cx.notify();
                                        return;
                                    }
                                    _ => {}
                                }
                            }
                            if e.key == Key::Char(' ') && !e.is_repeat {
                                host.toggle_play();
                                cx.prevent_default();
                                cx.notify();
                            }
                        })
                        .on_pointer_move(move |host, e, cx| {
                            if let Some(board) = host.board() {
                                let x = chart::fraction(e, cx);
                                if let Some(s) =
                                    board.selection.as_mut().filter(|s| s.focus.clock == clock)
                                {
                                    s.drag_to(window.at(x));
                                    if e.drag.is_some() {
                                        cx.notify();
                                    }
                                }
                                board.cursor.set(Some((clock, x)));
                            }
                        })
                        .on_hover(|host, hover, _| {
                            if !hover && let Some(b) = host.board() {
                                b.cursor.set(None);
                            }
                        })
                        .on_wheel(|host, e, cx| {
                            if e.delta[1] != 0.
                                && let Some(b) = host.board()
                            {
                                b.zoom((f64::from(e.delta[1]) * 0.005).exp());
                                cx.prevent_default();
                                cx.notify();
                            }
                        })
                        .on_pointer_down(move |host, e, cx| {
                            if e.button != Some(PointerButton::Primary) {
                                return;
                            }
                            cx.capture_pointer();
                            let us = window.at(chart::fraction(e, cx));
                            if e.modifiers.shift {
                                host.pause();
                            }
                            let Some(board) = host.board() else { return };
                            let selection =
                                board.selection.as_mut().filter(|s| s.focus.clock == clock);
                            if e.modifiers.shift {
                                if let Some(signal) = primary {
                                    let signal = selection
                                        .filter(|s| s.focus.chart == id)
                                        .map_or(signal, |s| s.focus.signal);
                                    board.start_measure(Some((id, signal)), Some(us));
                                }
                            } else if let Some(s) = selection {
                                let tolerance = (window.span as f64 * 8.
                                    / f64::from(cx.element_rect().unwrap_or_default()[2].max(1.)))
                                    as u64;
                                s.press(us, tolerance);
                            }
                            cx.notify();
                        })
                        .on_pointer_up(|host, _, cx| {
                            if let Some(b) = host.board() {
                                b.end_drag();
                                cx.notify();
                            }
                        });
                },
            );

            chart::fitted_ticks(ui, window, Some(width));
            chart::footer(
                ui,
                pins,
                compact,
                time.derive(move |x| x.map(|x| window.at(x))),
                |ui| self.pins(c, view, ui),
            );
        });
        tiles::Piece {
            header,
            body,
            drag: &self.trace_drag,
            overlay: Box::new(move |ui| tiles::zones(ui, self.moving, &self.layout, id)),
            offsets,
            below: if pins || !compact {
                chart::FOOTER + chart::GAP
            } else {
                0.
            },
            base: 0.,
            content: 146.,
        }
    }
}
#[cfg(test)]
mod tests;
