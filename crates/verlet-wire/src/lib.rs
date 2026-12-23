//! The `verlet.v1` and `verlet.session.v1` Protobuf messages and their
//! conversions to and from [`verlet_core`] types.
//!
//! A recording stores `verlet.v1` frames. The session daemon sends the same
//! frames inside `verlet.session.v1`. This crate depends on neither MCAP, a
//! compressor nor an async runtime, and it builds for `wasm32-unknown-unknown`.

/// Typed CAN observer conversions shared by live and recorded histories.
#[cfg(feature = "can")]
pub mod can;
mod change;
mod diagnostic;
mod recording;
/// The `verlet.session.v1` messages with the target, catalog and reading conversions.
pub mod session;

/// Generated `verlet.v1` messages.
#[allow(missing_docs)]
pub mod pb {
    include!(concat!(env!("OUT_DIR"), "/verlet.v1.rs"));
}

use std::fmt;

pub use change::{ChangeKind, Checked, Outcome, RecordedWrite};
pub use diagnostic::{
    DiagnosticRecord, backtrace, diagnostic, diagnostic_event, parse_backtrace, parse_diagnostic,
};
pub use pb::{Event, Finish, Frame, event::Body as Note, frame::Body};
pub use recording::{
    Stream, change, clock, decode, describe, descriptor, encode, event, frame, journal, select,
    selection, start, stream,
};

/// The encoded file descriptor set of `recording.proto`. A recording embeds
/// it as the schema of its channels.
pub const DESCRIPTOR: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/recording.bin"));

/// A message that holds no valid Verlet declaration or value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Error(());

pub(crate) const BAD: Error = Error(());

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid Verlet declaration or value")
    }
}

impl std::error::Error for Error {}
