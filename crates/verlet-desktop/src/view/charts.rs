mod plots;

use super::onboarding::dim;
use rxui::{Cx, Icon, Key, PointerButton, Ui, Value, theme as C};
use verlet_ui::{
    chart,
    style::{self, heading, line, mono, panel, quiet, small, toggle},
};

use verlet_ui::{
    layout::view::{self as rows},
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
use web_time::Instant;
#[derive(Clone, Copy)]
pub(super) enum Board<'a> {
    Live(&'a Workspace),
    Replay(&'a Playback, u64),
}
#[derive(Clone, Copy, PartialEq)]
struct Viewport {
    window: Window,
    end: u64,
    playhead: Option<u64>,
    isolated: Option<ChartId>,
}

impl verlet_ui::drag::Host for Desk {
    fn trace_drag(&mut self) -> Option<&mut verlet_ui::drag::TraceDrag> {
        self.board()?;
        self.chart_progress();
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
        self.chart_progress();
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
    // The guided workspace is a child Desk. Its parent listens for chart
    // interaction, including drags that end without placing a trace.
    fn chart_progress(&self) {
        if self.media.selected.is_none()
            && self
                .tabs
                .get(self.current)
                .is_some_and(|tab| tab.work.lesson.is_some())
        {
            self.guide_progress.update(|n| *n = n.wrapping_add(1));
        }
    }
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

type FormulaBatch = Value<Vec<Option<History>>>;

struct ChartCursor {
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

fn on(act: impl Fn(&mut Charts) + 'static) -> impl Fn(&mut Desk, &mut Cx<'_, Desk>) {
    move |app, cx| {
        act(app.charts());
        app.chart_progress();
        cx.notify();
    }
}
fn edit(edit: Edit) -> impl Fn(&mut Desk, &mut Cx<'_, Desk>) {
    move |app, cx| {
        app.chart_progress();
        app.edit_chart(edit.clone());
        cx.notify();
    }
}
fn input(
    ui: &mut Ui<'_, Desk>,
    key: &str,
    name: &str,
    hint: &str,
    text: &str,
    change: impl Fn(&mut Charts, String) + 'static,
) {
    let value = ui.keep(key, || Value::new(text.to_owned()));
    value.set(text.to_owned());
    // Follow the draft in this popup or dialog, independently of the dock.
    value.with(|_| ());
    let field = rxui::ElementRef::new();
    if matches!(key, "chart-search" | "rename-input") {
        let first = field.clone();
        ui.on_mount(move |_, cx| cx.focus(&first));
    }
    ui.text_input(&value)
        .reference(&field)
        .key(key)
        .accessibility_label(name.to_owned())
        .placeholder(hint)
        .fill_width()
        .on_propose(move |host, text, _| {
            let b = host.charts();
            value.set(text.clone());
            change(b, text);
        });
}
pub(crate) fn horizontal(
    ui: &mut Ui<'_, Desk>,
    height: f32,
    items: impl FnOnce(&mut Ui<'_, Desk>),
) {
    ui.scroll()
        .axes(rxui::ScrollAxes::Horizontal)
        .height(height)
        .fill_width()
        .show(|ui| {
            line(ui).height(height).show(items);
        });
}
fn clock_tag<V: 'static>(ui: &mut Ui<'_, V>, clock: ClockSource) {
    line(ui).gap(4.).show(|ui| {
        ui.icon(*style::CLOCK).size(13.).color(C::TEXT_MUTED);
        small(ui, format!("{clock} clock"));
    });
}
/// Height of the time axis under a chart. Rows with and without one give
/// their plots the same height.
const AXIS: f32 = chart::LINE + chart::GAP;

/// Where a chart sits in the stack.
struct Layout {
    /// Unknown until the first layout.
    width: Option<f32>,
    right: bool,
    tag: bool,
    axis: bool,
    floor: f32,
}

impl<'a> Board<'a> {
    fn plot(
        self,
        c: &'a Chart,
        view: Viewport,
        series: Vec<Series>,
        references: usize,
        theme: &rxui::Theme,
    ) -> Plot {
        let mut plot = Plot::new(series, view.window, C::DIVIDER, C::WARNING, None);
        plot.guides = if let Some(l) = self.lesson() {
            l.peak.and_then(|peak| {
                c.traces
                    .iter()
                    .position(|t| t.signal == SignalId::Raw(l.speed))
                    .map(|i| crate::plot::Guides {
                        at: [u64::MAX; 2],
                        active: 0,
                        colors: [rxui::Color::NONE; 2],
                        points: vec![(i, peak.time_us)],
                        levels: vec![],
                    })
            })
        } else {
            self.guides(c, view, &plot, theme)
        };
        if let Some(g) = &mut plot.guides {
            for (i, _) in &mut g.points {
                *i += references;
            }
        }
        plot
    }

    fn chart(
        self,
        c: &'a Chart,
        view: Viewport,
        Layout {
            width,
            right,
            tag,
            axis,
            floor,
        }: Layout,
        pointer: chart::Pointer,
        theme: &rxui::Theme,
        batch: Option<FormulaBatch>,
    ) -> rows::Piece<'a, Desk> {
        let (id, clock, window) = (c.id, c.clock, view.window);
        let pinned = self.pinned(clock);
        let inspected = pinned.filter(|&us| window.contains(us));
        let linked = self.linked(c, view).is_some();
        let current = Value::new(view);
        let bounds = current.derive(|v| v.window);
        let dual = c.axis(Side::Right).is_some();
        let compact = c.traces.iter().filter(|t| c.visible(t)).count() <= 4;

        let mut series = self.reference_series(c);
        let references = series.len();
        let mut names = Vec::new();
        let mut entries = Vec::new();
        let floating = self.charts().selection.is_none() && compact;
        let mut sources = Vec::new();
        for t in &c.traces {
            let signal = t.signal;
            if self.charts().missing(signal).is_some() {
                continue;
            }
            let name = self.trace_label(t);
            let shown = c.visible(t);
            let color = t.color.ink(theme);
            let mut detail = format!("{} · {clock} clock", self.detail(signal));
            let mut note = None;
            if shown {
                let data = self.history(signal, window);
                match self.readout(&data, view, inspected) {
                    Some(Event::Sample(v)) => {
                        let d = self.descriptor(signal);
                        let text = v.value.variant(d).unwrap_or_else(|| v.value.to_string());
                        detail.push_str(&format!(" · {text} {} @ {} µs", unit(t), v.time_us));
                    }
                    Some(Event::Gap { reason, .. }) => detail.push_str(&format!(" · {reason}")),
                    Some(Event::Invalid { reason, .. }) => detail.push_str(&format!(" · {reason}")),
                    _ => {}
                }
                let samples = Value::new(data.clone());
                sources.push((
                    signal,
                    samples.clone(),
                    name.to_owned(),
                    color,
                    self.descriptor(signal).clone(),
                ));
                note = Some(samples);
                names.push(name);
                series.push(Series {
                    data,
                    ink: color,
                    side: t.side,
                    step: chart::step(self.descriptor(signal)),
                });
            } else {
                detail.push_str(" · Hidden");
            }
            entries.push((signal, color, detail, note));
        }
        let hover =
            pointer.derive(move |p| p.filter(|(domain, _)| *domain == clock).map(|(_, x)| x));
        let panel = {
            let h = hover.clone();
            let window = bounds.clone();
            let sources = sources.clone();
            rxui::derive(move || {
                let x = h.get().filter(|_| floating)?;
                let time = window.get().at(x);
                let rows = sources
                    .iter()
                    .filter_map(|(_, samples, name, ink, descriptor)| {
                        samples.with(|data| {
                            let sample = nearest(data.events(), time)?.sample()?;
                            Some(chart::Reading {
                                name: name.clone(),
                                ink: *ink,
                                value: chart::value(sample.value, descriptor),
                            })
                        })
                    })
                    .collect();
                Some(chart::Readout { x, time, rows })
            })
        };
        let time = hover.clone();
        let x = {
            let h = hover.clone();
            let v = current.clone();
            rxui::derive(move || {
                h.get().or_else(|| {
                    let v = v.get();
                    pinned
                        .filter(|&us| v.window.contains(us))
                        .or(v.playhead.filter(|_| !linked))
                        .map(|us| v.window.x(us) as f64)
                })
            })
        };
        let readout = chart::Hover { x, panel };
        let plot = self.plot(c, view, series, references, theme);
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
        let legend_view = current.clone();
        let header = Box::new(move |ui: &mut Ui<'_, Desk>| {
            ui.part(move |app, ui| {
                if app.board().is_none() {
                    return;
                }
                let board = app.chart_board();
                let Some(c) = board.shown().find(|c| c.id == id) else {
                    return;
                };
                chart::header(
                    ui,
                    |ui| {
                        rows::title(ui, id, c.name())
                            .font_size(17.)
                            .min_width(40.)
                            .max_width(148.);
                        for note in &notes {
                            small(ui, note.clone()).max_width(80.);
                        }
                        if tag {
                            clock_tag(ui, clock);
                        }
                        let lone = c.traces.len() == 1;
                        chart::legend(ui, lone, |ui| {
                            for t in &c.traces {
                                let signal = t.signal;
                                if let Some((driver, reason)) = board.charts().missing(signal) {
                                    let name = if t.label.is_empty() {
                                        board.charts().derived_name(signal).unwrap_or(driver)
                                    } else {
                                        &t.label
                                    };
                                    quiet(ui, format!("{name} · Rebind"))
                                        .key(format!("rebind-{}-{signal}", id.0))
                                        .tooltip(format!("{driver} unavailable · {reason}"))
                                        .color(C::WARNING)
                                        .on_click(|app, cx| {
                                            app.review_workspace(cx);
                                            cx.notify();
                                        });
                                }
                            }
                            for (signal, color, detail, note) in entries.iter().cloned() {
                                let Some(t) = c.traces.iter().find(|t| t.signal == signal) else {
                                    continue;
                                };
                                let name = board.trace_label(t);
                                let shown = c.visible(t);
                                line(ui)
                                    .inert(board.lesson().is_some())
                                    .opacity(dim(board.lesson().is_some()))
                                    .gap(2.)
                                    .height(24.)
                                    .show(|ui| {
                                        style::swatch(
                                            ui,
                                            22.,
                                            if shown { color } else { C::TEXT_MUTED },
                                        )
                                        .key(format!("swatch-{}-{signal}", id.0))
                                        .accessibility_label(format!(
                                            "{} {name}",
                                            if shown { "Hide" } else { "Show" }
                                        ))
                                        .on_click(edit(Edit::Toggle(id, signal)));
                                        let button = verlet_ui::drag::legend(
                                            style::name_button(ui, name.to_owned())
                                                .key(format!("trace-{}-{signal}", id.0))
                                                .max_width(if lone { f32::MAX } else { 196. })
                                                .color(if shown {
                                                    C::TEXT
                                                } else {
                                                    C::TEXT_DISABLED
                                                })
                                                .tooltip(detail),
                                            c,
                                            t,
                                            name,
                                        );
                                        if let Some(selection) = &board.charts().selection
                                            && shown
                                        {
                                            let focus = Focus {
                                                chart: id,
                                                signal,
                                                clock,
                                                isolated: view.isolated,
                                            };
                                            button
                                                .color(if selection.focus == focus {
                                                    color
                                                } else {
                                                    C::TEXT
                                                })
                                                .on_click(move |app, cx| {
                                                    let board = app.charts();
                                                    if let Some(s) = &mut board.selection
                                                        && s.focus.clock == clock
                                                        && s.focus.isolated == view.isolated
                                                        && s.stats(signal).is_some()
                                                    {
                                                        s.select(focus);
                                                    } else {
                                                        app.start_measure(Some((id, signal)), None);
                                                    }
                                                    cx.notify();
                                                });
                                        } else {
                                            let menu = Menu::Trace(
                                                id,
                                                signal,
                                                verlet_ui::layout::trace::Page::Actions,
                                            );
                                            button.on_click(on(move |b| b.open_menu(menu)));
                                            board.popup(ui, menu);
                                        }
                                        if let Some(data) = note {
                                            let view = legend_view.clone();
                                            let h = hover.clone();
                                            ui.part(move |app, ui| {
                                                if app.board().is_none() {
                                                    return;
                                                }
                                                let b = app.chart_board();
                                                let v = view.get();
                                                let x = h.get();
                                                let inspected =
                                                    x.map(|x| v.window.at(x)).or_else(|| {
                                                        pinned.filter(|&us| v.window.contains(us))
                                                    });
                                                data.with(|data| {
                                                    if let Board::Live(w) = b
                                                        && let Some(row) = w.row(b.driver(signal))
                                                        && !row.running()
                                                    {
                                                        small(ui, super::status(row)).color(
                                                            if row.failure.is_some() {
                                                                C::DANGER
                                                            } else {
                                                                C::TEXT_MUTED
                                                            },
                                                        );
                                                        return;
                                                    }
                                                    match b.readout(data, v, inspected) {
                                                        Some(Event::Sample(s)) => {
                                                            if inspected.is_some()
                                                                && (!floating || x.is_none())
                                                            {
                                                                mono(
                                                                    ui,
                                                                    chart::value(
                                                                        s.value,
                                                                        b.descriptor(signal),
                                                                    ),
                                                                )
                                                                .color(color)
                                                                .max_width(140.);
                                                            }
                                                        }
                                                        Some(Event::Gap {
                                                            count, reason, ..
                                                        }) => {
                                                            small(ui, format!("Gap ×{count}"))
                                                                .color(C::WARNING)
                                                                .tooltip(reason.to_string());
                                                        }
                                                        Some(Event::WarmingUp { .. }) => {
                                                            small(ui, "Warming up");
                                                        }
                                                        Some(Event::Invalid { reason, .. }) => {
                                                            small(ui, "Invalid")
                                                                .color(C::WARNING)
                                                                .tooltip(reason.to_string());
                                                        }
                                                        None if data.waiting().is_some() => {
                                                            small(ui, "Waiting");
                                                        }
                                                        None if matches!(
                                                            signal,
                                                            SignalId::Derived(_)
                                                        ) && b
                                                            .charts()
                                                            .calculated(signal)
                                                            .is_none() =>
                                                        {
                                                            small(ui, "Calculating…");
                                                        }
                                                        None => {
                                                            small(ui, "—");
                                                        }
                                                    }
                                                    let incomplete = b.charts().incomplete(signal);
                                                    if incomplete > 0 {
                                                        small(
                                                            ui,
                                                            format!("{incomplete} incomplete"),
                                                        )
                                                        .color(C::WARNING);
                                                    }
                                                });
                                            });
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
                        if board.charts().maximized() == Some(id) {
                            quiet(ui, "Restore")
                                .key("restore-chart")
                                .on_click(edit(Edit::Maximize(id)));
                        }
                        let add = ui
                            .row()
                            .inert(board.lesson().is_some_and(|l| !l.allows(Control::AddTrace)))
                            .opacity(dim(board
                                .lesson()
                                .is_some_and(|l| !l.allows(Control::AddTrace))));
                        let add = if let Some(l) = board.lesson() {
                            add.reference(&l.anchors.add)
                        } else {
                            add
                        };
                        add.show(|ui| {
                            let button = quiet(ui, "+ Trace")
                                .accessibility_label(format!("Add trace to {}", c.name()))
                                .padding_x(4.)
                                .key(format!("add-trace-{}", id.0))
                                .on_click(on(move |b| b.open_menu(Menu::Add(Some(id)))));
                            if let Some(l) = board.lesson() {
                                button.reference(&l.add);
                            }
                            board.popup(ui, Menu::Add(Some(id)));
                        });
                        ui.icon_button(Icon::ELLIPSIS, format!("Chart actions for {}", c.name()))
                            .inert(board.lesson().is_some())
                            .opacity(dim(board.lesson().is_some()))
                            .key(format!("menu-{}", id.0))
                            .on_click(on(move |b| b.open_menu(Menu::Chart(id))));
                        board.popup(ui, Menu::Chart(id));
                    },
                );
            })
            .fill_width()
            .height(42.);
        });
        let description = format!(
            "{}. {} ms, {clock} clock.{}",
            if names.is_empty() {
                "No visible traces".to_owned()
            } else {
                names.join(", ")
            },
            window.span as f64 / 1000.,
            match self {
                Self::Live(w) if w.lesson.is_some() => "",
                Self::Live(_) => " Space toggles freeze.",
                Self::Replay(..) => " Space toggles playback.",
            },
        );
        let active = move |side| c.traces.iter().any(|t| t.side == side && c.visible(t));
        let primary = c
            .traces
            .iter()
            .find(|t| c.visible(t) && self.charts().missing(t.signal).is_none())
            .map(|t| (id, t.signal));

        let pins = self.has_pins(c, view);
        let trial = self.has_trial(c);
        let body = Box::new(move |ui: &mut Ui<'_, Desk>| {
            let plot = Value::new(std::rc::Rc::new(plot));
            let publish = plot.clone();
            let frame = current.clone();
            let previous = std::cell::Cell::new(window);
            // The transport moves independently of indexed data. Refresh the latter only
            // at a window boundary. Frozen and stopped charts have no sample dependency.
            if view.isolated.is_none() || batch.is_some() {
                ui.part(move |app, ui| {
                    if app.board().is_none() {
                        return;
                    }
                    if let Some(ready) = &batch {
                        ready.with(|_| ());
                    }
                    let b = app.display_board();
                    let Some(c) = b.shown().find(|c| c.id == id) else {
                        return;
                    };
                    let next = b.chart_view(c, b.viewport(clock));
                    frame.set(next);
                    if batch.is_none()
                        && matches!(b, Board::Replay(..))
                        && previous.replace(next.window) == next.window
                    {
                        return;
                    }
                    let mut lines = b.reference_series(c);
                    let references = lines.len();
                    lines.reserve(sources.len());
                    for (signal, data, _, ink, descriptor) in &sources {
                        let Some(trace) = c.traces.iter().find(|t| t.signal == *signal) else {
                            return;
                        };
                        let samples = b.history(*signal, next.window);
                        data.set(samples.clone());
                        lines.push(Series {
                            data: samples,
                            ink: *ink,
                            side: trace.side,
                            step: chart::step(descriptor),
                        });
                    }
                    let updated = b.plot(c, next, lines, references, &ui.theme());
                    publish.set(std::rc::Rc::new(updated));
                })
                .height(0.);
            }
            let title = format!("{} over time", c.name());
            let axes = [active(Side::Left), active(Side::Right)];
            let anchor = self.lesson().map(|l| l.anchors.chart.clone());
            let viewport = current.clone();
            ui.part(move |_, ui| {
                let current = viewport.clone();
                let pointer = pointer.clone();
                chart::live_body(
                    ui,
                    id.0,
                    plot.clone(),
                    axes,
                    !right,
                    chart::Hover {
                        x: readout.x.clone(),
                        panel: readout.panel.clone(),
                    },
                    |graph| {
                        let isolated = view.isolated;
                        let motion = current.clone();
                        let zoom = current.clone();
                        let press = current.clone();
                        let moving = pointer.clone();
                        let graph = graph
                            .key(format!("chart-{}", id.0))
                            .accessibility_role(rxui::Role::Image)
                            .accessibility_label(title.clone())
                            .accessibility_description(description.clone());
                        if let Some(anchor) = &anchor {
                            graph.reference(anchor).focusable(false);
                            return;
                        }
                        graph
                            .on_key(move |app, e, cx| {
                                if let Some(s) = &mut app.charts().selection
                                    && s.focus.clock == clock
                                    && s.focus.isolated == isolated
                                {
                                    match e.key {
                                        Key::Left | Key::Right => {
                                            s.step(e.key == Key::Right);
                                            app.charts().pinned = None;
                                            cx.prevent_default();
                                            cx.notify();
                                            return;
                                        }
                                        Key::Escape => {
                                            app.charts().selection = None;
                                            cx.prevent_default();
                                            cx.notify();
                                            return;
                                        }
                                        _ => {}
                                    }
                                }
                                if e.key == Key::Char(' ') && !e.is_repeat {
                                    if app.media.selected.is_some() {
                                        app.playback().toggle(Instant::now());
                                    } else {
                                        app.toggle_freeze();
                                    }
                                    cx.prevent_default();
                                    cx.notify();
                                }
                            })
                            .on_pointer_move(move |app, e, cx| {
                                let view = motion.get();
                                let end = view.end;
                                if let Some(s) = &mut app.charts().selection
                                    && s.focus.clock == clock
                                    && s.focus.isolated == isolated
                                    && e.drag.is_some()
                                {
                                    s.drag_to(view.window.at(chart::fraction(e, cx)));
                                    cx.notify();
                                }
                                let x = chart::fraction(e, cx);
                                app.charts().cursor = Some((clock, x, isolated));
                                moving.set(Some((clock, x)));
                                if app.media.selected.is_none() {
                                    let w = &mut app.active().work;
                                    if let Some(origin) = w.dragging
                                        && let Some(delta) = e.drag
                                        && delta[0].abs() > 2.
                                    {
                                        w.freeze();
                                        let shift = (delta[0]
                                            / cx.element_rect().unwrap_or_default()[2].max(1.)
                                            * w.span as f32)
                                            as i64;
                                        w.pan(clock, end, origin.saturating_add_signed(shift));
                                        cx.notify();
                                    }
                                }
                            })
                            .on_hover(move |app, e, _| {
                                if !e {
                                    app.charts().cursor = None;
                                    pointer.set(None);
                                }
                            })
                            .on_wheel(move |app, e, cx| {
                                let end = zoom.get().end;
                                if e.delta[1] == 0. {
                                    return;
                                }
                                let factor = (f64::from(e.delta[1]) * 0.005).exp();
                                if app.media.selected.is_some() {
                                    let p = app.playback();
                                    p.charts.invalidate();
                                    p.span =
                                        (p.span as f64 * factor).clamp(10_000., 9_999_000.) as u64;
                                } else {
                                    let app_hover = app
                                        .charts()
                                        .cursor
                                        .filter(|(domain, _, iso)| {
                                            *domain == clock && *iso == isolated
                                        })
                                        .map_or(0.5, |(_, x, _)| x);
                                    let w = &mut app.active().work;
                                    let span = (w.span as f64 * factor)
                                        .clamp(100_000., WINDOW_US as f64)
                                        as u64;
                                    w.zoom(clock, end, app_hover, span);
                                }
                                cx.prevent_default();
                                cx.notify();
                            })
                            .on_pointer_down(move |app, e, cx| {
                                let view = press.get();
                                if e.button != Some(PointerButton::Primary) {
                                    return;
                                }
                                cx.capture_pointer();
                                cx.notify();

                                let us = view.window.at(chart::fraction(e, cx));
                                let selection = app.charts().selection.as_mut().filter(|s| {
                                    s.focus.clock == clock && s.focus.isolated == isolated
                                });
                                if e.modifiers.shift {
                                    if let Some((chart, signal)) = primary {
                                        let signal = selection
                                            .filter(|s| s.focus.chart == chart)
                                            .map_or(signal, |s| s.focus.signal);
                                        app.start_measure(Some((chart, signal)), Some(us));
                                    }
                                } else if let Some(s) = selection {
                                    let tolerance = (view.window.span as f64 * 8.
                                        / f64::from(
                                            cx.element_rect().unwrap_or_default()[2].max(1.),
                                        ))
                                        as u64;
                                    s.press(us, tolerance);
                                    app.charts().pinned = None;
                                } else if app.media.selected.is_none() {
                                    let w = &mut app.active().work;
                                    w.dragging = Some(w.offset(clock));
                                    w.charts.cursor =
                                        Some((clock, chart::fraction(e, cx), isolated));
                                }
                            })
                            .on_pointer_up(|app, _, cx| {
                                app.end_drag();
                                cx.notify();
                            });
                    },
                );
            })
            .fill();

            if axis {
                let ticks = bounds.clone();
                ui.part(move |_, ui| chart::fitted_ticks(ui, ticks.get(), width))
                    .fill_width()
                    .height(chart::LINE);
            }
            if trial {
                ui.part(move |app, ui| {
                    if app.board().is_some() {
                        let b = app.display_board();
                        if let Some(c) = b.shown().find(|c| c.id == id) {
                            b.trial_strip(c, ui);
                        }
                    }
                })
                .fill_width()
                .height(reference::STRIP);
            }
            chart::footer(
                ui,
                pins,
                compact,
                time.derive(move |x| x.map(|x| bounds.get().at(x))),
                |ui| {
                    ui.part(move |app, ui| {
                        if app.board().is_some() {
                            let b = app.chart_board();
                            if let Some(c) = b.shown().find(|c| c.id == id) {
                                let _ = app.display_board();
                                b.pins(c, current.get(), ui);
                            }
                        }
                    });
                },
            );
        });
        rows::Piece {
            header,
            body,
            drag: &self.charts().trace_drag,
            overlay: Box::new(move |ui| {
                rows::zones(ui, self.charts().moving, self.charts().layout(), id)
            }),
            offsets,
            below: (if trial { reference::STRIP } else { 0. })
                + if pins || !compact {
                    chart::FOOTER + chart::GAP
                } else {
                    0.
                },
            base: if axis { AXIS } else { 0. },
            content: floor + if axis { AXIS } else { 0. },
        }
    }
}
