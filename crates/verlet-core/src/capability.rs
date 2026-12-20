use std::{fmt, str::FromStr};

use crate::{CapabilityId, Error, Signature};

/// Something a client can request from a capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Operation {
    /// Get one value.
    Read,
    /// Receive a stream of samples.
    Subscribe,
    /// Submit a whole value.
    Write,
    /// Call a procedure.
    Invoke,
}

impl fmt::Display for Operation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Self::Read => "read",
            Self::Subscribe => "subscribe",
            Self::Write => "write",
            Self::Invoke => "invoke",
        })
    }
}

/// Provider supplying an operation binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Local generator or a value supplied by a test.
    Mock,
    /// A typed value read from target RAM.
    Memory,
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Self::Memory => "memory",
            Self::Mock => "mock",
        })
    }
}

/// Readiness of one operation through one source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Availability {
    /// The provider has not checked the prerequisites.
    Unknown,
    /// A required feature is missing.
    Unsupported(String),
    /// A prerequisite is temporarily missing.
    Blocked(String),
    /// This operation can run.
    Available,
}

impl Availability {
    /// Provider's explanation for a blocked or unsupported binding.
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Blocked(reason) | Self::Unsupported(reason) => Some(reason),
            Self::Unknown | Self::Available => None,
        }
    }
}

impl fmt::Display for Availability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Self::Unknown => "unknown",
            Self::Unsupported(_) => "unsupported",
            Self::Blocked(_) => "blocked",
            Self::Available => "available",
        })
    }
}

/// A provider-defined role. Parse a [`Role`] to construct one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomRole(String);

/// Presentation hint. Only the declared operations determine access.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Role {
    /// A current measurement or state.
    Signal,
    /// A setting.
    Parameter,
    /// An action the target accepts or rejects.
    Procedure,
    /// An occurrence on the target.
    Event,
    /// Retained history.
    Trace,
    /// A provider's namespaced role.
    Custom(CustomRole),
}

impl FromStr for Role {
    type Err = Error;

    fn from_str(name: &str) -> Result<Self, Error> {
        Ok(match name {
            "signal" => Self::Signal,
            "parameter" => Self::Parameter,
            "procedure" => Self::Procedure,
            "event" => Self::Event,
            "trace" => Self::Trace,
            _ if name.contains('.')
                && crate::id::valid_path(name)
                && !name.contains(char::is_whitespace) =>
            {
                Self::Custom(CustomRole(name.to_owned()))
            }
            _ => return Err(Error::InvalidMetadata("role")),
        })
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Self::Signal => "signal",
            Self::Parameter => "parameter",
            Self::Procedure => "procedure",
            Self::Event => "event",
            Self::Trace => "trace",
            Self::Custom(name) => &name.0,
        })
    }
}

/// A provider-defined unit. Parse a [`Unit`] to construct one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomUnit(String);

/// Unit of a decoded scalar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unit {
    /// Number of occurrences.
    Count,
    /// Angular velocity.
    RadiansPerSecond,
    /// A unit supplied by the provider, preserved verbatim.
    Custom(CustomUnit),
}

impl FromStr for Unit {
    type Err = Error;

    fn from_str(name: &str) -> Result<Self, Error> {
        Ok(match name {
            "count" => Self::Count,
            "rad/s" => Self::RadiansPerSecond,
            _ if !name.is_empty() && name.trim() == name && !name.contains(char::is_control) => {
                Self::Custom(CustomUnit(name.to_owned()))
            }
            _ => return Err(Error::InvalidMetadata("unit")),
        })
    }
}

impl fmt::Display for Unit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Self::Count => "count",
            Self::RadiansPerSecond => "rad/s",
            Self::Custom(symbol) => &symbol.0,
        })
    }
}

/// Describes one capability independently of the chosen operation.
#[derive(Debug, Clone, PartialEq)]
pub struct Capability {
    /// Stable, namespaced identity.
    pub id: CapabilityId,
    /// Dotted position in the display tree.
    pub path: String,
    /// Presentation hints, possibly empty.
    pub roles: Vec<Role>,
    /// Type contracts independent of bindings and their availability.
    pub operations: Vec<Signature>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_spellings_are_canonical_and_extensions_round_trip() {
        assert_eq!("signal".parse::<Role>().unwrap(), Role::Signal);
        assert_eq!("rad/s".parse::<Unit>().unwrap(), Unit::RadiansPerSecond);
        assert_eq!("count".parse::<Unit>().unwrap(), Unit::Count);
        assert_eq!(
            "lab.voltage".parse::<Role>().unwrap().to_string(),
            "lab.voltage"
        );
        assert_eq!("mV".parse::<Unit>().unwrap().to_string(), "mV");
        assert!("voltage".parse::<Role>().is_err());
        assert!("lab..voltage".parse::<Role>().is_err());
        assert!(" rad/s".parse::<Unit>().is_err());
        for invalid in ["", "a..b", "two words", "test\n"] {
            assert!(invalid.parse::<CapabilityId>().is_err());
            assert!(invalid.parse::<crate::TargetId>().is_err());
        }
    }
}
