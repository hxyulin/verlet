//! Records the CAN frames that firmware receives, for a debug probe to read.
//!
//! ```
//! use verlet_firmware::can::{self, Frame, Id};
//!
//! can::observer! {
//!     static CHASSIS: "chassis.can", capacity = 64, payload = 8, instance = FDCAN1;
//! }
//!
//! // Where the application receives a frame, in its task or its interrupt:
//! # let (now_us, data) = (1_250_u64, [1, 2, 3]);
//! let frame = Frame::classic(Id::Standard(0x201), &data)?;
//! CHASSIS.record(now_us, &frame);
//! # Ok::<(), can::FrameError>(())
//! ```
//!
//! The application keeps its driver, its interrupt and its frames. An
//! observer only copies what it is given. It never waits, allocates, masks
//! interrupts or needs compare-and-swap.
//!
//! `capacity` and `payload` choose what is kept.
//!
//! | `capacity` | `payload` | Capture |
//! | --- | --- | --- |
//! | 0 | 0 | Statistics only |
//! | 1 to 4096, a power of two | 0 | Time, identifier, DLC and flags of each frame |
//! | same | 8 | The same with the first 8 data bytes. Complete for classic CAN |
//! | same | 64 | The same with all data bytes of a CAN FD frame |
//!
//! # One writer
//!
//! Call every method of one observer from one context. With two, such as an
//! interrupt that records and a task that reports drops, mask that interrupt
//! around the task's call. Breaking this rule is memory safe. It can lose
//! counts and let the host accept a mix of two updates.
//!
//! # Memory
//!
//! Keep the observer in RAM that the probe sees in store order: tightly
//! coupled or non-cacheable memory, or any RAM while the data cache is off.
//! A write-back cache breaks the order of the stores and not only their
//! timing, so the guards no longer protect a reader. See
//! `docs/can-observer.md` in the Verlet repository.

use core::{
    fmt,
    ptr::from_ref,
    slice,
    sync::atomic::{
        AtomicU8, AtomicU32,
        Ordering::{Relaxed, Release},
        fence,
    },
};

use crate::declaration::{check_id, check_instance};

#[cfg(test)]
mod tests;
pub mod wire;

/// Declares observers that the host finds through the ELF.
///
/// Each row creates a static [`CanObserver`]. The ID follows the rules of a
/// capability ID and shares their namespace. `instance` is optional and names
/// the controller as its reference manual does, such as `FDCAN1` or `CAN1`.
/// The build fails if one image declares an ID twice.
///
/// ```
/// verlet_firmware::can::observer! {
///     /// Every frame of the chassis bus.
///     pub static CHASSIS: "chassis.can", capacity = 64, payload = 8, instance = FDCAN1;
///     static GIMBAL: "gimbal.can", capacity = 0, payload = 0;
/// }
/// ```
///
/// A capacity is zero or a power of two, and a payload is 0, 8 or 64.
///
/// ```compile_fail
/// verlet_firmware::can::observer! { static A: "a", capacity = 48, payload = 8; }
/// ```
///
/// ```compile_fail
/// verlet_firmware::can::observer! { static A: "a", capacity = 16, payload = 12; }
/// ```
///
/// Without slots there is nowhere to keep a payload.
///
/// ```compile_fail
/// verlet_firmware::can::observer! { static A: "a", capacity = 0, payload = 8; }
/// ```
///
/// ```compile_fail
/// verlet_firmware::can::observer! { static A: "a b", capacity = 0, payload = 0; }
/// ```
///
/// ```compile_fail
/// verlet_firmware::can::observer! {
///     static A: "a", capacity = 0, payload = 0, instance = fdcan1;
/// }
/// ```
#[doc(inline)]
pub use crate::__can_observer as observer;

/// A frame identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Id {
    /// 11 bits, up to `0x7ff`.
    Standard(u16),
    /// 29 bits, up to `0x1fff_ffff`.
    Extended(u32),
}

impl Id {
    /// The ID word and its flag.
    fn encode(self) -> Result<(u32, u32), FrameError> {
        match self {
            Self::Standard(id) if id <= 0x7ff => Ok((id.into(), 0)),
            Self::Extended(id) if id <= 0x1fff_ffff => Ok((id, wire::EXTENDED)),
            _ => Err(FrameError::Id),
        }
    }
}

/// The bits that only a CAN FD frame has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Fd {
    /// The data phase used the second bit rate.
    pub brs: bool,
    /// Whether the sender was error passive. `None` if the driver does not
    /// report the bit. The host then shows it as unknown.
    pub esi: Option<bool>,
}

/// Why a [`Frame`] could not be built. Nothing was recorded or counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameError {
    /// The identifier does not fit its format.
    Id,
    /// No DLC of this frame format stands for this number of data bytes.
    Length,
    /// The DLC exceeds 15 or disagrees with the data length.
    Dlc,
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Id => "identifier out of range",
            Self::Length => "data length has no DLC in this frame format",
            Self::Dlc => "DLC does not match the frame",
        })
    }
}

impl core::error::Error for FrameError {}

/// The data bytes that a CAN FD DLC above 8 stands for.
const FD_LENGTHS: [usize; 7] = [12, 16, 20, 24, 32, 48, 64];

/// A valid received frame, borrowing the driver's data.
///
/// The constructor states the format. A controller with CAN FD enabled still
/// receives classic frames, so take the format from each frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame<'a> {
    id: u32,
    flags: u32,
    data: &'a [u8],
}

impl<'a> Frame<'a> {
    /// A classic data frame with 0 to 8 bytes.
    ///
    /// # Errors
    /// Returns [`FrameError`] for an identifier or length out of range.
    pub fn classic(id: Id, data: &'a [u8]) -> Result<Self, FrameError> {
        if data.len() > 8 {
            return Err(FrameError::Length);
        }
        Self::new(id, data.len(), 0, data)
    }

    /// A classic remote frame. It carries a DLC and no data.
    ///
    /// # Errors
    /// Returns [`FrameError`] for an identifier out of range or a DLC over 15.
    pub fn remote(id: Id, dlc: u8) -> Result<Self, FrameError> {
        if dlc > 15 {
            return Err(FrameError::Dlc);
        }
        Self::new(id, dlc.into(), wire::RTR, &[])
    }

    /// A CAN FD frame with 0 to 8, 12, 16, 20, 24, 32, 48 or 64 bytes.
    ///
    /// # Errors
    /// Returns [`FrameError`] for an identifier or length out of range.
    pub fn fd(id: Id, data: &'a [u8], bits: Fd) -> Result<Self, FrameError> {
        let dlc = match data.len() {
            len @ 0..=8 => len,
            len => match FD_LENGTHS.iter().position(|&fd| fd == len) {
                Some(i) => 9 + i,
                None => return Err(FrameError::Length),
            },
        };
        let mut flags = wire::FD;
        if bits.brs {
            flags |= wire::BRS;
        }
        if let Some(passive) = bits.esi {
            flags |= wire::ESI_KNOWN;
            if passive {
                flags |= wire::ESI;
            }
        }
        Self::new(id, dlc, flags, data)
    }

    /// Replaces the DLC derived from the data length with the one received.
    ///
    /// Only a classic data frame needs this. Its DLC can be 9 to 15 with 8
    /// bytes of data.
    ///
    /// # Errors
    /// Returns [`FrameError::Dlc`] if this frame cannot have that DLC.
    pub fn with_dlc(self, dlc: u8) -> Result<Self, FrameError> {
        let derived = self.flags & wire::DLC_MASK;
        let raw = u32::from(dlc);
        let long = self.flags & (wire::FD | wire::RTR) == 0 && derived == 8;
        if raw != derived && !(long && (9..=15).contains(&dlc)) {
            return Err(FrameError::Dlc);
        }
        Ok(Self {
            flags: self.flags & !wire::DLC_MASK | raw,
            ..self
        })
    }

    fn new(id: Id, dlc: usize, flags: u32, data: &'a [u8]) -> Result<Self, FrameError> {
        let (id, extended) = id.encode()?;
        Ok(Self {
            id,
            // Every caller passes at most 15.
            flags: flags | extended | dlc as u32,
            data,
        })
    }
}

/// The header words. [`signals!`](crate::signals) can name one of these
/// fields, so that a counter also becomes an ordinary signal.
#[repr(C)]
struct Header {
    magic: AtomicU32,
    capacity: AtomicU32,
    payload: AtomicU32,
    guard: AtomicU32,
    rx_lo: AtomicU32,
    rx_hi: AtomicU32,
    bytes_lo: AtomicU32,
    bytes_hi: AtomicU32,
    errors: AtomicU32,
    fifo_loss: AtomicU32,
    queue_drops: AtomicU32,
    last_lo: AtomicU32,
    last_hi: AtomicU32,
    wraps: AtomicU32,
    reserved: [AtomicU32; 2],
}

const _: () = {
    use core::mem::offset_of;
    macro_rules! layout {
        ($($field:ident $word:ident)*) => {
            $(assert!(offset_of!(Header, $field) == 4 * wire::$word);)*
        };
    }
    layout! {
        magic MAGIC_WORD capacity CAPACITY payload PAYLOAD guard GUARD
        rx_lo RX_LO rx_hi RX_HI bytes_lo BYTES_LO bytes_hi BYTES_HI
        errors ERRORS fifo_loss FIFO_LOSS queue_drops QUEUE_DROPS
        last_lo LAST_LO last_hi LAST_HI wraps WRAPS
    }
    assert!(size_of::<Header>() == 4 * wire::HEADER_WORDS);
};

impl Header {
    /// Runs one update between an odd and an even guard.
    #[inline(always)]
    fn update(&self, change: impl FnOnce(&Self)) {
        let odd = self.guard.load(Relaxed) | 1;
        self.guard.store(odd, Relaxed);
        // Keep the changes behind the odd guard.
        fence(Release);
        change(self);
        self.guard.store(odd.wrapping_add(1), Release);
    }
}

fn add(word: &AtomicU32, count: u32) {
    word.store(word.load(Relaxed).wrapping_add(count), Relaxed);
}

fn add_wide(lo: &AtomicU32, hi: &AtomicU32, count: u32) {
    let (sum, carry) = lo.load(Relaxed).overflowing_add(count);
    lo.store(sum, Relaxed);
    if carry {
        add(hi, 1);
    }
}

/// `payload` holds whole words that are only accessed as words.
#[repr(C, align(4))]
struct Slot<const BYTES: usize> {
    prefix: [AtomicU32; wire::SLOT_WORDS],
    payload: [AtomicU8; BYTES],
}

/// Counters and the last `N` frames with up to `BYTES` data bytes each.
///
/// Declare one with [`observer!`]. The [module](self) describes the capture
/// modes, the single writer and the memory it needs. It takes 64 bytes, and
/// 20 bytes plus `BYTES` for each slot.
///
/// The initial value is not zero, so a static also takes its full size in
/// flash. To avoid that, place it in a section that startup leaves alone and
/// call [`init`](Self::init).
#[repr(C)]
pub struct CanObserver<const N: usize, const BYTES: usize> {
    header: Header,
    slots: [Slot<BYTES>; N],
}

impl<const N: usize, const BYTES: usize> CanObserver<N, BYTES> {
    /// Words per slot.
    const STRIDE: usize = wire::SLOT_WORDS + BYTES / 4;

    /// The size in words. Fails the build on parameters the host rejects.
    const WORDS: usize = {
        assert!(
            N == 0 || (N.is_power_of_two() && N <= wire::MAX_CAPACITY),
            "a capacity is zero or a power of two up to 4096"
        );
        assert!(
            matches!(BYTES, 0 | 8 | 64),
            "a payload is 0, 8 or 64 bytes per slot"
        );
        assert!(
            N != 0 || BYTES == 0,
            "a capacity of zero needs a payload of zero"
        );
        let words = wire::HEADER_WORDS + N * Self::STRIDE;
        assert!(size_of::<Self>() == 4 * words);
        words
    };

    /// Creates an observer that has seen nothing.
    pub const fn new() -> Self {
        const { assert!(Self::WORDS >= wire::HEADER_WORDS) };
        const fn zero() -> AtomicU32 {
            AtomicU32::new(0)
        }
        Self {
            header: Header {
                magic: AtomicU32::new(wire::MAGIC),
                capacity: AtomicU32::new(N as u32),
                payload: AtomicU32::new(BYTES as u32),
                guard: zero(),
                rx_lo: zero(),
                rx_hi: zero(),
                bytes_lo: zero(),
                bytes_hi: zero(),
                errors: zero(),
                fifo_loss: zero(),
                queue_drops: zero(),
                last_lo: zero(),
                last_hi: zero(),
                wraps: zero(),
                reserved: [const { zero() }; 2],
            },
            slots: [const {
                Slot {
                    prefix: [const { zero() }; wire::SLOT_WORDS],
                    payload: [const { AtomicU8::new(0) }; BYTES],
                }
            }; N],
        }
    }

    /// Sets the observer back to its initial value.
    ///
    /// Call this once at boot, before any other use, if the static sits in a
    /// section that startup does not initialize. Nothing else needs it. The
    /// host cannot read the observer until this returns.
    pub fn init(&self) {
        self.header.magic.store(0, Relaxed);
        fence(Release);
        for word in &self.words()[1..] {
            word.store(0, Relaxed);
        }
        self.header.capacity.store(N as u32, Relaxed);
        self.header.payload.store(BYTES as u32, Relaxed);
        self.header.magic.store(wire::MAGIC, Release);
    }

    /// Counts a received frame and stores it in the ring.
    ///
    /// `time_us` is the receive time on a target clock in microseconds. The
    /// oldest frame makes room when the ring is full. A payload longer than
    /// a slot keeps its first bytes, and the DLC still states its length.
    ///
    /// The number of stores depends only on the slot size, apart from a carry
    /// and the replaced slot count.
    pub fn record(&self, time_us: u64, frame: &Frame<'_>) {
        let slots = &self.words()[wire::HEADER_WORDS..];
        store(&self.header, slots, N, Self::STRIDE, time_us, frame);
    }

    /// Counts one error that the receive driver returned.
    ///
    /// Do not count a lost frame here. That is
    /// [`report_fifo_loss`](Self::report_fifo_loss).
    pub fn report_error(&self) {
        self.header.update(|header| add(&header.errors, 1));
    }

    /// Counts one report that the controller's receive FIFO lost frames.
    ///
    /// A controller latches a flag, so one report can stand for many frames.
    /// Call this once for each time the flag was found set and cleared.
    pub fn report_fifo_loss(&self) {
        self.header.update(|header| add(&header.fifo_loss, 1));
    }

    /// Counts frames that a software queue refused or discarded.
    ///
    /// Pass a number the queue reported. If the driver drops frames without
    /// saying so, leave the count alone.
    pub fn report_queue_drops(&self, frames: u32) {
        if frames != 0 {
            self.header
                .update(|header| add(&header.queue_drops, frames));
        }
    }

    /// Reads the observer as a simulated probe on the host.
    #[doc(hidden)]
    #[cfg(not(target_os = "none"))]
    pub fn simulated_words(&self) -> &[AtomicU32] {
        self.words()
    }

    fn words(&self) -> &[AtomicU32] {
        // SAFETY: `WORDS` checks that this many words cover exactly `self`.
        // The type is `repr(C)`, aligned to 4 and made only of atomics, so it
        // has no padding and allows shared mutation. The `AtomicU8` fields
        // are never accessed as bytes, so no access mixes sizes.
        unsafe { slice::from_raw_parts(from_ref(self).cast(), Self::WORDS) }
    }
}

impl<const N: usize, const BYTES: usize> Default for CanObserver<N, BYTES> {
    fn default() -> Self {
        Self::new()
    }
}

/// Not generic, so several observers share one copy of the code. `slots`
/// holds `capacity` slots of `stride` words.
fn store(
    header: &Header,
    slots: &[AtomicU32],
    capacity: usize,
    stride: usize,
    time_us: u64,
    frame: &Frame<'_>,
) {
    let time = [time_us as u32, (time_us >> 32) as u32];
    let sequence = header.rx_lo.load(Relaxed);
    let mut wrapped = false;
    if capacity != 0 {
        wrapped = header.rx_hi.load(Relaxed) != 0 || sequence as usize >= capacity;
        // The capacity is a power of two, so the low word of the sequence is
        // enough to find the slot.
        let start = (sequence as usize & (capacity - 1)) * stride;
        let slot = slots.get(start..start + stride);
        if let Some((prefix, payload)) = slot.and_then(<[_]>::split_first_chunk) {
            store_slot(prefix, payload, sequence, time, frame);
        }
    }
    // The slot is complete. Only now does the header cover it.
    header.update(|header| {
        add_wide(&header.rx_lo, &header.rx_hi, 1);
        // At most 64.
        add_wide(&header.bytes_lo, &header.bytes_hi, frame.data.len() as u32);
        header.last_lo.store(time[0], Relaxed);
        header.last_hi.store(time[1], Relaxed);
        if wrapped {
            add(&header.wraps, 1);
        }
    });
}

#[inline(always)]
fn store_slot(
    prefix: &[AtomicU32; wire::SLOT_WORDS],
    payload: &[AtomicU32],
    sequence: u32,
    time: [u32; 2],
    frame: &Frame<'_>,
) {
    let even = sequence.wrapping_add(1).wrapping_mul(2);
    prefix[wire::SLOT_GUARD].store(even.wrapping_sub(1), Relaxed);
    // Keep the contents behind the odd guard.
    fence(Release);
    prefix[wire::TIME_LO].store(time[0], Relaxed);
    prefix[wire::TIME_HI].store(time[1], Relaxed);
    prefix[wire::ID].store(frame.id, Relaxed);
    prefix[wire::FLAGS].store(frame.flags, Relaxed);
    let mut data = frame.data;
    for word in payload {
        let bytes = if let Some((bytes, rest)) = data.split_first_chunk() {
            data = rest;
            *bytes
        } else {
            // Bytes past the data are zero.
            let mut bytes = [0; 4];
            for (to, from) in bytes.iter_mut().zip(data) {
                *to = *from;
            }
            data = &[];
            bytes
        };
        word.store(u32::from_le_bytes(bytes), Relaxed);
    }
    prefix[wire::SLOT_GUARD].store(even, Release);
}

#[doc(hidden)]
pub const fn check(id: &str, instance: &[&str]) {
    check_id(id.as_bytes());
    if let [instance] = instance {
        check_instance(instance);
    }
}

#[doc(hidden)]
#[macro_export]
macro_rules! __can_observer {
    ($(
        $(#[$attr:meta])*
        $vis:vis static $name:ident: $id:literal, capacity = $capacity:literal,
        payload = $payload:literal $(, instance = $instance:ident)?;
    )+) => {
        const _: () = $crate::__private::check_ids(&[$($id),+]);
    $(
        const _: () = {
            $crate::can::check($id, &[$(stringify!($instance))?]);
            #[cfg(target_os = "none")]
            const TEXT: &str =
                $crate::__can_record!($id, [$($instance)?], $capacity, $payload);
            #[cfg(target_os = "none")]
            #[used]
            #[unsafe(link_section = ".verlet.ext.can")]
            #[unsafe(export_name = concat!("verlet-can.", $id))]
            static RECORD: [u8; TEXT.len()] = $crate::__private::bytes(TEXT);
        };

        $(#[$attr])*
        #[cfg_attr(target_os = "none", used)]
        #[cfg_attr(target_os = "none", unsafe(export_name = concat!("verlet.can-v1.", $id)))]
        $vis static $name: $crate::can::CanObserver<$capacity, $payload> =
            $crate::can::CanObserver::new();
    )+
    };
}

/// One line of metadata. `concat!` writes every integer literal in decimal.
#[doc(hidden)]
#[macro_export]
macro_rules! __can_record {
    ($id:literal, [$($instance:ident)?], $capacity:literal, $payload:literal) => {
        concat!(
            "{\"domain\":\"can\",\"v\":1,\"id\":\"", $id, "\"",
            $(",\"instance\":\"", stringify!($instance), "\"",)?
            ",\"capacity\":", $capacity, ",\"payload\":", $payload, "}\n"
        )
    };
}
