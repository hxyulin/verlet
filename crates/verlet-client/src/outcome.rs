use uuid::Uuid;
use verlet_core::{CapabilityId, Value};
use verlet_recording::{ChangeKind, Stats};
use verlet_wire::session::pb;

use crate::Error;

/// Outcome of a checked replacement. A readback failure follows a confirmed write.
#[derive(Debug, Clone, PartialEq)]
pub enum CheckedWrite {
    /// A fresh observation differed from the baseline. Nothing was sent.
    Conflict(Value),
    /// The requested value already matched. Nothing was sent.
    Unchanged,
    /// The target acknowledged the change.
    Applied {
        /// A separate verification read, including any failure.
        readback: Result<Value, Error>,
    },
}

impl From<verlet_core::CheckedWrite> for CheckedWrite {
    fn from(outcome: verlet_core::CheckedWrite) -> Self {
        use verlet_core::CheckedWrite as Local;
        match outcome {
            Local::Conflict(actual) => Self::Conflict(actual),
            Local::Unchanged => Self::Unchanged,
            Local::Applied { readback } => Self::Applied {
                readback: readback.map_err(Into::into),
            },
        }
    }
}

/// A per-reader observation or an explicit range of lost writes.
#[derive(Debug, Clone, PartialEq)]
pub struct JournalEntry {
    /// Sequence relative to reader creation.
    pub sequence: u64,
    /// Same write evidence and loss reports used by MCAP replay.
    pub kind: ChangeKind,
}

/// Counters and outcome of a recording on the daemon host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordingJob {
    /// Stable across clients of the same attachment.
    pub id: Uuid,
    /// Absolute path on the daemon host.
    pub file: String,
    /// The CAN observer that it records. `None` for signals.
    pub observer: Option<CapabilityId>,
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
            observer: match job.observer.as_str() {
                "" => None,
                id => Some(id.parse().map_err(|_| Error::malformed())?),
            },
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
