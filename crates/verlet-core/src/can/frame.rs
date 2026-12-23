//! What a read of an observer returns.

use verlet_can::{CanId, Data, Frame, FrameKind, dlc_len};
use verlet_firmware::can::wire;

/// The most events one read returns.
pub const MAX_BATCH_EVENTS: usize = 256;
/// Events that all readers of one observer share in host memory.
pub const HISTORY_EVENTS: usize = 8192;

const KNOWN_FLAGS: u32 = wire::DLC_MASK
    | wire::EXTENDED
    | wire::RTR
    | wire::FD
    | wire::BRS
    | wire::ESI
    | wire::ESI_KNOWN;

/// The counters of one observer at one host time.
///
/// `frames` and `bytes` count from the start of the firmware. The 32-bit
/// counters wrap. No counter here includes a loss of a host reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    /// Host session time of the read, in microseconds.
    pub time_us: u64,
    /// Whether all counters are from the same instant. If the firmware
    /// updated them during every attempt, each one is still a value it had
    /// during the read, but they can be some frames apart.
    pub coherent: bool,
    /// Valid frames that the application received.
    pub frames: u64,
    /// Data bytes of those frames. Remote frames add none.
    pub bytes: u64,
    /// Errors that the CAN driver reported.
    pub errors: u32,
    /// Reports that a hardware FIFO lost frames. Each can stand for several.
    pub fifo_losses: u32,
    /// Frames that a software queue in the firmware is known to have dropped.
    pub queue_drops: u32,
    /// Ring slots replaced by a later frame. This is normal for a full ring.
    /// A host may have copied the old frame first, so this is not a loss.
    pub overwrites: u32,
    /// Target time of the last frame in microseconds.
    pub last_us: Option<u64>,
    /// Firmware restarts that this attachment has noticed. The counters
    /// started again at zero with each.
    pub restarts: u64,
}

/// The format of a captured frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CapturedKind {
    /// Classic CAN.
    Classic {
        /// A remote frame. It has a DLC and no data.
        remote: bool,
    },
    /// CAN FD.
    Fd {
        /// The data phase used the second bit rate.
        brs: bool,
        /// Whether the sender was error passive. `None` if the driver did
        /// not report it.
        esi: Option<bool>,
    },
}

impl std::fmt::Display for CapturedKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Classic { remote: false } => f.write_str("CAN"),
            Self::Classic { remote: true } => f.write_str("RTR"),
            Self::Fd { brs, esi } => {
                f.write_str(if *brs { "FD BRS" } else { "FD" })?;
                f.write_str(match esi {
                    None => " ESI?",
                    Some(true) => " ESI",
                    Some(false) => "",
                })
            }
        }
    }
}

/// One received frame as far as the firmware stored it.
///
/// The firmware can store fewer payload bytes than the frame had. Compare
/// [`data`](Self::data) with [`len`](Self::len), or use
/// [`frame`](Self::frame), which exists only for a complete capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CapturedFrame {
    sequence: u64,
    time_us: u64,
    id: CanId,
    kind: CapturedKind,
    dlc: u8,
    data: Data,
}

impl CapturedFrame {
    /// Checks the raw fields of a slot. `flags` has the layout of
    /// `verlet_firmware::can::wire::FLAGS`. `data` holds the stored bytes.
    ///
    /// Returns `None` for an identifier outside its width, an unknown or
    /// contradictory flag and more data than the DLC allows.
    pub fn new(sequence: u64, time_us: u64, id: u32, flags: u32, data: &[u8]) -> Option<Self> {
        let set = |bit| flags & bit != 0;
        if flags & !KNOWN_FLAGS != 0 {
            return None;
        }
        let kind = if set(wire::FD) {
            if set(wire::RTR) || (set(wire::ESI) && !set(wire::ESI_KNOWN)) {
                return None;
            }
            CapturedKind::Fd {
                brs: set(wire::BRS),
                esi: set(wire::ESI_KNOWN).then(|| set(wire::ESI)),
            }
        } else {
            if set(wire::BRS | wire::ESI | wire::ESI_KNOWN) {
                return None;
            }
            CapturedKind::Classic {
                remote: set(wire::RTR),
            }
        };
        let frame = Self {
            sequence,
            time_us,
            id: CanId::new(id, set(wire::EXTENDED))?,
            kind,
            dlc: (flags & wire::DLC_MASK) as u8,
            data: Data::new(data)?,
        };
        (data.len() <= frame.len()).then_some(frame)
    }

    /// The flags word that [`Self::new`] accepts.
    pub fn flags(&self) -> u32 {
        let bit = |set, bit| if set { bit } else { 0 };
        let kind = match self.kind {
            CapturedKind::Classic { remote } => bit(remote, wire::RTR),
            CapturedKind::Fd { brs, esi } => {
                wire::FD
                    | bit(brs, wire::BRS)
                    | bit(esi.is_some(), wire::ESI_KNOWN)
                    | bit(esi == Some(true), wire::ESI)
            }
        };
        u32::from(self.dlc) | bit(self.id.is_extended(), wire::EXTENDED) | kind
    }

    /// Position in the firmware's count of received frames, from zero. It
    /// starts again after a restart.
    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    /// Receive time in target microseconds.
    pub fn time_us(&self) -> u64 {
        self.time_us
    }

    /// The identifier with its width.
    pub fn id(&self) -> CanId {
        self.id
    }

    /// The format and the flags that exist in it.
    pub fn kind(&self) -> CapturedKind {
        self.kind
    }

    /// The length code. Firmware whose driver hides the original code
    /// derives it from the length, so 8 can stand for 9 to 15.
    pub fn dlc(&self) -> u8 {
        self.dlc
    }

    /// Data bytes the frame had on the bus. Zero for a remote frame.
    #[expect(
        clippy::len_without_is_empty,
        reason = "a frame length, not a collection"
    )]
    pub fn len(&self) -> usize {
        match self.kind {
            CapturedKind::Classic { remote: true } => Some(0),
            CapturedKind::Classic { remote: false } => dlc_len(self.dlc, false),
            CapturedKind::Fd { .. } => dlc_len(self.dlc, true),
        }
        .unwrap_or(0)
    }

    /// The stored bytes, from the first one. Shorter than [`Self::len`] for
    /// a partial capture.
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// Whether every data byte was stored.
    pub fn is_complete(&self) -> bool {
        self.data.len() == self.len()
    }

    /// The frame, if nothing about it is missing. `None` for a partial
    /// payload and for an FD frame whose ESI bit is unknown.
    pub fn frame(&self) -> Option<Frame> {
        let kind = match self.kind {
            CapturedKind::Classic { remote } => FrameKind::Classic { remote },
            CapturedKind::Fd { brs, esi } => FrameKind::Fd { brs, esi: esi? },
        };
        Frame::new(self.id, kind, Some(self.dlc), &self.data).ok()
    }
}

/// Why frames that the firmware counted are missing for every reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LossCause {
    /// The firmware replaced them in its ring before Verlet copied them.
    Overwritten,
    /// The slot contradicts the format or the header around it.
    Invalid,
}

wire_names!(LossCause, Overwritten => "overwritten", Invalid => "invalid");

/// One entry of the history that all readers of an observer share.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// A received frame.
    Frame(CapturedFrame),
    /// Frames that no reader of this attachment will get.
    Lost {
        /// Sequence of the first missing frame.
        first: u64,
        /// Number of consecutive missing frames.
        count: u64,
        /// What happened to them.
        cause: LossCause,
    },
    /// The firmware started again. Frame sequences and target time restart.
    /// Frames between the last read and the restart are not counted.
    Restarted,
}

/// A page of CAN events and the counters at acquisition.
pub type Batch = crate::HistoryBatch<Event, Stats>;

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(id: u32, flags: u32, data: &[u8]) -> Option<CapturedFrame> {
        CapturedFrame::new(7, 9, id, flags, data)
    }

    #[test]
    fn complete_frames_convert_and_partial_ones_never_do() {
        let full = frame(0x201, 8, &[1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
        assert!(full.is_complete());
        assert_eq!(full.frame().unwrap().data(), [1, 2, 3, 4, 5, 6, 7, 8]);
        // A classic DLC of 9 to 15 keeps its code and means eight bytes.
        let long = frame(0x201, 15, &[0; 8]).unwrap();
        assert_eq!((long.dlc(), long.len()), (15, 8));
        assert_eq!(long.frame().unwrap().dlc(), Some(15));

        let partial = frame(
            0x1abc_def0,
            15 | wire::FD | wire::EXTENDED | wire::ESI_KNOWN,
            &[1; 8],
        )
        .unwrap();
        assert_eq!((partial.len(), partial.data().len()), (64, 8));
        assert!(!partial.is_complete() && partial.frame().is_none());
        let header = frame(0x201, 8, &[]).unwrap();
        assert!(!header.is_complete() && header.frame().is_none());
        // Nothing is missing from a frame without data.
        assert!(frame(0x201, 0, &[]).unwrap().frame().is_some());

        let remote = frame(0x201, 4 | wire::RTR, &[]).unwrap();
        assert_eq!((remote.dlc(), remote.len()), (4, 0));
        assert!(remote.frame().unwrap().is_remote());
    }

    #[test]
    fn an_unknown_esi_stays_unknown() {
        for (bits, esi) in [
            (0, None),
            (wire::ESI_KNOWN, Some(false)),
            (wire::ESI_KNOWN | wire::ESI, Some(true)),
        ] {
            let flags = 9 | wire::FD | wire::BRS | bits;
            let got = frame(1, flags, &[0; 12]).unwrap();
            assert_eq!(got.kind(), CapturedKind::Fd { brs: true, esi });
            assert!(got.is_complete());
            assert_eq!(got.frame().is_some(), esi.is_some());
            assert_eq!(got.flags(), flags);
        }
    }

    #[test]
    fn contradictory_fields_are_no_frame() {
        for (id, flags, len) in [
            (0x800, 0, 0),
            (0x2000_0000, wire::EXTENDED, 0),
            (1, 1 << 10, 0),
            (1, 1 << 31, 0),
            (1, wire::BRS, 0),
            (1, wire::ESI_KNOWN, 0),
            (1, wire::ESI, 0),
            (1, wire::FD | wire::RTR, 0),
            (1, wire::FD | wire::ESI, 0),
            (1, 3, 4),
            (1, 4 | wire::RTR, 4),
            (1, 15, 9),
            (1, 15 | wire::FD, 65),
        ] {
            assert_eq!(frame(id, flags, &vec![0; len]), None, "{id:#x} {flags:#x}");
        }
        assert!(frame(0x7ff, 0, &[]).is_some());
        assert!(frame(0x1fff_ffff, wire::EXTENDED, &[]).is_some());
    }
}
