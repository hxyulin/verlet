//! A host serial port as the byte pipe of a link.
//!
//! The port runs at 8 data bits, no parity, one stop bit and no flow
//! control. One [`SerialPort`] holds a port: a second [`open`] of the same
//! device fails with [`PortError::Busy`], in this process and in any other.

use crate::byte_history::History;
use crate::owner::SessionOwner;
use crate::provider::Driver;
use crate::{
    Connection, ConsoleChunk, Device, Error, Interface, Runtime, RuntimeError, SERIAL_CHUNK_BYTES,
    Session, SessionId, Target, TargetId, Transport,
};
use std::collections::BTreeSet;
use std::fmt;
use std::io::{self, Read as _, Write as _};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use super::Pipe;

/// Default line rate for a receive-only console.
pub const CONSOLE_BAUD: u32 = 115_200;
/// Default line rate for the firmware runtime.
pub const DEFAULT_BAUD: u32 = 921_600;
/// The slowest rate [`open`] accepts.
pub const MIN_BAUD: u32 = 1_200;
/// The fastest rate [`open`] accepts.
pub const MAX_BAUD: u32 = 12_000_000;
/// Longest port name [`open`] accepts, in bytes.
pub const MAX_PATH: usize = 1024;

/// A full transmit buffer may take this long to drain before a write fails.
const WRITE_TIMEOUT: Duration = Duration::from_millis(500);
/// The shortest wait the port driver takes. Zero means forever on Windows.
const MIN_WAIT: Duration = Duration::from_millis(1);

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

/// The ports this process has open, by their device identity.
static CLAIMED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
static RELEASED: Condvar = Condvar::new();

/// Holds one port for one owner within this process. The operating system
/// lock only covers other processes on every platform.
struct Claim(String);

impl Claim {
    fn take(path: &str) -> Result<Self, PortError> {
        let key = device_key(path)?;
        // Detach can return while the previous worker finishes a read. Allow
        // a short handoff without retrying device opens or sending any data.
        let claimed = CLAIMED.lock().unwrap_or_else(|e| e.into_inner());
        let (mut claimed, _) = RELEASED
            .wait_timeout_while(claimed, Duration::from_millis(50), |ports| {
                ports.contains(&key)
            })
            .unwrap_or_else(|e| e.into_inner());
        if !claimed.insert(key.clone()) {
            return Err(PortError::Busy(path.into()));
        }
        Ok(Self(key))
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        CLAIMED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
        RELEASED.notify_all();
    }
}

/// One spelling per device, so a symbolic link names the port it points to.
/// Fails before anything opens if the name is not a character device.
#[cfg(unix)]
fn device_key(path: &str) -> Result<String, PortError> {
    use std::os::unix::fs::FileTypeExt as _;

    let missing = |error: io::Error| match error.kind() {
        io::ErrorKind::NotFound => PortError::NotFound(path.into()),
        _ => PortError::Io(format!("{path}: {error}")),
    };
    let real = std::fs::canonicalize(path).map_err(missing)?;
    if !std::fs::metadata(&real)
        .map_err(missing)?
        .file_type()
        .is_char_device()
    {
        return Err(PortError::NotSerial(path.into()));
    }
    Ok(real.to_string_lossy().into_owned())
}

/// `COM3`, `com3` and `\\.\COM3` name one port.
#[cfg(not(unix))]
#[allow(clippy::unnecessary_wraps)]
fn device_key(path: &str) -> Result<String, PortError> {
    let name = path.strip_prefix(r"\\.\").unwrap_or(path);
    Ok(name.to_ascii_uppercase())
}

/// A pseudo terminal has no line rate, and the macOS call that sets one
/// rejects it. Pseudo terminals are the `/dev/ttys<number>` devices.
#[cfg(target_vendor = "apple")]
fn line_rate(device: &str, baud: u32) -> u32 {
    let pseudo = device
        .strip_prefix("/dev/ttys")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    if pseudo { 0 } else { baud }
}

#[cfg(not(target_vendor = "apple"))]
fn line_rate(_device: &str, baud: u32) -> u32 {
    baud
}

/// An open serial port. Dropping it closes the port and releases it.
pub struct SerialPort {
    port: Box<dyn serialport::SerialPort>,
    /// The wait the port driver currently has.
    timeout: Duration,
    opened: Instant,
    path: String,
    baud: u32,
    _claim: Claim,
}

impl fmt::Debug for SerialPort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SerialPort")
            .field("path", &self.path)
            .field("baud", &self.baud)
            .finish_non_exhaustive()
    }
}

/// Opens `path` for one owner at `baud`, 8N1 with no flow control, and
/// discards input that arrived before.
///
/// # Errors
/// Rejects an invalid name or rate before it touches the device. Reports a
/// missing device, one that is not a serial port, one that is in use and
/// any refusal by the operating system.
pub fn open(path: &str, baud: u32) -> Result<SerialPort, PortError> {
    let port = open_port(path, baud)?;
    // Bytes from before this owner belong to no request of its own.
    let _ = port.port.clear(serialport::ClearBuffer::Input);
    Ok(port)
}

fn open_port(path: &str, baud: u32) -> Result<SerialPort, PortError> {
    validate(path, baud)?;
    let claim = Claim::take(path)?;
    let port = serialport::new(path, line_rate(&claim.0, baud))
        .data_bits(serialport::DataBits::Eight)
        .parity(serialport::Parity::None)
        .stop_bits(serialport::StopBits::One)
        .flow_control(serialport::FlowControl::None)
        .timeout(WRITE_TIMEOUT)
        .open()
        .map_err(|error| match error.kind {
            // The driver reports a port another process holds this way.
            serialport::ErrorKind::NoDevice => PortError::Busy(path.into()),
            serialport::ErrorKind::Io(io::ErrorKind::NotFound) => PortError::NotFound(path.into()),
            _ => PortError::Io(format!("{path}: {error}")),
        })?;
    Ok(SerialPort {
        port,
        timeout: WRITE_TIMEOUT,
        opened: Instant::now(),
        path: path.into(),
        baud,
        _claim: claim,
    })
}

impl SerialPort {
    /// The name this port opened under.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The requested line rate.
    pub fn baud(&self) -> u32 {
        self.baud
    }

    fn wait(&mut self, timeout: Duration) -> io::Result<()> {
        let timeout = timeout.max(MIN_WAIT);
        if timeout != self.timeout {
            self.port.set_timeout(timeout)?;
            self.timeout = timeout;
        }
        Ok(())
    }
}

impl Pipe for SerialPort {
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.wait(WRITE_TIMEOUT)?;
        self.port.write_all(bytes)
    }

    fn read(&mut self, buffer: &mut [u8], wait: Duration) -> io::Result<usize> {
        self.wait(wait)?;
        match self.port.read(buffer) {
            // A readable port with nothing to read has lost its device.
            Ok(0) => Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the serial port closed",
            )),
            Ok(count) => Ok(count),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::TimedOut
                        | io::ErrorKind::WouldBlock
                        | io::ErrorKind::Interrupted
                ) =>
            {
                Ok(0)
            }
            Err(error) => Err(error),
        }
    }

    fn elapsed(&self) -> Duration {
        self.opened.elapsed()
    }
}

#[derive(Debug)]
pub(crate) struct Console {
    pub(crate) baud: u32,
    history: Mutex<History>,
}

impl Runtime {
    /// Open an exclusive, receive-only 8N1 console. The worker keeps reading
    /// while clients come and go. It never sends a handshake or any payload.
    ///
    /// # Errors
    /// Returns a port error for invalid settings, a missing port or a busy one.
    pub fn attach_serial_console(
        &self,
        id: TargetId,
        path: &str,
        baud: u32,
    ) -> Result<SessionId, RuntimeError> {
        validate(path, baud).map_err(RuntimeError::Port)?;
        let path = path.to_owned();
        self.start_worker(move |_| {
            let mut port = open_port(&path, baud).map_err(RuntimeError::Port)?;
            let target = Target {
                id,
                connection: Connection {
                    device: Device::Serial,
                    interface: Interface::Console,
                    transport: Transport::Usart,
                },
            };
            let mut owner = SessionOwner::new(target, Driver::Uncached(Instant::now()));
            let console = Arc::new(Console {
                baud,
                history: Mutex::default(),
            });
            owner.session.serial_console = Some(console.clone());
            Ok((owner.open()?, move || {
                let mut buffer = [0; SERIAL_CHUNK_BYTES];
                while owner.session.shared.check_open().is_ok() {
                    // Bound the time until detach can close an idle port.
                    match port.read(&mut buffer, Duration::from_millis(10)) {
                        Ok(0) => continue,
                        Ok(n) => console
                            .history
                            .lock()
                            .expect("serial history poisoned")
                            .push(&buffer[..n]),
                        Err(_) => break,
                    }
                }
                drop(owner);
            }))
        })
    }
}

impl Session {
    /// Read retained serial bytes without touching the port. Start at zero
    /// and advance to the returned offset plus byte count.
    ///
    /// # Errors
    /// The session closed, is not a console, or the cursor is past its tail.
    pub fn read_serial(&self, cursor: u64) -> Result<ConsoleChunk, Error> {
        self.shared.check_open()?;
        let console = self.serial_console.as_ref().ok_or(Error::InvalidMetadata(
            "a raw serial console session is required",
        ))?;
        console
            .history
            .lock()
            .expect("serial history poisoned")
            .read(cursor, SERIAL_CHUNK_BYTES)
            .ok_or(Error::InvalidMetadata(
                "serial cursor past the end of the stream",
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_names_and_rates_fail_before_any_device_opens() {
        assert_eq!(validate("", DEFAULT_BAUD), Err(PortError::InvalidPath));
        assert_eq!(
            validate("/dev/tty\0", DEFAULT_BAUD),
            Err(PortError::InvalidPath)
        );
        assert_eq!(
            validate("/dev/tty\n", DEFAULT_BAUD),
            Err(PortError::InvalidPath)
        );
        let long = "a".repeat(MAX_PATH + 1);
        assert_eq!(validate(&long, DEFAULT_BAUD), Err(PortError::InvalidPath));
        for baud in [0, MIN_BAUD - 1, MAX_BAUD + 1, u32::MAX] {
            let error = open("/dev/verlet-no-such-port", baud).unwrap_err();
            assert_eq!(error, PortError::InvalidBaud(baud));
            assert_eq!(error.code(), "invalid_baud");
        }
        assert_eq!(validate("COM3", MIN_BAUD), Ok(()));
        assert_eq!(validate("/dev/ttyUSB0", MAX_BAUD), Ok(()));
    }

    #[cfg(unix)]
    #[test]
    fn a_missing_or_non_serial_device_fails_closed() {
        let missing = open("/dev/verlet-no-such-port", DEFAULT_BAUD).unwrap_err();
        assert_eq!(missing.code(), "port_not_found");
        // A directory and a regular file are no character devices.
        let dir = std::env::temp_dir();
        let error = open(&dir.to_string_lossy(), DEFAULT_BAUD).unwrap_err();
        assert_eq!(error.code(), "invalid_port");
        // A character device that is not a terminal refuses its settings.
        let error = open("/dev/null", DEFAULT_BAUD).unwrap_err();
        assert_eq!(error.code(), "port_failed");
        // Neither failure left a claim behind.
        let again = open("/dev/null", DEFAULT_BAUD).unwrap_err();
        assert_eq!(again.code(), "port_failed");
    }

    #[cfg(target_vendor = "apple")]
    #[test]
    fn only_a_pseudo_terminal_skips_the_line_rate() {
        assert_eq!(line_rate("/dev/ttys004", 921_600), 0);
        assert_eq!(line_rate("/dev/ttys", 921_600), 921_600);
        assert_eq!(line_rate("/dev/tty.usbserial-A1", 921_600), 921_600);
        assert_eq!(line_rate("/dev/cu.usbmodem1101", 921_600), 921_600);
    }
}
