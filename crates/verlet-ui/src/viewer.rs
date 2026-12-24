//! A read-only chart workspace over one recording or one live window. The
//! host supplies the data and the playhead. This view owns the shown signals,
//! the shared cursor and the A/B measurement.
use crate::{
    Side, Snapshot, chart,
    history::{Event, History},
    measure::{Metric, Stats, snap},
    plot::{Color, Guides, Plot, Series, Window, held, nearest, visible},
    style::{grow, heading, ink, line, mono, panel, rule, small, spacer, toggle},
    tracks::Tracks,
};
use rxui::{
    Element, HoverEvent, IntoElement, KeyInput, KeyboardKey, Listener, PointerButton, PointerInput,
    TextChangeEvent, TextOverflow, ThemeColor as C, View, ViewContext, WheelInput, column, row,
    taffy::prelude::{FlexWrap, JustifyContent},
    text_input,
};
use std::{cell::Cell, rc::Rc};
use verlet_core::{ClockSource, Descriptor};

/// Most traces shown at once. The palette repeats after five.
pub const MAX_SHOWN: usize = 8;
/// Keep the number of controls built on every playback frame bounded.
const PAGE_SIZE: usize = 32;
const MIN_SPAN: u64 = 10_000;
const MAX_SPAN: u64 = 9_999_000;

/// One live signal, already cut to the window the host displays.
#[derive(Clone)]
pub struct Feed {
    pub label: String,
    pub descriptor: Descriptor,
    pub clock: ClockSource,
    pub data: Snapshot,
    pub window: Window,
}

struct Replay {
    tracks: Rc<Tracks>,
    filter: String,
    matches: Vec<usize>,
    page: usize,
    /// Track indices in the order they were added. The position picks the ink.
    shown: Vec<usize>,
    /// Recorder elapsed time of the playhead. A host that plays the
    /// recording sets it while it draws each frame.
    position: Cell<u64>,
    span: u64,
}

#[derive(Default)]
enum Content {
    #[default]
    Empty,
    Replay(Replay),
    Live(Feed),
}

/// Two cursors on one source clock.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Measure {
    pub clock: ClockSource,
    pub at: [u64; 2],
    pub active: usize,
    dragging: bool,
}

#[derive(Default)]
pub struct Viewer {
    content: Content,
    stack: rxui::ScrollHandle,
    /// The pointer as a fraction of the plot width. Charts on the same clock
    /// share one window, so they also share this crosshair.
    hover: Option<(ClockSource, f64)>,
    measure: Option<Measure>,
}

struct Trace {
    label: String,
    data: History,
    /// A wider cut for statistics, with one observation beyond each cursor.
    track: Option<usize>,
    ink: usize,
    descriptor: Descriptor,
}

struct Group {
    unit: String,
    clock: ClockSource,
    window: Window,
    /// Source time of the newest observation at the playhead.
    playhead: Option<u64>,
    traces: Vec<Trace>,
}

const NO_UNIT: &str = "No unit";

fn unit(descriptor: &verlet_core::Descriptor) -> String {
    descriptor
        .unit
        .as_ref()
        .map_or_else(|| NO_UNIT.into(), ToString::to_string)
}

fn seconds(us: u64) -> String {
    format!("{:.6} s", us as f64 / 1e6)
}

impl Viewer {
    /// Replay a recording from its start with the first two signals shown.
    pub fn open(&mut self, tracks: Rc<Tracks>) {
        let span = tracks.recording.duration_us().clamp(100_000, 5_000_000);
        let shown = (0..tracks.tracks.len().min(2)).collect();
        self.hover = None;
        self.measure = None;
        self.content = Content::Replay(Replay {
            matches: (0..tracks.tracks.len()).collect(),
            filter: String::new(),
            page: 0,
            tracks,
            shown,
            position: Cell::new(0),
            span,
        });
    }

    /// The recording on display, to tell a new file from a new position.
    pub fn source(&self) -> Option<&Rc<Tracks>> {
        match &self.content {
            Content::Replay(r) => Some(&r.tracks),
            _ => None,
        }
    }

    /// Move the playhead to a recorder elapsed time.
    pub fn seek(&mut self, us: u64) {
        self.place(us);
    }

    fn place(&self, us: u64) {
        if let Content::Replay(r) = &self.content {
            r.position.set(us.min(r.tracks.recording.duration_us()));
        }
    }

    /// Show one more signal. False if it is unknown or the workspace is full.
    pub fn show(&mut self, track: usize) -> bool {
        let Content::Replay(r) = &mut self.content else {
            return false;
        };
        if r.shown.contains(&track) {
            return true;
        }
        if track >= r.tracks.tracks.len() || r.shown.len() >= MAX_SHOWN {
            return false;
        }
        r.shown.push(track);
        true
    }

    pub fn toggle(&mut self, track: usize) {
        let Content::Replay(r) = &mut self.content else {
            return;
        };
        if let Some(i) = r.shown.iter().position(|&t| t == track) {
            r.shown.remove(i);
            r.tracks.release(|t| r.shown.contains(&t));
            if !self.groups().iter().any(|g| self.measures(g.clock)) {
                self.measure = None;
            }
        } else {
            self.show(track);
        }
    }

    pub fn shown(&self) -> &[usize] {
        match &self.content {
            Content::Replay(r) => &r.shown,
            _ => &[],
        }
    }

    /// Replace the live signal, or clear the previous watch while awaiting data.
    pub fn follow(&mut self, feed: Option<Feed>) {
        let Some(feed) = feed else {
            *self = Self::default();
            return;
        };
        if !matches!(&self.content, Content::Live(old)
            if old.clock == feed.clock && old.label == feed.label
            && old.descriptor == feed.descriptor && old.data.latest() <= feed.data.latest())
        {
            self.hover = None;
            self.measure = None;
        }
        self.content = Content::Live(feed);
    }

    pub fn measure(&self) -> Option<Measure> {
        self.measure
    }

    fn measures(&self, clock: ClockSource) -> bool {
        self.measure.is_some_and(|m| m.clock == clock)
    }

    /// One chart per clock and unit, in the order the signals were added.
    fn groups(&self) -> Vec<Group> {
        let mut groups: Vec<Group> = Vec::new();
        match &self.content {
            Content::Empty => {}
            Content::Live(feed) => groups.push(Group {
                unit: unit(&feed.descriptor),
                clock: feed.clock,
                window: feed.window,
                playhead: feed.data.latest(),
                traces: vec![Trace {
                    label: feed.label.clone(),
                    data: History::Raw(feed.data.clone()),
                    track: None,
                    ink: 1,
                    descriptor: feed.descriptor.clone(),
                }],
            }),
            Content::Replay(r) => {
                for (ink, &index) in r.shown.iter().enumerate() {
                    let track = &r.tracks.tracks[index];
                    let clock = r.tracks.clock(track);
                    let unit = unit(&track.descriptor);
                    let (window, playhead) = r.tracks.window(clock, r.position.get(), r.span);
                    let trace = Trace {
                        label: track.label.clone(),
                        data: History::Raw(r.tracks.history(track, window)),
                        track: Some(index),
                        ink,
                        descriptor: track.descriptor.clone(),
                    };
                    match groups
                        .iter_mut()
                        .find(|g| g.clock == clock && g.unit == unit)
                    {
                        Some(group) => group.traces.push(trace),
                        None => groups.push(Group {
                            unit,
                            clock,
                            window,
                            playhead,
                            traces: vec![trace],
                        }),
                    }
                }
            }
        }
        groups
    }

    /// The source time that readouts on this clock refer to. The pointer wins,
    /// then the active measurement cursor. `None` reads at the playhead.
    fn inspected(&self, clock: ClockSource, window: Window) -> Option<u64> {
        self.hover
            .filter(|(c, _)| *c == clock)
            .map(|(_, x)| window.at(x))
            .or_else(|| {
                self.measure
                    .filter(|m| m.clock == clock)
                    .map(|m| m.at[m.active])
            })
    }

    /// The history that cursors on this clock snap to: its first shown signal.
    fn reference(&self, clock: ClockSource) -> Option<History> {
        let group = self.groups().into_iter().find(|g| g.clock == clock)?;
        group.traces.into_iter().next().map(|t| t.data)
    }

    fn snapped(&self, clock: ClockSource, us: u64) -> u64 {
        self.reference(clock)
            .and_then(|data| snap(data.events(), us))
            .unwrap_or(us)
    }

    /// Place both cursors in the middle half of the first chart, or end the
    /// measurement.
    pub fn toggle_measure(&mut self) {
        if self.measure.take().is_some() {
            return;
        }
        let Some((clock, window)) = self.groups().first().map(|g| (g.clock, g.window)) else {
            return;
        };
        self.measure = Some(Measure {
            clock,
            at: [0.25, 0.75].map(|x| self.snapped(clock, window.at(x))),
            active: 1,
            dragging: false,
        });
    }

    /// Grab the cursor nearer to `us` and move it there.
    pub fn press(&mut self, clock: ClockSource, us: u64) {
        let us = self.snapped(clock, us);
        if let Some(m) = self.measure.as_mut().filter(|m| m.clock == clock) {
            m.active = usize::from(m.at[1].abs_diff(us) < m.at[0].abs_diff(us));
            m.at[m.active] = us;
            m.dragging = true;
        }
    }

    /// Start a measurement at `us` and drag its second cursor.
    pub fn press_new(&mut self, clock: ClockSource, us: u64) {
        let us = self.snapped(clock, us);
        self.measure = Some(Measure {
            clock,
            at: [us; 2],
            active: 1,
            dragging: true,
        });
    }

    pub fn drag_to(&mut self, clock: ClockSource, us: u64) {
        if self.measure.is_some_and(|m| m.dragging && m.clock == clock) {
            let us = self.snapped(clock, us);
            let m = self.measure.as_mut().expect("checked above");
            m.at[m.active] = us;
        }
    }

    pub fn release(&mut self) {
        if let Some(m) = &mut self.measure {
            m.dragging = false;
        }
    }

    /// Move the active cursor to the next or previous finite sample.
    pub fn step(&mut self, forward: bool) {
        let Some(m) = self.measure else { return };
        let Some(data) = self.reference(m.clock) else {
            return;
        };
        let events = data.events();
        let at = m.at[m.active];
        let next = if forward {
            let from = events.partition(|t| t <= at);
            events
                .slice(from..events.len())
                .iter()
                .find_map(Event::finite)
        } else {
            let to = events.partition(|t| t < at);
            events.slice(0..to).iter().rev().find_map(Event::finite)
        };
        if let (Some(sample), Some(m)) = (next, &mut self.measure) {
            m.at[m.active] = sample.time_us;
        }
    }

    /// Statistics between the cursors for each shown signal on their clock.
    pub fn statistics(&self) -> Vec<(String, Stats)> {
        let Some(m) = self.measure else {
            return Vec::new();
        };
        let between = Window {
            start: m.at[0].min(m.at[1]),
            span: m.at[0].abs_diff(m.at[1]),
        };
        self.groups()
            .into_iter()
            .filter(|g| g.clock == m.clock)
            .flat_map(|g| g.traces)
            .map(|t| {
                let data = match (&self.content, t.track) {
                    (Content::Replay(r), Some(i)) => {
                        History::Raw(r.tracks.measure_history(&r.tracks.tracks[i], between))
                    }
                    _ => t.data,
                };
                (t.label, Stats::calculate(&data, m.at))
            })
            .collect()
    }

    /// What each shown signal reads at the cursor or, without one, the
    /// playhead. `None` marks a signal with no observation there.
    pub fn readings(&self) -> Vec<(String, Option<String>)> {
        self.groups()
            .iter()
            .flat_map(|g| {
                let at = self.inspected(g.clock, g.window);
                g.traces.iter().map(move |t| {
                    let text = reading(&t.data, g, at).map(|event| match event {
                        Event::Sample(s) => s
                            .value
                            .variant(&t.descriptor)
                            .unwrap_or_else(|| s.value.to_string()),
                        Event::Gap { count, reason, .. } => {
                            format!("Gap · {count} missing ({reason})")
                        }
                        Event::WarmingUp { .. } => "Warming up".into(),
                        Event::Invalid { reason, .. } => reason.into(),
                    });
                    (t.label.clone(), text)
                })
            })
            .collect()
    }

    fn zoom(&mut self, factor: f64) {
        if let Content::Replay(r) = &mut self.content {
            r.span = (r.span as f64 * factor).clamp(MIN_SPAN as f64, MAX_SPAN as f64) as u64;
        }
    }
}

/// A cursor reads the nearest observation. The playhead holds the last one.
fn reading<'h>(data: &'h History, group: &Group, at: Option<u64>) -> Option<Event<'h>> {
    match at {
        Some(us) => nearest(data.events(), us),
        None => group
            .playhead
            .and_then(|us| held(visible(data, group.window), us)),
    }
}

/// Finds the workspace in the view that mounts it. `None` drops the event,
/// for a listener that outlives its workspace.
pub type Get<V> = fn(&mut V) -> Option<&mut Viewer>;

/// The host view while one frame is built.
struct Host<'a, 'b, V: 'static> {
    cx: &'a ViewContext<'b, V>,
    get: Get<V>,
}

impl<V: 'static> Host<'_, '_, V> {
    fn on<E: 'static>(&self, act: impl Fn(&mut Viewer, &E) + 'static) -> Listener<E> {
        let get = self.get;
        self.cx.listener(move |host: &mut V, event: &E, _| {
            if let Some(viewer) = get(host) {
                act(viewer, event);
            }
        })
    }
}

type Ui<'a, 'b, 'c, V> = &'a Host<'b, 'c, V>;

impl Viewer {
    /// The workspace as an element of the host view `V`, with the playhead
    /// that [`seek`](Self::seek) set.
    pub fn view<V: 'static>(&self, cx: &ViewContext<'_, V>, get: Get<V>) -> Element {
        self.draw(&Host { cx, get })
    }

    /// The workspace with a playhead that the host computes on each frame,
    /// such as the position of a recording that is playing. Listeners read
    /// the recording at this playhead.
    pub fn view_at<V: 'static>(
        &self,
        cx: &ViewContext<'_, V>,
        get: Get<V>,
        position: u64,
    ) -> Element {
        self.place(position);
        self.draw(&Host { cx, get })
    }

    fn filter_signals(&mut self, filter: String) {
        if let Content::Replay(r) = &mut self.content {
            let query = filter.trim().to_lowercase();
            r.matches = r
                .tracks
                .tracks
                .iter()
                .enumerate()
                .filter_map(|(i, track)| track.matches(&query).then_some(i))
                .collect();
            r.filter = filter;
            r.page = 0;
        }
    }

    fn signal_page(&mut self, page: usize) {
        if let Content::Replay(r) = &mut self.content {
            r.page = page.min(r.matches.len().saturating_sub(1) / PAGE_SIZE);
        }
    }

    fn signals<V: 'static>(&self, cx: Ui<'_, '_, '_, V>, replay: &Replay) -> Element {
        let theme = cx.cx.theme();
        let tracks = &replay.tracks.tracks;
        let mut list = line()
            .gap(4.)
            .layout(|style| style.flex_wrap = FlexWrap::Wrap);
        if tracks.len() > PAGE_SIZE {
            list = list.child(
                text_input(replay.filter.clone())
                    .key("signal-filter")
                    .accessibility_label("Filter signals by name")
                    .placeholder("Filter signals")
                    .width(158.)
                    .on_change(
                        cx.on(|app, e: &TextChangeEvent| app.filter_signals(e.value.clone())),
                    ),
            );
            let pages = replay.matches.len().div_ceil(PAGE_SIZE);
            let page = replay.page;
            if pages == 0 {
                list = list.child(small("No matching signals"));
            } else if pages > 1 {
                list = list
                    .child(
                        toggle("Previous", false)
                            .key("signals-prev")
                            .disabled(page == 0)
                            .on_click(cx.on(move |app, _| app.signal_page(page.saturating_sub(1)))),
                    )
                    .child(small(format!("{} / {pages}", page + 1)))
                    .child(
                        toggle("Next", false)
                            .key("signals-next")
                            .disabled(page + 1 == pages)
                            .on_click(cx.on(move |app, _| app.signal_page(page + 1))),
                    );
            }
        }
        for &i in replay.matches[replay.page * PAGE_SIZE..]
            .iter()
            .take(PAGE_SIZE)
        {
            let track = &tracks[i];
            let position = replay.shown.iter().position(|&t| t == i);
            let mut chip = toggle(track.label.clone(), position.is_some())
                .key(format!("signal-{i}"))
                .max_width(220.)
                .text_overflow(TextOverflow::Ellipsis)
                .accessibility_label(format!(
                    "{} {}",
                    if position.is_some() { "Hide" } else { "Show" },
                    track.name
                ))
                .disabled(position.is_none() && replay.shown.len() >= MAX_SHOWN)
                .on_click(cx.on(move |app, _| app.toggle(i)));
            if let Some(position) = position {
                chip = chip.color(ink(position, &theme));
            }
            list = list.child(chip);
        }
        grow(list)
    }

    fn toolbar<V: 'static>(&self, cx: Ui<'_, '_, '_, V>) -> Element {
        let measuring = self.measure.is_some();
        let mut bar = line()
            .fill_width()
            .padding_x(12.)
            .padding_y(6.)
            .flex_shrink(0.)
            .max_height(96.)
            .scroll_y();
        bar = match &self.content {
            Content::Replay(r) => bar.child(self.signals(cx, r)),
            _ => bar.child(spacer()),
        };
        if let Content::Replay(r) = &self.content {
            bar = bar.child(small(chart::span_label(r.span)).flex_shrink(0.));
        }
        bar.child(
            toggle(if measuring { "Done" } else { "Measure" }, measuring)
                .key("measure")
                .flex_shrink(0.)
                .on_click(cx.on(|app, _| app.toggle_measure())),
        )
    }

    fn strip<V: 'static>(&self, cx: Ui<'_, '_, '_, V>, m: Measure) -> Element {
        let theme = cx.cx.theme();
        let inks: Vec<_> = self
            .groups()
            .into_iter()
            .filter(|g| g.clock == m.clock)
            .flat_map(|g| g.traces)
            .map(|t| ink(t.ink, &theme))
            .collect();
        let mut strip = column()
            .fill_width()
            .flex_shrink(0.)
            .padding_x(12.)
            .padding_y(6.)
            .gap(4.)
            .border_top(1.)
            .border_color(C::Divider)
            .child(
                line()
                    .gap(12.)
                    .scroll_x()
                    .child(mono(format!("A  {}", seconds(m.at[0]))).color(ink(0, &theme)))
                    .child(mono(format!("B  {}", seconds(m.at[1]))).color(ink(2, &theme)))
                    .child(mono(format!(
                        "Δt  {}",
                        chart::span_label(m.at[0].abs_diff(m.at[1]))
                    )))
                    .child(small(format!("{} clock", m.clock))),
            );
        for ((label, stats), color) in self.statistics().into_iter().zip(inks) {
            let mut row = line().gap(10.).scroll_x().child(
                small(label)
                    .color(color)
                    .width(96.)
                    .flex_shrink(0.)
                    .text_overflow(TextOverflow::Ellipsis),
            );
            row = row
                .child(small("Δ").flex_shrink(0.))
                .child(mono(stats.delta()).flex_shrink(0.));
            for metric in [Metric::Min, Metric::Max, Metric::Mean] {
                row = row
                    .child(small(metric.label()).flex_shrink(0.))
                    .child(mono(stats.read(metric)).flex_shrink(0.));
            }
            strip = strip.child(row.child(small(stats.coverage()).flex_shrink(0.)));
        }
        strip
    }

    fn chart<V: 'static>(&self, cx: Ui<'_, '_, '_, V>, index: usize, group: &Group) -> Element {
        let theme = cx.cx.theme();
        let (clock, window) = (group.clock, group.window);
        let measuring = self.measures(clock);
        let hover = self.hover.filter(|(c, _)| *c == clock).map(|(_, x)| x);
        let inspected = self.inspected(clock, window);
        let mut legend = grow(line().height(28.).gap(8.).scroll_x());
        let mut panel = hover
            .filter(|_| !measuring && group.traces.len() <= 4)
            .map(|x| chart::readout(window.at(x)));
        let mut series = Vec::new();
        let mut names = Vec::new();
        for trace in &group.traces {
            let color: Color = ink(trace.ink, &theme);
            let mut entry = line()
                .gap(5.)
                .height(24.)
                .flex_shrink(0.)
                .child(row().size(16., 3.).radius(1.5).background(color))
                .child(
                    small(trace.label.clone())
                        .color(C::Text)
                        .max_width(196.)
                        .text_overflow(TextOverflow::Ellipsis),
                );
            match reading(&trace.data, group, inspected) {
                Some(Event::Sample(sample)) => {
                    let value = chart::value(sample.value, color, &trace.descriptor);
                    match panel.take() {
                        Some(p) => {
                            panel = Some(p.child(chart::reading(&trace.label, color, value)));
                        }
                        None => entry = entry.child(value),
                    }
                }
                Some(Event::Gap { count, .. }) => {
                    entry = entry.child(small(format!("Gap ×{count}")).color(C::Warning));
                }
                Some(Event::WarmingUp { .. }) => entry = entry.child(small("Warming up")),
                Some(Event::Invalid { .. }) => {
                    entry = entry.child(small("Invalid").color(C::Warning));
                }
                None => entry = entry.child(small("—")),
            }
            legend = legend.child(entry);
            names.push(trace.label.as_str());
            series.push(Series {
                data: trace.data.clone(),
                ink: color,
                side: Side::Left,
                step: chart::step(&trace.descriptor),
            });
        }
        let cursor = hover.or_else(|| {
            group
                .playhead
                .filter(|_| !measuring && matches!(self.content, Content::Replay(_)))
                .map(|us| us.saturating_sub(window.start) as f64 / window.span as f64)
        });
        let mut plot = Plot::new(
            series,
            window,
            theme.color(C::Divider),
            theme.color(C::Warning),
            cursor,
        );
        if let Some(m) = self.measure.filter(|m| m.clock == clock) {
            plot.guides = Some(Guides {
                at: m.at,
                active: m.active,
                colors: [ink(0, &theme), ink(2, &theme)],
                points: vec![],
                levels: vec![],
            });
        }
        let offset = (plot.left.base != 0).then(|| format!("Δ from {}", plot.left.base));
        let description = format!(
            "{}. {} ms, {clock} clock.",
            names.join(", "),
            window.span as f64 / 1000.
        );
        let title = group.unit.clone();
        let body = chart::body(
            cx.cx,
            index,
            plot,
            [true, false],
            true,
            hover.zip(panel),
            |graph| {
                graph
                    .key(format!("chart-{index}"))
                    .accessibility_role(rxui::SemanticRole::Image)
                    .accessibility_label(format!("{title} over time"))
                    .accessibility_description(description)
                    .on_key_down(cx.on(|app, e: &KeyInput| match e.event.key {
                        KeyboardKey::ArrowLeft | KeyboardKey::ArrowRight
                            if app.measure.is_some() =>
                        {
                            app.step(e.event.key == KeyboardKey::ArrowRight);
                            e.prevent_default();
                        }
                        KeyboardKey::Escape if app.measure.is_some() => {
                            app.measure = None;
                            e.prevent_default();
                        }
                        _ => {}
                    }))
                    .on_pointer_move(cx.on(move |app, e: &PointerInput| {
                        let x = chart::fraction(e);
                        app.hover = Some((clock, x));
                        app.drag_to(clock, window.at(x));
                    }))
                    .on_hover(cx.on(|app, e: &HoverEvent| {
                        if !e.hovered {
                            app.hover = None;
                        }
                    }))
                    .on_wheel(cx.on(|app, e: &WheelInput| {
                        if e.delta[1] != 0. && matches!(app.content, Content::Replay(_)) {
                            app.zoom((f64::from(e.delta[1]) * 0.005).exp());
                            e.prevent_default();
                        }
                    }))
                    .on_pointer_down(cx.on(move |app, e: &PointerInput| {
                        if e.button != Some(PointerButton::Primary) {
                            return;
                        }
                        e.capture_pointer();
                        e.focus();
                        let us = window.at(chart::fraction(e));
                        if e.modifiers.shift {
                            app.press_new(clock, us);
                        } else {
                            app.press(clock, us);
                        }
                    }))
                    .on_pointer_up(cx.on(|app, _| app.release()))
                    .on_pointer_cancel(cx.on(|app, _| app.release()))
            },
        );
        let header = line()
            .fill_width()
            .height(36.)
            .gap(7.)
            .child(heading(group.unit.clone()).font_size(17.).flex_shrink(0.))
            .child(small(format!("{clock} clock")).flex_shrink(0.))
            .child(rule())
            .child(legend);
        let mut chart = column()
            .fill_width()
            .flex_grow(1.)
            .flex_basis(0.)
            .min_height(146.)
            .gap(3.)
            .key(format!("group-{index}"))
            .child(header);
        if let Some(offset) = offset {
            chart = chart.child(mono(offset).color(C::TextMuted));
        }
        let width = self.stack.state(cx.cx).map(|s| s.viewport[0] - 24.);
        chart.child(body).child(chart::fitted_ticks(window, width))
    }
}

impl View for Viewer {
    fn view(&self, cx: &mut ViewContext<'_, Self>) -> impl IntoElement {
        Viewer::view(self, &*cx, |viewer| Some(viewer))
    }
}

impl Viewer {
    fn draw<V: 'static>(&self, cx: Ui<'_, '_, '_, V>) -> Element {
        let groups = self.groups();
        let mut root = panel().background(C::Background);
        if !matches!(self.content, Content::Empty) {
            root = root.child(self.toolbar(cx));
        }
        if let Some(m) = self.measure {
            root = root.child(self.strip(cx, m));
        }
        let mut stack = grow(
            column()
                .key("chart-stack")
                .scroll_handle(self.stack.clone())
                .fill_width()
                .scroll_y()
                .gap(8.)
                .padding_x(12.)
                .padding_y(4.),
        );
        if groups.is_empty() {
            stack = stack
                .justify_content(JustifyContent::CENTER)
                .child(heading(match self.content {
                    Content::Empty => "No samples",
                    _ => "No signals shown",
                }))
                .child(small(match self.content {
                    Content::Empty => "Waiting for a signal.",
                    _ => "Choose a signal above to plot it.",
                }));
        }
        for (index, group) in groups.iter().enumerate() {
            stack = stack.child(self.chart(cx, index, group));
        }
        root.child(stack)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracks::tests::recording;

    const TARGET: ClockSource = ClockSource::Target;

    fn viewer() -> Viewer {
        let mut viewer = Viewer::default();
        viewer.open(Rc::new(recording()));
        // Cursor fractions refer to 100 ms of target time. The default zoom
        // depends on how long the host took to write the MCAP.
        let Content::Replay(replay) = &mut viewer.content else {
            panic!("expected a replay");
        };
        replay.span = 100_000;
        viewer
    }

    #[test]
    fn filtering_reaches_late_signals_and_preserves_the_selection() {
        let mut tracks = recording();
        while tracks.tracks.len() < 260 {
            tracks
                .tracks
                .extend(Tracks::new(tracks.recording.clone()).unwrap().tracks);
        }
        tracks.tracks[259].name = "Late.encoder".into();
        let mut viewer = Viewer::default();
        viewer.open(Rc::new(tracks));
        viewer.signal_page(8);
        let Content::Replay(r) = &viewer.content else {
            unreachable!()
        };
        assert!(r.matches[r.page * PAGE_SIZE..].contains(&259));
        viewer.filter_signals(" ENCODER ".into());
        let Content::Replay(r) = &viewer.content else {
            unreachable!()
        };
        assert_eq!(r.page, 0);
        assert_eq!(r.matches, [259]);
        viewer.toggle(259);
        viewer.filter_signals(String::new());
        assert_eq!(viewer.shown(), [0, 1, 259]);
    }

    fn at(viewer: &Viewer, event: usize) -> u64 {
        viewer.source().unwrap().recording.seek(0)[event].elapsed_us
    }

    fn values(viewer: &Viewer) -> Vec<String> {
        viewer
            .readings()
            .into_iter()
            .map(|(_, value)| value.unwrap_or_else(|| "none".into()))
            .collect()
    }

    #[test]
    fn two_signals_read_out_at_the_playhead_and_at_the_shared_cursor() {
        let mut viewer = viewer();
        assert_eq!(viewer.shown(), [0, 1]);
        // The units differ, so each signal has its own chart on one window.
        let groups = viewer.groups();
        assert_eq!(groups.len(), 2);
        assert_eq!(
            (groups[0].unit.as_str(), groups[1].unit.as_str()),
            ("rad/s", "No unit")
        );
        assert!(groups[0].window == groups[1].window);
        assert!(chart::step(&groups[1].traces[0].descriptor));

        viewer.seek(at(&viewer, 5));
        assert_eq!(values(&viewer), ["5", "true"]);
        // The playhead holds a lost observation instead of an older value.
        viewer.seek(at(&viewer, 3));
        assert_eq!(values(&viewer), ["Gap · 1 missing (lost)"; 2]);

        // The pointer reads both charts at one source time: the nearest sample.
        viewer.seek(at(&viewer, 7));
        let window = viewer.groups()[0].window;
        assert_eq!((window.start, window.span), (0, 100_000));
        viewer.hover = Some((TARGET, 0.21));
        assert_eq!(viewer.inspected(TARGET, window), Some(21_000));
        assert_eq!(values(&viewer), ["2", "false"]);
        // Just left of the gap the last sample still wins. Past it the gap does.
        viewer.hover = Some((TARGET, 0.29));
        assert_eq!(values(&viewer), ["2", "false"]);
        viewer.hover = Some((TARGET, 0.31));
        assert_eq!(values(&viewer), ["Gap · 1 missing (lost)"; 2]);
        // Beyond the last observation nothing is read.
        viewer.hover = Some((TARGET, 0.9));
        assert_eq!(values(&viewer), ["none"; 2]);
        // A cursor on another clock leaves these charts at the playhead.
        viewer.hover = Some((ClockSource::Host, 0.21));
        assert_eq!(values(&viewer), ["7", "true"]);
    }

    #[test]
    fn measurement_cursors_snap_to_samples_and_report_the_gap_between_them() {
        let mut viewer = viewer();
        viewer.seek(at(&viewer, 7));
        viewer.toggle_measure();
        // A quarter and three quarters of the 100 ms window, on samples.
        let measure = viewer.measure().unwrap();
        assert_eq!(
            (measure.clock, measure.at, measure.active),
            (TARGET, [20_000, 70_000], 1)
        );

        // A press near the lost observation lands on a neighbouring sample.
        viewer.press(TARGET, 29_000);
        assert_eq!(viewer.measure().unwrap().at, [20_000, 70_000]);
        viewer.press(TARGET, 36_000);
        assert_eq!(viewer.measure().unwrap().at, [40_000, 70_000]);
        viewer.drag_to(TARGET, 11_000);
        assert_eq!(viewer.measure().unwrap().at, [10_000, 70_000]);
        viewer.release();
        viewer.drag_to(TARGET, 50_000);
        assert_eq!(viewer.measure().unwrap().at, [10_000, 70_000]);
        // Cursors of another clock do not move.
        viewer.press(ClockSource::Host, 60_000);
        assert_eq!(viewer.measure().unwrap().at, [10_000, 70_000]);

        let stats = viewer.statistics();
        assert_eq!(stats.len(), 2);
        let (name, speed) = &stats[0];
        assert_eq!(name, "speed");
        assert_eq!((speed.valid, speed.missing, speed.partial), (6, 1, true));
        assert_eq!(speed.delta(), "6");
        assert_eq!(speed.read(Metric::Min), "1");
        assert_eq!(speed.read(Metric::Max), "7");
        assert_eq!(speed.read(Metric::Mean), "4.166667");
        assert_eq!(speed.coverage(), "6 samples · partial · 1 missing");
        assert_eq!(speed.ends.map(|s| s.unwrap().time_us), [10_000, 70_000]);
        let (_, flag) = &stats[1];
        assert_eq!(flag.delta(), "1");
        assert_eq!(flag.read(Metric::Mean), "0.666667");

        // Arrow keys skip the gap.
        viewer.press(TARGET, 20_000);
        viewer.release();
        viewer.step(true);
        assert_eq!(viewer.measure().unwrap().at, [40_000, 70_000]);
        viewer.step(false);
        assert_eq!(viewer.measure().unwrap().at, [20_000, 70_000]);
        let clean = viewer.statistics();
        assert_eq!(clean[0].1.coverage(), "5 samples · partial · 1 missing");

        // A shift press starts over at one sample.
        viewer.press_new(TARGET, 52_000);
        viewer.drag_to(TARGET, 61_000);
        assert_eq!(viewer.measure().unwrap().at, [50_000, 60_000]);
        let whole = viewer.statistics();
        assert_eq!((whole[0].1.valid, whole[0].1.partial), (2, false));
        assert_eq!(whole[0].1.delta(), "1");
        viewer.toggle_measure();
        assert_eq!(viewer.measure(), None);
    }

    #[test]
    fn hiding_the_last_signal_of_a_clock_ends_its_measurement() {
        let mut viewer = viewer();
        assert!(!viewer.show(2));
        viewer.toggle_measure();
        viewer.toggle(0);
        assert_eq!(viewer.shown(), [1]);
        assert!(viewer.measure().is_some());
        viewer.toggle(1);
        assert_eq!(viewer.measure(), None);
        assert!(viewer.groups().is_empty());
        viewer.toggle_measure();
        assert_eq!(viewer.measure(), None);
        viewer.toggle(1);
        assert_eq!(viewer.shown(), [1]);
        // Zoom keeps the span within the replay limits.
        viewer.zoom(1e-9);
        assert_eq!(viewer.groups()[0].window.span, MIN_SPAN);
        viewer.zoom(1e9);
        assert_eq!(viewer.groups()[0].window.span, MAX_SPAN);
    }

    #[test]
    fn a_live_feed_plots_one_trace_and_reads_its_newest_event() {
        use verlet_core::{GapReason, Sample, Value, WatchEvent};
        let sample = |time_us, n| {
            WatchEvent::Sample(Sample {
                sequence: time_us,
                time_us,
                value: Value::F32(n),
            })
        };
        let feed = |events: Vec<WatchEvent>| {
            Some(Feed {
                label: "motor.speed".into(),
                descriptor: Descriptor::scalar(verlet_core::ScalarType::F32)
                    .with_unit(verlet_core::Unit::RadiansPerSecond),
                clock: ClockSource::Host,
                window: Window::new(events.last().unwrap().time_us(), 1_000, 0),
                data: Snapshot::new(events.into()),
            })
        };
        let mut viewer = viewer();
        viewer.toggle_measure();
        viewer.follow(feed(vec![sample(100, 1.), sample(200, 2.)]));
        assert_eq!(viewer.measure(), None);
        assert!(viewer.source().is_none());
        assert_eq!(
            viewer.readings(),
            [("motor.speed".into(), Some("2".into()))]
        );
        viewer.follow(feed(vec![
            sample(200, 2.),
            WatchEvent::Gap {
                sequence: 3,
                time_us: 300,
                count: 4,
                reason: GapReason::LatePoll,
            },
        ]));
        assert_eq!(
            values(&viewer)[0],
            format!("Gap · 4 missing ({})", GapReason::LatePoll)
        );
        // Cursors keep their source times while the window moves on.
        viewer.follow(feed(vec![
            sample(400, 2.),
            sample(800, 3.),
            sample(1_000, 5.),
        ]));
        viewer.toggle_measure();
        assert_eq!(viewer.measure().unwrap().at, [400, 800]);
        viewer.follow(feed(vec![
            sample(400, 2.),
            sample(800, 3.),
            sample(1_100, 9.),
        ]));
        assert_eq!(viewer.measure().unwrap().at, [400, 800]);
        let stats = &viewer.statistics()[0].1;
        assert_eq!((stats.valid, stats.delta()), (2, "1".into()));
    }

    /// Needs a graphics adapter and system fonts, like the desktop's
    /// `native_controls` tests.
    #[test]
    #[ignore]
    fn native_controls_toggle_signals_and_measure_on_the_rendered_workspace() {
        use rxui::{TestUi, drawing::GraphicsContext};
        let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
        let mut viewer = viewer();
        viewer.seek(at(&viewer, 7));
        let mut ui = TestUi::new(&graphics, [900, 620], viewer).unwrap();
        ui.painter_mut().fonts_mut().load_system_fonts();
        ui.render().unwrap();
        for key in ["signal-0", "signal-1", "measure", "chart-0", "chart-1"] {
            assert!(ui.element(key).unwrap().is_some(), "{key}");
        }
        assert!(ui.click("measure").unwrap());
        assert_eq!(
            ui.read(|v| v.measure().map(|m| m.at)),
            Some([20_000, 70_000])
        );
        assert!(ui.click("signal-1").unwrap());
        assert_eq!(ui.read(|v| v.shown().to_vec()), [0]);
        let pixels = ui.render().unwrap();
        assert!(ui.element("chart-1").unwrap().is_none());
        assert_eq!(pixels.len(), 900 * 620 * 4);
        if let Some(path) = std::env::var_os("VERLET_UI_DUMP") {
            ui.click("signal-1").unwrap();
            std::fs::write(path, ui.render().unwrap()).unwrap();
        }
    }
}
