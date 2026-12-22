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
    /// A serial port of the host, such as a USB serial adapter.
    Serial,
}

/// Device function used by a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interface {
    /// A software interface with no hardware handle.
    Virtual,
    /// The debug interface on a probe.
    Debug,
    /// The firmware runtime, which describes and streams its own signals.
    Runtime,
    /// A receive-only byte stream without a runtime protocol.
    Console,
}

/// How data reaches the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// Direct calls within the host process.
    InProcess,
    /// Serial Wire Debug.
    Swd,
    /// Serial bytes over a USART or USB serial port.
    Usart,
}

wire_names!(Device, Probe => "probe", Mock => "mock", Serial => "serial");

wire_names!(Interface, Debug => "debug", Virtual => "virtual", Runtime => "runtime", Console => "console");

wire_names!(Transport, Swd => "swd", InProcess => "in-process", Usart => "usart");
