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
    style::{count, grow, heading, ink, line, mono, panel, row_button, small, spacer, toggle},
};
use rxui::{
    Element, FontWeight, HoverEvent, IntoElement, KeyInput, KeyboardKey, Listener, PointerButton,
    PointerInput, TextAlign, TextChangeEvent, TextOverflow, ThemeColor as C, ViewContext,
    WheelInput, column, custom, row,
    taffy::prelude::{AlignItems, JustifyContent},
    text_input,
};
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
struct Host<'a, 'b, V: 'static> {
    cx: &'a ViewContext<'b, V>,
    get: Get<V>,
    /// The playhead of this frame, when the host computes it while drawing.
    drawn: Option<Option<u64>>,
    playhead: Option<u64>,
    window: Window,
    width: f32,
}

impl<V: 'static> Host<'_, '_, V> {
    /// A listener on the panel. It first moves the panel to the playhead
    /// this frame was drawn with, so that positions on screen mean the
    /// same times to the listener.
    fn on<E: 'static>(&self, act: impl Fn(&mut Panel, &E) + 'static) -> Listener<E> {
        let (get, drawn) = (self.get, self.drawn);
        self.cx.listener(move |host: &mut V, event: &E, _| {
            if let Some(panel) = get(host) {
                if let Some(playhead) = drawn {
                    panel.seek(playhead);
                }
                act(panel, event);
            }
        })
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
    pub fn view<V: 'static>(&self, cx: &ViewContext<'_, V>, get: Get<V>) -> Element {
        self.draw(Host {
            cx,
            get,
            drawn: None,
            playhead: self.playhead,
            window: self.window,
            width: f32::INFINITY,
        })
    }

    /// The timeline with a playhead that the host computes on each frame,
    /// such as the position of a recording that is playing.
    pub fn view_at<V: 'static>(
        &self,
        cx: &ViewContext<'_, V>,
        get: Get<V>,
        playhead: Option<u64>,
    ) -> Element {
        self.view_at_width(cx, get, playhead, f32::INFINITY)
    }

    /// Fit the ruler labels to a known panel width in logical pixels.
    pub fn view_at_width<V: 'static>(
        &self,
        cx: &ViewContext<'_, V>,
        get: Get<V>,
        playhead: Option<u64>,
        width: f32,
    ) -> Element {
        self.draw(Host {
            cx,
            get,
            drawn: Some(playhead),
            playhead,
            window: self.clamped(playhead),
            width,
        })
    }

    fn draw<V: 'static>(&self, host: Host<'_, '_, V>) -> Element {
        let root = panel().background(C::Background).key("tasks");
        let Some(lanes) = self.lanes.as_ref().filter(|l| !l.is_empty()) else {
            return root.child(
                grow(column().fill_width())
                    .gap(6.)
                    .align_items(AlignItems::CENTER)
                    .justify_content(JustifyContent::CENTER)
                    .child(heading("No task events"))
                    .child(small(if self.live {
                        "Waiting for the target to report scheduler events."
                    } else {
                        "This trace holds no scheduler events."
                    })),
            );
        };
        let theme = host.cx.theme();
        let rows = self.rows();
        let mut list = grow(column().fill_width().scroll_y().key("task-rows"));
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
            let muted = theme.color(C::TextMuted);
            list = list.child(
                line()
                    .fill_width()
                    .height(HEIGHT + 4.)
                    .flex_shrink(0.)
                    .padding_x(12.)
                    .key(format!("task-group-{index}"))
                    .child(
                        small(format!("Executor {}", group.executor))
                            .font_weight(FontWeight::SEMIBOLD)
                            .width(LABEL)
                            .flex_shrink(0.),
                    )
                    .child(
                        mono(members.len().to_string())
                            .color(C::TextMuted)
                            .text_align(TextAlign::Right)
                            .width(SHARE)
                            .flex_shrink(0.),
                    )
                    .child(self.strip(
                        &host,
                        lanes,
                        Track::Batches(index),
                        muted,
                        format!("Executor {} batches", group.executor),
                    )),
            );
            for i in members {
                if shown == MAX_ROWS {
                    break;
                }
                shown += 1;
                list = list.child(self.row(&host, lanes, i, ink(i, &theme)));
            }
        }
        if rows.len() > shown {
            list = list.child(
                small(format!(
                    "{} more tasks. Filter by name to see them.",
                    rows.len() - shown
                ))
                .padding_x(12.),
            );
        } else if rows.is_empty() {
            list = list.child(small("No task matches the filter.").padding_x(12.));
        }
        let mut root = root
            .child(self.toolbar(&host))
            .child(ruler(lanes, host.window, host.width))
            .child(list);
        let metrics = self.metrics();
        if let Some(row) = self.selected().filter(|_| !metrics.is_empty()) {
            let mut strip = line()
                .fill_width()
                .flex_shrink(0.)
                .gap(10.)
                .padding_x(12.)
                .padding_y(5.)
                .border_top(1.)
                .border_color(C::Divider)
                .scroll_x()
                .key("task-metrics")
                .child(
                    small(row.label())
                        .color(C::Text)
                        .font_weight(FontWeight::SEMIBOLD)
                        .flex_shrink(0.),
                );
            if let Some(at) = self.measure {
                strip = strip.child(
                    mono(format!(
                        "{} – {}",
                        seconds(at[0].min(at[1])),
                        seconds(at[0].max(at[1]))
                    ))
                    .color(C::TextMuted)
                    .flex_shrink(0.),
                );
            }
            for (name, value) in metrics {
                strip = strip
                    .child(small(name).flex_shrink(0.))
                    .child(mono(value).flex_shrink(0.));
            }
            root = root.child(strip);
        }
        root.child(self.footer(lanes, host.window))
    }

    fn toolbar<V: 'static>(&self, host: &Host<'_, '_, V>) -> Element {
        line()
            .fill_width()
            .flex_shrink(0.)
            .padding_x(12.)
            .padding_y(6.)
            .child(
                text_input(self.filter.clone())
                    .key("task-filter")
                    .accessibility_label("Filter tasks by name")
                    .placeholder("Filter tasks")
                    .width(if host.width < 600. {
                        110.
                    } else {
                        LABEL + SHARE
                    })
                    .flex_shrink(0.)
                    .on_change(host.on(|p, e: &TextChangeEvent| p.set_filter(e.value.clone()))),
            )
            .child(self.tools(host))
    }

    /// The filter stays outside, because a text input keeps its arrow keys.
    fn tools<V: 'static>(&self, host: &Host<'_, '_, V>) -> Element {
        let measuring = self.measure.is_some();
        rxui::toolbar()
            .key("task-tools")
            .accessibility_label("Task timeline")
            .child(
                toggle("By poll time", self.by_poll)
                    .key("task-sort")
                    .flex_shrink(0.)
                    .accessibility_label("Sort tasks by total poll time")
                    .on_click(host.on(|p, _| p.toggle_sort())),
            )
            .child(spacer())
            .child(small(chart::span_label(host.window.span)).flex_shrink(0.))
            .child(
                toggle("Fit", false)
                    .key("task-fit")
                    .flex_shrink(0.)
                    .accessibility_label("Show the whole trace")
                    .on_click(host.on(|p, _| p.fit())),
            )
            .child(
                toggle(if self.live { "Live" } else { "Follow" }, self.follow)
                    .key("task-follow")
                    .flex_shrink(0.)
                    .accessibility_label(if self.live {
                        "Follow the newest event"
                    } else {
                        "Follow the playhead"
                    })
                    .on_click(host.on(|p, _| p.set_follow(!p.follow))),
            )
            .child(
                toggle(if measuring { "Done" } else { "Measure" }, measuring)
                    .key("task-measure")
                    .flex_shrink(0.)
                    .on_click(host.on(|p, _| p.toggle_measure())),
            )
            .overflow_menu(host.cx)
            .gap(8.)
    }

    fn footer(&self, lanes: &Lanes, window: Window) -> Element {
        let mut footer = line()
            .fill_width()
            .height(24.)
            .flex_shrink(0.)
            .padding_x(12.)
            .border_top(1.)
            .border_color(C::Divider)
            .key("task-readout");
        footer = match self.readout_in(window) {
            Some(text) => footer.child(grow(mono(text).text_overflow(TextOverflow::Ellipsis))),
            None => footer.child(grow(
                small("Scroll to zoom   ·   Drag to pan   ·   Shift-drag to measure")
                    .text_overflow(TextOverflow::Ellipsis),
            )),
        };
        if lanes.lost > 0 {
            footer = footer.child(
                small(format!("{} lost", count(lanes.lost, "event")))
                    .color(C::Warning)
                    .flex_shrink(0.),
            );
        }
        if lanes.malformed > 0 {
            footer = footer.child(
                small(format!("{} malformed", lanes.malformed))
                    .color(C::Warning)
                    .flex_shrink(0.),
            );
        }
        footer
    }

    fn row<V: 'static>(
        &self,
        host: &Host<'_, '_, V>,
        lanes: &Arc<Lanes>,
        index: usize,
        color: Color,
    ) -> Element {
        let row = &lanes.rows[index];
        let selected = self.selected.as_ref() == Some(&row.key());
        let label = row.label();
        let mut name = row_button(
            HEIGHT,
            small(label.clone())
                .key(format!("task-name-{index}"))
                .color(color)
                .text_overflow(TextOverflow::Ellipsis),
        )
        .key(format!("task-row-{index}"))
        .width(LABEL)
        .padding_x(4.)
        .flex_shrink(0.)
        .accessibility_label(format!("Task {label}"))
        .accessibility_selected(selected)
        .on_click(host.on(move |p, _| p.select(index)));
        if selected {
            name = name.background(C::RowSelected);
        }
        let stats = row.stats;
        let description = format!(
            "{} polls, {} in total, longest {}. {} deadline misses, {} incomplete spans.",
            stats.polls,
            duration(stats.poll_us),
            duration(stats.poll_max_us),
            stats.deadline_misses,
            stats.incomplete
        );
        let mut entry = line()
            .fill_width()
            .height(HEIGHT)
            .flex_shrink(0.)
            .padding_x(12.)
            .child(name)
            .child(
                mono(share(row, lanes))
                    .color(C::TextMuted)
                    .text_align(TextAlign::Right)
                    .width(SHARE)
                    .flex_shrink(0.),
            )
            .child(
                self.strip(
                    host,
                    lanes,
                    Track::Row(index),
                    color,
                    format!("Task {label} over target time"),
                )
                .accessibility_description(description),
            );
        if selected {
            entry = entry.background(C::RowSelectedInactive);
        }
        entry
    }

    fn strip<V: 'static>(
        &self,
        host: &Host<'_, '_, V>,
        lanes: &Arc<Lanes>,
        track: Track,
        color: Color,
        label: String,
    ) -> Element {
        let theme = host.cx.theme();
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
                warning: theme.color(C::Warning),
            },
            cursor: self.hover.map(|h| h.x),
            playhead: host.playhead.filter(|_| !self.live),
            measure: self.measure,
            marker: theme.color(C::Text),
        };
        grow(custom(strip))
            .height(HEIGHT)
            .clip()
            .focusable(true)
            .key(key)
            .accessibility_role(rxui::SemanticRole::Image)
            .accessibility_label(label)
            .on_pointer_move(host.on(move |p, e: &PointerInput| {
                p.point(row, chart::fraction(e), e.bounds.width);
            }))
            .on_hover(host.on(|p, e: &HoverEvent| {
                if !e.hovered {
                    p.leave();
                }
            }))
            .on_wheel(host.on(|p, e: &WheelInput| {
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
                e.prevent_default();
            }))
            .on_pointer_down(host.on(move |p, e: &PointerInput| {
                if e.button != Some(PointerButton::Primary) {
                    return;
                }
                e.capture_pointer();
                e.focus();
                p.press(row, chart::fraction(e), e.modifiers.shift);
            }))
            .on_pointer_up(host.on(|p, _| p.release()))
            .on_pointer_cancel(host.on(|p, _| p.release()))
            .on_key_down(host.on(|p, e: &KeyInput| {
                match &e.event.key {
                    KeyboardKey::ArrowLeft => p.pan_by(-0.1),
                    KeyboardKey::ArrowRight => p.pan_by(0.1),
                    KeyboardKey::Home => p.fit(),
                    KeyboardKey::Escape if p.measure.is_some() => p.measure = None,
                    KeyboardKey::Character(c) if c == "+" || c == "=" => p.zoom(0.5, 0.5),
                    KeyboardKey::Character(c) if c == "-" => p.zoom(0.5, 2.),
                    _ => return,
                }
                e.prevent_default();
            }))
    }
}

/// Keep the ends visible as the space for intermediate ticks shrinks.
fn ruler(lanes: &Lanes, window: Window, width: f32) -> Element {
    let room = width - LABEL - SHARE - 32.;
    let divisions = if room >= 460. {
        4
    } else if room >= 280. {
        2
    } else {
        1
    };
    let ticks = grow(row().height(16.))
        .justify_content(JustifyContent::SPACE_BETWEEN)
        .children((0..=divisions).map(|i| {
            mono(seconds(window.at(f64::from(i) / f64::from(divisions))))
                .color(C::TextMuted)
                .text_overflow(TextOverflow::Ellipsis)
        }));
    let end = window.start.saturating_add(window.span);
    let mut scale = grow(row().height(16.)).child(ticks);
    for loss in lanes
        .losses
        .iter()
        .filter(|l| l.end_us >= window.start && l.start_us <= end)
        .take(if room >= 460. { MAX_LOSS_LABELS } else { 0 })
    {
        let x = window.x(loss.start_us.max(window.start)).min(1.);
        scale = scale.child(
            row()
                .absolute()
                .inset(0.)
                .pointer_events(rxui::PointerEvents::None)
                .child(row().width_percent(x).flex_shrink(0.))
                .child(
                    small(format!("{} lost", loss.count))
                        .color(C::Warning)
                        .background(C::Background)
                        .flex_shrink(0.),
                ),
        );
    }
    line()
        .fill_width()
        .flex_shrink(0.)
        .padding_x(12.)
        .child(row().width(LABEL + SHARE + 8.).flex_shrink(0.))
        .child(scale)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::tests::lanes;
    use rxui::View;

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
        fn view(&self, cx: &mut ViewContext<'_, Self>) -> impl IntoElement {
            self.0.view(&*cx, |host| Some(&mut host.0))
        }
    }

    /// A narrow dock keeps the filter and moves the last tools into a menu.
    #[test]
    #[ignore = "requires a GPU adapter and system fonts"]
    fn native_narrow_tools_collapse_into_a_menu() {
        use rxui::{TestUi, drawing::GraphicsContext};
        let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
        let mut ui = TestUi::new(&graphics, [900, 420], Host(opened())).unwrap();
        ui.painter_mut().fonts_mut().load_system_fonts();
        for (width, narrow) in [(900, false), (360, true)] {
            ui.resize([width, 420]);
            ui.render().unwrap();
            let filter = ui.element("task-filter").unwrap().unwrap().bounds;
            assert!(filter.width >= 110., "{filter:?}");
            let bar = ui.element("task-tools").unwrap().unwrap().bounds;
            assert!(bar.x + bar.width <= width as f32, "{bar:?}");
            let labels: Vec<_> = ui
                .ui()
                .semantics()
                .filter_map(|n| n.label.map(String::from))
                .collect();
            let shown = |name: &str| labels.iter().any(|l| l == name);
            assert_eq!(shown("More"), narrow, "{labels:?}");
            assert_eq!(shown("Measure"), !narrow, "{labels:?}");
        }
    }

    /// Needs a graphics adapter and system fonts, like the desktop's
    /// `native_controls` tests.
    #[test]
    #[ignore]
    fn native_controls_pan_zoom_select_and_measure_on_the_rendered_timeline() {
        use rxui::{Modifiers, PointerEvent, TestUi, drawing::GraphicsContext};
        let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
        let mut ui = TestUi::new(&graphics, [900, 420], Host(opened())).unwrap();
        ui.painter_mut().fonts_mut().load_system_fonts();
        ui.render().unwrap();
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
            assert!(ui.element(key).unwrap().is_some(), "{key}");
        }
        assert!(ui.element("task-metrics").unwrap().is_none());
        let strip = ui.element("task-strip-0").unwrap().unwrap().bounds;
        assert_eq!(strip.height, HEIGHT);
        let name = ui.element("task-name-0").unwrap().unwrap().bounds;
        let button_bounds = ui.element("task-row-0").unwrap().unwrap().bounds;
        assert!(name.x - button_bounds.x <= 6.);
        assert!((name.y + name.height / 2. - (strip.y + strip.height / 2.)).abs() <= 0.5);
        let at = |x: f32| [strip.x + strip.width * x, strip.y + strip.height / 2.];
        let none = Modifiers::default();
        let moved = |ui: &mut TestUi<Host>, x: f32, modifiers| {
            ui.pointer(PointerEvent::Motion {
                position: at(x),
                modifiers,
            })
            .unwrap();
        };
        let button = |ui: &mut TestUi<Host>, x: f32, modifiers, down: bool| {
            let (position, button) = (at(x), PointerButton::Primary);
            ui.pointer(if down {
                PointerEvent::Down {
                    position,
                    button,
                    modifiers,
                }
            } else {
                PointerEvent::Up {
                    position,
                    button,
                    modifiers,
                }
            })
            .unwrap();
        };

        // The wheel zooms in around the pointer.
        moved(&mut ui, 0.5, none);
        assert!(ui.read(|h| h.0.readout().is_some()));
        let pivot = ui.read(|h| h.0.window().at(0.5));
        ui.wheel(at(0.5), [0., -200.]).unwrap();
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
        ui.render().unwrap();
        assert!(ui.element("task-metrics").unwrap().is_some());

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
        ui.key(rxui::KeyEvent {
            key: KeyboardKey::Escape,
            physical_key: Default::default(),
            pressed: true,
            repeat: false,
            modifiers: none,
        })
        .unwrap();
        assert_eq!(ui.read(|h| h.0.measure()), None);

        // The toolbar fits the trace, measures and sorts. A click on the
        // selected name deselects.
        assert!(ui.click("task-fit").unwrap());
        assert_eq!(ui.read(|h| window_of(&h.0)), (0, 9_370));
        assert!(ui.click("task-measure").unwrap());
        assert!(ui.read(|h| h.0.measure()).is_some());
        assert!(ui.click("task-sort").unwrap());
        assert!(ui.read(|h| h.0.by_poll));
        assert!(ui.click("task-row-0").unwrap());
        assert!(ui.read(|h| h.0.selected().is_none()));
        assert!(ui.click("task-row-2").unwrap());
        assert_eq!(
            ui.read(|h| h.0.selected().map(Row::label)).unwrap(),
            "0x00000007"
        );
        let pixels = ui.render().unwrap();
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
