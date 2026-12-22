//! Recorded parameter writes. Plain data: playback has no way to send one.
use verlet_wire::ChangeKind;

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
