//! The live task trace of a daemon session. A worker thread owns the trace
//! reader and the bounded record buffer. The window only swaps in the lanes
//! that the worker last reduced.
use crate::{
    Desk, Session,
    actions::{Actions, Control, Entry},
};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, Thread},
};
use verlet_recording::TraceRecord;
use verlet_ui::tasks::{Lanes, Live, Panel};
use web_time::{Duration, Instant};

/// Most records kept for the live timeline.
pub const LIMIT: usize = 200_000;
/// Wait this long after a read that returned nothing.
const IDLE: Duration = Duration::from_millis(20);
/// Reduce and publish new lanes at most this often.
const PUBLISH: Duration = Duration::from_millis(100);

/// One consumer of a target's task trace. Dropping it ends the capture.
pub trait Source: Send {
    /// One bounded batch in observation order. Empty when nothing is new.
    fn read(&mut self) -> Result<Vec<TraceRecord>, String>;
}

/// The daemon's single reader slot and the session whose readiness it
/// changes. Taking or releasing the slot updates the cached status at once,
/// so Start does not wait for the next health poll.
struct Lease {
    trace: Option<verlet_client::Trace>,
    session: Session,
}

impl Lease {
    fn open(session: Session) -> Result<Self, String> {
        let remote = session
            .remote()
            .ok_or("Task tracing needs the Verlet service")?;
        let trace = remote.handle.trace();
        if trace.is_err() {
            remote.refresh();
        }
        Ok(Self {
            trace: Some(trace.map_err(|e| describe(&e))?),
            session,
        })
    }
}

impl Source for Lease {
    fn read(&mut self) -> Result<Vec<TraceRecord>, String> {
        let trace = self.trace.as_mut().expect("held until drop");
        trace.read().map_err(|e| describe(&e))
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        // Release first. The status that follows then reports a free slot.
        self.trace = None;
        if let Some(remote) = self.session.remote() {
            remote.refresh();
        }
    }
}

/// What to tell the user about a daemon failure, with the next step.
fn describe(error: &verlet_client::Error) -> String {
    match error.code() {
        "busy" => format!("{error}. Stop the other task trace reader, then start again."),
        "disconnected" => format!("{error}. Reconnect the session, then start again."),
        "trace_unsupported" => format!(
            "{error}. Task tracing needs a serial link and firmware built with task profiling."
        ),
        _ => error.to_string(),
    }
}

#[derive(Default)]
struct State {
    /// Lanes reduced since the window last looked.
    lanes: Option<Arc<Lanes>>,
    records: u64,
    dropped: u64,
    /// Set once when the worker ends: by request, or with the failure.
    ended: Option<Result<(), String>>,
}

struct Shared {
    stop: AtomicBool,
    state: Mutex<State>,
}

/// What the worker produced since the last [`Capture::take`].
pub struct Update {
    pub lanes: Option<Arc<Lanes>>,
    pub records: u64,
    pub dropped: u64,
    pub ended: Option<Result<(), String>>,
}

/// A running worker. Dropping it stops the worker without waiting for a
/// read that is in flight.
pub struct Capture {
    shared: Arc<Shared>,
    worker: Thread,
}

impl Capture {
    /// Starts the worker. `open` runs there, so the window never waits for
    /// the daemon. `wake` runs after each change to what [`take`](Self::take)
    /// returns.
    pub fn start(
        open: impl FnOnce() -> Result<Box<dyn Source>, String> + Send + 'static,
        limit: usize,
        wake: impl Fn() + Send + 'static,
    ) -> Result<Self, String> {
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            state: Mutex::new(State::default()),
        });
        let state = shared.clone();
        let worker = thread::Builder::new()
            .name("verlet-tasks".into())
            .spawn(move || {
                let result = run(&state, open, limit, &wake);
                state.state.lock().unwrap().ended = Some(result);
                wake();
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            shared,
            worker: worker.thread().clone(),
        })
    }

    /// Asks the worker to end. It drops its source after the current read.
    pub fn stop(&self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.worker.unpark();
    }

    pub fn take(&self) -> Update {
        let mut state = self.shared.state.lock().unwrap();
        Update {
            lanes: state.lanes.take(),
            records: state.records,
            dropped: state.dropped,
            ended: state.ended.clone(),
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run(
    shared: &Shared,
    open: impl FnOnce() -> Result<Box<dyn Source>, String>,
    limit: usize,
    wake: &impl Fn(),
) -> Result<(), String> {
    let mut source = open()?;
    let mut live = Live::new(limit);
    let mut total = 0;
    let mut dirty = false;
    let mut published: Option<Instant> = None;
    let publish = |live: &Live, total: u64| {
        let lanes = Arc::new(Lanes::new(&live.timeline()));
        let mut state = shared.state.lock().unwrap();
        state.lanes = Some(lanes);
        state.records = total;
        state.dropped = live.dropped();
        drop(state);
        wake();
    };
    while !shared.stop.load(Ordering::Relaxed) {
        // A failed read can have consumed events. Keep what arrived and end.
        let batch = match source.read() {
            Ok(batch) => batch,
            Err(error) => {
                if dirty {
                    publish(&live, total);
                }
                return Err(error);
            }
        };
        let idle = batch.is_empty();
        if !idle {
            total += batch.len() as u64;
            live.push(batch);
            dirty = true;
        }
        if dirty && published.is_none_or(|at| at.elapsed() >= PUBLISH) {
            publish(&live, total);
            published = Some(Instant::now());
            dirty = false;
        }
        if idle {
            thread::park_timeout(IDLE);
        }
    }
    if dirty {
        publish(&live, total);
    }
    Ok(())
}

/// The task timeline of one live tab.
#[derive(Default)]
pub struct Trace {
    pub panel: Panel,
    pub capture: Option<Capture>,
    /// Records received since the last start.
    pub records: u64,
    /// Records that left the bounded buffer.
    pub dropped: u64,
    pub error: Option<String>,
}

impl Trace {
    pub fn running(&self) -> bool {
        self.capture.is_some()
    }

    /// Moves the worker's results into the panel. True if anything changed.
    pub fn sync(&mut self) -> bool {
        let Some(capture) = &self.capture else {
            return false;
        };
        let update = capture.take();
        let mut changed = self.records != update.records || self.dropped != update.dropped;
        (self.records, self.dropped) = (update.records, update.dropped);
        if let Some(lanes) = update.lanes {
            self.panel.feed(lanes);
            changed = true;
        }
        if let Some(result) = update.ended {
            // The lanes stay on display after the capture ends.
            self.capture = None;
            self.error = result.err();
            changed = true;
        }
        changed
    }

    /// Starts over with an empty timeline.
    pub fn start(
        &mut self,
        open: impl FnOnce() -> Result<Box<dyn Source>, String> + Send + 'static,
        limit: usize,
        wake: impl Fn() + Send + 'static,
    ) {
        self.panel.clear();
        (self.records, self.dropped) = (0, 0);
        self.capture = None;
        match Capture::start(open, limit, wake) {
            Ok(capture) => {
                self.capture = Some(capture);
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
    }

    pub fn stop(&mut self) {
        if let Some(capture) = &self.capture {
            capture.stop();
        }
    }
}

/// Whether this desktop can read the session's task trace. The owner must
/// offer the action, and the desktop reads a trace through the daemon only.
pub fn available(session: &Session, actions: &Actions) -> bool {
    session.remote().is_some() && actions.has(Entry::Tasks)
}

impl Desk {
    /// The timeline that the selected tab shows, for the panel's listeners.
    pub fn task_panel(&mut self) -> Option<&mut Panel> {
        if self.dashboard.offline.is_some() {
            return None;
        }
        match self.media.selected {
            Some(i) => self
                .media
                .files
                .get_mut(i)?
                .tasks
                .as_mut()
                .map(|t| &mut t.panel),
            None => self
                .tabs
                .get_mut(self.current)?
                .tasks
                .as_mut()
                .map(|t| &mut t.panel),
        }
    }

    /// Opens the timeline of the selected live tab, or closes it and ends
    /// its capture.
    pub fn toggle_tasks(&mut self) {
        let Some(tab) = self.tabs.get_mut(self.current) else {
            return;
        };
        tab.tasks = match tab.tasks.take() {
            Some(_) => None,
            None => Some(Trace::default()),
        };
    }

    /// Starts reading the task trace of the selected tab's daemon session.
    pub fn start_tasks(&mut self) {
        let wake = self.inspect_wake.clone();
        let Some(tab) = self.tabs.get_mut(self.current) else {
            return;
        };
        let control = tab.trace_control(&tab.work.session.actions());
        let session = tab.work.session.clone();
        let Some(trace) = tab.tasks.as_mut().filter(|_| session.remote().is_some()) else {
            return;
        };
        // The daemon checks again. This only spares a request that the
        // owner's last report already refuses.
        match control {
            Control::Start => {}
            Control::Stop => return,
            Control::Blocked(reason) => {
                trace.error = Some(reason);
                return;
            }
        }
        trace.start(
            move || Lease::open(session).map(|lease| Box::new(lease) as Box<dyn Source>),
            LIMIT,
            move || {
                if let Some(wake) = &wake {
                    wake();
                }
            },
        );
    }

    pub fn stop_tasks(&mut self) {
        if let Some(trace) = self
            .tabs
            .get_mut(self.current)
            .and_then(|t| t.tasks.as_mut())
        {
            trace.stop();
        }
    }

    /// Takes what every tab's worker produced. Background tabs keep
    /// capturing, as their watches do.
    pub fn sync_tasks(&mut self) -> bool {
        let mut changed = false;
        for trace in self.tabs.iter_mut().filter_map(|t| t.tasks.as_mut()) {
            changed |= trace.sync();
        }
        changed
    }
}

#[cfg(test)]
mod tests;
