//! Shared chart stack. Only the adapters below know how to acquire a window
//! from a live watch or an indexed recording.
mod analysis;
pub(crate) use analysis::Inspection;
mod formula;
mod measure;
mod menus;
use super::{C, Ui, grow, heading, ink, line, mono, panel, quiet, small, spacer, status};
use crate::{
    Desk,
    charts::{Chart, ChartId, Charts, Edit, Menu, Side, SignalId, Trace},
    history::{Event, History},
    measure::Focus,
    media::Playback,
    model::Workspace,
    plot::{Axis, Plot, Series, Window, nearest, visible},
    reader::WINDOW_US,
};
pub(crate) use formula::Editor;
use rxui::{
    AnchorHandle, ButtonVariant, Element, HoverEvent, Icon, IntoElement, KeyInput, KeyboardKey,
    PointerButton, PointerInput, TextAlign, TextOverflow, WheelInput, button, column, custom,
    icon_button, row, taffy::prelude::JustifyContent,
};
use std::time::Instant;
use verlet_core::{ClockSource, Descriptor, ScalarType, Type};

impl Desk {
    fn chart_board(&self) -> Board<'_> {
        use crate::workspace::Active;
        match self.board().expect("active chart") {
            Active::Live(w) => Board::Live(w),
            Active::Replay(p) => Board::Replay(p, p.position(Instant::now())),
        }
    }

    fn charts(&mut self) -> &mut Charts {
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

#[derive(Clone, Copy)]
struct Viewport {
    window: Window,
    end: u64,
    playhead: Option<u64>,
    isolated: Option<ChartId>,
}

impl<'a> Board<'a> {
    fn charts(self) -> &'a Charts {
        match self {
            Self::Live(w) => &w.charts,
            Self::Replay(p, _) => &p.charts,
        }
    }

    fn viewport(self, clock: ClockSource) -> Viewport {
        match self {
            Self::Live(w) => {
                let end = w
                    .rows
                    .iter()
                    .filter(|r| r.clock == clock && r.running())
                    .filter_map(|r| r.visible().latest())
                    .max()
                    .unwrap_or_default();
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

    fn prepare(self) -> bool {
        self.charts().prepare(|raw| self.frame(raw))
    }

    fn frame(self, raw: usize) -> crate::charts::Frame {
        match self {
            Self::Live(w) => w.calculation(raw),
            Self::Replay(p, pos) => p.calculation(raw, pos),
        }
    }

    pub(super) fn view(self, cx: Ui<'_, '_>, toolbar: Element) -> Element {
        let book = self.charts();
        if self.prepare() {
            cx.request_animation_frame();
        }
        let anchor = AnchorHandle::new();
        let measuring = book.selection.is_some();
        let toolbar = toolbar
            .child(
                quiet(if measuring { "Done" } else { "Measure" })
                    .key("measure")
                    .disabled(!measuring && book.list().is_empty())
                    .on_click(cx.listener(move |app, _, _| {
                        if measuring {
                            app.charts().selection = None;
                        } else {
                            app.start_measure(None, None);
                        }
                    })),
            )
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
            .child(self.trigger(
                cx,
                &anchor,
                Menu::Add(None),
                quiet("+ Chart").key("add-chart"),
            ));
        let mut stack = grow(
            column()
                .key("chart-stack")
                .fill_width()
                .scroll_y()
                .gap(10.)
                .padding_x(16.)
                .padding_y(8.),
        );
        if book.list().is_empty() {
            stack = stack
                .justify_content(JustifyContent::CENTER)
                .child(heading("No charts"))
                .child(small("Choose + Chart or plot a signal from the browser."));
        }
        let right = self.shown().any(|c| c.axis(Side::Right).is_some());
        let mut host = None;
        let mut target = None;
        for c in self.shown() {
            let group = match c.clock {
                ClockSource::Host => &mut host,
                ClockSource::Target => &mut target,
            };
            let view = self.chart_view(c, *group.get_or_insert_with(|| self.viewport(c.clock)));
            stack = stack.child(self.chart(cx, c, view, right, &anchor));
        }
        let mut root = panel().child(toolbar);
        if let Some(error) = book.error.as_ref().or(book.calculation_error().as_ref()) {
            root = root.child(small(error.clone()).padding_x(16.).color(C::Danger));
        }
        if let Some(selection) = &book.selection {
            root = root.child(self.strip(selection, cx));
            if selection.more {
                root = root.child(self.details(selection, cx));
            }
        }
        root = root.child(stack);
        if let Some(menu) = book.menu {
            root = root.child(self.popup(cx, anchor, menu));
        }
        root
    }

    fn chart(
        self,
        cx: Ui<'_, '_>,
        c: &Chart,
        view: Viewport,
        right: bool,
        anchor: &AnchorHandle,
    ) -> Element {
        let id = c.id;
        let clock = c.clock;
        let window = view.window;
        let hover = self
            .charts()
            .cursor
            .filter(|(domain, _, isolated)| *domain == clock && *isolated == view.isolated)
            .map(|(_, x, _)| x);
        let cursor = hover.or_else(|| {
            if self.linked(c, view).is_some() {
                return None;
            }
            view.playhead
                .map(|us| us.saturating_sub(window.start) as f64 / window.span as f64)
        });
        let dual = c.axis(Side::Right).is_some();
        let mut legend = column()
            .fill_width()
            .flex_shrink(0.)
            .max_height(156.)
            .scroll_y();
        let mut series = Vec::new();
        for t in &c.traces {
            let signal = t.signal;
            if let Some((driver, reason)) = self.charts().missing(signal) {
                let name = self.charts().derived_name(signal).unwrap_or(driver);
                let reason = format!("{driver} unavailable · {reason}");
                legend = legend.child(
                    line()
                        .height(26.)
                        .flex_shrink(0.)
                        .fill_width()
                        .child(small(if t.label.is_empty() {
                            name.to_owned()
                        } else {
                            t.label.clone()
                        }))
                        .child(grow(
                            small(reason)
                                .color(C::Warning)
                                .text_overflow(TextOverflow::Ellipsis),
                        ))
                        .child(
                            quiet("Rebind")
                                .on_click(cx.listener(|app, _, _| app.rebind_workspace())),
                        ),
                );
                continue;
            }
            let shown = c.visible(t);
            let name = if t.label.is_empty() {
                self.name(signal)
            } else {
                &t.label
            };
            let color = ink(t.color, cx);
            let name_button = quiet(name)
                .key(format!("trace-{}-{}", id.0, signal))
                .padding_x(2.)
                .height(24.)
                .text_align(TextAlign::Left)
                .text_overflow(TextOverflow::Ellipsis);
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
                self.trigger(cx, anchor, Menu::Trace(id, signal), name_button)
            };
            let mut entry = line()
                .gap(4.)
                .fill_width()
                .height(26.)
                .flex_shrink(0.)
                .child(
                    button(row().size(16., 3.).radius(1.5).background(if shown {
                        color
                    } else {
                        cx.theme().color(C::TextMuted)
                    }))
                    .key(format!("swatch-{}-{}", id.0, signal))
                    .variant(ButtonVariant::Quiet)
                    .width(30.)
                    .height(24.)
                    .accessibility_label(format!("{} {name}", if shown { "Hide" } else { "Show" }))
                    .on_click(
                        cx.listener(move |app, _, _| app.edit_chart(Edit::Toggle(id, signal))),
                    ),
                )
                .child(grow(name_button));
            if let Self::Live(w) = self
                && let Some(r) = w.row(self.driver(signal))
                && !r.running()
            {
                entry = entry.child(small(status(r)));
            }
            if dual {
                entry = entry.child(small(match t.side {
                    Side::Left => "L",
                    Side::Right => "R",
                }));
            }
            if shown {
                let data = self.history(signal, window);
                if let Some(waiting) = data.waiting() {
                    entry = entry.child(small(waiting));
                }
                let incomplete = self.charts().incomplete(signal);
                if incomplete > 0 {
                    entry = entry.child(small(format!("{incomplete} incomplete")));
                }
                let events = visible(&data, window);
                let event = match (hover, self) {
                    (Some(x), _) => nearest(data.events(), window.at(x)),
                    (_, Self::Live(_)) => events.iter().next_back(),
                    (_, Self::Replay(..)) => view.playhead.and_then(|us| {
                        events
                            .partition(|t| t <= us)
                            .checked_sub(1)
                            .and_then(|i| events.get(i))
                    }),
                };
                if hover.is_some()
                    && let Some(point) = event
                {
                    let details = data.matched_inputs(point.time());
                    if !details.is_empty() {
                        entry = entry.child(
                            small(details.join("   ·   "))
                                .max_width(310.)
                                .text_overflow(TextOverflow::Ellipsis),
                        );
                    }
                }
                let reading = match event {
                    Some(Event::Sample(v)) => {
                        format!("{} {}   ·   {} µs", v.value, unit(t), v.time_us)
                    }
                    Some(Event::Gap { count, reason, .. }) => {
                        format!("Gap ×{count} · {reason}")
                    }
                    Some(Event::WarmingUp { .. }) => "Warming up".into(),
                    Some(Event::Invalid { reason, .. }) => reason.into(),
                    None if matches!(signal, SignalId::Derived(_))
                        && self.charts().calculated(signal).is_none() =>
                    {
                        "Calculating…".into()
                    }
                    None => "—".into(),
                };
                let ty = &self.descriptor(signal).ty;
                series.push(Series {
                    data,
                    ink: color,
                    side: t.side,
                    step: matches!(ty, Type::Scalar(ScalarType::Bool)),
                });
                entry = entry.child(mono(reading).selectable(true));
            } else {
                entry = entry.child(small("Hidden"));
            }
            legend = legend.child(entry);
        }
        let mut plot = Plot::new(
            series,
            window,
            cx.theme().color(C::Divider),
            cx.theme().color(C::Warning),
            cursor,
        );
        plot.guides = self.guides(c, view, &plot, cx);
        let (left_axis, right_axis) = (plot.left, plot.right);
        let mut header = line()
            .fill_width()
            .height(28.)
            .child(
                heading(c.name())
                    .max_width(148.)
                    .text_overflow(TextOverflow::Ellipsis),
            )
            .child(small(format!("{clock} clock")))
            .child(spacer());
        let mut extra = 0.;
        for (side, axis) in [(Side::Left, left_axis), (Side::Right, right_axis)] {
            if let Some(trace) = c.axis(side) {
                let side = match side {
                    Side::Left => "L",
                    Side::Right => "R",
                };
                header = header.child(
                    small(if dual {
                        format!("{side}  {}", unit(trace))
                    } else {
                        unit(trace)
                    })
                    .max_width(80.)
                    .text_overflow(TextOverflow::Ellipsis),
                );
                if axis.base != 0 {
                    legend = legend
                        .child(mono(format!("{side}   Δ from {}", axis.base)).color(C::TextMuted));
                    extra += 18.;
                }
            }
        }
        if self.charts().maximized() == Some(id) {
            header =
                header
                    .child(quiet("Restore").on_click(
                        cx.listener(move |app, _, _| app.edit_chart(Edit::Maximize(id))),
                    ));
        }
        header = header
            .child(self.trigger(
                cx,
                anchor,
                Menu::Add(Some(id)),
                quiet("+ Trace").key(format!("add-trace-{}", id.0)),
            ))
            .child(
                self.trigger(
                    cx,
                    anchor,
                    Menu::Chart(id),
                    icon_button(Icon::ELLIPSIS)
                        .key(format!("menu-{}", id.0))
                        .accessibility_label("Chart actions"),
                ),
            );
        let graph = grow(custom(plot))
            .fill_height()
            .clip()
            .focusable(true)
            .key(format!("chart-{}", id.0))
            .accessibility_label(format!("Chart {} over time", id.0));
        let active = |side| c.traces.iter().any(|t| t.side == side && c.visible(t));
        let primary = c
            .traces
            .iter()
            .find(|t| c.visible(t) && self.charts().missing(t.signal).is_none())
            .map(|t| (c.id, t.signal));
        let mut body = grow(line().fill_width())
            .child(labels(active(Side::Left), left_axis, TextAlign::Right))
            .child(self.interact(cx, graph, clock, view, hover, primary));
        if right {
            body = body.child(labels(active(Side::Right), right_axis, TextAlign::Left));
        }
        let ticks = line()
            .fill_width()
            .padding_left(76.)
            .padding_right(if right { 76. } else { 0. })
            .justify_content(JustifyContent::SPACE_BETWEEN)
            .children((0..=4).map(|i| {
                let us = window.at(i as f64 / 4.);
                mono(format!("{:.3} s", us as f64 / 1e6))
                    .font_size(11.)
                    .color(C::TextMuted)
            }));
        let pins = self.pins(c, view, cx);
        if pins.is_some() {
            extra += 24.;
        }
        let chart = column()
            .fill_width()
            .flex_grow(f32::from(c.height))
            .flex_basis(0.)
            .min_height(
                132. + extra + 26. * c.traces.len().min(6) as f32 + 44. * f32::from(c.height - 1),
            )
            .gap(3.)
            .key(id.0)
            .child(header)
            .child(legend)
            .child(body)
            .child(ticks);
        if let Some(pins) = pins {
            chart.child(pins)
        } else {
            chart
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
                if !e.hovered && (app.media.selected.is_some() || !app.active().work.frozen) {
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

fn fraction(e: &PointerInput) -> f64 {
    f64::from((e.local_position[0] / e.bounds.width.max(1.)).clamp(0., 1.))
}

fn unit(t: &Trace) -> String {
    t.unit
        .as_ref()
        .map_or_else(|| "?".into(), ToString::to_string)
}

fn labels(active: bool, axis: Axis, align: TextAlign) -> Element {
    let labels = column()
        .width(68.)
        .fill_height()
        .justify_content(JustifyContent::SPACE_BETWEEN);
    if !active {
        return labels;
    }
    labels.children([axis.high, (axis.high + axis.low) / 2., axis.low].map(|v| {
        mono(tick(v))
            .font_size(11.)
            .color(C::TextMuted)
            .text_align(align)
    }))
}

fn tick(n: f64) -> String {
    if n.abs() >= 1e5 || (n != 0. && n.abs() < 0.001) {
        format!("{n:.1e}")
    } else {
        format!("{n:.3}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .into()
    }
}
