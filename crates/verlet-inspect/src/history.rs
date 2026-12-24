//! Short-lived, immutable projections of a focused chart. The store owns
//! only visible events. In particular it never pins calculation inputs.
#[cfg(feature = "ipc")]
mod store;

#[cfg(feature = "ipc")]
pub use store::HistoryStore;

use crate::{
    ShareId,
    snapshot::{Clock, Event, Observation, Time, Window},
};
use serde::{Deserialize, Serialize};
use std::{fmt, sync::Arc};
use uuid::Uuid;

const BUDGET: usize = 32 * 1024 * 1024;
pub const DEFAULT_LIMIT: usize = 128;
pub const MAX_LIMIT: usize = 512;

/// Independent of both the workspace and the current sharing interval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CaptureId(Uuid);

impl fmt::Display for CaptureId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
impl std::str::FromStr for CaptureId {
    type Err = uuid::Error;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.parse().map(Self)
    }
}

/// Absolute, inclusive times on the captured chart's source clock.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryQuery {
    pub share_id: ShareId,
    pub capture_id: CaptureId,
    pub chart_id: usize,
    pub key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_us: Option<Time>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_us: Option<Time>,
    #[serde(default = "default_limit")]
    pub limit: usize,
}
fn default_limit() -> usize {
    DEFAULT_LIMIT
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct History {
    pub share_id: ShareId,
    pub capture_id: CaptureId,
    pub chart_id: usize,
    pub key: String,
    pub clock: Clock,
    pub start_us: Time,
    pub end_us: Time,
    pub matching: usize,
    pub returned: usize,
    pub limited: bool,
    pub truncated: bool,
    pub pending: bool,
    pub events: Vec<Observation>,
}

#[cfg_attr(
    not(feature = "ipc"),
    expect(dead_code, reason = "only the store reads them")
)]
struct Trace {
    key: Box<str>,
    truncated: bool,
    pending: bool,
    events: Arc<[Observation]>,
}

/// A bounded projection assembled on the snapshot worker before publication.
#[derive(Default)]
pub struct ChartHistory {
    traces: Vec<Trace>,
    bytes: usize,
}
impl ChartHistory {
    /// Add one populated window in source order, accounting for diagnostic strings.
    pub fn push(
        &mut self,
        key: &str,
        window: &Window,
        events: impl ExactSizeIterator<Item = Observation>,
    ) {
        if self.bytes > BUDGET {
            return;
        }
        let count = events.len();
        self.bytes = self
            .bytes
            .saturating_add(key.len() + size_of::<Trace>())
            .saturating_add(count.saturating_mul(size_of::<Observation>()));
        if self.bytes > BUDGET {
            return;
        }
        let mut values = Vec::with_capacity(count);
        for event in events {
            self.bytes += match &event.event {
                Event::Gap { code, reason, .. } => code.capacity() + reason.capacity(),
                Event::Invalid { reason } => reason.capacity(),
                _ => 0,
            };
            if self.bytes > BUDGET {
                return;
            }
            values.push(event);
        }
        self.traces.push(Trace {
            key: key.into(),
            truncated: window.truncated,
            pending: window.pending,
            events: values.into(),
        });
    }
}

/// A read-only slice for local processing after releasing the store lock.
pub struct Interval {
    pub start: Time,
    pub end: Time,
    pub clock: Clock,
    pub truncated: bool,
    pub pending: bool,
    events: Arc<[Observation]>,
    range: std::ops::Range<usize>,
}

impl Interval {
    pub fn events(&self) -> &[Observation] {
        &self.events[self.range.clone()]
    }
}
