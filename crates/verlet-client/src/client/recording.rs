use std::num::NonZeroU64;
use std::path::Path;

use verlet_core::CapabilityId;
use verlet_recording::Request;
use verlet_wire as wire;

use super::Session;
use super::{pb, reply, request};
use crate::{Error, RecordingJob, Uuid};
#[cfg(not(target_family = "wasm"))]
use verlet_core::wait;

fn recording_path(file: &Path) -> Result<String, Error> {
    // A browser has no working directory. Its paths name the service's host.
    #[cfg(not(target_family = "wasm"))]
    let file = &std::path::absolute(file).map_err(|e| Error::new("io_error", e.to_string()))?;
    let file = file
        .to_str()
        .ok_or_else(|| Error::invalid("recording path must be UTF-8"))?;
    #[cfg(target_family = "wasm")]
    let file = on_host(file);
    Ok(file.to_owned())
}

/// Whether a Windows drive starts this path, as in `C:/` or `C:\\`.
#[cfg(any(target_family = "wasm", test))]
fn drive(path: &str) -> bool {
    matches!(path.as_bytes(), [letter, b':', b'/' | b'\\', ..] if letter.is_ascii_alphabetic())
}

/// A page names files as URIs do, so a Windows drive follows a slash there.
#[cfg(any(target_family = "wasm", test))]
fn on_host(path: &str) -> &str {
    path.strip_prefix('/').filter(|p| drive(p)).unwrap_or(path)
}

/// The reverse of [`on_host`].
#[cfg(any(target_family = "wasm", test))]
pub(crate) fn on_page(path: String) -> String {
    if drive(&path) {
        format!("/{}", path.replace('\\', "/"))
    } else {
        path
    }
}

impl Session {
    /// Start an MCAP writer on the daemon host. An existing file is never
    /// replaced. Dropping this client leaves the job running as long as its
    /// attachment survives. A count limits sample and gap events per stream.
    ///
    /// # Errors
    /// Returns session, stream validation, file creation or service errors.
    /// On connection loss, list the session's jobs before retrying.
    #[cfg(not(target_family = "wasm"))]
    pub fn start_recording(
        &self,
        file: impl AsRef<Path>,
        requests: impl IntoIterator<Item = Request>,
        count: Option<NonZeroU64>,
    ) -> Result<RecordingJob, Error> {
        wait(self.start_recording_async(file, requests, count))
    }

    /// As [`Self::start_recording`].
    ///
    /// # Errors
    /// As the blocking call.
    pub async fn start_recording_async(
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
        .await
    }

    /// Start a capture that also stops if this connection disappears.
    ///
    /// # Errors
    /// Reports the same failures as [Self::start_recording].
    #[cfg(not(target_family = "wasm"))]
    pub fn record_connected(
        &self,
        file: impl AsRef<Path>,
        requests: impl IntoIterator<Item = Request>,
    ) -> Result<RecordingJob, Error> {
        wait(self.record_connected_async(file, requests))
    }

    /// As [`Self::record_connected`].
    ///
    /// # Errors
    /// As the blocking call.
    pub async fn record_connected_async(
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
        .await
    }

    async fn record(
        &self,
        file: &Path,
        requests: impl IntoIterator<Item = Request>,
        count: Option<NonZeroU64>,
        wrap: fn(pb::StartRecording) -> request::Body,
    ) -> Result<RecordingJob, Error> {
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
            file: recording_path(file)?,
            streams,
            count: count.map(NonZeroU64::get),
        };
        self.recording_request(wrap(start)).await
    }

    /// Record one CAN observer on the daemon until stopped or detached.
    ///
    /// # Errors
    /// Returns session, observer, file creation or service errors.
    #[cfg(not(target_family = "wasm"))]
    pub fn start_can_recording(
        &self,
        file: impl AsRef<Path>,
        observer: &CapabilityId,
    ) -> Result<RecordingJob, Error> {
        wait(self.start_can_recording_async(file, observer))
    }

    /// Start a persistent CAN recording. Browser paths must be absolute on the daemon host.
    ///
    /// # Errors
    /// Returns session, observer, file creation or service errors.
    pub async fn start_can_recording_async(
        &self,
        file: impl AsRef<Path>,
        observer: &CapabilityId,
    ) -> Result<RecordingJob, Error> {
        self.record_can(file.as_ref(), observer, false).await
    }

    /// Record one CAN observer until stopped, detached or disconnected.
    ///
    /// # Errors
    /// Returns session, observer, file creation or service errors.
    #[cfg(not(target_family = "wasm"))]
    pub fn record_can_connected(
        &self,
        file: impl AsRef<Path>,
        observer: &CapabilityId,
    ) -> Result<RecordingJob, Error> {
        wait(self.record_can_connected_async(file, observer))
    }

    /// Start a CAN recording that also stops when this connection closes.
    ///
    /// # Errors
    /// Returns session, observer, file creation or service errors.
    pub async fn record_can_connected_async(
        &self,
        file: impl AsRef<Path>,
        observer: &CapabilityId,
    ) -> Result<RecordingJob, Error> {
        self.record_can(file.as_ref(), observer, true).await
    }

    async fn record_can(
        &self,
        file: &Path,
        observer: &CapabilityId,
        linked: bool,
    ) -> Result<RecordingJob, Error> {
        self.recording_request(request::Body::StartCanRecording(pb::StartCanRecording {
            handle: self.handle,
            file: recording_path(file)?,
            observer: observer.to_string(),
            linked,
        }))
        .await
    }

    /// List this session's writers and retained results in start order.
    ///
    /// # Errors
    /// Returns a session or service error.
    #[cfg(not(target_family = "wasm"))]
    pub fn recordings(&self) -> Result<Vec<RecordingJob>, Error> {
        wait(self.recordings_async())
    }

    /// As [`Self::recordings`].
    ///
    /// # Errors
    /// As the blocking call.
    pub async fn recordings_async(&self) -> Result<Vec<RecordingJob>, Error> {
        self.get_recordings(None).await
    }

    /// Query one active or recently completed recording.
    ///
    /// # Errors
    /// Returns `unknown_recording` for absent job IDs, or a service error.
    #[cfg(not(target_family = "wasm"))]
    pub fn recording(&self, id: Uuid) -> Result<RecordingJob, Error> {
        wait(self.recording_async(id))
    }

    /// As [`Self::recording`].
    ///
    /// # Errors
    /// As the blocking call.
    pub async fn recording_async(&self, id: Uuid) -> Result<RecordingJob, Error> {
        let mut jobs = self.get_recordings(Some(id)).await?;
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
    #[cfg(not(target_family = "wasm"))]
    pub fn stop_recording(&self, id: Uuid) -> Result<RecordingJob, Error> {
        wait(self.stop_recording_async(id))
    }

    /// As [`Self::stop_recording`].
    ///
    /// # Errors
    /// As the blocking call.
    pub async fn stop_recording_async(&self, id: Uuid) -> Result<RecordingJob, Error> {
        let stop = pb::StopRecording {
            handle: self.handle,
            job: id.to_string(),
        };
        self.recording_request(request::Body::StopRecording(stop))
            .await
    }

    async fn recording_request(&self, request: request::Body) -> Result<RecordingJob, Error> {
        let reply::Body::Recording(job) = self.inner.call_async(request).await? else {
            return Err(Error::uncertain());
        };
        job.try_into().map_err(|_| Error::uncertain())
    }

    async fn get_recordings(&self, id: Option<Uuid>) -> Result<Vec<RecordingJob>, Error> {
        let get = pb::GetRecordings {
            handle: self.handle,
            job: id.map(|id| id.to_string()),
        };
        let reply::Body::Recordings(list) = self
            .inner
            .call_async(request::Body::Recordings(get))
            .await?
        else {
            return Err(Error::malformed());
        };
        list.jobs.into_iter().map(RecordingJob::try_from).collect()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_page_names_windows_files_as_uris_do() {
        for (page, host, back) in [
            (
                "/C:/captures/run.mcap",
                "C:/captures/run.mcap",
                "C:\\captures\\run.mcap",
            ),
            (
                "/home/me/run.mcap",
                "/home/me/run.mcap",
                "/home/me/run.mcap",
            ),
            (
                "/C:notes/run.mcap",
                "/C:notes/run.mcap",
                "/C:notes/run.mcap",
            ),
        ] {
            assert_eq!(super::on_host(page), host);
            assert_eq!(super::on_page(host.into()), page);
            assert_eq!(super::on_page(back.into()), page);
        }
    }
}
