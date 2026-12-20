use std::{fmt, str::FromStr};

use crate::Error;

fn valid_name(name: &str) -> bool {
    !name.is_empty() && !name.chars().any(|c| c.is_control() || c.is_whitespace())
}

pub(crate) fn valid_path(path: &str) -> bool {
    !path.chars().any(char::is_control) && path.split('.').all(|part| !part.trim().is_empty())
}

macro_rules! identifier {
    ($(#[$doc:meta])* $name:ident, $kind:literal) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        pub struct $name(String);

        impl $name {
            /// Returns the exact spelling supplied by the provider.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl FromStr for $name {
            type Err = Error;

            fn from_str(name: &str) -> Result<Self, Self::Err> {
                if !valid_name(name) || !valid_path(name) {
                    return Err(Error::InvalidMetadata($kind));
                }
                Ok(Self(name.to_owned()))
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.pad(self.as_str())
            }
        }
    };
}

identifier!(
    /// Identifies a target across discovery and session requests.
    TargetId,
    "target ID"
);
identifier!(
    /// Identifies a capability independently of its display path.
    CapabilityId,
    "capability ID"
);
identifier!(
    /// Identifies one route within a capability and operation on this connection.
    BindingId,
    "binding ID"
);
