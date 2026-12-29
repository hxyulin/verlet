//! Recordings in memory. The platform gets the file once it is complete.

use verlet_client::{Error, Uuid, convert};
use verlet_core::Session;
use verlet_recording::{Capture, MemoryCapture, Stats};
use verlet_wire::session::pb::{self, recording_job::State};

/// Results that a client can still ask for.
const MAX_JOBS: usize = 64;

struct Job {
    id: Uuid,
    file: String,
    stats: Stats,
    /// The failure of a finished recording.
    failure: Option<Error>,
    running: Option<MemoryCapture>,
}

impl Job {
    fn report(&self) -> pb::RecordingJob {
        let state = match &self.failure {
            _ if self.running.is_some() => State::Running(pb::Done {}),
            Some(error) => State::Failed(error.clone().into()),
            None => State::Complete(pb::Done {}),
        };
        pb::RecordingJob {
            job: self.id.to_string(),
            file: self.file.clone(),
            streams: self.stats.streams as u32,
            samples: self.stats.samples,
            missing: self.stats.missing,
            state: Some(state),
            observer: String::new(),
        }
    }

    /// Records what waits. A capture that ends goes to `save`.
    fn turn(&mut self, stop: bool, save: impl FnOnce(&str, Vec<u8>)) {
        let Some(capture) = &mut self.running else {
            return;
        };
        let more = capture.turn(stop);
        self.stats = capture.stats();
        if more {
            return;
        }
        let capture = self.running.take().expect("checked above");
        let failure = match capture.finish() {
            Ok((file, failure)) => {
                save(&self.file, file);
                failure
            }
            Err(error) => Some(error),
        };
        self.failure = failure.map(convert::recording_failure);
    }
}

#[derive(Default)]
pub(crate) struct Jobs(Vec<Job>);

impl Jobs {
    /// One recording runs at a time, because each can fill 128 MiB.
    pub(crate) fn start(
        &mut self,
        id: Uuid,
        session: &Session,
        request: pb::StartRecording,
    ) -> Result<pb::RecordingJob, Error> {
        if request.file.is_empty() || request.file.len() > 4096 {
            return Err(Error::invalid("recording requires a path up to 4096 bytes"));
        }
        if self.0.iter().any(|job| job.running.is_some()) {
            return Err(Error::new("busy", "a recording already runs"));
        }
        let (requests, count) = convert::recording(request.streams, request.count)?;
        let capture = Capture::subscribe(session, requests)
            .and_then(|capture| capture.in_memory(count))
            .map_err(convert::recording_failure)?;
        if self.0.len() == MAX_JOBS {
            self.0.remove(0);
        }
        self.0.push(Job {
            id,
            file: request.file,
            stats: capture.stats(),
            failure: None,
            running: Some(capture),
        });
        Ok(self.0.last().expect("just added").report())
    }

    /// Stops one job, or all of them without an ID.
    pub(crate) fn stop(&mut self, id: Option<&str>, save: impl Fn(&str, Vec<u8>)) {
        for job in &mut self.0 {
            if id.is_none_or(|id| job.id.to_string() == id) {
                job.turn(true, &save);
            }
        }
    }

    pub(crate) fn turn(&mut self, save: impl Fn(&str, Vec<u8>)) {
        for job in &mut self.0 {
            job.turn(false, &save);
        }
    }

    pub(crate) fn list(&self, id: Option<&str>) -> Result<Vec<pb::RecordingJob>, Error> {
        let jobs: Vec<_> = self.0.iter().map(Job::report).collect();
        let Some(id) = id else { return Ok(jobs) };
        let job = jobs.into_iter().find(|job| job.job == id);
        job.map(|job| vec![job])
            .ok_or_else(|| Error::new("unknown_recording", "unknown recording for this session"))
    }
}
