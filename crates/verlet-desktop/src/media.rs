//! Separate capture and playback lifetimes from live display readers.
use crate::{
    Desk, Session, SessionId, Tab,
    charts::{Charts, SignalId, Source},
    plot::Window,
    reader::LIMIT,
    states::Timeline,
};
use rxui::{Context, FileDialog, Task};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use verlet_core::{ClockSource, Selector, WatchOptions};
use verlet_desktop::derived::{Domain, End, Run};
use verlet_recording::{Capture, Recording, Request, Stats};
use verlet_ui::tasks::{Lanes, Panel};
pub use verlet_ui::tracks::Track;
use verlet_ui::{
    Snapshot,
    tracks::{Tracks, project},
};

pub struct Job {
    pub session: SessionId,
    pub path: PathBuf,
    pub start: Instant,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<Result<Stats, String>>>,
}

impl Job {
    pub fn start(tab: &Tab, path: PathBuf) -> Result<Self, String> {
        let firmware = tab.work.session.firmware_identity();
        let requests: Vec<_> = tab
            .work
            .rows
            .iter()
            .filter(|r| r.running())
            .map(|r| {
                let s = tab.work.nodes[r.node]
                    .signal
                    .as_ref()
                    .expect("watch has a signal");
                Request {
                    id: s.id.clone(),
                    selection: s.selection.clone(),
                    options: WatchOptions::new(r.options.rate_hz)
                        .binding(r.binding.clone())
                        .clock(r.clock),
                    origin_json: tab.work.board.as_ref().and_then(|b| {
                        b.origins
                            .get(&s.id)
                            .map(|o| o.recording(firmware).to_string())
                    }),
                }
            })
            .collect();
        if requests.is_empty() {
            return Err("Start a watch before recording".into());
        }
        let session = tab.work.session.clone();
        let dest = path.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let handle = thread::Builder::new()
            .name("verlet-capture".into())
            .spawn(move || match session {
                Session::Local(session) => Capture::subscribe(&session, requests)
                    .and_then(|c| c.write(dest, None, || flag.load(Ordering::Acquire)))
                    .map_err(|e| e.to_string()),
                Session::Service(remote) => {
                    let mut job = remote
                        .handle
                        .record_connected(dest, requests)
                        .map_err(|e| e.to_string())?;
                    loop {
                        match job.state {
                            verlet_daemon::RecordingState::Complete => return Ok(job.stats),
                            verlet_daemon::RecordingState::Failed(e) => return Err(e.to_string()),
                            verlet_daemon::RecordingState::Running => {}
                        }
                        thread::sleep(Duration::from_millis(100));
                        let result = if flag.load(Ordering::Acquire) {
                            remote.handle.stop_recording(job.id)
                        } else {
                            remote.handle.recording(job.id)
                        };
                        match result {
                            Ok(status) => job = status,
                            // A full request queue leaves the writer running.
                            Err(e) if e.code() == "busy" => continue,
                            Err(e) => return Err(e.to_string()),
                        }
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            session: tab.work.id,
            path,
            start: Instant::now(),
            stop,
            handle: Some(handle),
        })
    }
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }
    pub fn stopping(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }
    fn finished(&self) -> bool {
        self.handle.as_ref().is_none_or(|h| h.is_finished())
    }
    pub fn join(&mut self) -> Result<Stats, String> {
        self.handle
            .take()
            .expect("one join per capture")
            .join()
            .map_err(|_| "Recorder panicked".to_string())?
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        self.stop();
        // Also finish the MCAP footer when the application exits.
        if self.handle.is_some() {
            let _ = self.join();
        }
    }
}

#[derive(Default)]
pub struct Media {
    pub job: Option<Job>,
    pub monitor: Option<Task>,
    pub save_dialog: Option<rxui::DialogTask>,
    pub files: Vec<Playback>,
    pub selected: Option<usize>,
    pub saved: Option<String>,
}

impl Desk {
    pub fn save_dialog(&mut self, name: &str, cx: &mut Context<'_, Self>) {
        let token = self.active().work.charts.document.token.clone();
        self.error = None;
        let dialog = FileDialog::new()
            .title("Record active watches")
            .filter("MCAP", ["mcap"])
            .file_name(name.to_owned());
        // Keep shared commands from changing the recording inputs while the
        // user is choosing the destination.
        match cx.save_file(dialog, move |app, result, cx| {
            app.media.save_dialog = None;
            match result {
                Ok(Some(path)) => app.start_capture(token, path, cx),
                Err(e) => app.error = Some(e.to_string()),
                _ => {}
            }
        }) {
            Ok(t) => self.media.save_dialog = Some(t),
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    pub fn start_capture(&mut self, token: Arc<()>, mut path: PathBuf, cx: &mut Context<'_, Self>) {
        if self.media.job.is_some() {
            return;
        }
        let Some(tab) = self
            .tabs
            .iter()
            .find(|t| Arc::ptr_eq(&t.work.charts.document.token, &token) && t.connected)
        else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension("mcap");
        }
        match Job::start(tab, path) {
            Ok(job) => {
                self.media.job = Some(job);
                self.media.saved = None;
                self.monitor(cx);
            }
            Err(e) => self.error = Some(e),
        }
    }

    fn monitor(&mut self, cx: &mut Context<'_, Self>) {
        self.media.monitor = Some(cx.spawn(
            rxui::sleep(Duration::from_millis(100)),
            |app, _, cx| {
                if app.media.job.as_ref().is_some_and(Job::finished) {
                    let mut job = app.media.job.take().expect("completed job");
                    match job.join() {
                        Ok(s) => {
                            app.media.saved = Some(format!(
                                "Saved {}   ·   {} samples   ·   {} missing",
                                job.path.display(),
                                s.samples,
                                s.missing
                            ))
                        }
                        Err(e) => app.error = Some(e),
                    }
                    app.media.monitor = None;
                } else if app.media.job.is_some() {
                    app.monitor(cx);
                }
            },
        ));
    }

    pub fn load_recording(&mut self, path: PathBuf, cx: &mut Context<'_, Self>) {
        if self.opening.is_some() {
            return;
        }
        self.error = None;
        self.opening = Some(cx.spawn_blocking(
            move || Playback::open(&path),
            |app, result, _| {
                app.opening = None;
                match result.map_err(|e| e.to_string()).and_then(|r| r) {
                    Ok(file) => {
                        app.analysis = None;
                        app.dashboard.offline = None;
                        app.media.selected = Some(app.media.files.len());
                        app.media.files.push(file);
                    }
                    Err(e) => app.error = Some(e),
                }
            },
        ));
    }

    pub fn playback(&mut self) -> &mut Playback {
        &mut self.media.files[self
            .media
            .selected
            .expect("replay controls belong to a file")]
    }
}

/// Most observations read by one search for a state change.
const SEARCH: usize = 50_000;

#[derive(Debug, PartialEq)]
pub enum Search {
    /// First sample of the new value.
    Found(u64),
    /// No change up to here. Continue from this source time.
    Partial(u64),
    End,
}

pub enum Step {
    Previous,
    Next,
}

pub struct Playback {
    pub run: Run,
    pub name: String,
    pub path: PathBuf,
    index: Tracks,
    pub sha256: String,
    pub search: String,
    pub charts: Charts,
    pub speed: f64,
    pub span: u64,
    pub looping: bool,
    pub begin: u64,
    pub end: u64,
    anchor: u64,
    started: Option<Instant>,
    /// The timeline of the file's task trace.
    pub tasks: Option<Tasks>,
    pub can: crate::can::Options,
    pub captures: Captures,
}

/// How replay shows the recorded core captures.
pub struct Captures {
    pub show: bool,
    /// A chosen entry. Otherwise the panel follows the playhead.
    selected: Option<usize>,
}

/// The task trace of a recording and whether its timeline is on screen.
pub struct Tasks {
    pub panel: Panel,
    pub show: bool,
    pub lanes: Arc<Lanes>,
}

impl Tasks {
    fn new(lanes: Arc<Lanes>) -> Self {
        let mut panel = Panel::default();
        panel.open(lanes.clone());
        Self {
            panel,
            show: true,
            lanes,
        }
    }
}

// Hash the same bytes the decoder sees. A file can be replaced or moved
// between opening a replay tab and comparing a trace from that tab.
fn decode(path: &Path) -> Result<(Recording, String), String> {
    use sha2::{Digest, Sha256};
    use std::io::{self, BufReader, Read};
    struct Reader(std::fs::File, Sha256);
    impl Read for Reader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.0.read(buf)?;
            self.1.update(&buf[..n]);
            Ok(n)
        }
    }
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut reader = Reader(file, Sha256::new());
    // A file can hold watch streams, a task trace or both.
    let recording =
        Recording::any_from_reader(BufReader::new(&mut reader)).map_err(|e| e.to_string())?;
    // The decoder may finish before the end of the MCAP summary.
    io::copy(&mut reader, &mut io::sink()).map_err(|e| e.to_string())?;
    Ok((recording, verlet_core::elf::hex(&reader.1.finalize())))
}

// The decoded recording and its tracks are shared with the browser viewer.
impl std::ops::Deref for Playback {
    type Target = Tracks;
    fn deref(&self) -> &Tracks {
        &self.index
    }
}
impl std::ops::DerefMut for Playback {
    fn deref_mut(&mut self) -> &mut Tracks {
        &mut self.index
    }
}

impl Playback {
    pub fn open(path: &Path) -> Result<Self, String> {
        let (recording, sha256) = decode(path)?;
        static NEXT_CAPTURE: AtomicU64 = AtomicU64::new(1);
        let run = Run::Recording(NEXT_CAPTURE.fetch_add(1, Ordering::Relaxed));
        // Reduce the trace here, off the window's thread.
        let lanes = recording.trace().map(|trace| Arc::new(Lanes::of(trace)));
        Self::from_tracks(path, run, Tracks::new(Arc::new(recording))?, sha256, lanes)
    }

    pub fn another_view(&self) -> Result<Self, String> {
        let index = Tracks::indexed(self.recording.clone(), self.by_stream.clone())?;
        let lanes = self.tasks.as_ref().map(|t| t.lanes.clone());
        Self::from_tracks(&self.path, self.run, index, self.sha256.clone(), lanes)
    }

    fn from_tracks(
        path: &Path,
        run: Run,
        index: Tracks,
        sha256: String,
        lanes: Option<Arc<Lanes>>,
    ) -> Result<Self, String> {
        let recording = &index.recording;
        let end = recording.duration_us();
        let span = end.clamp(100_000, 5_000_000);
        let anchor = recording
            .seek(0)
            .first()
            .map(|e| e.elapsed_us)
            .or_else(|| recording.observer()?.pages().first().map(|p| p.0))
            .unwrap_or(0);
        let mut playback = Self {
            run,
            path: path.to_owned(),
            name: path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            index,
            sha256,
            charts: Charts::default(),
            search: String::new(),
            speed: 1.,
            span,
            looping: false,
            begin: 0,
            end,
            anchor,
            started: None,
            tasks: lanes.map(Tasks::new),
            can: Default::default(),
            captures: Captures {
                show: true,
                selected: None,
            },
        };
        playback.charts =
            Charts::new((0..playback.tracks.len().min(2)).map(|i| playback.source(i)));
        playback.charts.document.dock = crate::docking::Panels::new(crate::docking::Mode::Replay);
        Ok(playback)
    }

    pub fn source(&self, i: usize) -> Source {
        let t = &self.tracks[i];
        Source {
            id: SignalId::Raw(i),
            clock: self.recording.streams()[t.stream].clock,
            unit: t.descriptor.unit.clone(),
        }
    }

    /// Target time of the newest task event recorded by `pos`.
    pub fn task_time(&self, pos: u64) -> Option<u64> {
        verlet_ui::tasks::playhead(self.recording.trace()?, pos)
    }

    /// The chosen core capture, or the newest one recorded by `pos`.
    pub fn capture_at(&self, pos: u64) -> Option<usize> {
        self.captures.selected.or_else(|| {
            let all = self.recording.diagnostics();
            all.partition_point(|d| d.elapsed_us <= pos).checked_sub(1)
        })
    }

    /// Pause where the recorder received this core capture.
    pub fn select_capture(&mut self, i: usize) {
        if let Some(us) = self.recording.diagnostics().get(i).map(|d| d.elapsed_us) {
            self.seek(us);
            // Two captures can share one recorder time.
            self.captures.selected = Some(i);
        }
    }

    pub fn release_hidden(&self) {
        self.index
            .release(|i| self.charts.visible(SignalId::Raw(i)));
    }

    pub fn position(&self, now: Instant) -> u64 {
        let Some(start) = self.started else {
            return self.anchor;
        };
        let pos = self.anchor.saturating_add(
            (now.saturating_duration_since(start).as_secs_f64() * 1e6 * self.speed) as u64,
        );
        if self.looping && self.end > self.begin && pos >= self.end {
            self.begin + (pos - self.begin) % (self.end - self.begin)
        } else {
            pos.min(self.recording.duration_us())
        }
    }
    pub fn playing(&self, now: Instant) -> bool {
        self.started.is_some() && self.position(now) < self.recording.duration_us()
    }
    pub fn seek(&mut self, us: u64) {
        self.charts.invalidate();
        self.charts.selection = None;
        self.charts.cursor = None;
        self.charts.pinned = None;
        self.captures.selected = None;
        self.anchor = us.min(self.recording.duration_us());
        self.started = None;
    }
    pub fn toggle(&mut self, now: Instant) {
        let playing = self.playing(now);
        self.seek(self.position(now));
        if !playing && self.recording.duration_us() > 0 {
            if self.looping && (self.anchor >= self.end || self.anchor < self.begin) {
                self.anchor = self.begin;
            } else if self.anchor == self.recording.duration_us() {
                self.anchor = 0;
            }
            self.started = Some(now);
        }
    }
    pub fn change_speed(&mut self, speed: f64, now: Instant) {
        let playing = self.playing(now);
        self.anchor = self.position(now);
        self.started = None;
        self.speed = speed;
        if playing {
            self.started = Some(now);
        }
    }
    pub fn step(&mut self, direction: Step, now: Instant) {
        let pos = self.position(now);
        if let Some(log) = self.recording.observer()
            && self.recording.streams().is_empty()
        {
            let pages = log.pages();
            let time = if matches!(direction, Step::Next) {
                pages
                    .get(pages.partition_point(|(t, _)| *t <= pos))
                    .map_or(self.recording.duration_us(), |p| p.0)
            } else {
                pages[..pages.partition_point(|(t, _)| *t < pos)]
                    .last()
                    .map_or(0, |p| p.0)
            };
            self.seek(time);
            return;
        }
        let all = self.recording.seek(0);
        let us = if matches!(direction, Step::Next) {
            self.recording
                .seek(pos.saturating_add(1))
                .first()
                .map_or(self.recording.duration_us(), |e| e.elapsed_us)
        } else {
            all[..all.partition_point(|e| e.elapsed_us < pos)]
                .last()
                .map_or(0, |e| e.elapsed_us)
        };
        self.seek(us);
    }

    pub fn window(&self, clock: ClockSource, pos: u64) -> (Window, Option<u64>) {
        self.index.window(clock, pos, self.span)
    }

    /// Find a state change beyond the visible window.
    pub fn find_change(&self, i: usize, from: u64, forward: bool) -> Search {
        let track = &self.tracks[i];
        let all = self.recording.seek(0);
        let indices = &self.by_stream[track.stream];
        let at = |i: usize| all[indices[i]].observation.time_us();
        // Overlap one observation. A change needs its preceding sample.
        let (start, end) = if forward {
            let next = indices.partition_point(|&i| all[i].observation.time_us() <= from);
            let end = (next + SEARCH).min(indices.len());
            (next.saturating_sub(1), end)
        } else {
            let end = indices.partition_point(|&i| all[i].observation.time_us() < from);
            (end.saturating_sub(SEARCH), end)
        };
        let data = project(&self.recording, &indices[start..end], &track.selection);
        if let Some(us) = Timeline::new(&data.events).change(from, forward) {
            Search::Found(us)
        } else if forward && end < indices.len() {
            Search::Partial(at(end - 1))
        } else if !forward && start > 0 {
            Search::Partial(at(start + 1))
        } else {
            Search::End
        }
    }

    /// Pause where the recorder received an observation at this source time.
    pub fn seek_source(&mut self, i: usize, us: u64) {
        let all = self.recording.seek(0);
        let indices = &self.by_stream[self.tracks[i].stream];
        let next = indices.partition_point(|&j| all[j].observation.time_us() < us);
        if let Some(&j) = indices.get(next).or(indices.last()) {
            self.seek(all[j].elapsed_us);
        }
    }

    pub fn calculation(&self, i: usize, pos: u64) -> crate::charts::Frame {
        let track = &self.tracks[i];
        let (window, _) = self.window(self.recording.streams()[track.stream].clock, pos);
        let all = self.recording.seek(0);
        let indices = &self.by_stream[track.stream];
        let start = indices.partition_point(|&j| all[j].observation.time_us() < window.start);
        let end = indices
            .partition_point(|&j| all[j].observation.time_us() <= window.at(1.))
            .min(start + LIMIT);
        // Keep a neighbour for cursor snapping when it fits. Earlier points
        // warm up nested windows and deltas on the worker after a seek.
        let stop = (end + 1).min(indices.len()).min(start + LIMIT);
        let first = stop.saturating_sub(LIMIT);
        crate::charts::Frame::Replay(Projection {
            domain: Domain {
                run: self.run,
                clock: self.recording.streams()[track.stream].clock,
            },
            recording: self.recording.clone(),
            by_stream: self.by_stream.clone(),
            stream: track.stream,
            selection: track.selection.clone(),
            range: first..stop,
            visible: start.saturating_sub(first + 1)..stop - first,
        })
    }
}

#[derive(Clone)]
pub struct Projection {
    pub domain: Domain,
    recording: Arc<Recording>,
    by_stream: Arc<[Vec<usize>]>,
    stream: usize,
    selection: Vec<Selector>,
    range: std::ops::Range<usize>,
    visible: std::ops::Range<usize>,
}

impl PartialEq for Projection {
    fn eq(&self, other: &Self) -> bool {
        self.domain == other.domain
            && self.stream == other.stream
            && self.selection == other.selection
            && self.range == other.range
            && self.visible == other.visible
    }
}

impl Projection {
    pub fn read(&self) -> (Snapshot, std::ops::Range<usize>) {
        let indices = &self.by_stream[self.stream];
        let all = self.recording.seek(0);
        let timestamp = |i: usize| all[indices[i]].observation.time_us();
        let mut data = project(
            &self.recording,
            &indices[self.range.clone()],
            &self.selection,
        );
        data.before_us = self.range.start.checked_sub(1).map(timestamp);
        data.end = if self.range.end < indices.len() {
            End::Next(timestamp(self.range.end))
        } else if let Some((code, message)) = &self.recording.streams()[self.stream].failure {
            End::Failed(format!("{code}: {message}").into())
        } else {
            End::Drained
        };
        (data, self.visible.clone())
    }
}
