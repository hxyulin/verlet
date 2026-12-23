//! Bus events in capture order, and the facts of the bus they came from.
use crate::{CanId, Frame};

/// Gives an enum one lowercase name per variant. Recordings and reports
/// store these names, so a name never changes once released.
macro_rules! names {
    ($ty:ident { $($variant:ident => $name:literal),+ $(,)? }) => {
        impl $ty {
            /// The stable lowercase name.
            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $name),+
                }
            }

            /// The value with this name.
            pub fn from_name(name: &str) -> Option<Self> {
                match name {
                    $($name => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }

        impl std::fmt::Display for $ty {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

/// Where frames were lost.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Stage {
    /// The adapter's receive buffer overflowed.
    Adapter,
    /// The operating system's receive queue overflowed.
    Kernel,
    /// The host driver could not queue a callback.
    Backend,
    /// This reader fell behind the capture ring. Only that reader sees the
    /// event. Its count is the number of ring events the reader skipped,
    /// before filtering, starting at the event's sequence.
    Reader,
}
names!(Stage { Adapter => "adapter", Kernel => "kernel", Backend => "backend", Reader => "reader" });

/// The controller's fault confinement state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ErrorLevel {
    /// Error active, below the warning limit.
    Active,
    /// Error active, at or above the warning limit.
    Warning,
    /// Error passive.
    Passive,
    /// Bus-off. The controller no longer takes part in the bus.
    BusOff,
}
names!(ErrorLevel {
    Active => "active",
    Warning => "warning",
    Passive => "passive",
    BusOff => "bus_off",
});

/// The adapter controller's state and error counters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ControllerState {
    /// Fault confinement state.
    pub level: ErrorLevel,
    /// Transmit error counter, if the adapter reports it.
    pub tx_errors: Option<u16>,
    /// Receive error counter, if the adapter reports it.
    pub rx_errors: Option<u16>,
}

/// A bus error that the adapter reported.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum BusErrorKind {
    /// A transmitted bit read back with the other level.
    Bit,
    /// More than five equal bits in a row.
    Stuff,
    /// A fixed-form field had an illegal bit.
    Form,
    /// No node acknowledged the frame.
    Ack,
    /// The checksum did not match.
    Crc,
    /// The adapter gave no further detail.
    Other,
}
names!(BusErrorKind {
    Bit => "bit",
    Stuff => "stuff",
    Form => "form",
    Ack => "ack",
    Crc => "crc",
    Other => "other",
});

/// What happened on the bus or to the capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Body {
    /// A frame another node sent.
    Rx(Frame),
    /// A frame this adapter sent, as the adapter echoed it.
    TxEcho(Frame),
    /// Frames were lost here. They would have preceded the next event.
    Dropped {
        /// Where the loss happened.
        stage: Stage,
        /// How many frames, if that stage counts them.
        count: Option<u64>,
    },
    /// The controller changed state or reported its counters.
    State(ControllerState),
    /// The adapter saw an error on the bus.
    BusError(BusErrorKind),
}

/// One event of a bus capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BusEvent {
    /// Position in the capture. The [ring](crate::Ring) assigns it and
    /// never reuses one.
    pub sequence: u64,
    /// Monotonic host time at receipt, in microseconds.
    pub host_us: u64,
    /// The adapter's own time in microseconds, unwrapped to 64 bits.
    pub adapter_us: Option<u64>,
    /// The frame, loss or state.
    pub body: Body,
}

/// An adapter's time for one report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stamp {
    /// Microseconds that do not wrap during a capture.
    Micros(u64),
    /// A 32-bit microsecond counter that wraps about every 71.6 minutes.
    Wrapping(u32),
}

/// What a backend hands to the [ring](crate::Ring), before it has a sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Report {
    /// Monotonic host time at receipt, in microseconds. The ring raises a
    /// time that precedes the previous report's to that report's time.
    pub host_us: u64,
    /// The adapter's time, if it has a clock.
    pub adapter: Option<Stamp>,
    /// The frame, loss or state. A backend reports loss at the
    /// [adapter](Stage::Adapter), [kernel](Stage::Kernel) or [backend](Stage::Backend) stage.
    pub body: Body,
}

/// How the adapter takes part in the bus.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
    /// The controller only monitors. It sends no acknowledgement or error flag.
    ListenOnly,
    /// The controller acknowledges frames. Verlet has no transmit path.
    ReadOnly,
    /// Verlet may send frames.
    Active,
}
names!(Mode {
    ListenOnly => "listen_only",
    ReadOnly => "read_only",
    Active => "active",
});

/// The clock that orders a capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Clock {
    /// Host receipt time.
    Host,
    /// The adapter's own time.
    Adapter,
}
names!(Clock { Host => "host", Adapter => "adapter" });

/// An identifier pattern. A frame matches if its identifier has the same
/// width and equals `id` in every bit that `mask` sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct IdMask {
    /// The identifier to compare with. Its width must match the frame's.
    pub id: CanId,
    /// The bits that take part in the comparison.
    pub mask: u32,
}

impl IdMask {
    /// Whether an identifier matches.
    pub fn matches(&self, id: CanId) -> bool {
        id.is_extended() == self.id.is_extended() && (id.raw() ^ self.id.raw()) & self.mask == 0
    }
}

/// The confirmed facts of one attached bus. A recording stores them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BusInfo {
    /// The bus name: 1 to 64 ASCII letters, digits, `_`, `-` or `.`.
    pub name: String,
    /// The backend, such as `virtual`, `gs_usb` or `socketcan`.
    pub adapter: String,
    /// Nominal bitrate in bits per second.
    pub bitrate: u32,
    /// Data bitrate in bits per second, for an FD bus.
    pub data_bitrate: Option<u32>,
    /// The access mode the adapter confirmed.
    pub mode: Mode,
    /// The clock that orders this capture.
    pub clock: Clock,
    /// Filters in the kernel or adapter. Frames they exclude never reached
    /// Verlet. Empty means the source passes every frame.
    pub source_filters: Vec<IdMask>,
}

impl BusInfo {
    /// The most source filters one bus can declare.
    pub const MAX_SOURCE_FILTERS: usize = 64;

    /// Whether the name, adapter kind and filter count are within bounds.
    pub fn is_valid(&self) -> bool {
        let name = |s: &str| {
            (1..=64).contains(&s.len())
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        };
        name(&self.name)
            && name(&self.adapter)
            && self.source_filters.len() <= Self::MAX_SOURCE_FILTERS
            && self.source_filters.iter().all(|f| f.id.is_valid())
    }
}
