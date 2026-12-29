//! One independent reader per open inspector. Paints and filters never poll a session.
#[cfg(not(feature = "native"))]
use crate::portable::ProbeSession;
use crate::{
    Desk, Session,
    job::{self, Worker},
};
use crate::{disk, shell};
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use verlet_client::{RecordingJob, RecordingState};
use verlet_core::can::{Batch, Event, Observer, Stats};
use verlet_recording::{ObserverLog, ObserverWriter};
use web_time::{Duration, Instant};

const WINDOW: usize = 1024;

#[derive(Default)]
pub struct Options {
    pub horizontal: rxui::ScrollHandle,
    pub filter: String,
    pub grouped: bool,
    /// Column widths that the user changed.
    pub widths: std::collections::HashMap<String, f32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Item {
    Event(Event),
    Expired(u64),
}

#[derive(Default, Clone)]
pub struct Window {
    pub stats: Option<Stats>,
    pub items: VecDeque<Item>,
}
impl Window {
    fn push(&mut self, page: &Batch) {
        self.stats = Some(page.stats);
        if page.missed > 0 {
            self.items.push_back(Item::Expired(page.missed));
        }
        self.items
            .extend(page.events.iter().copied().map(Item::Event));
        self.items.drain(..self.items.len().saturating_sub(WINDOW));
    }
    pub fn at(log: &ObserverLog, time: u64) -> Self {
        let (stats, pages) = log.recent(time);
        let mut items = VecDeque::new();
        for page in pages {
            for event in page.events.iter().rev().take(WINDOW - items.len()) {
                items.push_front(Item::Event(*event));
            }
            if page.missed > 0 && items.len() < WINDOW {
                items.push_front(Item::Expired(page.missed));
            }
            if items.len() == WINDOW {
                break;
            }
        }
        Self { stats, items }
    }
}

/// What a reader keeps beside its window.
pub(crate) enum Record {
    /// A new file. The service writes the file of its own session.
    New(PathBuf),
    /// A recording of the service that an earlier view started.
    Running(RecordingJob),
}

/// Check a recording of the service, or stop it and wait for its file.
/// `None` once it is complete.
async fn update(
    session: &Session,
    job: RecordingJob,
    stop: bool,
) -> Result<Option<RecordingJob>, String> {
    let handle = &session.remote().expect("the service records").handle;
    let job = loop {
        let result = if stop {
            handle.stop_recording_async(job.id).await
        } else {
            handle.recording_async(job.id).await
        };
        match result {
            // A full request queue leaves the writer running.
            Err(e) if e.code() == "busy" => job::sleep(Duration::from_millis(100)).await,
            result => break result.map_err(|e| e.to_string())?,
        }
    };
    match job.state {
        RecordingState::Running => Ok(Some(job)),
        RecordingState::Complete => Ok(None),
        RecordingState::Failed(e) => Err(e.to_string()),
    }
}

#[derive(Default)]
struct Reader {
    stop: AtomicBool,
    window: Mutex<Window>,
}
impl Reader {
    async fn run(
        &self,
        session: Session,
        source: Observer,
        record: Option<Record>,
        wake: &(impl Fn() + Sync),
    ) -> Result<(), String> {
        let create = |p: PathBuf| {
            let writer = ObserverWriter::new(disk::create(&p)?, &source)?;
            Ok((writer, p))
        };
        let (mut writer, mut job) = (None, None);
        match (record, &session) {
            (Some(Record::New(path)), Session::Local(_)) => {
                let file = create(path).map_err(|e: verlet_recording::Error| e.to_string())?;
                writer = Some(file);
            }
            (Some(Record::New(path)), Session::Service(s)) => {
                // In an editor the file goes on without its view.
                let started = if cfg!(target_family = "wasm") {
                    s.handle.start_can_recording_async(path, &source.id).await
                } else {
                    s.handle.record_can_connected_async(path, &source.id).await
                };
                job = Some(started.map_err(|e| e.to_string())?);
            }
            (Some(Record::Running(running)), _) => job = Some(running),
            (None, _) => {}
        }
        let mut checked = Instant::now();
        let mut cursor = None;
        let mut last = None::<Instant>;
        let result = async {
            while !self.stop.load(Ordering::Acquire) {
                let page = match &session {
                    Session::Local(s) => s
                        .read_can(&source.id, cursor, 256)
                        .map_err(|e| e.to_string())?,
                    Session::Service(s) => {
                        match s.handle.read_can_async(&source.id, cursor, 256).await {
                            Ok(page) => page,
                            Err(e) if e.code() == "busy" => {
                                job::sleep(Duration::from_millis(100)).await;
                                continue;
                            }
                            Err(e) => return Err(e.to_string()),
                        }
                    }
                };
                if let Some((w, _)) = &mut writer {
                    w.push(&page).map_err(|e| e.to_string())?;
                }
                cursor = Some(page.next());
                self.window.lock().unwrap().push(&page);
                if last.is_none_or(|t| t.elapsed() >= Duration::from_millis(40)) {
                    wake();
                    last = Some(Instant::now());
                }
                if checked.elapsed() >= Duration::from_millis(250)
                    && let Some(running) = job.take()
                {
                    job = update(&session, running, false).await?;
                    if job.is_none() {
                        // Another client stopped it.
                        break;
                    }
                    checked = Instant::now();
                }
                if !page.more {
                    let pause = if source.stores_frames() { 10 } else { 100 };
                    job::sleep(Duration::from_millis(pause)).await;
                }
            }
            Ok(())
        }
        .await;
        if let Some((w, path)) = writer {
            let output = w
                .finish(result.as_ref().err().map(String::as_str))
                .map_err(|e| e.to_string())?;
            disk::close(output, &path).map_err(|e| e.to_string())?;
        }
        if let Some(running) = job {
            let stopped = update(&session, running, true).await;
            return result.and(stopped.map(drop));
        }
        result
    }
}

struct Job {
    reader: Arc<Reader>,
    worker: Worker<Result<(), String>>,
    recording: bool,
}
#[derive(Default)]
pub struct Inspector {
    pub sources: Vec<Observer>,
    pub selected: usize,
    pub options: Options,
    pub scroll: rxui::ScrollHandle,
    pub window: Window,
    pub error: Option<String>,
    pub picker: Option<shell::DialogTask>,
    job: Option<Job>,
}
impl Inspector {
    pub fn new(session: &Session) -> Self {
        let observers = match session {
            Session::Local(s) => s.can(),
            Session::Service(s) => s.handle.can(),
        };
        let mut inspector = Self::default();
        if let Some(c) = observers {
            inspector.sources.extend_from_slice(c.observers());
        }
        inspector
    }
    pub fn running(&self) -> bool {
        self.job.is_some()
    }
    pub fn recording(&self) -> bool {
        self.job.as_ref().is_some_and(|j| j.recording)
    }
    pub fn stop(&self) {
        if let Some(j) = &self.job {
            j.reader.stop.store(true, Ordering::Release);
        }
    }
    pub fn select(&mut self, i: usize) {
        if !self.running() && self.picker.is_none() && i != self.selected && i < self.sources.len()
        {
            self.selected = i;
            self.error = None;
            self.window = Window::default();
            // Another source shows other IDs in the same columns.
            self.options = Options {
                widths: std::mem::take(&mut self.options.widths),
                ..Options::default()
            };
        }
    }
    pub(crate) fn start(
        &mut self,
        session: Session,
        record: Option<Record>,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
    ) {
        if self.running() {
            return;
        }
        let Some(o) = self.sources.get(self.selected).cloned() else {
            return;
        };
        let reader = Arc::new(Reader::default());
        let worker = reader.clone();
        let recording = record.is_some();
        let started = Worker::start("verlet-can", async move {
            let notify = || {
                if let Some(f) = &wake {
                    f()
                }
            };
            let result = worker.run(session, o, record, &notify).await;
            notify();
            result
        });
        match started {
            Ok(worker) => {
                self.error = None;
                self.window = Window::default();
                self.job = Some(Job {
                    reader,
                    worker,
                    recording,
                });
            }
            Err(e) => self.error = Some(e),
        }
    }
    /// Show a recording that still runs in the service.
    pub(crate) fn adopt(
        &mut self,
        session: Session,
        job: RecordingJob,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
    ) {
        let source = self
            .sources
            .iter()
            .position(|o| Some(&o.id) == job.observer.as_ref());
        if let Some(source) = source
            && !self.running()
        {
            self.select(source);
            self.start(session, Some(Record::Running(job)), wake);
        }
    }
    pub fn sync(&mut self, connected: bool) {
        if !connected {
            self.stop();
        }
        if let Some(j) = &self.job {
            self.window = j.reader.window.lock().unwrap().clone();
            if j.worker.finished() {
                let job = self.job.take().unwrap();
                self.error = job
                    .worker
                    .join()
                    .unwrap_or_else(|| Err("CAN worker stopped".into()))
                    .err();
            }
        }
    }
}
impl Drop for Inspector {
    fn drop(&mut self) {
        self.stop();
        if let Some(job) = self.job.take()
            && job.recording
        {
            // Let the writer seal the file before the app exits.
            let _ = job.worker.join();
        }
    }
}

impl Desk {
    pub fn toggle_can(&mut self) {
        let wake = self.inspect_wake.clone();
        let tab = self.active();
        if tab.can.running() {
            tab.can.stop();
        } else if tab.connected {
            tab.can.start(tab.work.session.clone(), None, wake);
        }
    }
    pub fn record_can(&mut self, cx: &mut rxui::Cx<'_, Self>) {
        let can = &self.active().can;
        let Some(source) = can.sources.get(can.selected) else {
            return;
        };
        let id = source.id.to_string();
        let name = self.suggest_file(&id, None);
        let tab = self.active();
        let view = tab.work.charts.document.view_id;
        let dialog = shell::FileDialog::new()
            .title("Record CAN history")
            .filter("MCAP", ["mcap"])
            .file_name(name);
        match shell::save_file(cx, dialog, move |app, result, _| {
            let Some(tab) = app
                .tabs
                .iter_mut()
                .find(|t| t.work.charts.document.view_id == view)
            else {
                return;
            };
            tab.can.picker = None;
            match result {
                Ok(Some(path)) if tab.connected => tab.can.start(
                    tab.work.session.clone(),
                    Some(Record::New(path)),
                    app.inspect_wake.clone(),
                ),
                Err(e) => tab.can.error = Some(e.to_string()),
                _ => {}
            }
        }) {
            Ok(t) => tab.can.picker = Some(t),
            Err(e) => tab.can.error = Some(e.to_string()),
        }
    }
}
