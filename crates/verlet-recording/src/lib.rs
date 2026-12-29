//! Capture typed Verlet watches to MCAP and seek through them without a live session.
//!
//! A recording also keeps each core capture that a user requests meanwhile.
//! [`Recording::diagnostics`] returns them.
//!
//! A file can also hold the raw events of CAN buses, one channel per bus.
//! [`BusCapture`] writes them and [`Recording::buses`] returns them.
//!
//! A file can hold one task trace: the scheduler events of a target with
//! its task labels. [`TraceWriter`] writes it and [`Recording::trace`]
//! returns it.
mod can;
mod capture;
pub mod trigger;
pub use trigger::{Bound, Control, Edge, Progress, Slope, Trigger};
pub use wire::pb::Trigger as RecordedTrigger;
mod change;
mod diagnostic;
mod observer;
pub use observer::{ObserverLog, ObserverWriter};
mod playback;
mod recovery;
/// Streaming statistics for recorded signals.
pub mod summary;
#[cfg(not(target_arch = "wasm32"))]
pub use recovery::recover;
pub use recovery::{has_checkpoint, salvage};
mod trace;
/// The `verlet.v1` Protobuf forms of declarations, values and events, from
/// [`verlet_wire`]. The session daemon sends the same messages that a
/// recording stores. A fallible conversion returns [`verlet_wire::Error`],
/// which converts into [`Error::Invalid`].
pub mod wire {
    pub use verlet_wire::{
        Body, Event, Finish, Frame, Note, backtrace, change, clock, decode, describe, descriptor,
        diagnostic, diagnostic_event, encode, event, frame, journal, parse_backtrace,
        parse_diagnostic, pb, select, selection, start, stream,
    };
}

pub use can::{Bus, BusCapture, BusStats};
pub use capture::{Capture, MemoryCapture, Request, Stats};
pub use change::Change;
pub use diagnostic::RecordedDiagnostic;
pub use playback::{Event, Recording};
pub use trace::{Trace, TraceRecord, TraceStats, TraceTask, TraceWriter};
/// The scheduler events and the reducer that rebuilds task lanes from them.
pub use verlet_trace;
pub use verlet_wire::{ChangeKind, Checked, DiagnosticRecord, Outcome, RecordedWrite, Stream};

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
    /// Stopped while armed.
    #[error("recording stopped before the trigger")]
    NotTriggered,
    /// Invalid recording or unsupported declaration.
    #[error("{0}")]
    Invalid(&'static str),
}

impl From<verlet_wire::Error> for Error {
    fn from(_: verlet_wire::Error) -> Self {
        Self::Invalid("invalid Verlet declaration or value")
    }
}

const SCHEMA: &str = "verlet.v1.Frame";
// Optional events, kept apart from the stream channels and their strict frames.
const EVENT_SCHEMA: &str = "verlet.v1.Event";
const EVENT_TOPIC: &str = "/verlet/events";
use verlet_wire::DESCRIPTOR;
const MAX_FRAME: usize = 4 * 1024 * 1024;

// Keep the initial in-memory replay format symmetric. A capture must never
// silently grow past what the player can open. Finish records are separate.
const MAX_BYTES: usize = 128 * 1024 * 1024;
const MAX_EVENTS: usize = 2_000_000;
