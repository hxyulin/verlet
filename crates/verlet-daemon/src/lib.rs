//! `verletd` shares one [`verlet_core::Runtime`] between processes.
//!
//! A [`Server`] owns the runtime and every attachment. A [`Client`] opens the
//! same sessions from another process over a per-user local endpoint. Both
//! speak `verlet.session.v1`: length-prefixed Protobuf that reuses the
//! `verlet.v1` messages of a recording for declarations, samples and gaps.
//!
//! Checked edits, procedure calls and journal cursors use the same session
//! and access checks as reads and watches.

mod client;
mod convert;
mod frame;
mod jobs;
mod launch;
mod lifecycle;
/// Raw protocol connections for a gateway.
pub mod relay;
mod server;

pub use verlet_wire::session::{PROTOCOL, pb};

pub use client::{connect, connect_or_start, connect_over};
pub use launch::launch_current;
pub use lifecycle::PreviousDaemon;
pub use server::{Limits, Server, Stop, serve};
pub use verlet_client::{
    Access, Attach, Attached, CheckedWrite, Client, Error, JournalEntry, LiveBoard, Observation,
    Observations, Overview, ParameterSnapshot, RecordingJob, RecordingState, RecordingStatus,
    Session, SessionId, SessionStatus, SessionSummary, Swd, Token, Trace, Uuid, Watch,
    WriteJournal, WritePermit,
};

/// Version of this build, reported in the handshake.
pub const BUILD: &str = env!("CARGO_PKG_VERSION");
/// Overrides the endpoint name. Tests use it to stay away from a running daemon.
pub const ENDPOINT_ENV: &str = "VERLET_DAEMON_ENDPOINT";

/// Name of the local endpoint inside the per-user Verlet directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint(String);

impl Endpoint {
    /// The user's daemon, or the name in [`ENDPOINT_ENV`] if set.
    pub fn from_env() -> Self {
        Self(std::env::var(ENDPOINT_ENV).unwrap_or_else(|_| "daemon".into()))
    }

    /// A separate endpoint. Use letters, digits and hyphens.
    pub fn named(name: impl Into<String>) -> Self {
        Self(name.into())
    }

    pub(crate) fn name(&self) -> &str {
        &self.0
    }
}
