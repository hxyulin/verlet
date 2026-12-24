//! Names, rates and failures of a serial port, without a driver.

use std::fmt;

/// Default line rate for a receive-only console.
pub const CONSOLE_BAUD: u32 = 115_200;
/// Default line rate for the firmware runtime.
pub const DEFAULT_BAUD: u32 = 921_600;
/// The slowest rate `open` accepts.
pub const MIN_BAUD: u32 = 1_200;
/// The fastest rate `open` accepts.
pub const MAX_BAUD: u32 = 12_000_000;
/// Longest port name `open` accepts, in bytes.
pub const MAX_PATH: usize = 1024;

/// A serial port that the operating system lists. Another process may hold it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortInfo {
    /// The name that opens the port, such as `/dev/ttyUSB0` or `COM3`.
    pub path: String,
    /// The product name of the USB device behind the port.
    pub product: Option<String>,
    /// The serial number of the USB device behind the port.
    pub serial_number: Option<String>,
}

/// Why a serial port did not open. Nothing stays open after a failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortError {
    /// The name is empty, too long or holds a control character.
    InvalidPath,
    /// The rate is outside [`MIN_BAUD`] to [`MAX_BAUD`].
    InvalidBaud(u32),
    /// No device has this name.
    NotFound(String),
    /// The name exists and is not a serial device.
    NotSerial(String),
    /// Another owner holds the port, in this process or another.
    Busy(String),
    /// The operating system refused the port or its settings.
    Io(String),
}

impl PortError {
    /// Stable code that scripts can match on.
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidPath | Self::NotSerial(_) => "invalid_port",
            Self::InvalidBaud(_) => "invalid_baud",
            Self::NotFound(_) => "port_not_found",
            Self::Busy(_) => "port_busy",
            Self::Io(_) => "port_failed",
        }
    }
}

impl fmt::Display for PortError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPath => f.write_str("invalid serial port name"),
            Self::InvalidBaud(baud) => write!(
                f,
                "unsupported baud rate {baud}, expected {MIN_BAUD} to {MAX_BAUD}"
            ),
            Self::NotFound(path) => write!(f, "no serial port {path}"),
            Self::NotSerial(path) => write!(f, "{path} is not a serial device"),
            Self::Busy(path) => write!(f, "serial port {path} is already in use"),
            Self::Io(reason) => write!(f, "serial port failed: {reason}"),
        }
    }
}

impl std::error::Error for PortError {}

/// Checks a port name and rate without touching any device.
///
/// # Errors
/// [`PortError::InvalidPath`] or [`PortError::InvalidBaud`].
pub fn validate(path: &str, baud: u32) -> Result<(), PortError> {
    if path.is_empty() || path.len() > MAX_PATH || path.chars().any(char::is_control) {
        return Err(PortError::InvalidPath);
    }
    if !(MIN_BAUD..=MAX_BAUD).contains(&baud) {
        return Err(PortError::InvalidBaud(baud));
    }
    Ok(())
}
