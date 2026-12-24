use std::fmt;

use verlet_core::probe::{board::BoardError, inspection};

/// A failure reported by the daemon or the connection, with the stable code
/// that the in-process API would give for the same cause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    code: String,
    message: String,
}

impl Error {
    /// A failure with a stable code and a diagnostic text.
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    /// The connection closed before a reply arrived.
    pub fn lost() -> Self {
        Self::new("disconnected", "the daemon connection closed")
    }

    /// A request that must not be sent or accepted.
    pub fn invalid(message: &str) -> Self {
        Self::new("invalid_request", message)
    }

    /// A message that does not follow the protocol.
    pub fn malformed() -> Self {
        Self::new("invalid_message", "the daemon sent an unexpected message")
    }

    /// A mutation that may or may not have reached its target.
    pub fn uncertain() -> Self {
        Self::new(
            "outcome_unknown",
            "no reliable reply after submitting the operation. Check the target before retrying",
        )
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

impl From<verlet_wire::Error> for Error {
    fn from(_: verlet_wire::Error) -> Self {
        Self::malformed()
    }
}

impl From<Error> for verlet_wire::pb::Failure {
    fn from(e: Error) -> Self {
        Self {
            code: e.code,
            message: e.message,
        }
    }
}

impl From<verlet_wire::pb::Failure> for Error {
    fn from(f: verlet_wire::pb::Failure) -> Self {
        Self {
            code: f.code,
            message: f.message,
        }
    }
}

impl From<BoardError> for Error {
    fn from(e: BoardError) -> Self {
        Self::new(e.code(), e.to_string())
    }
}

impl From<inspection::Error> for Error {
    fn from(e: inspection::Error) -> Self {
        Self::new(e.code(), e.to_string())
    }
}
