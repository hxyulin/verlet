//! Recorded core captures. Plain data: playback has no way to repeat one.
use verlet_wire::DiagnosticRecord;

/// One entry of the session's diagnostic journal, in recorder receipt order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedDiagnostic {
    /// Recorder time relative to capture start, in microseconds.
    pub elapsed_us: u64,
    /// Number of stream events the recorder wrote before this entry.
    pub position: usize,
    /// Position since capture started, counting missed captures and starting
    /// at zero. Writes have their own sequence.
    pub sequence: u64,
    /// A capture or a loss report.
    pub kind: DiagnosticRecord,
}
