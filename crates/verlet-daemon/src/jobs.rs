//! MCAP writers belong to the attachment, independent of client handles.

use std::collections::VecDeque;
use std::num::NonZeroU64;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use verlet_core::can::{Event, MAX_BATCH_EVENTS, Stats as CanStats};
use verlet_core::{CapabilityId, Session, SessionId, WatchOptions};
use verlet_recording::{Capture, ObserverWriter, Request, Stats};
use verlet_wire as wire;

use crate::{Error, RecordingState, Uuid, convert, pb};

const MAX_WRITERS: usize = 8;
const MAX_JOBS: usize = 64;

fn failure(error: verlet_recording::Error) -> Error {
    use verlet_recording::Error as E;
    let code = match &error {
        E::Live(e) => e.code(),
        E::Limit => "recording_limit",
        E::Io(_) => "io_error",
        _ => "recording_error",
    };
    // A session listing contains up to MAX_JOBS diagnostics in a single reply.
    Error::new(
        code,
        error.to_string().chars().take(4096).collect::<String>(),
    )
}

#[derive(Default)]
struct Progress {
    stats: Stats,
    // None until the declarations have been written or setup failed.
    state: Option<RecordingState>,
}

impl Progress {
    fn finished(&self) -> bool {
        matches!(
            self.state,
            Some(RecordingState::Complete | RecordingState::Failed(_))
        )
    }
}

pub(crate) struct Job {
    id: Uuid,
    session: SessionId,
    owner: Option<u64>,
    file: String,
    stop: AtomicBool,
    progress: Mutex<Progress>,
    changed: Condvar,
}

impl Job {
    fn update(&self, stats: Stats) -> bool {
        let mut p = self.progress.lock().expect("writer progress poisoned");
        p.stats = stats;
        if p.state.is_none() {
            p.state = Some(RecordingState::Running);
            self.changed.notify_all();
        }
        self.stop.load(Ordering::Acquire)
    }

    fn record_can(
        &self,
        session: &Session,
        id: &CapabilityId,
    ) -> Result<Stats, verlet_recording::Error> {
        let observer = session
            .can()
            .and_then(|can| can.get(id))
            .ok_or_else(|| verlet_core::Error::UnknownCapability(id.clone()))?;
        let mut writer = ObserverWriter::create(&self.file, observer)?;
        let mut stats = Stats {
            streams: 1,
            ..Stats::default()
        };
        self.update(stats);
        let pause = if observer.stores_frames() { 10 } else { 100 };
        let mut cursor = None;
        let mut last = None;
        let result = loop {
            // Always take the first page, even if Stop raced the start reply.
            if cursor.is_some() && self.stop.load(Ordering::Acquire) {
                break Ok(stats);
            }
            let page = match session.read_can(id, cursor, MAX_BATCH_EVENTS) {
                Ok(page) => page,
                Err(error) => break Err(verlet_recording::Error::from(error)),
            };
            // An idle bus must not use up the limits of a long recording.
            let idle = page.events.is_empty()
                && page.missed == 0
                && last.is_some_and(|seen: CanStats| {
                    CanStats {
                        time_us: seen.time_us,
                        ..page.stats
                    } == seen
                });
            if !idle {
                if let Err(error) = writer.push(&page) {
                    break Err(error);
                }
                last = Some(page.stats);
            }
            stats.missing = stats.missing.saturating_add(page.missed);
            for event in &page.events {
                match event {
                    Event::Frame(_) => stats.samples += 1,
                    Event::Lost { count, .. } => {
                        stats.missing = stats.missing.saturating_add(*count)
                    }
                    Event::Restarted => {}
                }
            }
            cursor = Some(page.next());
            if !self.update(stats) && !page.more {
                std::thread::sleep(std::time::Duration::from_millis(pause));
            }
        };
        writer.finish(result.as_ref().err().map(ToString::to_string).as_deref())?;
        result
    }

    fn run(&self, session: Session, source: Source) {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match source {
            Source::Signals(requests, count) => Capture::subscribe(&session, requests)?
                .write_with_progress(&self.file, count, |stats| self.update(stats)),
            Source::Can(id) => self.record_can(&session, &id),
        }))
        .map_err(|_| Error::new("internal_error", "recording worker panicked"))
        .and_then(|r| r.map_err(failure));
        let mut p = self.progress.lock().expect("writer progress poisoned");
        p.state = Some(match result {
            Ok(stats) => {
                p.stats = stats;
                RecordingState::Complete
            }
            Err(error) => RecordingState::Failed(error),
        });
        self.changed.notify_all();
    }

    // Wait outside daemon and connection locks. The first response guarantees
    // that create_new succeeded. Stop additionally waits for the MCAP footer.
    pub(crate) fn status(&self, stop: bool) -> Result<pb::RecordingJob, Error> {
        use pb::recording_job::State;
        if stop {
            self.stop.store(true, Ordering::Release);
        }
        let p = self
            .changed
            .wait_while(
                self.progress.lock().expect("writer progress poisoned"),
                |p| p.state.is_none() || (stop && !p.finished()),
            )
            .expect("writer progress poisoned");
        let state = match p.state.as_ref().expect("writer ready") {
            RecordingState::Running => State::Running(pb::Done {}),
            RecordingState::Complete => State::Complete(pb::Done {}),
            RecordingState::Failed(e) if p.stats.streams == 0 => return Err(e.clone()),
            RecordingState::Failed(e) => State::Failed(e.clone().into()),
        };
        Ok(pb::RecordingJob {
            job: self.id.to_string(),
            file: self.file.clone(),
            streams: p.stats.streams as u32,
            samples: p.stats.samples,
            missing: p.stats.missing,
            state: Some(state),
        })
    }

    /// Stop, wait for the file and report a capture that did not complete.
    pub(crate) fn finalize(&self) -> Result<(), Error> {
        use pb::recording_job::State;
        match self.status(true)?.state {
            Some(State::Failed(e)) => Err(Error::new(
                &e.code,
                format!(
                    "detached, but recording {} failed: {}",
                    self.file, e.message
                ),
            )),
            _ => Ok(()),
        }
    }

    fn finished(&self) -> bool {
        self.progress
            .lock()
            .expect("writer progress poisoned")
            .finished()
    }
}

pub(crate) enum Source {
    Signals(Vec<Request>, Option<NonZeroU64>),
    Can(CapabilityId),
}

impl Source {
    pub(crate) fn signals(
        streams: Vec<pb::RecordingStream>,
        count: Option<u64>,
    ) -> Result<Self, Error> {
        if !(1..=verlet_client::MAX_WATCHES).contains(&streams.len()) {
            return Err(Error::invalid("recording requires 1 to 64 streams"));
        }
        let count = count
            .map(|n| {
                NonZeroU64::new(n).ok_or_else(|| Error::invalid("recording count must be positive"))
            })
            .transpose()?;
        let requests = streams
            .into_iter()
            .map(|s| {
                Ok(Request {
                    id: s.capability.parse()?,
                    selection: wire::selection(s.selection)
                        .map_err(|_| Error::invalid("invalid selection"))?,
                    options: WatchOptions {
                        rate_hz: s.rate_hz,
                        binding: s.binding.map(|b| b.parse()).transpose()?,
                        clock: convert::clock(s.clock.as_deref())?,
                    },
                    origin_json: s.origin_json,
                })
            })
            .collect::<Result<Vec<_>, Error>>()?;
        Ok(Self::Signals(requests, count))
    }
}

#[derive(Default)]
pub(crate) struct Jobs(VecDeque<Arc<Job>>);

impl Jobs {
    pub(crate) fn active(&self) -> bool {
        self.0.iter().any(|job| !job.finished())
    }

    /// Whether a recording of this session is still being written.
    pub(crate) fn recording(&self, session: SessionId) -> bool {
        self.0
            .iter()
            .any(|job| job.session == session && !job.finished())
    }

    pub(crate) fn start(
        &mut self,
        session: Session,
        file: String,
        source: Source,
        owner: Option<u64>,
    ) -> Result<Arc<Job>, Error> {
        if file.len() > 4096 || !Path::new(&file).is_absolute() {
            return Err(Error::invalid(
                "recording requires an absolute path up to 4096 bytes",
            ));
        }
        if self.0.iter().filter(|j| !j.finished()).count() >= MAX_WRITERS {
            return Err(Error::new("busy", "too many recording jobs"));
        }
        let job = Arc::new(Job {
            id: Uuid::new_v4(),
            session: session.id().expect("managed session"),
            file,
            owner,
            stop: AtomicBool::new(false),
            progress: Mutex::default(),
            changed: Condvar::new(),
        });
        let writer = job.clone();
        std::thread::Builder::new()
            .name("verlet-record".into())
            .spawn(move || writer.run(session, source))
            .map_err(|e| Error::new("io_error", e.to_string()))?;
        if self.0.len() == MAX_JOBS {
            let old = self
                .0
                .iter()
                .position(|j| j.finished())
                .expect("bounded active writers");
            self.0.remove(old);
        }
        self.0.push_back(job.clone());
        Ok(job)
    }

    pub(crate) fn list(&self, session: SessionId) -> Vec<pb::RecordingJob> {
        self.0
            .iter()
            .filter(|job| {
                job.session == session
                    && job
                        .progress
                        .lock()
                        .expect("writer progress poisoned")
                        .stats
                        .streams
                        != 0
            })
            .filter_map(|job| job.status(false).ok())
            .collect()
    }

    pub(crate) fn find(&self, session: SessionId, id: &str) -> Result<Arc<Job>, Error> {
        let id = id
            .parse::<Uuid>()
            .map_err(|_| Error::invalid("invalid recording ID"))?;
        self.0
            .iter()
            .find(|job| job.session == session && job.id == id)
            .cloned()
            .ok_or_else(|| Error::new("unknown_recording", "unknown recording for this session"))
    }

    pub(crate) fn disconnected(&self, connection: u64) {
        for job in &self.0 {
            if job.owner == Some(connection) {
                job.stop.store(true, Ordering::Release);
            }
        }
    }

    pub(crate) fn stopping(&self, session: Option<SessionId>) -> Vec<Arc<Job>> {
        self.0
            .iter()
            .filter(|job| session.is_none_or(|id| id == job.session) && !job.finished())
            .map(|job| {
                job.stop.store(true, Ordering::Release);
                job.clone()
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(state: RecordingState) -> Job {
        let session = verlet_core::MockTarget::new("bench".parse().unwrap());
        let runtime = verlet_core::Runtime::new();
        Job {
            id: Uuid::new_v4(),
            session: runtime.attach_mock(session).unwrap(),
            owner: None,
            file: "/captures/run.mcap".into(),
            stop: AtomicBool::new(false),
            progress: Mutex::new(Progress {
                stats: Stats {
                    streams: 1,
                    ..Stats::default()
                },
                state: Some(state),
            }),
            changed: Condvar::new(),
        }
    }

    #[test]
    fn losing_the_board_fails_the_can_job_and_seals_the_file() {
        use std::time::{Duration, Instant};
        use verlet_core::can::{Observer, Observers};
        use verlet_core::probe::{AttachMode, ProbeMemory, SwdSpeed};
        use verlet_firmware::can::{CanObserver, Frame, Id};

        let ring = CanObserver::<8, 8>::new();
        ring.record(1, &Frame::classic(Id::Standard(1), &[1]).unwrap());
        let observer = Observer {
            id: "bus.ring".parse().unwrap(),
            instance: None,
            capacity: 8,
            payload: 8,
            address: 0x2400_1000,
        };
        let words = ring
            .simulated_words()
            .iter()
            .enumerate()
            .map(|(i, word)| {
                (
                    observer.address + i as u64 * 4,
                    word.load(Ordering::Relaxed),
                )
            })
            .collect();
        let id = observer.id.clone();
        let layout = ProbeMemory::new("STM32H723VG")
            .unwrap()
            .with_can(Observers::new(None, vec![observer], vec![]))
            .layout("board".parse().unwrap(), vec![])
            .unwrap()
            .with_mock_ram(words);
        let runtime = verlet_core::Runtime::new();
        let board = runtime
            .attach_mock_probe(
                layout,
                "1209:4853:can-loss".parse().unwrap(),
                SwdSpeed::Auto,
                AttachMode::MemAp,
            )
            .unwrap();
        let file = std::env::temp_dir().join(format!("verlet-{}.mcap", Uuid::new_v4()));
        let job = Jobs::default()
            .start(
                runtime.client().open(board).unwrap(),
                file.display().to_string(),
                Source::Can(id),
                None,
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while job.status(false).unwrap().samples == 0 {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        // Remove the core session without asking the daemon to stop its writers.
        runtime.detach(board).unwrap();
        while !job.finished() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        let Some(pb::recording_job::State::Failed(error)) = job.status(false).unwrap().state else {
            panic!("expected a failed recording")
        };
        assert_eq!(error.code, "disconnected");
        let recording =
            verlet_recording::Recording::any_from_reader(std::fs::File::open(&file).unwrap())
                .unwrap();
        std::fs::remove_file(file).unwrap();
        let log = recording.observer().unwrap();
        assert_eq!(log.pages()[0].1.events.len(), 1);
        assert_eq!(log.failure.as_deref(), Some(error.message.as_str()));
    }

    #[test]
    fn finalizing_reports_the_file_that_did_not_complete() {
        assert_eq!(job(RecordingState::Complete).finalize(), Ok(()));
        let full = Error::new("io_error", "no space left on device");
        let error = job(RecordingState::Failed(full)).finalize().unwrap_err();
        assert_eq!(error.code(), "io_error");
        for part in ["detached", "/captures/run.mcap", "no space left"] {
            assert!(error.message().contains(part), "{error}");
        }
    }
}
