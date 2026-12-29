//! MCAP writers belong to the attachment, independent of client handles.

use std::collections::VecDeque;
use std::num::NonZeroU64;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use verlet_core::can::{Event, MAX_BATCH_EVENTS, Stats as CanStats};
use verlet_core::{CapabilityId, Session, SessionId, WatchOptions};
use verlet_recording::{Capture, ObserverWriter, Request, Stats};
use verlet_wire as wire;

use crate::{Error, RecordingState, Uuid, convert, pb};

const MAX_WRITERS: usize = 8;
const MAX_JOBS: usize = 64;
/// How long an unexpected end keeps an idle daemon alive to report it.
const KEEP_RESULT: Duration = Duration::from_secs(600);

const REQUESTED: &str = "requested";
pub(crate) const DETACHED: &str = "detached";
pub(crate) const CLIENT_GONE: &str = "client_gone";
pub(crate) const SHUTDOWN: &str = "shutdown";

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
    last_sample: Option<Instant>,
    ended: Option<Instant>,
}

impl Progress {
    fn count(&mut self, stats: Stats) {
        if stats.samples > self.stats.samples {
            self.last_sample = Some(Instant::now());
        }
        self.stats = stats;
    }

    fn finished(&self) -> bool {
        matches!(
            self.state,
            Some(RecordingState::Complete | RecordingState::Failed(_))
        )
    }
}

/// The daemon's own number for a session, and whether every client may list it.
#[derive(Clone, Copy)]
pub(crate) struct Origin {
    pub(crate) number: u64,
    pub(crate) shared: bool,
}

pub(crate) struct Job {
    id: Uuid,
    session: SessionId,
    origin: Origin,
    started: Instant,
    owner: Option<u64>,
    file: String,
    /// The first reason to stop.
    stop: OnceLock<&'static str>,
    progress: Mutex<Progress>,
    changed: Condvar,
}

impl Job {
    fn update(&self, stats: Stats) -> bool {
        let mut p = self.progress.lock().expect("writer progress poisoned");
        p.count(stats);
        if p.state.is_none() {
            p.state = Some(RecordingState::Running);
            self.changed.notify_all();
        }
        self.stop.get().is_some()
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
            if cursor.is_some() && self.stop.get().is_some() {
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
                p.count(stats);
                RecordingState::Complete
            }
            Err(error) => RecordingState::Failed(error),
        });
        p.ended = Some(Instant::now());
        self.changed.notify_all();
    }

    // Wait outside daemon and connection locks. The first response guarantees
    // that create_new succeeded. Stop additionally waits for the MCAP footer.
    pub(crate) fn status(&self, stop: bool) -> Result<pb::RecordingJob, Error> {
        use pb::recording_job::State;
        if stop {
            let _ = self.stop.set(REQUESTED);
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

    fn overview(&self, instance: Uuid) -> Option<pb::RecordingStatus> {
        let millis = |d: Duration| u64::try_from(d.as_millis()).unwrap_or(u64::MAX);
        let (last_sample, ended, complete) = {
            let p = self.progress.lock().expect("writer progress poisoned");
            if p.stats.streams == 0 {
                return None;
            }
            let complete = matches!(p.state, Some(RecordingState::Complete));
            (p.last_sample, p.ended, complete)
        };
        let reason = self.stop.get().copied().unwrap_or("count");
        Some(pb::RecordingStatus {
            session: Some(convert::session_ref(crate::SessionId {
                instance,
                number: self.origin.number,
            })),
            job: Some(self.status(false).ok()?),
            elapsed_ms: millis(ended.unwrap_or_else(Instant::now) - self.started),
            last_sample_age_ms: last_sample.map(|at| millis(at.elapsed())),
            ended_age_ms: ended.map(|at| millis(at.elapsed())),
            stop_reason: if complete { reason } else { "" }.into(),
        })
    }

    /// Whether a shared recording ended a short time ago without a client
    /// that waited for its result.
    fn unreported(&self) -> bool {
        let ended = self
            .progress
            .lock()
            .expect("writer progress poisoned")
            .ended;
        self.origin.shared
            && self.stop.get() != Some(&REQUESTED)
            && ended.is_some_and(|at| at.elapsed() < KEEP_RESULT)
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
    /// Whether an idle daemon still has a file to write or a result to report.
    pub(crate) fn active(&self) -> bool {
        self.0.iter().any(|job| !job.finished() || job.unreported())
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
        origin: Origin,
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
            origin,
            started: Instant::now(),
            stop: OnceLock::new(),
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

    /// Every recording of the sessions that a client may list.
    pub(crate) fn overview(
        &self,
        instance: Uuid,
        granted: impl Fn(u64) -> bool,
    ) -> Vec<pb::RecordingStatus> {
        self.0
            .iter()
            .filter(|job| job.origin.shared || granted(job.origin.number))
            .filter_map(|job| job.overview(instance))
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
                let _ = job.stop.set(CLIENT_GONE);
            }
        }
    }

    pub(crate) fn stopping(
        &self,
        session: Option<SessionId>,
        reason: &'static str,
    ) -> Vec<Arc<Job>> {
        self.0
            .iter()
            .filter(|job| session.is_none_or(|id| id == job.session) && !job.finished())
            .map(|job| {
                let _ = job.stop.set(reason);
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
            origin: Origin {
                number: 1,
                shared: true,
            },
            started: Instant::now(),
            owner: None,
            file: "/captures/run.mcap".into(),
            stop: OnceLock::new(),
            progress: Mutex::new(Progress {
                stats: Stats {
                    streams: 1,
                    ..Stats::default()
                },
                state: Some(state),
                ..Progress::default()
            }),
            changed: Condvar::new(),
        }
    }

    #[test]
    fn losing_the_board_fails_the_can_job_and_seals_the_file() {
        use std::sync::atomic::Ordering;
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
                Origin {
                    number: 1,
                    shared: true,
                },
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
    fn an_end_that_no_client_asked_for_keeps_the_daemon_until_it_is_old() {
        let active = |state, stop: Option<&'static str>, ended: Option<Duration>, shared| {
            let mut job = job(state);
            job.origin.shared = shared;
            job.progress.get_mut().unwrap().ended = ended.map(|age| Instant::now() - age);
            if let Some(reason) = stop {
                job.stop.set(reason).unwrap();
            }
            Jobs([Arc::new(job)].into()).active()
        };
        let complete = RecordingState::Complete;
        let lost = RecordingState::Failed(Error::new("disconnected", "gone"));
        let now = Some(Duration::ZERO);
        assert!(active(RecordingState::Running, None, None, false));
        assert!(active(complete.clone(), Some(DETACHED), now, true));
        assert!(active(lost.clone(), None, now, true));
        assert!(!active(complete, Some(REQUESTED), now, true));
        assert!(!active(lost.clone(), None, now, false));
        assert!(!active(lost, None, Some(KEEP_RESULT), true));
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
