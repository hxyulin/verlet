//! Logical message layout shared by the firmware runtime and a host.
//!
//! A message is one kind byte and a body, at most [`MAX_MESSAGE`] bytes.
//! Integers are little-endian. A transport delivers each message whole.

/// Protocol version carried by `HELLO`.
pub const VERSION: u8 = 1;
/// Largest logical message of protocol version 1.
pub const MAX_MESSAGE: usize = 250;
/// `kind, lease u32, tag u32`.
pub const REQUEST_HEADER: usize = 9;
/// `kind | 0x80, lease u32, tag u32, status`.
pub const REPLY_HEADER: usize = 10;
/// `0xC0, lease u32, stream u16, sequence u32, time_us u64`.
pub const SAMPLE_HEADER: usize = 19;
/// Body of a successful `HELLO` reply.
pub const INFO_LEN: usize = 56;
/// Handles in one subscription set.
pub const SET_HANDLES: usize = 32;
/// A lease ends this long after its `HELLO` or last `PING`, on the target clock.
pub const LEASE_US: u64 = 3_000_000;

pub const HELLO: u8 = 0x01;
pub const DESCRIBE: u8 = 0x02;
pub const READ: u8 = 0x03;
pub const SUBSCRIBE: u8 = 0x04;
pub const UNSUBSCRIBE: u8 = 0x05;
pub const PING: u8 = 0x06;
pub const WRITE: u8 = 0x07;
pub const STATE: u8 = 0x08;
/// `flags u8, max u8` asks for up to `max` profiler records. The reply is
/// `first u32, count u8` and the records. `first` counts the records of
/// every earlier reply, so a host sees a reply that never arrived.
pub const TRACE: u8 = 0x09;
/// Flag of a [`TRACE`] request: send every task label again first.
pub const TRACE_REWIND: u8 = 1;
/// `first u32, count u8` ahead of the records of a [`TRACE`] reply.
pub const TRACE_HEADER: usize = 5;
/// Set in the kind of every message from the device.
pub const REPLY: u8 = 0x80;
/// Never a request, so no reply can alias [`SAMPLE`].
pub const RESERVED: u8 = 0x40;
pub const SAMPLE: u8 = 0xC0;

/// The status byte of a reply. Only [`DONE`](status::DONE) has a body.
pub mod status {
    pub const DONE: u8 = 0;
    pub const UNKNOWN: u8 = 1;
    pub const MALFORMED: u8 = 2;
    pub const NO_SESSION: u8 = 3;
    pub const UNKNOWN_HANDLE: u8 = 4;
    pub const NOT_EXPOSED: u8 = 5;
    pub const BUSY: u8 = 6;
    pub const TOO_LARGE: u8 = 7;
    pub const OVER_BUDGET: u8 = 8;
    pub const ZERO_PERIOD: u8 = 9;
}

/// Operation bits of a catalog entry.
pub mod ops {
    pub const READ: u8 = 1;
    pub const SUBSCRIBE: u8 = 2;
    pub const WRITE: u8 = 4;
}

/// Flag bits of a catalog entry.
pub mod flags {
    pub const SIGNAL: u8 = 1;
    pub const PARAMETER: u8 = 2;
    /// Two `f32` bit patterns follow the unit: an inclusive range.
    pub const RANGE: u8 = 0x10;
    /// Two `f32` bit patterns follow the unit: the only two valid values.
    pub const EITHER: u8 = 0x20;
}

/// Bytes of one value of a catalog type code, or `None` for an unknown code.
pub const fn width(ty: u8) -> Option<usize> {
    match ty {
        1..=3 => Some(1),
        4 | 5 => Some(2),
        6..=8 => Some(4),
        _ => None,
    }
}

/// Start value of [`fnv1a`].
pub const FNV_OFFSET: u32 = 0x811c_9dc5;

/// Continues a 32-bit FNV-1a hash over `bytes`.
pub const fn fnv1a(mut hash: u32, bytes: &[u8]) -> u32 {
    let mut i = 0;
    while i < bytes.len() {
        hash = (hash ^ bytes[i] as u32).wrapping_mul(0x0100_0193);
        i += 1;
    }
    hash
}

/// Appends little-endian fields to a fixed buffer. A field that does not fit
/// writes nothing and makes [`Writer::finish`] return `None`.
pub struct Writer<'a> {
    out: &'a mut [u8],
    len: usize,
    overflow: bool,
}

impl<'a> Writer<'a> {
    pub fn new(out: &'a mut [u8]) -> Self {
        Self {
            out,
            len: 0,
            overflow: false,
        }
    }

    pub fn bytes(&mut self, bytes: &[u8]) -> &mut Self {
        match self.out.get_mut(self.len..self.len + bytes.len()) {
            Some(slot) if !self.overflow => {
                slot.copy_from_slice(bytes);
                self.len += bytes.len();
            }
            _ => self.overflow = true,
        }
        self
    }

    pub fn u8(&mut self, value: u8) -> &mut Self {
        self.bytes(&[value])
    }

    pub fn u16(&mut self, value: u16) -> &mut Self {
        self.bytes(&value.to_le_bytes())
    }

    pub fn u32(&mut self, value: u32) -> &mut Self {
        self.bytes(&value.to_le_bytes())
    }

    pub fn u64(&mut self, value: u64) -> &mut Self {
        self.bytes(&value.to_le_bytes())
    }

    /// Replaces one byte already written.
    pub fn patch(&mut self, at: usize, value: u8) {
        if at < self.len {
            self.out[at] = value;
        }
    }

    /// Bytes written so far.
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Bytes still free.
    pub fn room(&self) -> usize {
        self.out.len() - self.len
    }

    /// The length written, or `None` if any field did not fit.
    pub fn finish(&self) -> Option<usize> {
        (!self.overflow).then_some(self.len)
    }
}

/// Takes little-endian fields from the front of a message.
#[derive(Clone, Copy)]
pub struct Reader<'a>(pub &'a [u8]);

impl<'a> Reader<'a> {
    pub fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(n)?;
        self.0 = tail;
        Some(head)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.bytes(N)?.try_into().ok()
    }

    pub fn u8(&mut self) -> Option<u8> {
        self.array().map(|[byte]| byte)
    }

    pub fn u16(&mut self) -> Option<u16> {
        self.array().map(u16::from_le_bytes)
    }

    pub fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_le_bytes)
    }

    pub fn u64(&mut self) -> Option<u64> {
        self.array().map(u64::from_le_bytes)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}
