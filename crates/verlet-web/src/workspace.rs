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
use std::rc::Rc;
use verlet_ui::style::count;
use verlet_ui::{
    board::{Board, Host},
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
    fn inspect(&mut self, track: usize, cx: &mut rxui::Cx<'_, Self>) {
        if let Some(s) = self.session_mut() {
            s.panels.show(Panel::Browser);
            s.browser.reveal(&s.replay.tracks, track, cx);
        }
    }
}

impl Host for Workspace {
    fn board_ref(&self) -> Option<&Board> {
        self.charts()
    }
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

// RXUI03-STUB E Workspace::build
impl rxui::View for Workspace {
    fn build(&self, ui: &mut rxui::Ui<'_, Self>) {
        ui.part(|w, ui| {
            ui.column().fill().show(|ui| {
                ui.label("Recording viewer · unavailable during migration");
                for (i, s) in w.sessions.iter().enumerate() {
                    ui.button(s.name.clone()).on_click(move |w, cx| {
                        w.select(i);
                        cx.notify();
                    });
                }
                if let Some(msg) = w.error() {
                    ui.label(msg.to_owned());
                }
            });
        });
    }
}
#[cfg(test)]
mod tests;
