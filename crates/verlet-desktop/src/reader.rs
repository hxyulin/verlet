//! One fair consumer for the desktop. Core workers still own all acquisition.
use crate::acquire::Job;
use crate::{Session, session::Watch};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use verlet_core::{Error, Receive, WatchEvent, probe::Health};

pub use verlet_desktop::{HISTORY_LIMIT as LIMIT, HISTORY_US as WINDOW_US};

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
            let result = self.watch.recv_timeout(Duration::ZERO);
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

pub struct Pump {
    sender: Option<Arc<mpsc::Sender<Task>>>,
    pending: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Pump {
    pub fn new(wake: impl Fn() -> bool + Send + 'static) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel::<Task>();
        let pending = Arc::new(AtomicBool::new(false));
        let flag = pending.clone();
        let worker = thread::Builder::new()
            .name("verlet-display".into())
            .spawn(move || {
                let mut readers = Vec::new();
                let mut jobs = Vec::new();
                let mut firmware = Vec::new();
                let mut check = Instant::now();
                let mut changed = false;
                let mut last = Instant::now();
                loop {
                    let idle = readers.is_empty() && jobs.is_empty() && !changed;
                    let first = if idle && firmware.is_empty() {
                        let Ok(first) = rx.recv() else { break };
                        Some(first)
                    } else {
                        let wait = if idle {
                            check.saturating_duration_since(Instant::now())
                        } else {
                            Duration::from_millis(8)
                        };
                        match rx.recv_timeout(wait) {
                            Ok(task) => Some(task),
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                            Err(mpsc::RecvTimeoutError::Timeout) => None,
                        }
                    };
                    for task in first.into_iter().chain(rx.try_iter()) {
                        match task {
                            Task::Read(reader) => readers.push(reader),
                            Task::Capture(job) => jobs.push(job),
                            Task::HealthChanged => changed = true,
                            Task::Firmware(session) => firmware.push((session, None)),
                        }
                    }
                    // Read only the owner's cached status, even when the tab has no watches.
                    if !firmware.is_empty() && Instant::now() >= check {
                        check = Instant::now() + Duration::from_millis(100);
                        firmware.retain_mut(|(session, previous)| {
                            let Some(status) = session.firmware_status() else {
                                return false;
                            };
                            let current = (status.health, status.last_confirmed);
                            changed |= previous.replace(current) != Some(current);
                            matches!(status.health, Health::Matched | Health::Unavailable)
                        });
                    }
                    // A capture reads the histories after every reader has
                    // drained. Keep each one alive until then, so a stream
                    // that ends in this pass still hands over its last events.
                    let held: Vec<_> = readers
                        .iter()
                        .filter(|_| !jobs.is_empty())
                        .filter_map(|r| r.buffer.upgrade())
                        .collect();
                    readers.retain_mut(|r| r.drain(&mut changed));
                    jobs.retain(|job: &Weak<Mutex<Job>>| {
                        job.upgrade().is_some_and(|job| {
                            let mut job = job.lock().expect("trigger job poisoned");
                            changed |= job.advance();
                            !job.finished()
                        })
                    });
                    drop(held);
                    if changed && last.elapsed() >= Duration::from_millis(16) {
                        if !flag.swap(true, Ordering::AcqRel) && !wake() {
                            break;
                        }
                        changed = false;
                        last = Instant::now();
                    }
                }
            })?;
        Ok(Self {
            sender: Some(Arc::new(tx)),
            pending,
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

    pub fn pending(&self) -> bool {
        self.pending.load(Ordering::Acquire)
    }

    pub fn acknowledge(&self) {
        self.pending.store(false, Ordering::Release);
    }
}

impl Drop for Pump {
    fn drop(&mut self) {
        self.sender.take();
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
