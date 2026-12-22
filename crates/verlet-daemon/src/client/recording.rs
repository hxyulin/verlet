use std::num::NonZeroU64;
use std::path::Path;

use verlet_recording::Request;
use verlet_wire as wire;

use super::Session;
use crate::pb::{self, reply, request};
use crate::{Error, RecordingJob, Uuid};

impl Session {
    /// Start an MCAP writer on the daemon host. An existing file is never
    /// replaced. Dropping this client leaves the job running as long as its
    /// attachment survives. A count limits sample and gap events per stream.
    ///
    /// # Errors
    /// Returns session, stream validation, file creation or service errors.
    /// On connection loss, list the session's jobs before retrying.
    pub fn start_recording(
        &self,
        file: impl AsRef<Path>,
        requests: impl IntoIterator<Item = Request>,
        count: Option<NonZeroU64>,
    ) -> Result<RecordingJob, Error> {
        self.record(
            file.as_ref(),
            requests,
            count,
            request::Body::StartRecording,
        )
    }

    /// Start a capture that also stops if this connection disappears.
    ///
    /// # Errors
    /// Reports the same failures as [Self::start_recording].
    pub fn record_connected(
        &self,
        file: impl AsRef<Path>,
        requests: impl IntoIterator<Item = Request>,
    ) -> Result<RecordingJob, Error> {
        self.record(
            file.as_ref(),
            requests,
            None,
            request::Body::LinkedRecording,
        )
    }

    fn record(
        &self,
        file: &Path,
        requests: impl IntoIterator<Item = Request>,
        count: Option<NonZeroU64>,
        wrap: fn(pb::StartRecording) -> request::Body,
    ) -> Result<RecordingJob, Error> {
        let file = std::path::absolute(file).map_err(|e| Error::new("io_error", e.to_string()))?;
        let file = file
            .to_str()
            .ok_or_else(|| Error::invalid("recording path must be UTF-8"))?;
        let streams = requests
            .into_iter()
            .map(|r| pb::RecordingStream {
                capability: r.id.to_string(),
                selection: wire::select(&r.selection),
                rate_hz: r.options.rate_hz,
                binding: r.options.binding.map(|b| b.to_string()),
                clock: r.options.clock.map(|c| c.to_string()),
                origin_json: r.origin_json,
            })
            .collect();
        let start = pb::StartRecording {
            handle: self.handle,
            file: file.into(),
            streams,
            count: count.map(NonZeroU64::get),
        };
        self.recording_request(wrap(start))
    }

    /// List this session's writers and retained results in start order.
    ///
    /// # Errors
    /// Returns a session or service error.
    pub fn recordings(&self) -> Result<Vec<RecordingJob>, Error> {
        self.get_recordings(None)
    }

    /// Query one active or recently completed recording.
    ///
    /// # Errors
    /// Returns `unknown_recording` for absent job IDs, or a service error.
    pub fn recording(&self, id: Uuid) -> Result<RecordingJob, Error> {
        let mut jobs = self.get_recordings(Some(id))?;
        match jobs.pop() {
            Some(job) if jobs.is_empty() && job.id == id => Ok(job),
            _ => Err(Error::malformed()),
        }
    }

    /// Stop this session's recording and wait for its writer to finish.
    /// Calling this again returns the same final state while retained.
    ///
    /// # Errors
    /// Returns `unknown_recording` for absent job IDs, or a service error.
    /// Check the returned job's state for a writer failure.
    pub fn stop_recording(&self, id: Uuid) -> Result<RecordingJob, Error> {
        let stop = pb::StopRecording {
            handle: self.handle,
            job: id.to_string(),
        };
        self.recording_request(request::Body::StopRecording(stop))
    }

    fn recording_request(&self, request: request::Body) -> Result<RecordingJob, Error> {
        let reply::Body::Recording(job) = self.inner.call(request)? else {
            return Err(Error::uncertain());
        };
        job.try_into().map_err(|_| Error::uncertain())
    }

    fn get_recordings(&self, id: Option<Uuid>) -> Result<Vec<RecordingJob>, Error> {
        let get = pb::GetRecordings {
            handle: self.handle,
            job: id.map(|id| id.to_string()),
        };
        let reply::Body::Recordings(list) = self.inner.call(request::Body::Recordings(get))? else {
            return Err(Error::malformed());
        };
        list.jobs.into_iter().map(RecordingJob::try_from).collect()
    }
}
