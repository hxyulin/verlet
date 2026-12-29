//! The shared time-series plot, with the state ribbon that only the desktop draws.
use crate::states::{Kind, Timeline};
use std::sync::Arc;
pub use verlet_ui::plot::*;

/// Discrete values over time. Fills cover sampled intervals only. A line spans
/// the time between two samples, where the value is unknown.
pub struct Ribbon {
    pub timeline: Arc<Timeline>,
    pub window: Window,
    pub inks: [Color; 5],
    pub warning: Color,
    pub marks: Vec<(u64, Color)>,
}

impl PartialEq for Ribbon {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.timeline, &other.timeline)
            && self.window == other.window
            && self.inks == other.inks
            && self.warning == other.warning
            && self.marks == other.marks
    }
}

// RXUI03-STUB A Ribbon::paint
