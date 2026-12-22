//! One CAN frame as the adapter reported it.
use std::fmt;

/// A frame identifier. The width is part of the value: standard `0x123`
/// never equals extended `0x123`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CanId {
    /// 11 bits, at most `0x7FF`.
    Standard(u16),
    /// 29 bits, at most `0x1FFF_FFFF`.
    Extended(u32),
}

impl CanId {
    /// The largest standard identifier.
    pub const MAX_STANDARD: u16 = 0x7FF;
    /// The largest extended identifier.
    pub const MAX_EXTENDED: u32 = 0x1FFF_FFFF;

    /// An identifier from its number and width, or `None` if the number
    /// does not fit the width.
    pub fn new(raw: u32, extended: bool) -> Option<Self> {
        let id = if extended {
            Self::Extended(raw)
        } else {
            Self::Standard(u16::try_from(raw).ok()?)
        };
        id.is_valid().then_some(id)
    }

    /// The identifier as a number, without its width.
    pub fn raw(self) -> u32 {
        match self {
            Self::Standard(id) => id.into(),
            Self::Extended(id) => id,
        }
    }

    /// Whether this is a 29-bit identifier.
    pub fn is_extended(self) -> bool {
        matches!(self, Self::Extended(_))
    }

    /// Whether the number fits the width.
    pub fn is_valid(self) -> bool {
        match self {
            Self::Standard(id) => id <= Self::MAX_STANDARD,
            Self::Extended(id) => id <= Self::MAX_EXTENDED,
        }
    }
}

impl fmt::Display for CanId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Standard(id) => write!(f, "0x{id:03X}"),
            Self::Extended(id) => write!(f, "0x{id:08X}"),
        }
    }
}

/// The frame format and the flags that exist in that format only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FrameKind {
    /// Classic CAN. A remote frame requests data and carries none.
    Classic {
        /// Remote transmission request.
        remote: bool,
    },
    /// CAN FD.
    Fd {
        /// The data phase used the data bitrate.
        brs: bool,
        /// The transmitter was error passive.
        esi: bool,
    },
}

/// The payload of one frame, at most 64 bytes, stored inline.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Data {
    len: u8,
    bytes: [u8; 64],
}

impl Data {
    /// A payload of up to 64 bytes, or `None` if `bytes` is longer.
    pub fn new(bytes: &[u8]) -> Option<Self> {
        let mut data = Self {
            len: u8::try_from(bytes.len()).ok().filter(|len| *len <= 64)?,
            bytes: [0; 64],
        };
        data.bytes[..bytes.len()].copy_from_slice(bytes);
        Some(data)
    }
}

impl std::ops::Deref for Data {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.bytes[..usize::from(self.len)]
    }
}

impl fmt::Debug for Data {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.iter() {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

/// The data length that a DLC stands for, or `None` above 15. A Classic
/// frame carries 8 bytes for every code from 8 to 15.
pub fn dlc_len(dlc: u8, fd: bool) -> Option<usize> {
    Some(match dlc {
        0..=8 => dlc.into(),
        9..=15 if !fd => 8,
        9..=12 => 12 + 4 * usize::from(dlc - 9),
        13 => 32,
        14 => 48,
        15 => 64,
        _ => return None,
    })
}

/// The DLC of a data length, or `None` if no frame has that length.
pub fn len_dlc(len: usize) -> Option<u8> {
    Some(match len {
        0..=8 => len as u8,
        12 | 16 | 20 | 24 => 9 + ((len - 12) / 4) as u8,
        32 => 13,
        48 => 14,
        64 => 15,
        _ => return None,
    })
}

/// Why a set of frame parts is no frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FrameError {
    /// The identifier does not fit its width.
    #[error("identifier does not fit its width")]
    Id,
    /// No frame of this kind has this many data bytes.
    #[error("no frame of this kind has this data length")]
    Length,
    /// The DLC is above 15 or contradicts the data length.
    #[error("DLC contradicts the data length")]
    Dlc,
}

/// One frame. Construction checks it, so a `Frame` is always a frame that a
/// bus can carry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Frame {
    id: CanId,
    kind: FrameKind,
    dlc: Option<u8>,
    data: Data,
}

impl Frame {
    /// A frame from the parts an adapter reports.
    ///
    /// `dlc` is the original length code, or `None` if the backend does not
    /// report it. A Classic data frame with a code from 9 to 15 has 8 bytes.
    /// A remote frame has no bytes, and its code is the requested length.
    ///
    /// # Errors
    /// Rejects an identifier outside its width, a data length the kind
    /// cannot carry and a code that stands for another length.
    pub fn new(
        id: CanId,
        kind: FrameKind,
        dlc: Option<u8>,
        data: &[u8],
    ) -> Result<Self, FrameError> {
        if !id.is_valid() {
            return Err(FrameError::Id);
        }
        let fd = matches!(kind, FrameKind::Fd { .. });
        let remote = matches!(kind, FrameKind::Classic { remote: true });
        let fits = match kind {
            FrameKind::Classic { remote: true } => data.is_empty(),
            FrameKind::Classic { remote: false } => data.len() <= 8,
            FrameKind::Fd { .. } => len_dlc(data.len()).is_some(),
        };
        if !fits {
            return Err(FrameError::Length);
        }
        if let Some(code) = dlc {
            let len = dlc_len(code, fd).ok_or(FrameError::Dlc)?;
            if !remote && len != data.len() {
                return Err(FrameError::Dlc);
            }
        }
        Ok(Self {
            id,
            kind,
            dlc,
            data: Data::new(data).ok_or(FrameError::Length)?,
        })
    }

    /// A Classic data frame whose DLC equals its length.
    ///
    /// # Errors
    /// Rejects an invalid identifier and more than 8 bytes.
    pub fn classic(id: CanId, data: &[u8]) -> Result<Self, FrameError> {
        let dlc = len_dlc(data.len()).filter(|dlc| *dlc <= 8);
        Self::new(id, FrameKind::Classic { remote: false }, dlc, data)
    }

    /// A Classic remote frame that requests `dlc` bytes.
    ///
    /// # Errors
    /// Rejects an invalid identifier and a code above 15.
    pub fn remote(id: CanId, dlc: u8) -> Result<Self, FrameError> {
        Self::new(id, FrameKind::Classic { remote: true }, Some(dlc), &[])
    }

    /// An FD frame whose DLC equals its length.
    ///
    /// # Errors
    /// Rejects an invalid identifier and a length that FD cannot carry.
    pub fn fd(id: CanId, data: &[u8], brs: bool, esi: bool) -> Result<Self, FrameError> {
        Self::new(id, FrameKind::Fd { brs, esi }, len_dlc(data.len()), data)
    }

    /// The identifier and its width.
    pub fn id(&self) -> CanId {
        self.id
    }
    /// The format and its flags.
    pub fn kind(&self) -> FrameKind {
        self.kind
    }
    /// The original length code, if the backend reported it.
    pub fn dlc(&self) -> Option<u8> {
        self.dlc
    }
    /// The payload. Empty for a remote frame.
    pub fn data(&self) -> &[u8] {
        &self.data
    }
    /// Whether this is a remote frame.
    pub fn is_remote(&self) -> bool {
        matches!(self.kind, FrameKind::Classic { remote: true })
    }
    /// Whether this is an FD frame.
    pub fn is_fd(&self) -> bool {
        matches!(self.kind, FrameKind::Fd { .. })
    }
}
