//! One fair consumer for the desktop. Core workers still own all acquisition.
use crate::acquire::Job;
use crate::{Session, session::Watch};
#[cfg(not(target_family = "wasm"))]
use std::thread;
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};
use verlet_core::{Error, Receive, WatchEvent, probe::Health};
use web_time::{Duration, Instant};

pub use crate::{HISTORY_LIMIT as LIMIT, HISTORY_US as WINDOW_US};

#[derive(Default)]
pub struct History {
    pub events: VecDeque<WatchEvent>,
    pub before_us: Option<u64>,
    pub total: u64,
    pub missing: u64,
    pub end: Option<Result<(), Error>>,
}

impl History {
    /// Reuse the full, unshared display window as it slides. Frozen views and
    /// calculations keep their immutable snapshot until they release it.
    pub fn publish(&self, display: &mut verlet_ui::Snapshot) {
        let added = self.total.saturating_sub(display.total);
        if added == 0 {
            return;
        }
        let len = self.events.len();
        if added < len as u64
            && display.events.len() == len
            && let Some(slice) = Arc::get_mut(&mut display.events)
        {
            let count = added as usize;
            slice.rotate_left(count);
            let tail = len - count;
            for (slot, event) in slice[tail..].iter_mut().zip(self.events.range(tail..)) {
                slot.clone_from(event);
            }
        } else {
            display.events = self.events.iter().cloned().collect();
        }
        display.before_us = self.before_us;
        display.total = self.total;
    }

    pub fn push(&mut self, event: WatchEvent) {
        let earliest = event.time_us().saturating_sub(WINDOW_US);
        while self.events.len() >= LIMIT
            || self.events.front().is_some_and(|e| e.time_us() < earliest)
        {
            self.before_us = self.events.pop_front().as_ref().map(WatchEvent::time_us);
        }
        if let WatchEvent::Gap { count, .. } = &event {
            self.missing = self.missing.saturating_add(*count);
        }
        self.events.push_back(event);
        self.total += 1;
    }
}

pub type Buffer = Arc<Mutex<History>>;

struct Reader {
    watch: Watch,
    // Each replacement gets a fresh buffer. Losing the last UI reference
    // cancels this reader without ever writing into the replacement.
    buffer: Weak<Mutex<History>>,
}

impl Reader {
    fn drain(&mut self, changed: &mut bool) -> bool {
        let Some(buffer) = self.buffer.upgrade() else {
            return false;
        };
        // Bound each turn, even if a producer keeps publishing during the drain.
        for _ in 0..64 {
            let result = self.watch.poll();
            if matches!(result, Ok(Receive::TimedOut)) {
                break;
            }
            *changed = true;
            let mut history = buffer.lock().expect("desktop history poisoned");
            match result {
                Ok(Receive::Event(event)) => history.push(event),
                Ok(Receive::Closed) | Err(_) => {
                    history.end = Some(result.map(|_| ()));
                    return false;
                }
                Ok(Receive::TimedOut) => unreachable!(),
            }
        }
        true
    }
}

enum Task {
    Read(Reader),
    Firmware(Session),
    HealthChanged,
    // The tab owns the job. Dropping it there cancels it here.
    Capture(Weak<Mutex<Job>>),
}

/// How long new samples may wait before the pump reads them.
const POLL: Duration = Duration::from_millis(8);

/// How often a browser build looks for new work. It has no thread to block.
#[cfg(target_family = "wasm")]
const IDLE: Duration = Duration::from_millis(50);

/// Health, and when it was last confirmed.
type Seen = (Health, Option<Instant>);

/// Reads every watch in turn and asks for a frame when something changed.
struct Loop<W> {
    tasks: mpsc::Receiver<Task>,
    wake: W,
    pending: Arc<AtomicBool>,
    control_changed: Arc<AtomicBool>,
    readers: Vec<Reader>,
    jobs: Vec<Weak<Mutex<Job>>>,
    firmware: Vec<(Session, Option<Seen>)>,
    check: Instant,
    changed: bool,
    last: Instant,
}

impl<W: Fn() -> bool> Loop<W> {
    /// Wait for the next turn on a thread of its own. `None` once the pump
    /// has been dropped.
    #[cfg(not(target_family = "wasm"))]
    fn wait(&self) -> Option<Option<Task>> {
        if self.idle() && self.firmware.is_empty() {
            return self.tasks.recv().ok().map(Some);
        }
        let wait = if self.idle() {
            self.check.saturating_duration_since(Instant::now())
        } else {
            POLL
        };
        match self.tasks.recv_timeout(wait) {
            Ok(task) => Some(Some(task)),
            Err(mpsc::RecvTimeoutError::Timeout) => Some(None),
            Err(mpsc::RecvTimeoutError::Disconnected) => None,
        }
    }

    fn idle(&self) -> bool {
        self.readers.is_empty() && self.jobs.is_empty() && !self.changed
    }

    /// One turn. False once the window has gone.
    fn step(&mut self, first: Option<Task>) -> bool {
        for task in first.into_iter().chain(self.tasks.try_iter()) {
            match task {
                Task::Read(reader) => self.readers.push(reader),
                Task::Capture(job) => self.jobs.push(job),
                Task::HealthChanged => {
                    self.control_changed.store(true, Ordering::Release);
                    self.changed = true;
                }
                Task::Firmware(session) => self.firmware.push((session, None)),
            }
        }
        let changed = &mut self.changed;
        // Read only the owner's cached status, even when the tab has no watches.
        if !self.firmware.is_empty() && Instant::now() >= self.check {
            self.check = Instant::now() + Duration::from_millis(100);
            self.firmware.retain_mut(|(session, previous)| {
                let Some(status) = session.firmware_status() else {
                    return false;
                };
                let current = (status.health, status.last_confirmed);
                if previous.replace(current) != Some(current) {
                    self.control_changed.store(true, Ordering::Release);
                    *changed = true;
                }
                matches!(status.health, Health::Matched | Health::Unavailable)
            });
        }
        // A capture reads the histories after every reader has drained. Keep
        // each one alive until then, so a stream that ends in this pass still
        // hands over its last events.
        let held: Vec<_> = self
            .readers
            .iter()
            .filter(|_| !self.jobs.is_empty())
            .filter_map(|r| r.buffer.upgrade())
            .collect();
        self.readers.retain_mut(|r| r.drain(changed));
        self.jobs.retain(|job| {
            job.upgrade().is_some_and(|job| {
                let mut job = job.lock().expect("trigger job poisoned");
                if job.advance() {
                    // Armed, collecting and complete have different controls.
                    self.control_changed.store(true, Ordering::Release);
                    *changed = true;
                }
                !job.finished()
            })
        });
        drop(held);
        if *changed && self.last.elapsed() >= Duration::from_millis(16) {
            if !self.pending.swap(true, Ordering::AcqRel) && !(self.wake)() {
                return false;
            }
            self.changed = false;
            self.last = Instant::now();
        }
        true
    }
}

pub struct Pump {
    sender: Option<Arc<mpsc::Sender<Task>>>,
    pending: Arc<AtomicBool>,
    control_changed: Arc<AtomicBool>,
    #[cfg(not(target_family = "wasm"))]
    worker: Option<thread::JoinHandle<()>>,
}

impl Pump {
    pub fn new(wake: impl Fn() -> bool + Send + 'static) -> std::io::Result<Self> {
        let (tx, tasks) = mpsc::channel::<Task>();
        let pending = Arc::new(AtomicBool::new(false));
        let control_changed = Arc::new(AtomicBool::new(false));
        let mut turns = Loop {
            control_changed: control_changed.clone(),
            tasks,
            wake,
            pending: pending.clone(),
            readers: Vec::new(),
            jobs: Vec::new(),
            firmware: Vec::new(),
            check: Instant::now(),
            changed: false,
            last: Instant::now(),
        };
        #[cfg(not(target_family = "wasm"))]
        let worker = thread::Builder::new()
            .name("verlet-display".into())
            .spawn(move || {
                while let Some(first) = turns.wait() {
                    if !turns.step(first) {
                        break;
                    }
                }
            })?;
        // A browser build takes its turns between the page's events.
        #[cfg(target_family = "wasm")]
        wasm_bindgen_futures::spawn_local(async move {
            loop {
                let first = match turns.tasks.try_recv() {
                    Ok(task) => Some(task),
                    Err(mpsc::TryRecvError::Empty) => None,
                    Err(mpsc::TryRecvError::Disconnected) => return,
                };
                if !turns.step(first) {
                    return;
                }
                let idle = turns.idle();
                crate::job::sleep(if idle { IDLE } else { POLL }).await;
            }
        });
        Ok(Self {
            sender: Some(Arc::new(tx)),
            control_changed,
            pending,
            #[cfg(not(target_family = "wasm"))]
            worker: Some(worker),
        })
    }

    pub fn track_firmware(&self, session: &Session) -> Result<(), String> {
        if let Session::Service(remote) = session {
            let tx = Arc::downgrade(self.sender.as_ref().expect("live pump"));
            return remote.monitor(move || {
                tx.upgrade()
                    .is_some_and(|tx| tx.send(Task::HealthChanged).is_ok())
            });
        }
        if session.firmware_status().is_some() {
            self.send(Task::Firmware(session.clone()))?;
        }
        Ok(())
    }

    pub fn subscribe(&self, watch: impl Into<Watch>) -> Result<Buffer, String> {
        let buffer = Buffer::default();
        let reader = Reader {
            watch: watch.into(),
            buffer: Arc::downgrade(&buffer),
        };
        self.send(Task::Read(reader))?;
        Ok(buffer)
    }

    /// Advance this job after each pass over the readers, until it finishes
    /// or its owner drops it. A job reads histories. It never adds a reader.
    pub fn capture(&self, job: &Arc<Mutex<Job>>) -> Result<(), String> {
        self.send(Task::Capture(Arc::downgrade(job)))
    }

    fn send(&self, task: Task) -> Result<(), String> {
        self.sender
            .as_ref()
            .expect("live display sender")
            .send(task)
            .map_err(|_| "Display reader stopped".to_string())
    }

    /// A second producer may share or race with a queued sample wake. Mark it
    /// before posting, so a coalesced delivery still refreshes plain state.
    pub fn worker_wake(
        &self,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Arc<dyn Fn() + Send + Sync> {
        let changed = self.control_changed.clone();
        Arc::new(move || {
            changed.store(true, Ordering::Release);
            wake();
        })
    }

    pub fn take_control_change(&self) -> bool {
        self.control_changed.swap(false, Ordering::AcqRel)
    }

    pub fn pending(&self) -> bool {
        self.pending.load(Ordering::Acquire)
    }

    pub fn acknowledge(&self) -> bool {
        self.pending.swap(false, Ordering::AcqRel)
    }
}

impl Drop for Pump {
    fn drop(&mut self) {
        self.sender.take();
        #[cfg(not(target_family = "wasm"))]
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use verlet_core::{GapReason, MockTarget, Sample, SourceError, Value};

    #[test]
    fn history_expires_by_age_and_count_without_inventing_gaps() {
        let mut history = History::default();
        let event = |us| {
            WatchEvent::Sample(Sample {
                sequence: us,
                time_us: us,
                value: Value::U64(us),
            })
        };
        for us in 0..=LIMIT as u64 {
            history.push(event(us));
        }
        assert_eq!(history.events.len(), LIMIT);
        assert_eq!(history.events[0], event(1));
        assert_eq!(history.before_us, Some(0));
        history.push(event(WINDOW_US + LIMIT as u64));
        assert_eq!(history.missing, 0);
        assert_eq!(history.events.len(), 2);
        assert_eq!(history.events[0], event(LIMIT as u64));
        assert_eq!(history.before_us, Some(LIMIT as u64 - 1));
    }

    #[test]
    fn long_running_plot_reuses_its_window_without_mutating_frozen_samples() {
        let mut history = History::default();
        let mut display = verlet_ui::Snapshot::new(Arc::new([]));
        let event = |us| {
            WatchEvent::Sample(Sample {
                sequence: us,
                time_us: us,
                value: Value::U64(us),
            })
        };
        for us in 0..LIMIT as u64 {
            history.push(event(us));
        }
        history.publish(&mut display);
        let frozen = display.clone();
        history.push(event(LIMIT as u64));
        history.publish(&mut display);
        assert_eq!(frozen.events[0], event(0));
        let ptr = display.events.as_ptr();
        let capacity = history.events.capacity();
        for us in (LIMIT + 1)..(200 * LIMIT) {
            history.push(event(us as u64));
            if us % 256 == 0 {
                history.publish(&mut display);
                assert_eq!(display.events.as_ptr(), ptr);
                assert_eq!(display.events.len(), LIMIT);
                assert_eq!(display.events[0], event((us + 1 - LIMIT) as u64));
                assert_eq!(display.latest(), Some(us as u64));
            }
        }
        assert_eq!(history.events.capacity(), capacity);
        assert_eq!(frozen.events[0], event(0));
        history.publish(&mut display);
        assert!(display.events.iter().eq(history.events.iter()));
    }

    #[test]
    fn stalled_ui_coalesces_wakes_and_keeps_samples_gaps_and_terminal_error() {
        use verlet_core::{Capability, Descriptor, MockHandlers, Operation, ScalarType, Signature};
        let mut board = MockTarget::new("test".parse().unwrap());
        let id: verlet_core::CapabilityId = "signal".parse().unwrap();
        board
            .add_capability(
                Capability::new(
                    id.clone(),
                    vec![],
                    vec![Signature::Subscribe(Descriptor::scalar(ScalarType::U64))],
                ),
                &[Operation::Subscribe],
                MockHandlers::default().sample(|us| match us {
                    20_000 => Err(SourceError::Gap("lost".into())),
                    1_000_000 => Err(SourceError::Failed("finish".into())),
                    _ => Ok(Value::U64(us)),
                }),
            )
            .unwrap();
        let session = board.open().unwrap();
        let (tx, rx) = mpsc::channel();
        let pump = Pump::new(move || tx.send(()).is_ok()).unwrap();
        let buffer = pump.subscribe(session.watch(&id, 100).unwrap()).unwrap();
        for batch in 0..=4 {
            for _ in 0..25 {
                board.sample_due();
                board.advance_us(10_000).unwrap();
            }
            let start = Instant::now();
            loop {
                let h = buffer.lock().unwrap();
                if h.end.is_some() || h.events.len() > batch * 25 + 24 {
                    break;
                }
                drop(h);
                assert!(start.elapsed() < Duration::from_secs(2));
                thread::sleep(Duration::from_millis(2));
            }
        }
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
        drop(pump);
        assert!(rx.try_recv().is_err());
        let h = buffer.lock().unwrap();
        assert_eq!(h.events.len(), 100);
        assert_eq!(h.missing, 1);
        assert!(
            matches!(&h.events[2],WatchEvent::Gap{count:1,reason:GapReason::Source(s),..} if s=="lost")
        );
        assert_eq!(h.events[99].time_us(), 990_000);
        assert!(matches!(&h.end,Some(Err(Error::Source(SourceError::Failed(s)))) if s=="finish"));
    }
}
