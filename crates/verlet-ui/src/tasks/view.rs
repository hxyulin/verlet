//! The task timeline that the desktop and the browser both mount. The host
//! supplies the lanes and, for a recording, the playhead. This panel owns
//! the window, the cursor, the selected row and the measure range.
use super::{
    Lanes, Row, RowKey, duration,
    strip::{Body, HEIGHT, Strip, Track},
};
use crate::{
    chart,
    plot::{Color, Window},
    style::{count, heading, ink, line, mono, panel, row_button, small, toggle},
};
use rxui::{Align, Justify, Key, PointerButton, Ui, Value, theme as C};
use std::sync::Arc;
use verlet_recording::verlet_trace::timeline::{SpanKind, Stats};

/// Finds the panel in the view that mounts it. `None` drops the event,
/// for a listener that outlives its panel.
pub type Get<V> = fn(&mut V) -> Option<&mut Panel>;

/// The shortest window, in microseconds.
const MIN_SPAN: u64 = 20;
/// The window a live trace starts with, and the widest one before it has
/// that much history.
const LIVE_SPAN: u64 = 1_000_000;
/// Width of the task name beside each strip.
const LABEL: f32 = 150.;
/// Width of the poll share beside the name.
const SHARE: f32 = 52.;
/// Most rows drawn. A filter reaches the rest.
const MAX_ROWS: usize = 256;
/// Most losses labelled above the strips.
const MAX_LOSS_LABELS: usize = 6;
/// Height of the toolbar, the ruler, the statistics of a selected task and
/// the readout around the rows.
const CHROME: f32 = 116.;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Drag {
    /// Keep this target time under the pointer.
    Pan(u64),
    Measure,
}

/// The pointer over a strip.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Hover {
    /// Index into [`Lanes::rows`]. `None` over an executor's batches.
    row: Option<usize>,
    /// Fraction of the strip's width.
    x: f64,
    /// Width of the strip in pixels.
    width: f32,
}

pub struct Panel {
    lanes: Option<Arc<Lanes>>,
    live: bool,
    window: Window,
    /// A live trace keeps its newest event at the right edge. A recording
    /// keeps the playhead in the middle.
    follow: bool,
    playhead: Option<u64>,
    hover: Option<Hover>,
    selected: Option<RowKey>,
    filter: String,
    by_poll: bool,
    measure: Option<[u64; 2]>,
    drag: Option<Drag>,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            lanes: None,
            live: false,
            window: Window {
                start: 0,
                span: LIVE_SPAN,
            },
            follow: false,
            playhead: None,
            hover: None,
            selected: None,
            filter: String::new(),
            by_poll: false,
            measure: None,
            drag: None,
        }
    }
}

fn seconds(us: u64) -> String {
    format!("{:.6} s", us as f64 / 1e6)
}

impl Panel {
    /// Show a recorded trace from its first event to its last.
    pub fn open(&mut self, lanes: Arc<Lanes>) {
        *self = Self {
            lanes: Some(lanes),
            filter: std::mem::take(&mut self.filter),
            by_poll: self.by_poll,
            ..Self::default()
        };
        self.fit();
    }

    /// Replace the lanes of a running trace. The first lanes start a one
    /// second window that follows the newest event.
    pub fn feed(&mut self, lanes: Arc<Lanes>) {
        if !self.live {
            *self = Self {
                live: true,
                follow: true,
                filter: std::mem::take(&mut self.filter),
                by_poll: self.by_poll,
                ..Self::default()
            };
        }
        self.lanes = Some(lanes);
        // Row indices belong to the previous lanes.
        self.hover = None;
        self.clamp();
    }

    /// Drop the trace on display.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn lanes(&self) -> Option<&Arc<Lanes>> {
        self.lanes.as_ref()
    }

    /// Whether the lanes come from a running trace.
    pub fn live(&self) -> bool {
        self.live
    }

    pub fn window(&self) -> Window {
        self.window
    }

    pub fn following(&self) -> bool {
        self.follow
    }

    pub fn measure(&self) -> Option<[u64; 2]> {
        self.measure
    }

    /// Place the playhead at a target time. A following window centers it.
    pub fn seek(&mut self, us: Option<u64>) {
        self.playhead = us;
        self.clamp();
    }

    pub fn set_follow(&mut self, follow: bool) {
        self.follow = follow;
        self.clamp();
    }

    /// Show the whole trace.
    pub fn fit(&mut self) {
        let Some(lanes) = &self.lanes else { return };
        self.follow = false;
        self.window = Window {
            start: lanes.start_us,
            span: lanes.duration_us().max(MIN_SPAN),
        };
    }

    /// The window inside the trace, or on what it follows, for a playhead.
    fn clamped(&self, playhead: Option<u64>) -> Window {
        let Some(lanes) = &self.lanes else {
            return self.window;
        };
        let total = lanes.duration_us().max(MIN_SPAN);
        let widest = if self.live {
            total.max(LIVE_SPAN)
        } else {
            total
        };
        let span = self.window.span.clamp(MIN_SPAN, widest);
        // A live window wider than its history hangs off the left.
        let latest = lanes.end_us.saturating_sub(span);
        let earliest = lanes.start_us.min(latest);
        let mut start = self.window.start;
        if self.follow {
            if self.live {
                start = latest;
            } else if let Some(us) = playhead {
                start = us.saturating_sub(span / 2);
            }
        }
        Window {
            start: start.clamp(earliest, latest),
            span,
        }
    }

    fn clamp(&mut self) {
        self.window = self.clamped(self.playhead);
    }

    /// Scale the span by `factor`, keeping the time at `pivot` in place.
    pub fn zoom(&mut self, pivot: f64, factor: f64) {
        let Some(lanes) = &self.lanes else { return };
        let widest = lanes.duration_us().max(LIVE_SPAN) as f64;
        let at = self.window.start as f64 + self.window.span as f64 * pivot;
        let span = (self.window.span as f64 * factor).clamp(MIN_SPAN as f64, widest);
        self.window = Window {
            start: (at - span * pivot).max(0.).round() as u64,
            span: span.round() as u64,
        };
        self.clamp();
    }

    /// Move the left edge to a target time. This ends following.
    pub fn pan(&mut self, start: u64) {
        self.follow = false;
        self.window.start = start;
        self.clamp();
    }

    fn pan_by(&mut self, fraction: f64) {
        let shift = self.window.span as f64 * fraction;
        self.pan((self.window.start as f64 + shift).max(0.).round() as u64);
    }

    /// The pointer moved over a strip `width` pixels wide.
    pub fn point(&mut self, row: Option<usize>, x: f64, width: f32) {
        self.hover = Some(Hover { row, x, width });
        match self.drag {
            Some(Drag::Pan(anchor)) => {
                let start = anchor as f64 - self.window.span as f64 * x;
                self.pan(start.max(0.).round() as u64);
            }
            Some(Drag::Measure) => {
                if let Some(at) = &mut self.measure {
                    at[1] = self.window.at(x);
                }
            }
            None => {}
        }
    }

    pub fn leave(&mut self) {
        self.hover = None;
    }

    /// Grab the time under the pointer to pan. With `range`, start a
    /// measure range there instead.
    pub fn press(&mut self, row: Option<usize>, x: f64, range: bool) {
        if let Some(row) = row.and_then(|i| self.lanes.as_ref()?.rows.get(i)) {
            self.selected = Some(row.key());
        }
        let at = self.window.at(x);
        if range {
            self.measure = Some([at; 2]);
            self.drag = Some(Drag::Measure);
        } else {
            self.drag = Some(Drag::Pan(at));
        }
    }

    pub fn release(&mut self) {
        self.drag = None;
    }

    /// Place a range on the middle half of the window, or remove it.
    pub fn toggle_measure(&mut self) {
        self.measure = match self.measure {
            Some(_) => None,
            None => Some([0.25, 0.75].map(|x| self.window.at(x))),
        };
    }

    /// Select a row for the statistics, or deselect it.
    pub fn select(&mut self, row: usize) {
        let Some(key) = self
            .lanes
            .as_ref()
            .and_then(|l| l.rows.get(row))
            .map(Row::key)
        else {
            return;
        };
        self.selected = (self.selected.as_ref() != Some(&key)).then_some(key);
    }

    pub fn selected(&self) -> Option<&Row> {
        let key = self.selected.as_ref()?;
        self.lanes.as_ref()?.rows.iter().find(|r| &r.key() == key)
    }

    pub fn set_filter(&mut self, text: String) {
        self.filter = text;
    }

    pub fn toggle_sort(&mut self) {
        self.by_poll = !self.by_poll;
    }

    /// Row indices as drawn: by executor, then filtered and sorted.
    pub fn rows(&self) -> Vec<usize> {
        let Some(lanes) = &self.lanes else {
            return Vec::new();
        };
        let query = self.filter.trim().to_lowercase();
        lanes
            .groups
            .iter()
            .flat_map(|g| lanes.order(g, &query, self.by_poll))
            .collect()
    }

    /// The height that shows every listed row without scrolling.
    pub fn height(&self) -> f32 {
        let groups = self.lanes.as_ref().map_or(0, |lanes| lanes.groups.len());
        let rows = self.rows().len().min(MAX_ROWS);
        CHROME + groups as f32 * (HEIGHT + 4.) + rows as f32 * HEIGHT
    }

    /// What the cursor points at: the task, the kind of span, its start,
    /// its duration and whether both ends were observed.
    pub fn readout(&self) -> Option<String> {
        self.readout_in(self.window)
    }

    fn readout_in(&self, window: Window) -> Option<String> {
        let hover = self.hover?;
        let lanes = self.lanes.as_ref()?;
        let at = window.at(hover.x);
        let mut text = match hover.row.and_then(|i| lanes.rows.get(i)) {
            Some(row) => {
                // Two pixels on either side.
                let slack = (window.span as f64 * 2. / f64::from(hover.width.max(1.))) as u64;
                match row.at(at, slack) {
                    Some(span) => format!(
                        "{}   ·   {}   ·   {}   ·   {}{}",
                        row.label(),
                        match span.kind {
                            SpanKind::Wait => "Wait",
                            SpanKind::Poll => "Poll",
                            SpanKind::Batch => "Batch",
                        },
                        seconds(span.start_us),
                        duration(span.duration_us()),
                        if span.complete {
                            ""
                        } else {
                            "   ·   incomplete"
                        },
                    ),
                    None => format!("{}   ·   {}", row.label(), seconds(at)),
                }
            }
            None => seconds(at),
        };
        if let Some(loss) = lanes
            .losses
            .iter()
            .find(|l| l.start_us <= at && at <= l.end_us)
        {
            text.push_str(&format!(
                "   ·   {} lost",
                count(loss.count.into(), "event")
            ));
        }
        Some(text)
    }

    /// Statistics of the selected row, within the measure range if one is
    /// active. Each entry is a name and a value.
    pub fn metrics(&self) -> Vec<(&'static str, String)> {
        let Some(row) = self.selected() else {
            return Vec::new();
        };
        let range = self.measure.map(|at| (at[0].min(at[1]), at[0].max(at[1])));
        let stats: Stats = match range {
            Some((from, to)) => row.stats_in(from, to),
            None => row.stats,
        };
        let mean = |total: u64, count: u64| match total.checked_div(count) {
            Some(mean) => duration(mean),
            None => "—".into(),
        };
        let mut out = vec![
            ("Polls", stats.polls.to_string()),
            ("Total", duration(stats.poll_us)),
            ("Mean", mean(stats.poll_us, stats.polls)),
            ("Max", duration(stats.poll_max_us)),
            ("Wait mean", mean(stats.wait_us, stats.waits)),
            ("Wait max", duration(stats.wait_max_us)),
            ("Response max", duration(stats.response_max_us)),
        ];
        if row.deadline_us.is_some() {
            out.push(("Misses", stats.deadline_misses.to_string()));
        }
        out.push(("Incomplete", stats.incomplete.to_string()));
        if let Some((from, to)) = range.filter(|(from, to)| to > from) {
            let share = stats.poll_us as f64 / (to - from) as f64;
            out.push(("Utilization", format!("{:.1} %", share * 100.)));
        }
        out
    }
}

/// The host view while one frame is built.
struct Host<V: 'static> {
    get: Get<V>,
    /// The playhead of this frame, when the host computes it while drawing.
    drawn: Option<Option<u64>>,
    playhead: Option<u64>,
    window: Window,
    width: f32,
}

impl<V: 'static> Host<V> {
    fn access(&self) -> impl Fn(&mut V) -> Option<&mut Panel> + Copy + use<V> {
        let (get, drawn) = (self.get, self.drawn);
        move |host| {
            let p = get(host)?;
            if let Some(playhead) = drawn {
                p.seek(playhead);
            }
            Some(p)
        }
    }
    fn on(
        &self,
        act: impl Fn(&mut Panel) + 'static,
    ) -> impl Fn(&mut V, &mut rxui::Cx<'_, V>) + 'static {
        let get = self.access();
        move |host, cx| {
            if let Some(p) = get(host) {
                act(p);
                cx.notify();
            }
        }
    }
}
fn share(row: &Row, lanes: &Lanes) -> String {
    match lanes.duration_us() {
        0 => "—".into(),
        total => format!("{:.1}%", row.stats.poll_us as f64 * 100. / total as f64),
    }
}

impl Panel {
    /// The timeline as an element of the host view `V`, with the playhead
    /// that [`seek`](Self::seek) set.
    pub fn view<V: 'static>(&self, ui: &mut Ui<'_, V>, get: Get<V>) {
        self.draw(
            ui,
            Host {
                get,
                drawn: None,
                playhead: self.playhead,
                window: self.window,
                width: f32::INFINITY,
            },
        )
    }

    /// The timeline with a playhead that the host computes on each frame,
    /// such as the position of a recording that is playing.
    pub fn view_at<V: 'static>(&self, ui: &mut Ui<'_, V>, get: Get<V>, playhead: Option<u64>) {
        self.view_at_width(ui, get, playhead, f32::INFINITY)
    }

    /// Fit the ruler labels to a known panel width in logical pixels.
    pub fn view_at_width<V: 'static>(
        &self,
        ui: &mut Ui<'_, V>,
        get: Get<V>,
        playhead: Option<u64>,
        width: f32,
    ) {
        self.draw(
            ui,
            Host {
                get,
                drawn: Some(playhead),
                playhead,
                window: self.clamped(playhead),
                width,
            },
        )
    }

    fn draw<V: 'static>(&self, ui: &mut Ui<'_, V>, host: Host<V>) {
        panel(ui).background(C::BACKGROUND).key("tasks").show(|ui| {
            let Some(lanes) = self.lanes.as_ref().filter(|l| !l.is_empty()) else {
                ui.column()
                    .fill()
                    .gap(6.)
                    .align(Align::Center)
                    .justify(Justify::Center)
                    .show(|ui| {
                        heading(ui, "No task events");
                        small(
                            ui,
                            if self.live {
                                "Waiting for the target to report scheduler events."
                            } else {
                                "This trace holds no scheduler events."
                            },
                        );
                    });
                return;
            };
            let theme = ui.theme();
            let rows = self.rows();
            self.toolbar(ui, &host);
            ruler(ui, lanes, host.window, host.width);
            ui.scroll().fill().key("task-rows").show(|ui| {
                let mut shown = 0;
                for (index, group) in lanes.groups.iter().enumerate() {
                    let members: Vec<usize> = rows
                        .iter()
                        .copied()
                        .filter(|&i| lanes.rows[i].executor == group.executor)
                        .collect();
                    if members.is_empty() && !self.filter.trim().is_empty() {
                        continue;
                    }

                    line(ui)
                        .height(HEIGHT + 4.)
                        .padding_x(12.)
                        .key(format!("task-group-{index}"))
                        .show(|ui| {
                            small(ui, format!("Executor {}", group.executor))
                                .font_weight(600)
                                .width(LABEL);
                            mono(ui, members.len().to_string())
                                .color(C::TEXT_MUTED)
                                .text_align(Align::End)
                                .width(SHARE);
                            self.strip(
                                ui,
                                &host,
                                lanes,
                                Track::Batches(index),
                                C::TEXT_MUTED,
                                format!("Executor {} batches", group.executor),
                            );
                        });
                    for i in members {
                        if shown == MAX_ROWS {
                            break;
                        }
                        shown += 1;
                        self.row(ui, &host, lanes, i, ink(i, &theme));
                    }
                }
                if rows.len() > shown {
                    small(
                        ui,
                        format!(
                            "{} more tasks. Filter by name to see them.",
                            rows.len() - shown
                        ),
                    )
                    .padding_x(12.);
                } else if rows.is_empty() {
                    small(ui, "No task matches the filter.").padding_x(12.);
                }
            });
            let metrics = self.metrics();
            if let Some(row) = self.selected().filter(|_| !metrics.is_empty()) {
                ui.scroll()
                    .axes(rxui::ScrollAxes::Horizontal)
                    .height(28.)
                    .border_top(1.)
                    .border_color(C::DIVIDER)
                    .key("task-metrics")
                    .show(|ui| {
                        line(ui).gap(10.).padding_x(12.).padding_y(5.).show(|ui| {
                            small(ui, row.label()).color(C::TEXT).font_weight(600);
                            if let Some(at) = self.measure {
                                mono(
                                    ui,
                                    format!(
                                        "{} – {}",
                                        seconds(at[0].min(at[1])),
                                        seconds(at[0].max(at[1]))
                                    ),
                                )
                                .color(C::TEXT_MUTED);
                            }
                            for (name, value) in metrics {
                                small(ui, name);
                                mono(ui, value);
                            }
                        });
                    });
            }
            line(ui)
                .height(24.)
                .padding_x(12.)
                .border_top(1.)
                .border_color(C::DIVIDER)
                .key("task-readout")
                .show(|ui| {
                    if let Some(text) = self.readout_in(host.window) {
                        mono(ui, text).fill_width();
                    } else {
                        small(
                            ui,
                            "Scroll to zoom   ·   Drag to pan   ·   Shift-drag to measure",
                        )
                        .fill_width();
                    }
                    if lanes.lost > 0 {
                        small(ui, format!("{} lost", count(lanes.lost, "event"))).color(C::WARNING);
                    }
                    if lanes.malformed > 0 {
                        small(ui, format!("{} malformed", lanes.malformed)).color(C::WARNING);
                    }
                });
        });
    }
    fn toolbar<V: 'static>(&self, ui: &mut Ui<'_, V>, host: &Host<V>) {
        let width = host.width.min(ui.window_size()[0]);
        line(ui).padding_x(12.).padding_y(6.).show(|ui| {
            let value = ui.keep("task-filter", || Value::new(self.filter.clone()));
            let get = host.access();
            ui.text_input(&value)
                .key("task-filter")
                .accessibility_label("Filter tasks by name")
                .placeholder("Filter tasks")
                .width(if width < 600. { 110. } else { LABEL + SHARE })
                .on_propose(move |v, text, cx| {
                    if let Some(p) = get(v) {
                        value.set(text.clone());
                        p.set_filter(text);
                        cx.notify();
                    }
                });
            let (live, follow, measuring) = (self.live, self.follow, self.measure.is_some());
            let open = ui.keep("tools-open", || Value::new(false));
            let toggle_state = open.clone();
            let tools = move |ui: &mut Ui<'_, V>| {
                let click = |f: fn(&mut Panel)| {
                    let open = open.clone();
                    move |v: &mut V, cx: &mut rxui::Cx<'_, V>| {
                        if let Some(p) = get(v) {
                            f(p);
                            open.set(false);
                            cx.notify();
                        }
                    }
                };
                toggle(ui, "Fit", false)
                    .key("task-fit")
                    .accessibility_label("Show the whole trace")
                    .on_click(click(Panel::fit));
                toggle(ui, if live { "Live" } else { "Follow" }, follow)
                    .key("task-follow")
                    .accessibility_label(if live {
                        "Follow the newest event"
                    } else {
                        "Follow the playhead"
                    })
                    .on_click(click(|p| p.set_follow(!p.follow)));
                toggle(ui, if measuring { "Done" } else { "Measure" }, measuring)
                    .key("task-measure")
                    .on_click(click(Panel::toggle_measure));
            };
            line(ui)
                .fill_width()
                .key("task-tools")
                .accessibility_role(rxui::Role::Toolbar)
                .accessibility_label("Task timeline")
                .show(|ui| {
                    toggle(ui, "By poll time", self.by_poll)
                        .key("task-sort")
                        .accessibility_label("Sort tasks by total poll time")
                        .on_click(host.on(Panel::toggle_sort));
                    ui.spacer();
                    if width >= 470. {
                        small(ui, chart::span_label(host.window.span));
                    }
                    if width < 470. {
                        let toggle_open = toggle_state.clone();
                        ui.icon_button(rxui::Icon::ELLIPSIS, "More")
                            .on_click(move |_, _| toggle_open.toggle());
                        ui.popup(&toggle_state, move |_, ui| {
                            ui.column().raised().padding(6.).show(&tools);
                        });
                    } else {
                        tools(ui);
                    }
                });
        });
    }
    fn row<V: 'static>(
        &self,
        ui: &mut Ui<'_, V>,
        host: &Host<V>,
        lanes: &Arc<Lanes>,
        index: usize,
        color: Color,
    ) {
        let row = &lanes.rows[index];
        let selected = self.selected.as_ref() == Some(&row.key());
        let label = row.label();
        let mut entry = line(ui).height(HEIGHT).padding_x(12.);
        if selected {
            entry = entry.background(C::ROW_SELECTED_INACTIVE);
        }
        entry.show(|ui| {
            let mut name = row_button(ui, HEIGHT)
                .key(format!("task-row-{index}"))
                .width(LABEL)
                .padding_x(4.)
                .accessibility_label(format!("Task {label}"))
                .accessibility_selected(selected)
                .on_click(host.on(move |p| p.select(index)));
            if selected {
                name = name.background(C::ROW_SELECTED);
            }
            name.show(|ui| {
                small(ui, label.clone())
                    .key(format!("task-name-{index}"))
                    .color(color);
            });
            let stats = row.stats;
            let description = format!(
                "{} polls, {} in total, longest {}. {} deadline misses, {} incomplete spans.",
                stats.polls,
                duration(stats.poll_us),
                duration(stats.poll_max_us),
                stats.deadline_misses,
                stats.incomplete
            );

            mono(ui, share(row, lanes))
                .color(C::TEXT_MUTED)
                .text_align(Align::End)
                .width(SHARE);
            self.strip(
                ui,
                host,
                lanes,
                Track::Row(index),
                color,
                format!("Task {label} over target time"),
            )
            .accessibility_description(description);
        });
    }
    fn strip<'a, 'u, V: 'static>(
        &self,
        ui: &'a mut Ui<'u, V>,
        host: &Host<V>,
        lanes: &Arc<Lanes>,
        track: Track,
        color: Color,
        label: String,
    ) -> rxui::Element<'a, Ui<'u, V>, rxui::kinds::Area> {
        let get = host.access();
        let (row, key) = match track {
            Track::Row(i) => (Some(i), format!("task-strip-{i}")),
            Track::Batches(i) => (None, format!("task-batches-{i}")),
        };
        let strip = Strip {
            body: Body {
                lanes: lanes.clone(),
                track,
                window: host.window,
                ink: color,
                warning: C::WARNING,
            },
            cursor: self.hover.map(|h| h.x),
            playhead: host.playhead.filter(|_| !self.live),
            measure: self.measure,
            marker: C::TEXT,
        };

        ui.canvas(move |_, c| strip.draw(c))
            .fill_width()
            .height(HEIGHT)
            .clip()
            .focusable(true)
            .key(key)
            .accessibility_role(rxui::Role::Image)
            .accessibility_label(label)
            .on_pointer_move(move |v, e, cx| {
                if let Some(p) = get(v) {
                    p.point(
                        row,
                        chart::fraction(e, cx),
                        cx.element_rect().unwrap_or_default()[2],
                    );
                    cx.notify();
                }
            })
            .on_hover(move |v, hover, cx| {
                if !hover && let Some(p) = get(v) {
                    p.leave();
                    cx.notify();
                }
            })
            .on_wheel(move |v, e, cx| {
                if let Some(p) = get(v) {
                    let Some(hover) = p.hover else { return };
                    let [across, along] = e.delta;
                    if e.modifiers.shift && along != 0. {
                        p.pan_by(f64::from(along / hover.width.max(1.)));
                    } else if along != 0. {
                        p.zoom(hover.x, (f64::from(along) * 0.005).exp());
                    }
                    if across != 0. {
                        p.pan_by(f64::from(across / hover.width.max(1.)));
                    }

                    cx.prevent_default();
                    cx.notify();
                }
            })
            .on_pointer_down(move |v, e, cx| {
                if e.button == Some(PointerButton::Primary)
                    && let Some(p) = get(v)
                {
                    cx.capture_pointer();
                    p.press(row, chart::fraction(e, cx), e.modifiers.shift);
                    cx.notify();
                }
            })
            .on_pointer_up(move |v, _, cx| {
                if let Some(p) = get(v) {
                    p.release();
                    cx.notify();
                }
            })
            .on_key(move |v, e, cx| {
                if let Some(p) = get(v) {
                    match e.key {
                        Key::Left => p.pan_by(-0.1),
                        Key::Right => p.pan_by(0.1),
                        Key::Home => p.fit(),
                        Key::Escape if p.measure.is_some() => p.measure = None,
                        Key::Char('+' | '=') => p.zoom(0.5, 0.5),
                        Key::Char('-') => p.zoom(0.5, 2.),
                        _ => return,
                    }
                    cx.prevent_default();
                    cx.notify();
                }
            })
    }
}
fn ruler<V: 'static>(ui: &mut Ui<'_, V>, lanes: &Lanes, window: Window, width: f32) {
    let room = width - LABEL - SHARE - 32.;
    let divisions = if room >= 460. {
        4
    } else if room >= 280. {
        2
    } else {
        1
    };

    line(ui).padding_x(12.).show(|ui| {
        ui.block().width(LABEL + SHARE + 8.);
        ui.stack().height(16.).fill_width().show(|ui| {
            ui.row().fill().justify(Justify::SpaceBetween).show(|ui| {
                for i in 0..=divisions {
                    mono(ui, seconds(window.at(f64::from(i) / f64::from(divisions))))
                        .color(C::TEXT_MUTED);
                }
            });
            let end = window.start.saturating_add(window.span);
            for loss in lanes
                .losses
                .iter()
                .filter(|l| l.end_us >= window.start && l.start_us <= end)
                .take(if room >= 460. { MAX_LOSS_LABELS } else { 0 })
            {
                let x = window.x(loss.start_us.max(window.start)).min(1.);

                ui.row().fill().pointer_events(false).show(|ui| {
                    ui.block().width_fraction(x);
                    small(ui, format!("{} lost", loss.count))
                        .color(C::WARNING)
                        .background(C::BACKGROUND);
                });
            }
        });
    });
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::tests::lanes;
    use crate::test_ui::TestUi;
    use rxui::{Find, Modifiers, View};

    fn opened() -> Panel {
        let mut panel = Panel::default();
        panel.open(Arc::new(lanes()));
        panel
    }

    fn window(panel: &Panel) -> (u64, u64) {
        (panel.window().start, panel.window().span)
    }

    #[test]
    fn a_recording_opens_on_the_whole_trace_and_zooms_around_the_pointer() {
        let mut panel = opened();
        assert_eq!(window(&panel), (0, 9_370));
        // Halve the span around the time one quarter in.
        panel.zoom(0.25, 0.5);
        let (start, span) = window(&panel);
        assert_eq!(span, 4_685);
        assert_eq!(start, 1_171);
        assert_eq!(panel.window().at(0.25), 2_342);
        // Zooming out stops at the whole trace, zooming in at 20 µs.
        panel.zoom(0.5, 1e9);
        assert_eq!(window(&panel), (0, 9_370));
        panel.zoom(1., 1e-9);
        assert_eq!(window(&panel), (9_350, 20));
        panel.fit();
        assert_eq!(window(&panel), (0, 9_370));
    }

    #[test]
    fn dragging_pans_and_stays_inside_the_trace() {
        let mut panel = opened();
        panel.zoom(0., 1_000. / 9_370.);
        assert_eq!(window(&panel), (0, 1_000));
        // Grab 0.8 ms and drag it to the left edge, then far to the right.
        panel.point(None, 0.8, 500.);
        panel.press(None, 0.8, false);
        panel.point(None, 0., 500.);
        assert_eq!(window(&panel), (800, 1_000));
        panel.point(None, 1., 500.);
        assert_eq!(window(&panel), (0, 1_000));
        panel.release();
        panel.point(None, 0.5, 500.);
        assert_eq!(window(&panel), (0, 1_000));
        panel.pan(1 << 40);
        assert_eq!(window(&panel), (8_370, 1_000));
        panel.pan_by(-0.5);
        assert_eq!(window(&panel), (7_870, 1_000));
    }

    #[test]
    fn the_cursor_readout_names_the_span_and_the_loss() {
        let mut panel = opened();
        panel.zoom(0., 1_000. / 9_370.);
        panel.pan(5_000);
        assert_eq!(panel.readout(), None);
        panel.point(Some(0), 0.3, 1_000.);
        assert_eq!(
            panel.readout().unwrap(),
            "control   ·   Poll   ·   0.005100 s   ·   400 µs"
        );
        panel.point(Some(0), 0.05, 1_000.);
        assert_eq!(
            panel.readout().unwrap(),
            "control   ·   Wait   ·   0.005000 s   ·   100 µs"
        );
        panel.point(Some(0), 0.8, 1_000.);
        assert_eq!(panel.readout().unwrap(), "control   ·   0.005800 s");
        // Over the batches only the time is read.
        panel.point(None, 0.8, 1_000.);
        assert_eq!(panel.readout().unwrap(), "0.005800 s");
        panel.pan(6_500);
        panel.point(Some(2), 0.8, 1_000.);
        assert_eq!(
            panel.readout().unwrap(),
            "0x00000007   ·   Poll   ·   0.006750 s   ·   620 µs   ·   incomplete"
        );
        // Inside the loss nothing is known about the task.
        panel.point(Some(2), 0.9, 1_000.);
        assert_eq!(
            panel.readout().unwrap(),
            "0x00000007   ·   0.007400 s   ·   4 events lost"
        );
        panel.leave();
        assert_eq!(panel.readout(), None);
    }

    #[test]
    fn selecting_a_row_reports_its_statistics_and_a_range_restricts_them() {
        let mut panel = opened();
        assert!(panel.metrics().is_empty());
        panel.select(0);
        assert_eq!(panel.selected().unwrap().label(), "control");
        let read = |panel: &Panel| -> Vec<String> {
            panel
                .metrics()
                .into_iter()
                .map(|(name, value)| format!("{name} {value}"))
                .collect()
        };
        assert_eq!(
            read(&panel),
            [
                "Polls 10",
                "Total 2.2 ms",
                "Mean 220 µs",
                "Max 400 µs",
                "Wait mean 100 µs",
                "Wait max 100 µs",
                "Response max 500 µs",
                "Misses 1",
                "Incomplete 0",
            ]
        );
        // Shift-drag from 4 ms to 6 ms: two activations in 2 ms.
        panel.press(Some(0), 4_000. / 9_370., true);
        panel.point(Some(0), 6_000. / 9_370., 937.);
        panel.release();
        assert_eq!(panel.measure(), Some([4_000, 6_000]));
        assert_eq!(
            read(&panel),
            [
                "Polls 2",
                "Total 600 µs",
                "Mean 300 µs",
                "Max 400 µs",
                "Wait mean 100 µs",
                "Wait max 100 µs",
                "Response max 500 µs",
                "Misses 1",
                "Incomplete 0",
                "Utilization 30.0 %",
            ]
        );
        // A task without a deadline has no miss count.
        panel.select(1);
        assert!(!read(&panel).iter().any(|m| m.starts_with("Misses")));
        panel.select(1);
        assert!(panel.selected().is_none());
        panel.toggle_measure();
        assert_eq!(panel.measure(), None);
        panel.toggle_measure();
        assert_eq!(panel.measure(), Some([2_343, 7_028]));
    }

    #[test]
    fn rows_follow_the_filter_and_the_sort_within_each_executor() {
        let mut panel = opened();
        assert_eq!(panel.rows(), [0, 1, 2]);
        panel.set_filter(" BLI ".into());
        assert_eq!(panel.rows(), [1]);
        panel.set_filter("0".into());
        assert_eq!(panel.rows(), [2]);
        panel.set_filter(String::new());
        panel.toggle_sort();
        // Control polled longest. The second executor still comes last.
        assert_eq!(panel.rows(), [0, 1, 2]);
    }

    #[test]
    fn a_following_recording_keeps_the_playhead_in_the_middle() {
        let mut panel = opened();
        panel.zoom(0., 1_000. / 9_370.);
        panel.seek(Some(5_000));
        // Without following the window stays.
        assert_eq!(window(&panel), (0, 1_000));
        panel.set_follow(true);
        assert_eq!(window(&panel), (4_500, 1_000));
        panel.seek(Some(5_250));
        assert_eq!(window(&panel), (4_750, 1_000));
        // Near the ends the window stays inside the trace.
        panel.seek(Some(100));
        assert_eq!(window(&panel), (0, 1_000));
        panel.seek(Some(9_370));
        assert_eq!(window(&panel), (8_370, 1_000));
        // Panning takes over.
        panel.pan(2_000);
        assert!(!panel.following());
        panel.seek(Some(9_000));
        assert_eq!(window(&panel), (2_000, 1_000));
    }

    #[test]
    fn a_live_trace_follows_its_newest_event_until_the_user_pans() {
        use crate::tasks::{Live, tests::events};
        let records = events();
        let mut live = Live::new(usize::MAX);
        let mut panel = Panel::default();
        live.push(records[..40].to_vec());
        panel.feed(Arc::new(Lanes::new(&live.timeline())));
        assert!(panel.live() && panel.following());
        // One second, ending at the newest event. Less history than that
        // leaves the left of the window empty.
        let end = panel.lanes().unwrap().end_us;
        assert_eq!(window(&panel), (0, 1_000_000));
        panel.zoom(1., 1_000. / 1_000_000.);
        assert_eq!(window(&panel), (end - 1_000, 1_000));
        panel.select(0);
        live.push(records[40..].to_vec());
        panel.feed(Arc::new(Lanes::new(&live.timeline())));
        assert_eq!(window(&panel), (8_370, 1_000));
        // The selection survives new lanes.
        assert_eq!(panel.selected().unwrap().label(), "control");
        assert_eq!(panel.selected().unwrap().stats.polls, 10);
        // A pan stops following. New lanes then leave the window alone.
        panel.pan(3_000);
        panel.feed(Arc::new(Lanes::new(&live.timeline())));
        assert_eq!(window(&panel), (3_000, 1_000));
        panel.set_follow(true);
        assert_eq!(window(&panel), (8_370, 1_000));
        // A bounded buffer can drop the history under a parked window.
        let mut short = Live::new(30);
        short.push(records.clone());
        panel.pan(0);
        let lanes = Lanes::new(&short.timeline());
        let first = lanes.start_us;
        assert!(first > 0);
        panel.feed(Arc::new(lanes));
        assert_eq!(window(&panel), (first, 1_000));
        panel.clear();
        assert!(panel.lanes().is_none() && !panel.live());
    }

    #[test]
    fn a_host_that_draws_the_playhead_centers_the_window_without_a_seek() {
        let mut panel = opened();
        panel.zoom(0., 1_000. / 9_370.);
        panel.set_follow(true);
        // The desktop computes the position of a playing file per frame.
        let drawn = panel.clamped(Some(6_000));
        assert_eq!((drawn.start, drawn.span), (5_500, 1_000));
        assert_eq!(window(&panel), (0, 1_000));
        // A listener of that frame first moves the panel to it, so a press
        // at the middle of the strip grabs the time drawn there.
        panel.seek(Some(6_000));
        panel.press(None, 0.5, true);
        assert_eq!(panel.measure(), Some([6_000; 2]));
    }

    /// The panel as the root of a window, as the browser mounts it.
    struct Host(Panel);

    impl View for Host {
        fn build(&self, ui: &mut Ui<'_, Self>) {
            ui.part(|this, ui| this.0.view(ui, |host| Some(&mut host.0)));
        }
    }

    /// A narrow dock keeps the filter and moves the last tools into a menu.
    #[test]
    #[ignore = "requires system fonts"]
    fn native_narrow_tools_collapse_into_a_menu() {
        use crate::test_ui::rendered;
        let mut ui = rendered(Host(opened()), [900., 420.]);
        for (width, narrow) in [(900, false), (360, true)] {
            ui.resize([width as f32, 420.]);
            ui.picture(1.);
            let filter = ui.find(Find::key("task-filter")).rect;
            assert!(filter[2] >= 110., "{filter:?}");
            let bar = ui.find(Find::key("task-tools")).rect;
            assert!(bar[0] + bar[2] <= width as f32, "{bar:?}");
            let buttons = ui.find_all(rxui::Role::Button);
            let shown = |name: &str| buttons.iter().any(|b| b.name == name && b.visible[2] > 0.);
            assert_eq!(shown("More"), narrow, "{buttons:?}");
            assert_eq!(shown("Measure"), !narrow, "{buttons:?}");
        }
    }

    /// Render with system fonts.
    #[test]
    #[ignore]
    fn native_controls_pan_zoom_select_and_measure_on_the_rendered_timeline() {
        use crate::test_ui::rendered;
        let mut ui = rendered(Host(opened()), [900., 420.]);
        ui.picture(1.);
        for key in [
            "task-filter",
            "task-sort",
            "task-fit",
            "task-follow",
            "task-measure",
            "task-group-0",
            "task-group-1",
            "task-batches-0",
            "task-row-0",
            "task-strip-0",
            "task-strip-1",
            "task-strip-2",
            "task-readout",
        ] {
            assert!(ui.has(Find::key(key)), "{key}");
        }
        assert!(!ui.has(Find::key("task-metrics")));
        let strip = ui.find(Find::key("task-strip-0")).rect;
        assert_eq!(strip[3], HEIGHT);
        let name = ui.find(Find::key("task-name-0")).rect;
        let button_bounds = ui.find(Find::key("task-row-0")).rect;
        assert!(name[0] - button_bounds[0] <= 6.);
        assert!((name[1] + name[3] / 2. - (strip[1] + strip[3] / 2.)).abs() <= 0.5);
        let at = |x: f32| [strip[0] + strip[2] * x, strip[1] + strip[3] / 2.];
        let none = Modifiers::default();
        let moved = |ui: &mut TestUi<Host>, x: f32, modifiers| {
            ui.window().set_modifiers(modifiers);
            ui.window().pointer_moved(at(x));
            ui.settle();
        };
        let button = |ui: &mut TestUi<Host>, x: f32, modifiers, down: bool| {
            moved(ui, x, modifiers);
            if down {
                ui.window().pointer_pressed(PointerButton::Primary);
            } else {
                ui.window().pointer_released(PointerButton::Primary);
            }
            ui.settle();
        };
        // The wheel zooms in around the pointer.
        moved(&mut ui, 0.5, none);
        assert!(ui.read(|h| h.0.readout().is_some()));
        let pivot = ui.read(|h| h.0.window().at(0.5));
        ui.window().wheel([0., -200.]);
        ui.settle();
        let (span, kept) = ui.read(|h| (h.0.window().span, h.0.window().at(0.5)));
        assert!(span < 9_370 / 2, "{span}");
        assert!(kept.abs_diff(pivot) <= 1, "{kept} {pivot}");

        // A drag pans by the distance moved and selects the row.
        let before = ui.read(|h| h.0.window());
        button(&mut ui, 0.5, none, true);
        moved(&mut ui, 0.25, none);
        button(&mut ui, 0.25, none, false);
        let after = ui.read(|h| h.0.window());
        assert_eq!(after.span, before.span);
        let shift = after.start - before.start;
        assert!(shift.abs_diff(before.span / 4) <= 2, "{shift}");
        assert_eq!(
            ui.read(|h| h.0.selected().map(Row::label)).unwrap(),
            "control"
        );
        ui.picture(1.);
        assert!(ui.has(Find::key("task-metrics")));

        // Shift-drag measures. Escape removes the range.
        let shifted = Modifiers {
            shift: true,
            ..Default::default()
        };
        button(&mut ui, 0.2, shifted, true);
        moved(&mut ui, 0.6, shifted);
        button(&mut ui, 0.6, shifted, false);
        let range = ui.read(|h| h.0.measure()).unwrap();
        let window = ui.read(|h| h.0.window());
        assert!(range[0].abs_diff(window.at(0.2)) <= 1 && range[1].abs_diff(window.at(0.6)) <= 1);
        assert!(
            ui.read(|h| h.0.metrics())
                .iter()
                .any(|(name, _)| *name == "Utilization")
        );
        ui.key(Key::Escape);
        assert_eq!(ui.read(|h| h.0.measure()), None);

        // The toolbar fits the trace, measures and sorts. A click on the
        // selected name deselects.
        ui.click(Find::key("task-fit"));
        assert_eq!(ui.read(|h| window_of(&h.0)), (0, 9_370));
        ui.click(Find::key("task-measure"));
        assert!(ui.read(|h| h.0.measure()).is_some());
        ui.click(Find::key("task-sort"));
        assert!(ui.read(|h| h.0.by_poll));
        ui.click(Find::key("task-row-0"));
        assert!(ui.read(|h| h.0.selected().is_none()));
        ui.click(Find::key("task-row-2"));
        assert_eq!(
            ui.read(|h| h.0.selected().map(Row::label)).unwrap(),
            "0x00000007"
        );
        let pixels = ui.picture(1.).pixels;
        assert_eq!(pixels.len(), 900 * 420 * 4);
        // The strips are drawn: the frame is not one flat color.
        assert!(pixels.chunks(4).any(|p| p != &pixels[..4]));
        if let Some(path) = std::env::var_os("VERLET_UI_DUMP") {
            std::fs::write(path, pixels).unwrap();
        }
    }

    fn window_of(panel: &Panel) -> (u64, u64) {
        window(panel)
    }
}
