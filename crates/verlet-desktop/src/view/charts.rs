//! Shared chart stack. Only the adapters below know how to acquire a window
//! from a live watch or an indexed recording.
mod menus;
use super::{C, Ui, grow, heading, ink, line, mono, panel, quiet, small, spacer, status};
use crate::{
    Desk,
    charts::{Chart, ChartId, Charts, Edit, Menu, Side, SignalId, Trace},
    media::Playback,
    model::{Snapshot, Workspace},
    plot::{Axis, Plot, Series, Window, nearest, visible},
    reader::{WINDOW_US, time},
};
use rxui::{
    AnchorHandle, ButtonVariant, Element, HoverEvent, Icon, IntoElement, KeyInput, KeyboardKey,
    PointerButton, PointerInput, TextAlign, TextOverflow, WheelInput, button, column, custom,
    icon_button, row, taffy::prelude::JustifyContent,
};
use std::time::Instant;
use verlet_core::{ClockSource, ScalarType, Type, WatchEvent};

impl Desk {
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

    fn history(self, id: SignalId, window: Window) -> Snapshot {
        match self {
            Self::Live(w) => w.row(id.0).expect("charted watch").visible().clone(),
            Self::Replay(p, _) => p.history(&p.tracks[id.0], window),
        }
    }

    fn name(self, id: SignalId) -> &'a str {
        match self {
            Self::Live(w) => &w.nodes[id.0].path,
            Self::Replay(p, _) => &p.tracks[id.0].name,
        }
    }

    pub(super) fn view(self, cx: Ui<'_, '_>, toolbar: Element) -> Element {
        let book = self.charts();
        let anchor = AnchorHandle::new();
        let toolbar = toolbar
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
        let shown = || {
            book.list()
                .iter()
                .filter(|c| book.maximized().is_none_or(|id| c.id == id))
        };
        let right = shown().any(|c| c.axis(Side::Right).is_some());
        let mut host = None;
        let mut target = None;
        for c in shown() {
            let group = match c.clock {
                ClockSource::Host => &mut host,
                ClockSource::Target => &mut target,
            };
            let mut view = *group.get_or_insert_with(|| self.viewport(c.clock));
            // A fully stopped chart retains its own final window. A stopped
            // trace in a moving overlay stays at its actual source timestamps.
            if let Self::Live(w) = self {
                let rows = || {
                    c.traces
                        .iter()
                        .filter(|t| c.visible(t))
                        .filter_map(|t| w.row(t.signal.0))
                };
                if !rows().any(|r| r.running()) {
                    view.isolated = Some(c.id);
                    view.end = rows()
                        .filter_map(|r| r.visible().latest())
                        .max()
                        .unwrap_or_default();
                    view.window = Window::new(view.end, w.span, w.offset(c.clock));
                }
            }
            stack = stack.child(self.chart(cx, c, view, right, &anchor));
        }
        let mut root = panel().child(toolbar);
        if let Some(error) = &book.error {
            root = root.child(small(error.clone()).padding_x(16.).color(C::Danger));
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
            if let Some((name, reason)) = self.charts().document.missing.get(&signal) {
                legend = legend.child(
                    line()
                        .height(26.)
                        .flex_shrink(0.)
                        .fill_width()
                        .child(small(if t.label.is_empty() {
                            name.clone()
                        } else {
                            t.label.clone()
                        }))
                        .child(grow(
                            small(reason.clone())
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
                    .key(format!("swatch-{}-{}", id.0, signal.0))
                    .variant(ButtonVariant::Quiet)
                    .width(30.)
                    .height(24.)
                    .accessibility_label(format!("{} {name}", if shown { "Hide" } else { "Show" }))
                    .on_click(
                        cx.listener(move |app, _, _| app.edit_chart(Edit::Toggle(id, signal))),
                    ),
                )
                .child(grow(
                    self.trigger(
                        cx,
                        anchor,
                        Menu::Trace(id, signal),
                        quiet(name)
                            .key(format!("trace-{}-{}", id.0, signal.0))
                            .padding_x(2.)
                            .height(24.)
                            .text_align(TextAlign::Left)
                            .text_overflow(TextOverflow::Ellipsis),
                    ),
                ));
            if let Self::Live(w) = self
                && let Some(r) = w.row(signal.0)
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
                let events = visible(&data, window);
                let event = match (hover, self) {
                    (Some(x), _) => nearest(&data.0, window.at(x)),
                    (_, Self::Live(_)) => events.last(),
                    (_, Self::Replay(..)) => view
                        .playhead
                        .and_then(|us| events[..events.partition_point(|e| time(e) <= us)].last()),
                };
                let reading = match event {
                    Some(WatchEvent::Sample(v)) => {
                        format!("{} {}   ·   {} µs", v.value, unit(t), v.time_us)
                    }
                    Some(WatchEvent::Gap { count, reason, .. }) => {
                        format!("Gap ×{count} · {reason}")
                    }
                    None => "—".into(),
                };
                let ty = match self {
                    Self::Live(w) => {
                        &w.nodes[signal.0]
                            .signal
                            .as_ref()
                            .expect("scalar")
                            .descriptor
                            .ty
                    }
                    Self::Replay(p, _) => &p.tracks[signal.0].descriptor.ty,
                };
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
        let plot = Plot::new(
            series,
            window,
            cx.theme().color(C::Divider),
            cx.theme().color(C::Warning),
            cursor,
        );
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
        let mut body = grow(line().fill_width())
            .child(labels(active(Side::Left), left_axis, TextAlign::Right))
            .child(self.interact(cx, graph, clock, view, hover));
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
        column()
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
            .child(ticks)
    }

    fn interact(
        self,
        cx: Ui<'_, '_>,
        graph: Element,
        clock: ClockSource,
        view: Viewport,
        hover: Option<f64>,
    ) -> Element {
        let isolated = view.isolated;
        let end = view.end;
        let graph = graph
            .on_key_down(cx.listener(|app, e: &KeyInput, _| {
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
                    p.span = (p.span as f64 * factor).clamp(10_000., 9_999_000.) as u64;
                } else {
                    let w = &mut app.active().work;
                    let span = (w.span as f64 * factor).clamp(100_000., WINDOW_US as f64) as u64;
                    w.zoom(clock, end, hover.unwrap_or(0.5), span);
                }
                e.prevent_default();
            }));
        if matches!(self, Self::Replay(..)) {
            return graph;
        }
        graph
            .on_pointer_down(cx.listener(move |app, e: &PointerInput, _| {
                if e.button == Some(PointerButton::Primary) {
                    let w = &mut app.active().work;
                    w.dragging = Some(w.offset(clock));
                    w.charts.cursor = Some((clock, fraction(e), isolated));
                    e.capture_pointer();
                    e.focus();
                }
            }))
            .on_pointer_up(cx.listener(|app, _, _| app.active().work.dragging = None))
            .on_pointer_cancel(cx.listener(|app, _, _| app.active().work.dragging = None))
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
