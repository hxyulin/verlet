//! Host-side calculations shared by desktop views and headless callers.

pub mod derived;
pub mod trials;
pub use verlet_inspect::snapshot;

/// Maximum retained observations per desktop history, including warm-up.
pub const HISTORY_LIMIT: usize = 10_000;
/// Maximum desktop lookback on the source clock, in microseconds.
pub const HISTORY_US: u64 = 10_000_000;
