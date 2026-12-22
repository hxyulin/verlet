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
mod operations;
mod server;

/// Generated `verlet.session.v1` messages.
#[allow(missing_docs, clippy::large_enum_variant)]
pub mod pb {
    include!(concat!(env!("OUT_DIR"), "/verlet.session.v1.rs"));
}

use std::{fmt, str::FromStr};

pub use client::operations::{
    CheckedWrite, JournalEntry, ParameterSnapshot, WriteJournal, WritePermit,
};
pub use client::{
    Attach, Attached, Client, Observation, Session, SessionStatus, SessionSummary, Swd, Watch,
};
pub use jobs::{RecordingJob, RecordingState};
pub use launch::launch_current;
pub use server::{Limits, Server, Stop, serve};
pub use uuid::Uuid;

/// Protocol name that both sides send first.
pub const PROTOCOL: &str = "verlet.session.v1";
/// Version of this build, reported in the handshake.
pub const BUILD: &str = env!("CARGO_PKG_VERSION");
/// Overrides the endpoint name. Tests use it to stay away from a running daemon.
pub const ENDPOINT_ENV: &str = "VERLET_DAEMON_ENDPOINT";

/// A failure reported by the daemon or the connection, with the stable code
/// that the in-process API would give for the same cause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    code: String,
    message: String,
}

impl Error {
    pub(crate) fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    pub(crate) fn lost() -> Self {
        Self::new("disconnected", "the daemon connection closed")
    }

    pub(crate) fn invalid(message: &str) -> Self {
        Self::new("invalid_request", message)
    }

    pub(crate) fn malformed() -> Self {
        Self::new("invalid_message", "the daemon sent an unexpected message")
    }

    /// Stable code that scripts can match on.
    pub fn code(&self) -> &str {
        &self.code
    }

    /// Diagnostic text.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

impl From<verlet_core::Error> for Error {
    fn from(e: verlet_core::Error) -> Self {
        Self::new(e.code(), e.to_string())
    }
}

impl From<verlet_core::RuntimeError> for Error {
    fn from(e: verlet_core::RuntimeError) -> Self {
        Self::new(e.code(), e.to_string())
    }
}

impl From<verlet_recording::Error> for Error {
    fn from(_: verlet_recording::Error) -> Self {
        Self::malformed()
    }
}

impl From<Error> for verlet_recording::wire::pb::Failure {
    fn from(e: Error) -> Self {
        Self {
            code: e.code,
            message: e.message,
        }
    }
}

impl From<verlet_recording::wire::pb::Failure> for Error {
    fn from(f: verlet_recording::wire::pb::Failure) -> Self {
        Self {
            code: f.code,
            message: f.message,
        }
    }
}

/// Who can list and open an attachment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Only connections that present the session's token.
    Private,
    /// Any process of the same user.
    User,
}

impl fmt::Display for Access {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Self::Private => "private",
            Self::User => "user",
        })
    }
}

impl FromStr for Access {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Error> {
        match text {
            "private" => Ok(Self::Private),
            "user" => Ok(Self::User),
            _ => Err(Error::invalid("expected private or user access")),
        }
    }
}

/// One attachment of one daemon instance. An ID from an earlier instance is
/// unknown to a later one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SessionId {
    /// The daemon start that created the attachment.
    pub instance: Uuid,
    /// Attachment number within that instance, starting at one.
    pub number: u64,
}

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.instance, self.number)
    }
}

impl FromStr for SessionId {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Error> {
        let bad = || Error::invalid("expected a session ID from 'verlet attach'");
        let (instance, number) = text.rsplit_once('-').ok_or_else(bad)?;
        // Only the canonical spelling, so an ID has one text form.
        let parsed: Uuid = instance.parse().map_err(|_| bad())?;
        let count: u64 = number.parse().map_err(|_| bad())?;
        if parsed.to_string() != instance || count.to_string() != number {
            return Err(bad());
        }
        Ok(Self {
            instance: parsed,
            number: count,
        })
    }
}

/// Grants access to a private session from another connection.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Token(pub(crate) [u8; 16]);

impl Token {
    /// The bytes to hand to another process of the same user.
    pub fn to_bytes(self) -> [u8; 16] {
        self.0
    }

    /// A token received from the process that attached the session.
    pub fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(..)")
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_id_has_one_spelling() {
        let id = SessionId {
            instance: Uuid::from_u128(7),
            number: 12,
        };
        let text = id.to_string();
        assert_eq!(text, "00000000-0000-0000-0000-000000000007-12");
        assert_eq!(text.parse::<SessionId>().unwrap(), id);
        for bad in [
            "",
            "12",
            "00000000000000000000000000000007-12",
            "00000000-0000-0000-0000-000000000007",
            "00000000-0000-0000-0000-000000000007-",
            "00000000-0000-0000-0000-000000000007-+1",
            "00000000-0000-0000-0000-000000000007-x",
            "00000000-0000-0000-0000-000000000007-012",
        ] {
            assert_eq!(
                bad.parse::<SessionId>().unwrap_err().code(),
                "invalid_request",
                "{bad}"
            );
        }
    }
}
