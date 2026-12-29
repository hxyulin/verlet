use std::fmt;

use crate::{Availability, BindingId, CapabilityId, Operation, Selector, TargetId};

/// An observation that a source could not supply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceError {
    /// A missing observation. The next sample can still succeed.
    Gap(String),
    /// A source failure. Probe polls tolerate a short run of these.
    Failed(String),
    /// Retrying cannot fix this transfer (for example, an invalid address).
    Permanent(String),
    /// The entire target has gone away.
    Disconnected,
}

impl fmt::Display for SourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Gap(reason) => write!(f, "missing sample: {reason}"),
            Self::Failed(reason) | Self::Permanent(reason) => write!(f, "source failed: {reason}"),
            Self::Disconnected => f.write_str("target disconnected"),
        }
    }
}

impl std::error::Error for SourceError {}

/// A write or invocation that reached its handler. Only a rejection confirms
/// that the target left the requested change unapplied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallError {
    /// The target declined the request without applying it.
    Rejected(String),
    /// The handler cannot confirm whether the operation took effect.
    Failed(String),
    /// The connection closed before the outcome was known.
    Disconnected,
}

impl fmt::Display for CallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rejected(reason) => write!(f, "request rejected: {reason}"),
            Self::Failed(reason) => write!(f, "outcome unknown: {reason}"),
            Self::Disconnected => f.write_str("outcome unknown: target disconnected"),
        }
    }
}

impl std::error::Error for CallError {}

/// Why a watch missed one or more samples. The next sample can still succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GapReason {
    /// The acquisition driver ran after one or more deadlines had passed.
    LatePoll,
    /// This reader fell behind and the shared buffer discarded its next observations.
    BufferOverrun,
    /// The selected index was valid for the schema but absent in this sample.
    ElementAbsent { index: usize, len: usize },
    /// The source missed an observation shared by all selections.
    Source(String),
}

impl GapReason {
    /// Stable classification independent of the source's diagnostic text.
    pub fn code(&self) -> &'static str {
        match self {
            Self::LatePoll => "late_poll",
            Self::BufferOverrun => "buffer_overrun",
            Self::ElementAbsent { .. } => "element_absent",
            Self::Source(_) => "sample_gap",
        }
    }
}

impl fmt::Display for GapReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LatePoll | Self::BufferOverrun => f.write_str(self.code()),
            Self::ElementAbsent { index, len } => {
                write!(f, "index {index} is absent from an array of length {len}")
            }
            Self::Source(reason) => f.write_str(reason),
        }
    }
}

/// A configuration, session or acquisition failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// No discovered target has this ID.
    UnknownTarget(TargetId),
    /// The target has no capability with this ID.
    UnknownCapability(CapabilityId),
    /// Invalid field in a descriptor.
    InvalidMetadata(&'static str),
    /// The target already has a capability with this identity.
    DuplicateCapability(CapabilityId),
    /// The selector is incompatible with the schema or value structure.
    InvalidSelection(Selector),
    /// The array is too short for this index in the current observation.
    ElementAbsent { index: usize, len: usize },
    /// The caller supplied an invalid value before dispatch.
    TypeMismatch(CapabilityId),
    /// A source or handler returned a value outside its declared shape.
    InvalidResult(CapabilityId, Operation),
    /// A write or invocation failed after dispatch.
    Call {
        id: CapabilityId,
        operation: Operation,
        cause: CallError,
    },
    /// The capability does not advertise this operation.
    UnsupportedOperation(CapabilityId, Operation),
    /// A binding exists but its prerequisites are unmet.
    Unavailable(CapabilityId, Operation, Availability),
    /// The named route does not serve this operation.
    UnknownBinding(BindingId),
    /// No candidate provides the requested timestamp domain.
    ClockMismatch(CapabilityId),
    /// A managed device cannot accept another pending request.
    QueueFull,
    /// Another handle is already writing this capability.
    WriteBusy(CapabilityId),
    /// The caller revoked this write before dispatch.
    WriteCancelled(CapabilityId),
    /// Another owner holds this probe interface, in this process or another.
    ProbeBusy,
    /// A live image differs from the selected ELF.
    ArtifactMismatch,
    /// The expected firmware publication has no fresh evidence.
    IdentityUnavailable,
    /// RAM was readable, but the SDK identity marker never appeared.
    IdentityNotPublished,
    /// The probe could not read the identity block at the ELF's address.
    IdentityRead { address: u64, cause: SourceError },
    /// The selected build ID was present but the firmware did not advance its counter.
    HeartbeatStalled,
    /// The stream has stopped or its last watch detached.
    StreamClosed,
    /// The requested rate is outside the supported range.
    InvalidRate(u32),
    /// The target clock cannot represent the requested time.
    TimeOverflow,
    /// The source failed to supply an observation.
    Source(SourceError),
    /// The target has no task profiler that this session can drain.
    TraceUnsupported,
}

impl Error {
    /// Stable code that scripts can match on.
    pub fn code(&self) -> &'static str {
        match self {
            Self::ArtifactMismatch => "artifact_mismatch",
            Self::IdentityUnavailable
            | Self::IdentityNotPublished
            | Self::IdentityRead { .. }
            | Self::HeartbeatStalled => "identity_unavailable",
            Self::UnknownTarget(_) => "unknown_target",
            Self::UnknownCapability(_) => "unknown_capability",
            Self::InvalidMetadata(_) => "invalid_metadata",
            Self::DuplicateCapability(_) => "duplicate_capability",
            Self::InvalidSelection(_) => "invalid_selection",
            Self::ElementAbsent { .. } => "element_absent",
            Self::TypeMismatch(_) => "type_mismatch",
            Self::InvalidResult(..) => "invalid_result",
            Self::Call {
                cause: CallError::Rejected(_),
                ..
            } => "rejected",
            Self::Call {
                cause: CallError::Failed(_) | CallError::Disconnected,
                ..
            } => "outcome_unknown",
            Self::UnsupportedOperation(..) => "unsupported_operation",
            Self::Unavailable(..) => "binding_unavailable",
            Self::UnknownBinding(_) => "unknown_binding",
            Self::ClockMismatch(_) => "clock_mismatch",
            Self::QueueFull => "queue_full",
            Self::WriteBusy(_) => "write_busy",
            Self::WriteCancelled(_) => "write_cancelled",
            Self::ProbeBusy => "probe_busy",
            Self::StreamClosed => "stream_closed",
            Self::InvalidRate(_) => "invalid_rate",
            Self::TimeOverflow => "time_overflow",
            Self::Source(SourceError::Gap(_)) => "sample_gap",
            Self::Source(SourceError::Failed(_) | SourceError::Permanent(_)) => "source_failed",
            Self::Source(SourceError::Disconnected) => "disconnected",
            Self::TraceUnsupported => "trace_unsupported",
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ArtifactMismatch => {
                f.write_str("Wrong firmware. Select the running build’s ELF.")
            }
            Self::IdentityUnavailable => f.write_str(
                "Verlet could not confirm which firmware is running. Open the ELF you flashed, check that the board is running, then retry.",
            ),
            Self::IdentityNotPublished => f.write_str(
                "RAM is readable, but no firmware ID appeared within 1 s. Reload the flashed ELF. If it matches, check for a halt or fault during startup.",
            ),
            Self::IdentityRead { address, cause } => write!(
                f, "Could not read the firmware ID at {address:#010x}. Check board power and the SWD clock. {cause}"
            ),
            Self::HeartbeatStalled => f.write_str(
                "The board reported this build ID, but its loop counter did not advance. Check for a halted CPU or a stalled control loop, then retry.",
            ),
            Self::UnknownTarget(id) => write!(f, "unknown target {id}"),
            Self::UnknownCapability(id) => write!(f, "unknown capability {id}"),
            Self::InvalidMetadata(field) => write!(f, "invalid {field}"),
            Self::DuplicateCapability(id) => write!(f, "duplicate capability {id}"),
            Self::InvalidSelection(step) => write!(f, "invalid selection at {step}"),
            Self::ElementAbsent { index, len } => GapReason::ElementAbsent {
                index: *index,
                len: *len,
            }
            .fmt(f),
            Self::TypeMismatch(id) => write!(f, "value does not match the schema for {id}"),
            Self::InvalidResult(id, op) => {
                write!(f, "{op} for {id} returned a value that violates its schema")
            }
            Self::Call {
                id,
                operation,
                cause,
            } => write!(f, "{operation} for {id}: {cause}"),
            Self::UnsupportedOperation(id, op) => write!(f, "{id} does not support {op}"),
            Self::Unavailable(id, op, status) => {
                write!(f, "{op} for {id} is {status}")?;
                if let Some(reason) = status.reason() {
                    write!(f, ": {reason}")?;
                }
                Ok(())
            }
            Self::UnknownBinding(id) => write!(f, "unknown binding {id}"),
            Self::ClockMismatch(id) => {
                write!(f, "no binding for {id} provides the requested clock")
            }
            Self::QueueFull => f.write_str("device read queue is full"),
            Self::WriteBusy(id) => write!(f, "a write to {id} is in progress"),
            Self::WriteCancelled(id) => write!(f, "write to {id} cancelled before dispatch"),
            Self::ProbeBusy => f.write_str("Probe is in use. Join the existing session or close the other probe connection and retry."),
            Self::StreamClosed => f.write_str("stream closed"),
            Self::InvalidRate(rate) => {
                write!(f, "unsupported subscription rate {rate} Hz")
            }
            Self::TimeOverflow => f.write_str("target clock overflow"),
            Self::Source(error) => error.fmt(f),
            Self::TraceUnsupported => f.write_str("the target serves no task trace"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Source(error) | Self::IdentityRead { cause: error, .. } => Some(error),
            Self::Call { cause, .. } => Some(cause),
            _ => None,
        }
    }
}
