//! The client side of `verlet.session.v1`, without a transport.
//!
//! A workbench uses the same [`Client`] whether it reaches a session through a
//! socket, a webview message or a browser worker. The owner of the byte stream
//! sends [`hello`], passes the answer to [`connect`] and then drives the
//! [`Link`]. The crate builds for `wasm32-unknown-unknown`, opens no sockets and
//! starts no threads.
//!
//! Each call has an `_async` form. The form without the suffix waits on the
//! calling thread, so it is absent from wasm32 builds.

#[cfg(not(target_family = "wasm"))]
mod call;
mod client;
/// Conversions between core types and session messages, for both ends.
pub mod convert;
mod error;
mod outcome;
mod session;

use std::{fmt, str::FromStr};

#[cfg(not(target_family = "wasm"))]
pub use call::wait;
#[cfg(feature = "probe-rs")]
pub use client::board::LiveBoard;
pub use client::operations::{ParameterSnapshot, Trace, WriteJournal, WritePermit};
pub use client::{
    Client, Incoming, Link, MAX_HANDLES, MAX_REQUESTS, MAX_RESOURCES, MAX_WATCHES, Observation,
    Outgoing, Session, Watch, connect, hello,
};
pub use error::Error;
pub use outcome::{
    CheckedWrite, JournalEntry, Overview, RecordingJob, RecordingState, RecordingStatus,
};
pub use session::{Attach, Attached, Observations, SessionStatus, SessionSummary, Swd};
pub use uuid::Uuid;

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
pub struct Token([u8; 16]);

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
