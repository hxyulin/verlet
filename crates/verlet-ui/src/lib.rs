//! Views and calculations that the desktop and the browser both mount. Nothing
//! here opens a probe, a daemon connection, a file or a dialog.

pub mod analysis;
pub mod board;
pub mod chart;
pub mod color;
pub mod derived;
pub mod drag;
pub mod history;
pub mod layout;
pub mod measure;
pub mod plot;
mod snapshot;
pub mod style;
pub mod tasks;
pub mod tracks;
pub mod viewer;

pub use snapshot::Snapshot;

/// Maximum retained observations per history, including warm-up.
pub const HISTORY_LIMIT: usize = 10_000;
/// Maximum lookback on the source clock, in microseconds.
pub const HISTORY_US: u64 = 10_000_000;

/// The value axis a trace is scaled against.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Left,
    Right,
}
