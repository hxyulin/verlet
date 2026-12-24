//! The replay page as one view, laid out like the desktop: recording tabs,
//! docked panes for the signal browser, the charts, the watches and the
//! task timeline, then the transport and the status line. The browser
//! mounts it on one canvas. It reads bytes that the page hands over and
//! asks the page for the things only a browser can do.
mod dock;
mod panes;

use crate::Replay;
pub use dock::{Panel, Panels};
use panes::Browser;
use rxui::{
    ButtonVariant, ChoiceEvent, DockEvent, Element, EventPhase, FontWeight, Icon, IntoElement, Key,
    KeyInput, KeyboardKey, SliderEvent, TabContentPolicy, TextAlign, TextOverflow, ThemeColor as C,
    View, ViewContext, choice, column, dock, dock_panel, icon_button, label, segmented, slider,
    taffy::prelude::{AlignItems, JustifyContent},
};
use std::rc::Rc;
use verlet_ui::{
    board::{Board, Host},
    style::{compact_button, count, grow, line, mono, panel, quiet, small, spacer},
    tasks,
};

/// A recording that ships inside the viewer.
const TASKS: &[u8] = include_bytes!("../fixtures/tasks.mcap");
const MIXED: &[u8] = include_bytes!("../fixtures/tasks-and-watches.mcap");

pub(crate) fn bundled(name: &str) -> Option<(&'static str, &'static str, &'static [u8])> {
    match name {
        "tasks" => Some(("tasks", "tasks.mcap", TASKS)),
        "mixed" => Some(("mixed", "tasks-and-watches.mcap", MIXED)),
        _ => None,
    }
}

/// Recorder time of the speed peak that the homepage marks in the PI demo.
pub const PEAK_US: u64 = 2_810_000;
/// Most recordings open at once.
pub const MAX_TABS: usize = 8;
/// A window smaller than this stacks the panes in one tab group.
const SPLIT: [f32; 2] = [720., 520.];
/// A window shorter than this drops the status line.
const STATUS_HEIGHT: f32 = 380.;
/// A window narrower than this drops the secondary header and status text.
const WIDE: f32 = 720.;
/// The transport of an embedded view also holds the browser button.
const WIDE_EMBEDDED: f32 = 840.;
const HEADER: f32 = 40.;
const TRANSPORT: f32 = 41.;
const STATUS: f32 = 24.;
const SPEEDS: [u64; 5] = [1, 10, 50, 100, 200];

/// What the view needs from the page around the canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Show the file chooser.
    Pick,
    /// Fetch the PI demo that the site serves beside the viewer.
    Example,
    /// Leave for the homepage.
    Home,
}

/// Recorder time that advances on the page's clock while playing.
#[derive(Clone, Copy, Debug)]
struct Transport {
    duration: u64,
    /// The position when playback last started, paused or jumped.
    base: u64,
    /// The clock, in milliseconds, when playback started.
    started: Option<f64>,
    speed: f64,
}

impl Transport {
    fn position(&self, now: f64) -> u64 {
        let advanced = self
            .started
            .map_or(0., |at| (now - at).max(0.) * 1000. * self.speed);
        (self.base as f64 + advanced).min(self.duration as f64) as u64
    }

    fn playing(&self, now: f64) -> bool {
        self.started.is_some() && self.position(now) < self.duration
    }

    /// Jump to a recorder time and keep playing from there.
    fn seek(&mut self, us: u64, now: f64) {
        let playing = self.playing(now);
        self.base = us.min(self.duration);
        self.started = playing.then_some(now);
    }

    fn pause(&mut self, now: f64) {
        self.base = self.position(now);
        self.started = None;
    }

    fn toggle(&mut self, now: f64) {
        if self.playing(now) {
            self.pause(now);
        } else if self.duration > 0 {
            // Play again from the start after the end.
            self.base = match self.position(now) {
                at if at >= self.duration => 0,
                at => at,
            };
            self.started = Some(now);
        }
    }

    fn set_speed(&mut self, speed: f64, now: f64) {
        self.seek(self.position(now), now);
        self.speed = speed;
    }
}

/// One open recording with its own layout, charts and playhead.
struct Session {
    name: String,
    /// The bundled example that this tab shows, to open it only once.
    example: Option<&'static str>,
    replay: Replay,
    /// The charts of a recording with signals.
    board: Option<Board>,
    browser: Browser,
    tasks: tasks::Panel,
    panels: Panels,
    transport: Transport,
}

pub struct Workspace {
    sessions: Vec<Session>,
    active: usize,
    /// The file that the page is reading.
    opening: Option<String>,
    error: Option<String>,
    /// The canvas in logical pixels.
    size: [f32; 2],
    /// A monotonic clock in milliseconds.
    now: Rc<dyn Fn() -> f64>,
    ask: Rc<dyn Fn(Request)>,
    /// An editor tab around the canvas names and opens the one recording.
    embedded: bool,
}

fn seconds(us: u64) -> String {
    format!("{:.6} s", us as f64 / 1e6)
}

impl Workspace {
    pub fn new(now: impl Fn() -> f64 + 'static, ask: impl Fn(Request) + 'static) -> Self {
        Self {
            sessions: Vec::new(),
            active: 0,
            opening: None,
            error: None,
            size: [1280., 800.],
            now: Rc::new(now),
            ask: Rc::new(ask),
            embedded: false,
        }
    }

    /// Show one recording that the host opens and names. The view then has
    /// no header, tabs, file chooser or examples.
    pub fn embedded(mut self) -> Self {
        self.embedded = true;
        self
    }

    fn compact(&self) -> bool {
        self.size[0] < SPLIT[0] || self.size[1] < SPLIT[1]
    }

    pub fn resize(&mut self, size: [f32; 2]) {
        self.size = size;
        let compact = self.compact();
        for s in &mut self.sessions {
            s.panels.set_compact(compact);
        }
    }

    /// The page started to read a file.
    pub fn opening(&mut self, name: String) {
        self.error = None;
        self.opening = Some(name);
    }

    /// The page could not read a file. The open recordings stay.
    pub fn fail(&mut self, message: String) {
        self.opening = None;
        self.error = Some(message);
    }

    /// Open decoded bytes in a new tab, paused at a recorder time. A file
    /// that does not decode leaves the open recordings in place.
    pub fn open(&mut self, name: String, bytes: &[u8], at: u64) -> Result<(), String> {
        self.open_as(None, name, bytes, at)
    }

    /// Open the fetched PI demo at the peak that the homepage marks.
    pub fn open_demo(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.open_as(Some("example"), "pi-gain-step.mcap".into(), bytes, PEAK_US)
    }

    fn open_as(
        &mut self,
        example: Option<&'static str>,
        name: String,
        bytes: &[u8],
        at: u64,
    ) -> Result<(), String> {
        self.opening = None;
        // An example that is already open comes to the front.
        if let Some(open) =
            example.and_then(|key| self.sessions.iter().position(|s| s.example == Some(key)))
        {
            self.error = None;
            self.active = open;
            return Ok(());
        }
        let report = |view: &mut Self, message: String| {
            view.error = Some(message.clone());
            Err(message)
        };
        if self.sessions.len() == MAX_TABS {
            return report(
                self,
                format!("Could not open {name}. Close one of the {MAX_TABS} open recordings."),
            );
        }
        let replay = match Replay::new(bytes) {
            Ok(replay) => replay,
            Err(e) => return report(self, format!("Could not open {name}. {e}")),
        };
        let signals = !replay.tracks.tracks.is_empty();
        let board = signals.then(|| Board::open(replay.tracks.clone()));
        let mut timeline = tasks::Panel::default();
        if let Some(lanes) = replay.lanes() {
            timeline.open(lanes.clone());
        }
        let duration = replay.tracks.recording.duration_us();
        let mut panels = Panels::new(signals, replay.has_tasks());
        panels.set_compact(self.compact());
        self.error = None;
        self.sessions.push(Session {
            name,
            example,
            browser: Browser::new(&replay.tracks),
            replay,
            board,
            tasks: timeline,
            panels,
            transport: Transport {
                duration,
                base: at.min(duration),
                started: None,
                speed: 1.,
            },
        });
        self.active = self.sessions.len() - 1;
        Ok(())
    }

    /// Open a recording that ships inside the viewer: `tasks` or `mixed`.
    /// False for any other name.
    pub fn example(&mut self, name: &str) -> bool {
        let Some((key, file, bytes)) = bundled(name) else {
            return false;
        };
        // The bundled files decode. A failure would show like any other.
        let _ = self.open_as(Some(key), file.into(), bytes, 0);
        true
    }

    /// Close one tab. The tab after it, or the last one, comes to the front.
    pub fn close(&mut self, tab: usize) {
        if tab >= self.sessions.len() {
            return;
        }
        self.sessions.remove(tab);
        if self.active > tab || self.active == self.sessions.len() {
            self.active = self.active.saturating_sub(1);
        }
        self.error = None;
    }

    pub fn select(&mut self, tab: usize) {
        if tab < self.sessions.len() {
            self.active = tab;
        }
    }

    pub fn is_open(&self) -> bool {
        !self.sessions.is_empty()
    }

    /// The names of the open recordings and the tab in front.
    pub fn tabs(&self) -> (Vec<&str>, usize) {
        (
            self.sessions.iter().map(|s| s.name.as_str()).collect(),
            self.active,
        )
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    fn session(&self) -> Option<&Session> {
        self.sessions.get(self.active)
    }

    fn session_mut(&mut self) -> Option<&mut Session> {
        self.sessions.get_mut(self.active)
    }

    /// The panes of the recording in front.
    pub fn panels(&self) -> Option<&Panels> {
        self.session().map(|s| &s.panels)
    }

    /// The charts of the recording in front.
    pub fn charts(&self) -> Option<&Board> {
        self.session()?.board.as_ref()
    }

    /// Recorder time of the playhead now.
    pub fn position(&self) -> u64 {
        let now = (self.now)();
        self.session().map_or(0, |s| s.transport.position(now))
    }

    pub fn playing(&self) -> bool {
        let now = (self.now)();
        self.session().is_some_and(|s| s.transport.playing(now))
    }

    pub fn toggle_play(&mut self) {
        let now = (self.now)();
        if let Some(s) = self.session_mut() {
            s.transport.toggle(now);
        }
    }

    pub fn seek(&mut self, us: u64) {
        let now = (self.now)();
        if let Some(s) = self.session_mut() {
            s.transport.seek(us, now);
        }
    }

    /// Move the playhead by a fraction of the recording.
    fn nudge(&mut self, fraction: f64) {
        let Some(duration) = self.session().map(|s| s.transport.duration) else {
            return;
        };
        let step = (duration as f64 * fraction.abs()).max(1.) as u64;
        let at = self.position();
        self.seek(if fraction < 0. {
            at.saturating_sub(step)
        } else {
            at.saturating_add(step)
        });
    }

    /// Move the playhead to the next or the previous recorded event.
    pub fn step(&mut self, forward: bool) {
        let at = self.position();
        let Some(s) = self.session() else { return };
        let file = &s.replay.tracks.recording;
        let all = file.seek(0);
        let us = if forward {
            file.seek(at.saturating_add(1))
                .first()
                .map_or(s.transport.duration, |e| e.elapsed_us)
        } else {
            all[..all.partition_point(|e| e.elapsed_us < at)]
                .last()
                .map_or(0, |e| e.elapsed_us)
        };
        self.seek(us);
    }

    fn task_panel(&mut self) -> Option<&mut tasks::Panel> {
        self.session_mut().map(|s| &mut s.tasks)
    }

    fn change_panels(&mut self, change: impl FnOnce(&mut Panels)) {
        if let Some(s) = self.session_mut() {
            change(&mut s.panels);
        }
    }

    /// Show a recorded signal in the browser and its inspector.
    fn inspect(&mut self, track: usize, cx: &mut rxui::AppContext<'_>) {
        if let Some(s) = self.session_mut() {
            s.panels.show(Panel::Browser);
            s.browser.reveal(&s.replay.tracks, track, cx);
        }
    }
}

impl Host for Workspace {
    fn board(&mut self) -> Option<&mut Board> {
        self.session_mut()?.board.as_mut()
    }

    fn toggle_play(&mut self) {
        Workspace::toggle_play(self);
    }

    fn pause(&mut self) {
        let now = (self.now)();
        if let Some(s) = self.session_mut() {
            s.transport.pause(now);
        }
    }
}

type Ui<'a, 'b> = &'a ViewContext<'b, Workspace>;

impl Workspace {
    fn ask(&self, cx: Ui<'_, '_>, request: Request) -> rxui::Listener<rxui::ClickEvent> {
        let ask = self.ask.clone();
        // The page acts while the click still counts as a user gesture.
        cx.listener(move |_: &mut Self, _, cx| {
            ask(request);
            cx.unchanged();
        })
    }

    /// The button for the signal browser, for a recording that has one.
    fn browser_toggle(&self, cx: Ui<'_, '_>) -> Option<Element> {
        self.session()?.panels.has(Panel::Browser).then(|| {
            icon_button(Icon::PANEL_LEFT)
                .key("toggle-browser")
                .flex_shrink(0.)
                .accessibility_label("Toggle browser")
                .on_click(cx.listener(|app: &mut Self, _, _| {
                    app.change_panels(Panels::toggle_browser);
                }))
                .into_element()
        })
    }

    fn header(&self, cx: Ui<'_, '_>) -> Element {
        let mut bar = line()
            .fill_width()
            .height(HEADER)
            .flex_shrink(0.)
            .gap(5.)
            .padding_x(10.)
            .background(C::Surface)
            .border_bottom(1.)
            .border_color(C::Divider)
            .key("header")
            .child(
                quiet("Verlet")
                    .key("home")
                    .font_size(15.)
                    .font_weight(FontWeight::BOLD)
                    .color(C::Text)
                    .padding_x(4.)
                    .flex_shrink(0.)
                    .accessibility_label("Verlet homepage")
                    .on_click(self.ask(cx, Request::Home)),
            )
            .child(label("/").color(C::Border).font_size(17.).flex_shrink(0.));
        if let Some(toggle) = self.browser_toggle(cx) {
            bar = bar.child(toggle);
        }
        let mut tabs = grow(line().gap(2.).scroll_x()).key("session-tabs");
        for (i, s) in self.sessions.iter().enumerate() {
            let active = i == self.active;
            let mut tab = quiet(format!("▷  {}", s.name))
                .key(format!("file-{i}"))
                .max_width(220.)
                .flex_shrink(0.)
                .accessibility_label(format!("Recording {}", s.name))
                .accessibility_checked(active)
                .on_click(cx.listener(move |app: &mut Self, _, _| app.select(i)));
            if active {
                tab = tab.background(C::RowSelectedInactive).color(C::Text);
            }
            tabs = tabs.child(tab);
            if active {
                tabs = tabs.child(
                    icon_button(Icon::X)
                        .key("close")
                        .flex_shrink(0.)
                        .accessibility_label(format!("Close {}", s.name))
                        .on_click(cx.listener(move |app: &mut Self, _, _| app.close(i))),
                );
            }
        }
        bar = bar.child(tabs);
        if let Some(name) = &self.opening {
            bar = bar.child(
                small(format!("Opening {name}…"))
                    .key("opening")
                    .max_width(240.)
                    .text_overflow(TextOverflow::Ellipsis),
            );
        } else if let Some(error) = self.error.as_ref().filter(|_| self.is_open()) {
            bar = bar.child(
                small(error.clone())
                    .key("error")
                    .color(C::Danger)
                    .max_width(self.size[0] * 0.4)
                    .text_overflow(TextOverflow::Ellipsis),
            );
        }
        bar.child(
            compact_button("Open MCAP")
                .key("open")
                .flex_shrink(0.)
                .disabled(self.opening.is_some())
                .on_click(self.ask(cx, Request::Pick)),
        )
    }

    /// What an embedded view shows before its recording is open.
    fn waiting(&self) -> Element {
        let (text, color) = match (&self.error, &self.opening) {
            (Some(error), _) => (error.clone(), C::Danger),
            (None, Some(name)) => (format!("Opening {name}…"), C::TextMuted),
            (None, None) => (String::new(), C::TextMuted),
        };
        grow(column().fill_width())
            .align_items(AlignItems::CENTER)
            .justify_content(JustifyContent::CENTER)
            .padding(16.)
            .key("waiting")
            .child(
                label(text)
                    .font_size(13.)
                    .color(color)
                    .text_align(TextAlign::Center)
                    .selectable(true),
            )
    }

    fn start(&self, cx: Ui<'_, '_>) -> Element {
        let busy = self.opening.is_some();
        let example =
            |key: &'static str, text: &'static str| compact_button(text).key(key).disabled(busy);
        let mut card =
            column()
                .width(440.)
                .max_width(self.size[0] - 32.)
                .gap(10.)
                .align_items(AlignItems::CENTER)
                .child(
                    label("Replay a recording")
                        .font_size(20.)
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(
                    column().align_items(AlignItems::CENTER).gap(3.).children(
                        [
                            "Open a Verlet MCAP file or drop one on this window.",
                            "The file stays in this browser.",
                        ]
                        .map(|text| {
                            label(text)
                                .font_size(13.)
                                .color(C::TextMuted)
                                .text_align(TextAlign::Center)
                        }),
                    ),
                )
                .child(
                    compact_button("Open MCAP")
                        .key("open-start")
                        .variant(ButtonVariant::Primary)
                        .width(108.)
                        .margin_y(6.)
                        .disabled(busy)
                        .on_click(self.ask(cx, Request::Pick)),
                )
                .child(
                    line()
                        .gap(6.)
                        .justify_content(JustifyContent::CENTER)
                        .wrap()
                        .child(small("Examples"))
                        .child(
                            example("example-signals", "PI gain step")
                                .on_click(self.ask(cx, Request::Example)),
                        )
                        .child(example("example-tasks", "Task trace").on_click(cx.listener(
                            |app: &mut Self, _, _| {
                                app.example("tasks");
                            },
                        )))
                        .child(example("example-mixed", "Tasks and signals").on_click(
                            cx.listener(|app: &mut Self, _, _| {
                                app.example("mixed");
                            }),
                        )),
                );
        if let Some(error) = &self.error {
            card = card.child(
                label(error.clone())
                    .key("error")
                    .font_size(13.)
                    .color(C::Danger)
                    .text_align(TextAlign::Center)
                    .selectable(true),
            );
        }
        grow(column().fill_width())
            .align_items(AlignItems::CENTER)
            .justify_content(JustifyContent::CENTER)
            .padding(16.)
            .scroll_y()
            .key("start")
            .child(card)
    }

    /// The docked panes. A pane behind another tab builds nothing.
    fn docked(&self, cx: Ui<'_, '_>, s: &Session, pos: u64) -> Element {
        // The inspector and watches can render before or without the charts.
        if let Some(board) = &s.board {
            board.seek(pos);
        }
        let tree = s.panels.displayed();
        let chrome = if self.embedded { 0. } else { HEADER }
            + TRANSPORT
            + if self.size[1] >= STATUS_HEIGHT {
                STATUS
            } else {
                0.
            };
        let room = [self.size[0], (self.size[1] - chrome).max(0.)];
        dock(&tree, |key| {
            let Some(pane) = Panel::from_key(key) else {
                return dock_panel("", column());
            };
            let content = if !s.panels.visible(pane) {
                column()
            } else {
                // A short pane still reaches its inspector or chart toolbar.
                let scroll = |content: Element, least: f32| {
                    column()
                        .fill_width()
                        .fill_height()
                        .scroll_y()
                        .child(content.min_height(least))
                };
                match (pane, &s.board) {
                    (Panel::Browser, Some(board)) => scroll(s.browser.view(cx, s, board), 300.)
                        .scroll_handle(s.browser.pane.clone()),
                    (Panel::Analysis, Some(board)) => scroll(board.view(cx), 236.),
                    (Panel::Watches, Some(board)) => panes::watches(cx, s, board),
                    (Panel::Tasks, _) => column()
                        .fill_width()
                        .fill_height()
                        .key("replay-tasks")
                        // The recorder position maps to the newest task
                        // event by then.
                        .child(s.tasks.view_at_width(
                            cx,
                            Self::task_panel,
                            s.replay.task_time(pos),
                            s.panels.extent(Panel::Tasks, room)[0],
                        )),
                    _ => column(),
                }
            };
            dock_panel(pane.title(), content)
        })
        .key("workspace-dock")
        .content_policy(TabContentPolicy::MountSelected)
        .divider_size(dock::DIVIDER)
        .min_pane_size(180., 110.)
        .on_event(cx.listener(|app: &mut Self, event: &DockEvent, _| {
            app.change_panels(|panels| panels.apply(event));
        }))
        .into_element()
    }

    fn transport(&self, cx: Ui<'_, '_>, s: &Session, pos: u64, playing: bool) -> Element {
        let duration = s.transport.duration;
        let wide = self.size[0] >= if self.embedded { WIDE_EMBEDDED } else { WIDE };
        let time = |text: String| mono(text).width(92.).flex_shrink(0.);
        let scrub = slider((pos as f64 / duration.max(1) as f64) as f32)
            .key("seek")
            .range(0., 1.)
            .disabled(duration == 0)
            .accessibility_label("Recorder time")
            .on_change(cx.listener(move |app: &mut Self, e: &SliderEvent, _| {
                app.seek((f64::from(e.value) * duration as f64).round() as u64);
            }));
        let step = |key: &'static str, text: &'static str, forward: bool| {
            quiet(text)
                .key(key)
                .flex_shrink(0.)
                .disabled(duration == 0)
                .on_click(cx.listener(move |app: &mut Self, _, _| app.step(forward)))
        };
        let mut bar = line()
            .fill_width()
            .flex_shrink(0.)
            .height(TRANSPORT)
            .padding_x(12.)
            .border_top(1.)
            .border_color(C::Divider)
            .key("transport");
        if self.embedded
            && let Some(toggle) = self.browser_toggle(cx)
        {
            bar = bar.child(toggle);
        }
        if wide {
            bar = bar.child(step("previous", "Previous", false));
        }
        bar = bar.child(
            compact_button(if playing { "Pause" } else { "Play" })
                .key("play")
                .variant(ButtonVariant::Primary)
                .width(66.)
                .flex_shrink(0.)
                .disabled(duration == 0)
                .on_click(cx.listener(|app: &mut Self, _, _| app.toggle_play())),
        );
        if wide {
            bar = bar.child(step("next", "Next", true));
        }
        bar = bar
            .child(time(seconds(pos)).key("time").text_align(TextAlign::Right))
            .child(grow(scrub.into_element()).min_width(60.));
        if wide {
            bar = bar.child(time(seconds(duration)).color(C::TextMuted));
        }
        let speeds = SPEEDS.map(|v| choice(v, format!("{}×", v as f64 / 100.)));
        let speed = cx.listener(|app: &mut Self, e: &ChoiceEvent, _| {
            let now = (app.now)();
            if let (Key::Integer(v), Some(s)) = (&e.key, app.session_mut()) {
                s.transport.set_speed(*v as f64 / 100., now);
            }
        });
        let selected = (s.transport.speed * 100.).round() as u64;
        // A narrow window folds the five speeds into one menu.
        bar.child(if wide {
            segmented()
                .accessibility_label("Playback speed")
                .options(speeds)
                .selected(selected)
                .on_change(speed)
                .into_element()
                .key("speed")
                .flex_shrink(0.)
        } else {
            rxui::select_keyed(cx, "speed")
                .accessibility_label("Playback speed")
                .options(speeds)
                .selected(selected)
                .on_change(speed)
                .into_element()
                .width(76.)
                .flex_shrink(0.)
        })
    }

    fn status(&self, s: &Session) -> Element {
        let wide = self.size[0] >= WIDE;
        let mut bar = line()
            .fill_width()
            .height(STATUS)
            .flex_shrink(0.)
            .padding_x(12.)
            .background(C::Surface)
            .border_top(1.)
            .border_color(C::Divider)
            .key("status")
            .child(small("Replay   ·   Read only").flex_shrink(0.));
        if wide {
            bar = bar.child(
                small(format!("·   {}", counts(&s.replay)))
                    .key("counts")
                    .flex_shrink(0.),
            );
        }
        match diagnostic(&s.replay) {
            Some(text) => bar.child(
                grow(small(text).color(C::Danger))
                    .key("diagnostic")
                    .text_overflow(TextOverflow::Ellipsis),
            ),
            None if wide && s.board.is_some() => bar.child(spacer()).child(
                small("Scroll to zoom   ·   Shift-drag to measure   ·   Space to play")
                    .flex_shrink(0.),
            ),
            None => bar.child(spacer()),
        }
    }
}

fn counts(replay: &Replay) -> String {
    let file = &replay.tracks.recording;
    let mut counts = Vec::new();
    if !file.streams().is_empty() {
        counts.push(count(file.streams().len() as u64, "stream"));
        counts.push(count(file.seek(0).len() as u64, "event"));
    }
    if let Some(trace) = file.trace() {
        counts.push(format!(
            "{} from {}",
            count(trace.records().len() as u64, "task record"),
            trace.target()
        ));
    }
    counts.join("   ·   ")
}

/// The first stream or trace that ended with a failure.
fn diagnostic(replay: &Replay) -> Option<String> {
    let file = &replay.tracks.recording;
    file.streams()
        .iter()
        .find_map(|s| {
            let (_, message) = s.failure.as_ref()?;
            Some(format!("{} ended with {message}", s.id))
        })
        .or_else(|| {
            let (_, message) = file.trace()?.failure()?;
            Some(format!("Task trace ended with {message}"))
        })
}

impl View for Workspace {
    fn view(&self, cx: &mut ViewContext<'_, Self>) -> impl IntoElement {
        let cx = &*cx;
        // With nothing focused, keys reach the root. A focused control
        // keeps its own keys.
        let mut root = panel()
            .background(C::Background)
            .key("replay")
            .on_key_down(cx.listener(|app: &mut Self, e: &KeyInput, cx| {
                if e.phase != EventPhase::Target || !app.is_open() {
                    return cx.unchanged();
                }
                match e.event.key {
                    KeyboardKey::Space => app.toggle_play(),
                    KeyboardKey::ArrowLeft => app.nudge(-0.01),
                    KeyboardKey::ArrowRight => app.nudge(0.01),
                    KeyboardKey::Home => app.seek(0),
                    KeyboardKey::End => app.seek(u64::MAX),
                    _ => return cx.unchanged(),
                }
                e.prevent_default();
            }));
        if !self.embedded {
            root = root.child(self.header(cx));
        }
        let Some(s) = self.session() else {
            return root.child(if self.embedded {
                self.waiting()
            } else {
                self.start(cx)
            });
        };
        let now = (self.now)();
        let pos = s.transport.position(now);
        let playing = s.transport.playing(now);
        if playing {
            cx.request_animation_frame();
        }
        let mut root = root
            .child(self.docked(cx, s, pos))
            .child(self.transport(cx, s, pos, playing));
        if self.size[1] >= STATUS_HEIGHT {
            root = root.child(self.status(s));
        }
        root
    }
}

#[cfg(test)]
mod tests;
