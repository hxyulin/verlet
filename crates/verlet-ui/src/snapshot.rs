use crate::derived::End;
use std::sync::Arc;
use verlet_core::WatchEvent;

/// One immutable window of a signal's observations.
#[derive(Clone)]
pub struct Snapshot {
    pub events: Arc<[WatchEvent]>,
    pub before_us: Option<u64>,
    pub end: End,
    // Count observations (including gaps) within this reader generation.
    pub total: u64,
    pub generation: Arc<()>,
}

impl PartialEq for Snapshot {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.generation, &other.generation)
            && Arc::ptr_eq(&self.events, &other.events)
            && self.before_us == other.before_us
            && self.end == other.end
    }
}

impl Snapshot {
    pub fn new(events: Arc<[WatchEvent]>) -> Self {
        Self {
            total: events.len() as u64,
            events,
            before_us: None,
            end: End::Live,
            generation: Arc::new(()),
        }
    }

    pub fn latest(&self) -> Option<u64> {
        self.events.last().map(WatchEvent::time_us)
    }
}
