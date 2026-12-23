//! The RAM layout that a probe reads, version 1.
//!
//! An observer is one static of aligned little-endian `u32` words: a header
//! of [`HEADER_WORDS`], then `capacity` slots of [`SLOT_WORDS`] plus
//! `payload / 4` words. Every index below counts words. The host never writes.

/// An observer's symbol is this prefix followed by its ID.
pub const SYMBOL_PREFIX: &str = "verlet.can-v1.";
/// The largest number of slots.
pub const MAX_CAPACITY: usize = 4096;

/// Words before the first slot.
pub const HEADER_WORDS: usize = 16;
/// The value of [`MAGIC_WORD`].
pub const MAGIC: u32 = u32::from_le_bytes(*b"VCN1");
/// Always [`MAGIC`] once the observer is initialized.
pub const MAGIC_WORD: usize = 0;
/// Slots in the ring. Zero, or a power of two up to [`MAX_CAPACITY`].
pub const CAPACITY: usize = 1;
/// Payload bytes stored per slot: 0, 8 or 64.
pub const PAYLOAD: usize = 2;
/// Odd while the header changes, even while it is stable.
pub const GUARD: usize = 3;
/// Valid frames received, low word. Also the next sequence number.
pub const RX_LO: usize = 4;
/// High word of [`RX_LO`].
pub const RX_HI: usize = 5;
/// Data bytes received, low word. Remote frames add none.
pub const BYTES_LO: usize = 6;
/// High word of [`BYTES_LO`].
pub const BYTES_HI: usize = 7;
/// Errors the receive driver reported.
pub const ERRORS: usize = 8;
/// Reports of a hardware FIFO that lost frames. Not a number of frames.
pub const FIFO_LOSS: usize = 9;
/// Frames that a software queue is known to have dropped.
pub const QUEUE_DROPS: usize = 10;
/// Time of the last frame in target microseconds, low word. Valid once a
/// frame has arrived.
pub const LAST_LO: usize = 11;
/// High word of [`LAST_LO`].
pub const LAST_HI: usize = 12;
/// Slots replaced by a later frame. A reader may have copied them first, so
/// this is not a loss count.
pub const WRAPS: usize = 13;
// Words 14 and 15 are reserved and zero.

/// Words of a slot before its payload.
pub const SLOT_WORDS: usize = 5;
/// `(sequence + 1) * 2` as a wrapping `u32`, or one less during a write.
pub const SLOT_GUARD: usize = 0;
/// Receive time in target microseconds, low word.
pub const TIME_LO: usize = 1;
/// High word of [`TIME_LO`].
pub const TIME_HI: usize = 2;
/// The raw 11-bit or 29-bit identifier.
pub const ID: usize = 3;
/// The DLC in the low four bits, then the flags below. Other bits are zero.
pub const FLAGS: usize = 4;

/// Bits of [`FLAGS`] that hold the DLC.
pub const DLC_MASK: u32 = 0xf;
/// The identifier has 29 bits.
pub const EXTENDED: u32 = 1 << 4;
/// A remote frame. It has a DLC and no data.
pub const RTR: u32 = 1 << 5;
/// A CAN FD frame. Clear for a classic frame on the same controller.
pub const FD: u32 = 1 << 6;
/// The data phase used the second bit rate.
pub const BRS: u32 = 1 << 7;
/// The sender was error passive. Meaningful only with [`ESI_KNOWN`].
pub const ESI: u32 = 1 << 8;
/// The driver reported the ESI bit.
pub const ESI_KNOWN: u32 = 1 << 9;
