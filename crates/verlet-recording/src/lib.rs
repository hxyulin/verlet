//! Capture typed Verlet watches to MCAP and seek through them without a live session.
mod capture;
mod change;
mod playback;
/// The `verlet.v1` Protobuf forms of declarations, values and events. The
/// session daemon sends the same messages that a recording stores.
pub mod wire;

pub use capture::{Capture, Request, Stats};
pub use change::{Change, ChangeKind, Checked, Outcome, RecordedWrite};
pub use playback::{Event, Recording, Stream};

/// Capture or playback failure.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Could not open or flush the capture.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// The MCAP reader or writer rejected a record.
    #[error("MCAP: {0}")]
    Mcap(#[from] mcap::McapError),
    /// A live session failed. Retained events precede the failure in the file.
    #[error(transparent)]
    Live(#[from] verlet_core::Error),
    /// The writer finalized all events that fit the playback budget.
    #[error("recording limit reached, saved the playable prefix")]
    Limit,
    /// Invalid recording or unsupported declaration.
    #[error("{0}")]
    Invalid(&'static str),
}

const SCHEMA: &str = "verlet.v1.Frame";
// Optional events, kept apart from the stream channels and their strict frames.
const EVENT_SCHEMA: &str = "verlet.v1.Event";
const EVENT_TOPIC: &str = "/verlet/events";
const DESCRIPTOR: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/recording.bin"));
const MAX_FRAME: usize = 4 * 1024 * 1024;

// Keep the initial in-memory replay format symmetric. A capture must never
// silently grow past what the player can open. Finish records are separate.
const MAX_BYTES: usize = 128 * 1024 * 1024;
const MAX_EVENTS: usize = 2_000_000;
