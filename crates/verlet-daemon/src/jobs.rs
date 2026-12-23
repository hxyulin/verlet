//! MCAP writers belong to the attachment, independent of client handles.

use std::collections::VecDeque;
use std::num::NonZeroU64;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use verlet_core::{Session, SessionId, WatchOptions};
use verlet_recording::{Capture, Request, Stats};
use verlet_wire as wire;

use crate::{Error, Uuid, convert, pb};

const MAX_WRITERS: usize = 8;
const MAX_JOBS: usize = 64;

/// Counters and outcome of a recording on the daemon host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordingJob {
    /// Stable across clients of the same attachment.
    pub id: Uuid,
    /// Absolute path on the daemon host.
    pub file: String,
    /// Live counters, or final counts once completed.
    pub stats: Stats,
    /// Files are ready for playback once the writer succeeds.
    pub state: RecordingState,
}

/// The daemon publishes a job only after opening its file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordingState {
    /// Writing or flushing the MCAP file.
    Running,
    /// The file was finalized after a stop request or count limit.
    Complete,
    /// The writer stopped with a diagnostic. A playable prefix may exist.
    Failed(Error),
}

impl TryFrom<pb::RecordingJob> for RecordingJob {
    type Error = Error;
    fn try_from(job: pb::RecordingJob) -> Result<Self, Error> {
        use pb::recording_job::State;
        Ok(Self {
            id: job.job.parse().map_err(|_| Error::malformed())?,
            file: job.file,
            stats: Stats {
                streams: job.streams as usize,
                samples: job.samples,
                missing: job.missing,
            },
            state: match job.state.ok_or_else(Error::malformed)? {
                State::Running(_) => RecordingState::Running,
                State::Complete(_) => RecordingState::Complete,
                State::Failed(e) => RecordingState::Failed(e.into()),
            },
        })
    }
}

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
    fn run(&self, session: Session, requests: Vec<Request>, count: Option<NonZeroU64>) {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let capture = Capture::subscribe(&session, requests)?;
            capture.write_with_progress(&self.file, count, |stats| {
                let mut p = self.progress.lock().expect("writer progress poisoned");
                p.stats = stats;
                if p.state.is_none() {
                    p.state = Some(RecordingState::Running);
                    self.changed.notify_all();
                }
                self.stop.load(Ordering::Acquire)
            })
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
        request: pb::StartRecording,
        owner: Option<u64>,
    ) -> Result<Arc<Job>, Error> {
        if request.file.len() > 4096 || !Path::new(&request.file).is_absolute() {
            return Err(Error::invalid(
                "recording requires an absolute path up to 4096 bytes",
            ));
        }
        if !(1..=super::server::MAX_WATCHES).contains(&request.streams.len()) {
            return Err(Error::invalid("recording requires 1 to 64 streams"));
        }
        let count = request
            .count
            .map(|n| {
                NonZeroU64::new(n).ok_or_else(|| Error::invalid("recording count must be positive"))
            })
            .transpose()?;
        let requests = request
            .streams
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
        if self.0.iter().filter(|j| !j.finished()).count() >= MAX_WRITERS {
            return Err(Error::new("busy", "too many recording jobs"));
        }
        let job = Arc::new(Job {
            id: Uuid::new_v4(),
            session: session.id().expect("managed session"),
            file: request.file,
            owner,
            stop: AtomicBool::new(false),
            progress: Mutex::default(),
            changed: Condvar::new(),
        });
        let writer = job.clone();
        std::thread::Builder::new()
            .name("verlet-record".into())
            .spawn(move || writer.run(session, requests, count))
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
