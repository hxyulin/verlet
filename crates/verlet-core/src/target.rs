use std::fmt;

use crate::TargetId;

/// A discovered target and the connection through which it was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// Identity of the board or core.
    pub id: TargetId,
    /// Route to this target.
    pub connection: Connection,
}

/// The device, its selected function and the data path they provide.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Connection {
    /// Device that exposes the interface.
    pub device: Device,
    /// Function exposed by the device.
    pub interface: Interface,
    /// How the session exchanges data with the target.
    pub transport: Transport,
}

/// Kind of device that exposes the target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Device {
    /// Software that models a target.
    Mock,
    /// An external debug probe.
    Probe,
}

/// Device function used by a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interface {
    /// A software interface with no hardware handle.
    Virtual,
    /// The debug interface on a probe.
    Debug,
}

/// How data reaches the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// Direct calls within the host process.
    InProcess,
    /// Serial Wire Debug.
    Swd,
}

impl fmt::Display for Device {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Self::Probe => "probe",
            Self::Mock => "mock",
        })
    }
}

impl fmt::Display for Interface {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Self::Debug => "debug",
            Self::Virtual => "virtual",
        })
    }
}

impl fmt::Display for Transport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Self::Swd => "swd",
            Self::InProcess => "in-process",
        })
    }
}
