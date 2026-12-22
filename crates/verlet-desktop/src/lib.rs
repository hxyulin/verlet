//! Host-side calculations shared by desktop views and headless callers.

pub mod trials;
pub use verlet_inspect::snapshot;
pub use verlet_ui::{HISTORY_LIMIT, HISTORY_US, derived};
