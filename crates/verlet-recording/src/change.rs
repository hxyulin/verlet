//! Recorded parameter writes. Plain data: playback has no way to send one.
use verlet_core::{BindingId, CapabilityId, Descriptor, Observed, Value};

/// One entry of the session's write journal, in recorder receipt order.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    /// Recorder time relative to capture start, in microseconds.
    pub elapsed_us: u64,
    /// Number of stream events the recorder wrote before this entry.
    pub position: usize,
    /// Position since capture started, counting missed writes and starting at zero.
    pub sequence: u64,
    /// A write or a loss report.
    pub kind: ChangeKind,
}

/// What a journal entry holds.
#[derive(Clone, Debug, PartialEq)]
pub enum ChangeKind {
    /// A write that reached a target handler.
    Write(Box<RecordedWrite>),
    /// The session discarded this many writes before the recorder took them.
    Missed {
        /// Number of writes without a record.
        count: u64,
    },
}

/// A write as the host saw it. Both times are host times on the session
/// clock. The file never states when the target applied the value.
#[derive(Clone, Debug, PartialEq)]
pub struct RecordedWrite {
    /// Written capability.
    pub id: CapabilityId,
    /// Write binding that carried the value.
    pub binding: BindingId,
    /// Write descriptor of the value.
    pub descriptor: Descriptor,
    /// The complete replacement that was sent.
    pub value: Value,
    /// Session clock just before the host handed over the value.
    pub dispatched_us: u64,
    /// Session clock when the reply returned. `None` if the session closed first.
    pub received_us: Option<u64>,
    /// The handler's reply.
    pub outcome: Outcome,
    /// Reads made by a checked write.
    pub checked: Option<Checked>,
}

/// The handler's reply to a write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The target confirmed the write.
    Acknowledged,
    /// The target refused the write without applying it.
    Rejected(String),
    /// No definitive reply. The value may or may not be active.
    Unknown(String),
}

/// The reads a checked write made around its dispatch.
#[derive(Clone, Debug, PartialEq)]
pub struct Checked {
    /// Read descriptor of both values.
    pub descriptor: Descriptor,
    /// The fresh read that matched the writer's baseline.
    pub before: Observed,
    /// The verification read or its failure code and message. `None` unless
    /// the write was acknowledged.
    pub readback: Option<Result<Observed, (String, String)>>,
}
