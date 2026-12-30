//! Separate capture and playback lifetimes from live display readers.
use crate::derived::{Domain, End, Run};
use crate::disk;
use crate::job::{self, Worker};
use crate::shell::{self, FileDialog};
use crate::{
    Desk, Session, SessionId, Tab, Workspace,
    charts::{Charts, SignalId, Source},
    model::Row,
    plot::Window,
    reader::LIMIT,
    session::Remote,
    states::Timeline,
};
use rxui::{Cx, Task};
use std::{
    future::Future,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
use verlet_client::{RecordingJob, RecordingState};
use verlet_core::{ClockSource, Selector, WatchOptions};
use verlet_recording::{Capture, Recording, Request, Stats, has_checkpoint, salvage};
use verlet_ui::tasks::{Lanes, Panel};
pub use verlet_ui::tracks::Track;
use verlet_ui::{
    Snapshot,
    tracks::{Tracks, project},
};
use web_time::{Duration, Instant};

pub struct Job {
    pub session: SessionId,
    pub path: PathBuf,
    pub started: Arc<std::sync::OnceLock<Instant>>,
    /// What the file holds. The recorder fixes this at the start.
    /// `None` for a recording that an earlier view started.
    captured: Option<Vec<Captured>>,
    pub progress: Arc<Progress>,
    /// The tab that started the capture.
    token: Arc<()>,
    stop: Arc<AtomicBool>,
    worker: Option<Worker<Result<Stats, Failure>>>,
}

/// One stream of a running capture.
struct Captured {
    id: verlet_core::CapabilityId,
    selection: Vec<Selector>,
    rate_hz: u32,
    binding: verlet_core::BindingId,
    clock: ClockSource,
    path: String,
}

impl Captured {
    fn new(work: &Workspace, row: &Row) -> Self {
        let node = &work.nodes[row.node];
        let signal = node.signal.as_ref().expect("watch has a signal");
        Self {
            id: signal.id.clone(),
            selection: signal.selection.clone(),
            rate_hz: row.options.rate_hz,
            binding: row.binding.clone(),
            clock: row.clock,
            path: node.path.clone(),
        }
    }

    fn names(&self, work: &Workspace, row: &Row) -> bool {
        work.nodes[row.node]
            .signal
            .as_ref()
            .is_some_and(|s| s.id == self.id && s.selection == self.selection)
    }

    fn matches(&self, work: &Workspace, row: &Row) -> bool {
        self.names(work, row)
            && self.rate_hz == row.options.rate_hz
            && self.binding == row.binding
            && self.clock == row.clock
    }
}

/// How the watches of a tab differ from the file that is being written.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Changes {
    /// Running watches that the file does not hold.
    pub missing: Vec<String>,
    /// Watches with another rate or source than the file records.
    pub changed: Vec<String>,
    /// Streams that the file still records without a running watch.
    pub extra: Vec<String>,
}

#[derive(Default)]
pub struct Progress {
    pub samples: AtomicU64,
    pub missing: AtomicU64,
}

/// Why a capture ended without a complete file.
#[derive(Debug)]
pub enum Failure {
    /// Another writer created the file first. It is unchanged.
    Taken,
    Partial(String),
    Other(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Taken => TAKEN,
            Self::Other(e) | Self::Partial(e) => e,
        })
    }
}

impl From<String> for Failure {
    fn from(e: String) -> Self {
        Self::Other(e)
    }
}

impl From<verlet_recording::Error> for Failure {
    fn from(e: verlet_recording::Error) -> Self {
        match e {
            verlet_recording::Error::Io(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                Self::Taken
            }
            e @ (verlet_recording::Error::Limit | verlet_recording::Error::Live(_)) => {
                Self::Partial(e.to_string())
            }
            e => Self::Other(e.to_string()),
        }
    }
}

/// Wait for a recording of the service. `progress` returns whether to stop.
async fn follow(
    remote: &Remote,
    mut job: RecordingJob,
    mut progress: impl FnMut(Stats) -> bool,
) -> Result<Stats, Failure> {
    loop {
        match job.state {
            RecordingState::Complete => return Ok(job.stats),
            RecordingState::Failed(e) => {
                if e.code() == "recording_limit" {
                    return Err(Failure::Partial(e.to_string()));
                }
                return Err(e.to_string().into());
            }
            RecordingState::Running => {}
        }
        job::sleep(Duration::from_millis(100)).await;
        let result = if progress(job.stats) {
            remote.handle.stop_recording_async(job.id).await
        } else {
            remote.handle.recording_async(job.id).await
        };
        match result {
            Ok(status) => job = status,
            // A full request queue leaves the writer running.
            Err(e) if e.code() == "busy" => continue,
            Err(e) => return Err(e.to_string().into()),
        }
    }
}

impl Job {
    pub fn start(tab: &Tab, path: PathBuf) -> Result<Self, String> {
        let firmware = tab.work.session.firmware_identity();
        let captured = tab
            .work
            .rows
            .iter()
            .filter(|r| r.running())
            .map(|r| Captured::new(&tab.work, r))
            .collect();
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
        Self::run(tab, path, Some(captured), |progress| async move {
            match session {
                Session::Local(session) => Capture::subscribe(&session, requests)
                    .and_then(|c| c.write_with_progress(dest, None, progress))
                    .map_err(Failure::from),
                Session::Service(remote) => {
                    let handle = &remote.handle;
                    // In an editor the file goes on without its view.
                    let job = if cfg!(target_family = "wasm") {
                        handle.start_recording_async(dest, requests, None).await
                    } else {
                        handle.record_connected_async(dest, requests).await
                    };
                    follow(&remote, job.map_err(|e| e.to_string())?, progress).await
                }
            }
        })
    }

    /// Show a recording of the service that an earlier view started.
    pub(crate) fn adopt(tab: &Tab, remote: Arc<Remote>, job: RecordingJob) -> Result<Self, String> {
        let path = PathBuf::from(&job.file);
        Self::run(tab, path, None, |progress| async move {
            follow(&remote, job, progress).await
        })
    }

    fn run<F>(
        tab: &Tab,
        path: PathBuf,
        captured: Option<Vec<Captured>>,
        write: impl FnOnce(Box<dyn FnMut(Stats) -> bool + Send>) -> F,
    ) -> Result<Self, String>
    where
        F: Future<Output = Result<Stats, Failure>> + Send + 'static,
    {
        let stop = Arc::new(AtomicBool::new(false));
        let started = Arc::new(std::sync::OnceLock::new());
        let counts = Arc::new(Progress::default());
        let (flag, ready, written) = (stop.clone(), started.clone(), counts.clone());
        let progress = Box::new(move |stats: Stats| {
            ready.get_or_init(Instant::now);
            written.samples.store(stats.samples, Ordering::Relaxed);
            written.missing.store(stats.missing, Ordering::Relaxed);
            flag.load(Ordering::Acquire)
        });
        let worker = Worker::start("verlet-capture", write(progress))?;
        Ok(Self {
            session: tab.work.id,
            path,
            captured,
            started,
            progress: counts,
            token: tab.work.charts.document.token.clone(),
            stop,
            worker: Some(worker),
        })
    }

    /// Whether an earlier view started it. When and with what is unknown.
    pub fn adopted(&self) -> bool {
        self.captured.is_none()
    }

    /// The recorded signals, in the order of the file.
    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.captured.iter().flatten().map(|c| c.path.as_str())
    }

    /// Whether the file holds this row at its present rate and source.
    pub fn holds(&self, work: &Workspace, row: &Row) -> bool {
        self.session == work.id && self.captured.iter().flatten().any(|c| c.matches(work, row))
    }

    pub fn changes(&self, work: &Workspace) -> Changes {
        let mut changes = Changes::default();
        let Some(captured) = self.captured.as_ref().filter(|_| self.session == work.id) else {
            return changes;
        };
        let running = || work.rows.iter().filter(|r| r.running());
        for row in running().filter(|r| !self.holds(work, r)) {
            let path = work.nodes[row.node].path.clone();
            if captured.iter().any(|c| c.names(work, row)) {
                changes.changed.push(path);
            } else {
                changes.missing.push(path);
            }
        }
        for stream in captured {
            if !running().any(|r| stream.names(work, r)) {
                changes.extra.push(stream.path.clone());
            }
        }
        changes
    }

    #[cfg(test)]
    pub fn wait_for_samples(&self, target: u64) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let samples = self.progress.samples.load(Ordering::Relaxed);
            if samples >= target {
                return;
            }
            assert!(
                !self.finished() && Instant::now() < deadline,
                "recorder wrote {samples} of {target} samples"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }
    pub fn stopping(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }
    fn finished(&self) -> bool {
        self.worker.as_ref().is_none_or(Worker::finished)
    }
    pub fn join(&mut self) -> Result<Stats, Failure> {
        self.worker
            .take()
            .expect("one join per capture")
            .join()
            .ok_or_else(|| Failure::Other("Recorder panicked".into()))?
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        self.stop();
        // Also finish the MCAP footer when the application exits.
        if self.worker.is_some() {
            let _ = self.join();
        }
    }
}

#[derive(Default)]
pub struct Media {
    pub job: Option<Job>,
    pub quit_after_save: bool,
    pub interrupted: Option<(String, PathBuf)>,
    pub monitor: Option<Task>,
    pub save_dialog: Option<shell::DialogTask>,
    pub files: Vec<Playback>,
    pub selected: Option<usize>,
    pub saved: Option<String>,
    /// The file behind `saved`.
    pub recorded: Option<PathBuf>,
    /// The last file recorded or suggested, so that two captures within one
    /// second still get two names.
    suggested: Option<String>,
}

/// What a recording that would replace a file says before the dialog reopens.
pub const TAKEN: &str = "That file exists. Choose another name.";

/// `target-20261223-204700Z.mcap`. The time is UTC.
fn stamp(target: &str, unix: u64) -> String {
    let days = unix / 86_400;
    // Days to a civil date, with years that start in March.
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let month = (5 * doy + 2) / 153;
    let day = doy - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    let seconds = unix % 86_400;
    let target: String = target
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || "-_.".contains(c) {
                c
            } else {
                '-'
            }
        })
        .collect();
    format!(
        "{target}-{year:04}{month:02}{day:02}-{:02}{:02}{:02}Z",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

impl Media {
    /// A new name for each capture. `taken` skips names in the folder that the
    /// user chose before.
    fn suggest(&mut self, target: &str, unix: u64, taken: impl Fn(&str) -> bool) -> String {
        let base = stamp(target, unix);
        let mut name = format!("{base}.mcap");
        let mut n = 2;
        while self.suggested.as_ref() == Some(&name) || taken(&name) {
            name = format!("{base}-{n}.mcap");
            n += 1;
        }
        self.suggested = Some(name.clone());
        name
    }
}

impl Desk {
    /// Asks where to record the running watches of this tab.
    pub fn record(&mut self, cx: &mut Cx<'_, Self>) {
        let name = self.suggest_recording(None);
        self.save_dialog(&name, None, cx);
    }

    pub fn suggest_recording(&mut self, folder: Option<&Path>) -> String {
        let target = self.active().work.session.target().id.to_string();
        self.suggest_file(&target, folder)
    }

    /// A new file name that starts with `subject`.
    pub(crate) fn suggest_file(&mut self, subject: &str, folder: Option<&Path>) -> String {
        let now = web_time::SystemTime::now()
            .duration_since(web_time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        self.media.suggest(subject, now, |name| {
            folder.is_some_and(|folder| crate::disk::exists(&folder.join(name)))
        })
    }

    /// A recording never replaces a file. Offers a free name in the same
    /// folder instead.
    fn retry_recording(&mut self, token: &Arc<()>, path: &Path, cx: &mut Cx<'_, Self>) {
        let here = |t: &Tab| Arc::ptr_eq(&t.work.charts.document.token, token);
        if self.board_is_live() && self.tabs.get(self.current).is_some_and(here) {
            let name = self.suggest_recording(path.parent());
            self.save_dialog(&name, path.parent(), cx);
        }
        // The dialog clears the error of the attempt before it.
        self.error = Some(TAKEN.into());
    }

    pub(crate) fn board_is_live(&self) -> bool {
        matches!(self.board(), Some(crate::workspace::Active::Live(_)))
    }

    pub fn save_dialog(&mut self, name: &str, folder: Option<&Path>, cx: &mut Cx<'_, Self>) {
        let token = self.active().work.charts.document.token.clone();
        self.error = None;
        let mut dialog = FileDialog::new()
            .title("Record active watches")
            .filter("MCAP", ["mcap"])
            .file_name(name.to_owned());
        if let Some(folder) = folder {
            dialog = dialog.folder(folder);
        }
        // Keep shared commands from changing the recording inputs while the
        // user is choosing the destination.
        match shell::save_file(cx, dialog, move |app, result, cx| {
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

    pub fn start_capture(&mut self, token: Arc<()>, mut path: PathBuf, cx: &mut Cx<'_, Self>) {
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
        if crate::disk::exists(&path) {
            self.retry_recording(&token, &path, cx);
            return;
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

    /// Show the recordings that still run in the session of this tab.
    pub(crate) fn follow_recording(&mut self, cx: &mut Cx<'_, Self>) {
        let work = &self.active().work;
        let (Session::Service(remote), sid) = (work.session.clone(), work.id) else {
            return;
        };
        let handle = remote.handle.clone();
        job::request(
            cx,
            async move { handle.recordings_async().await },
            move |app, result, cx| {
                // An older service has no recordings to show.
                let jobs = result.ok().and_then(Result::ok).unwrap_or_default();
                if app.adopt_recordings(sid, remote, jobs) {
                    app.monitor(cx);
                }
            },
        )
        .detach();
    }

    /// Continue one signal recording and one CAN recording. Returns whether
    /// the signal recording needs a monitor.
    pub(crate) fn adopt_recordings(
        &mut self,
        sid: SessionId,
        remote: Arc<Remote>,
        jobs: Vec<RecordingJob>,
    ) -> bool {
        let wake = self.inspect_wake.clone();
        let live = |t: &&mut Tab| t.work.id == sid && t.connected;
        let Some(tab) = self.tabs.iter_mut().find(live) else {
            return false;
        };
        let running = |j: &RecordingJob| j.state == RecordingState::Running;
        let (can, signals): (Vec<_>, Vec<_>) = jobs
            .into_iter()
            .filter(running)
            .partition(|j| j.observer.is_some());
        if let Some(job) = can.into_iter().next() {
            tab.can.adopt(Session::Service(remote.clone()), job, wake);
        }
        let (None, Some(job)) = (&self.media.job, signals.into_iter().next()) else {
            return false;
        };
        match Job::adopt(tab, remote, job) {
            Ok(job) => self.media.job = Some(job),
            Err(e) => {
                self.error = Some(e);
                return false;
            }
        }
        true
    }

    fn monitor(&mut self, cx: &mut Cx<'_, Self>) {
        self.media.monitor = Some(cx.after(Duration::from_millis(100), |app, cx| {
            cx.notify();
            if app.media.job.as_ref().is_some_and(Job::finished) {
                let mut job = app.media.job.take().expect("completed job");
                let quit = std::mem::take(&mut app.media.quit_after_save);
                match job.join() {
                    Ok(s) => {
                        app.prefs
                            .record(&job.path, crate::preferences::Kind::Recording);
                        app.media.recorded = Some(job.path.clone());
                        app.media.saved = Some(format!(
                            "Saved {}   ·   {} samples   ·   {} missing",
                            job.path.display(),
                            s.samples,
                            s.missing
                        ));
                        if quit && let Err(e) = shell::request_quit(cx) {
                            app.error = Some(format!("Recording saved. Quit again to exit. {e}"));
                        }
                    }
                    Err(Failure::Taken) => app.retry_recording(&job.token, &job.path, cx),
                    Err(Failure::Partial(e)) if job.started.get().is_some() => {
                        app.prefs
                            .record(&job.path, crate::preferences::Kind::Recording);
                        app.media.saved =
                            Some(format!("Partial recording · {}", job.path.display()));
                        app.media.recorded = Some(job.path.clone());
                        app.error = Some(format!(
                            "Recording stopped. {e}. Dismiss to open the saved portion."
                        ));
                    }
                    Err(e) => {
                        let path = job.path.display();
                        app.error = Some(if job.started.get().is_some() {
                            format!("Recording stopped. {e}. Check {path} before using it.")
                        } else {
                            format!("Could not start recording to {path}. {e}")
                        });
                    }
                }
                app.media.monitor = None;
            } else if app.media.job.is_some() {
                app.monitor(cx);
            }
        }));
    }

    pub fn load_recording(&mut self, path: PathBuf, cx: &mut Cx<'_, Self>) {
        self.load_replay_layout(path, None, cx)
    }

    pub(crate) fn load_replay_layout(
        &mut self,
        path: PathBuf,
        layout: Option<crate::workspace::Layout>,
        cx: &mut Cx<'_, Self>,
    ) {
        if self.opening.is_some() {
            return;
        }
        self.error = None;
        self.media.interrupted = None;
        self.opening = Some(cx.spawn_blocking(
            move || {
                Playback::decode(&path).map_err(|e| {
                    (
                        e,
                        disk::open(&path).is_ok_and(has_checkpoint).then_some(path),
                    )
                })
            },
            move |app, result, cx| {
                cx.notify();
                app.opening = None;
                let file = result
                    .map_err(|e| (e.to_string(), None))
                    .and_then(|r| r)
                    .and_then(|d| d.finish().map_err(|e| (e, None)));
                match file {
                    Ok(mut file) => {
                        if let Some(layout) = layout
                            && let Err(e) = layout.apply_replay(&mut file, app)
                        {
                            app.error = Some(format!(
                                "Opened the recording without its previous layout. {e}"
                            ));
                        }
                        app.enter_tab();
                        app.prefs
                            .record(&file.path, crate::preferences::Kind::Recording);
                        app.analysis = None;
                        app.dashboard.offline = None;
                        app.media.selected = Some(app.media.files.len());
                        app.media.files.push(file);
                    }
                    Err((_, Some(path))) => {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        let message = format!(
                            "{name} was interrupted. \
                             Try saving the complete watch samples to a new file."
                        );
                        app.media.interrupted = Some((message.clone(), path));
                        app.error = Some(message);
                    }
                    Err((e, None)) => app.error = Some(e),
                }
            },
        ));
    }

    pub fn recover_recording(&mut self, cx: &mut Cx<'_, Self>) {
        let Some((_, source)) = self.media.interrupted.clone() else {
            return;
        };
        let name = format!(
            "{}-recovered.mcap",
            source.file_stem().unwrap_or_default().to_string_lossy()
        );
        let dialog = FileDialog::new()
            .title("Recover watch recording")
            .filter("MCAP", ["mcap"])
            .file_name(name);
        match shell::save_file(cx, dialog, move |app, result, cx| {
            app.media.save_dialog = None;
            let mut destination = match result {
                Ok(Some(path)) => path,
                Ok(None) => return,
                Err(e) => {
                    app.error = Some(e.to_string());
                    return;
                }
            };
            if destination.extension().is_none() {
                destination.set_extension("mcap");
            }
            app.error = None;
            app.media.interrupted = None;
            app.opening = Some(cx.spawn_blocking(
                move || {
                    recover(&source, &destination)
                        .map(|()| destination)
                        .map_err(|e| e.to_string())
                },
                |desk, result, cx| {
                    cx.notify();
                    desk.opening = None;
                    match result.map_err(|e| e.to_string()).and_then(|r| r) {
                        Ok(path) => desk.load_recording(path, cx),
                        Err(e) => desk.error = Some(format!("Could not recover a copy. {e}")),
                    }
                },
            ));
        }) {
            Ok(t) => self.media.save_dialog = Some(t),
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    pub fn playback(&mut self) -> &mut Playback {
        &mut self.media.files[self
            .media
            .selected
            .expect("replay controls belong to a file")]
    }
}

/// Save the complete part of an interrupted recording as a new file.
fn recover(source: &Path, destination: &Path) -> Result<(), verlet_recording::Error> {
    let (bytes, _) = salvage(disk::open(source)?)?;
    let folder = destination.parent().unwrap_or(Path::new("."));
    let staged = disk::stage(folder, &bytes)?;
    staged.sync()?;
    Ok(staged.create(destination)?)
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
    pub(crate) frame: rxui::Value<u64>,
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
    pub(crate) selected: Option<usize>,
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
    struct Reader(crate::disk::File, Sha256);
    impl Read for Reader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.0.read(buf)?;
            self.1.update(&buf[..n]);
            Ok(n)
        }
    }
    let file = crate::disk::open(path).map_err(|e| e.to_string())?;
    let mut reader = Reader(file, Sha256::new());
    // A file can hold watch streams, a task trace or both.
    let recording = Recording::any_from_reader(BufReader::new(&mut reader))
        .map_err(|e| format!("Cannot play {}. {e}", path.display()))?;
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

/// Worker output excludes reactive controls, which belong to the UI thread.
pub(crate) struct Decoded {
    path: PathBuf,
    run: Run,
    index: Tracks,
    sha256: String,
    lanes: Option<Arc<Lanes>>,
}
impl Decoded {
    pub(crate) fn finish(self) -> Result<Playback, String> {
        Playback::from_tracks(&self.path, self.run, self.index, self.sha256, self.lanes)
    }
}
impl Playback {
    pub fn open(path: &Path) -> Result<Self, String> {
        Self::decode(path)?.finish()
    }
    pub(crate) fn decode(path: &Path) -> Result<Decoded, String> {
        let (recording, sha256) = decode(path)?;
        static NEXT_CAPTURE: AtomicU64 = AtomicU64::new(1);
        let run = Run::Recording(NEXT_CAPTURE.fetch_add(1, Ordering::Relaxed));
        // Reduce the trace here, off the window's thread.
        let lanes = recording.trace().map(|trace| Arc::new(Lanes::of(trace)));
        Ok(Decoded {
            path: path.to_owned(),
            run,
            index: Tracks::new(Arc::new(recording))?,
            sha256,
            lanes,
        })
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
            frame: rxui::Value::new(anchor),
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
        let mut dock = crate::docking::Panels::new(crate::docking::Mode::Replay);
        dock.set_tuning(playback.has_writes());
        playback.charts.document.dock = dock;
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

    /// The file holds parameter writes, or says that it missed some.
    pub fn has_writes(&self) -> bool {
        !self.recording.changes().is_empty()
    }

    /// Target time of the newest task event recorded by `pos`.
    pub fn task_time(&self, pos: u64) -> Option<u64> {
        verlet_ui::tasks::playhead(self.recording.trace()?, pos)
    }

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

    /// Shared recorder time of the current frame, including when Analysis is hidden.
    pub fn playhead(&self) -> u64 {
        self.frame.get()
    }

    pub(crate) fn sync_playhead(&self, now: Instant) {
        self.frame.set(self.position(now));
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
    /// Whether the published position still moves. A view that read the clock
    /// itself could change without a notification.
    pub(crate) fn shown_playing(&self) -> bool {
        self.started.is_some() && self.playhead() < self.recording.duration_us()
    }
    pub fn seek(&mut self, us: u64) {
        self.charts.invalidate();
        self.charts.selection = None;
        self.charts.cursor = None;
        self.charts.pinned = None;
        self.captures.selected = None;
        self.anchor = us.min(self.recording.duration_us());
        self.frame.set(self.anchor);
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
        self.sync_playhead(now);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_capture_gets_its_own_name() {
        // 2026-12-23 20:47:00 UTC, and the day before a leap March.
        assert_eq!(stamp("chassis", 1_798_058_820), "chassis-20261223-204700Z");
        assert_eq!(stamp("a/b c", 1_709_164_800), "a-b-c-20240229-000000Z");
        let mut media = Media::default();
        let first = media.suggest("sim", 0, |_| false);
        assert_eq!(first, "sim-19700101-000000Z.mcap");
        assert_eq!(
            media.suggest("sim", 0, |_| false),
            "sim-19700101-000000Z-2.mcap"
        );
        // The folder can hold names from another run of the app.
        let taken = |name: &str| !name.ends_with("-4.mcap");
        assert_eq!(
            media.suggest("sim", 0, taken),
            "sim-19700101-000000Z-4.mcap"
        );
    }

    #[test]
    fn a_recording_never_replaces_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run.mcap");
        std::fs::write(&path, "earlier run").unwrap();
        let mut desk = crate::tests::demo_desk();
        let outcome = Job::start(desk.active(), path.clone()).and_then(|mut job| {
            job.stop();
            job.join().map(|_| ()).map_err(|e| {
                assert!(matches!(e, Failure::Taken), "{e}");
                e.to_string()
            })
        });
        assert_eq!(outcome.unwrap_err(), TAKEN);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "earlier run");
        // The next offer is free in that folder.
        let name = desk.suggest_recording(Some(dir.path()));
        std::fs::write(dir.path().join(&name), "").unwrap();
        assert_ne!(desk.suggest_recording(Some(dir.path())), name);
    }
}
