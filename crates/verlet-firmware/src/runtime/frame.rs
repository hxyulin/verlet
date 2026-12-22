//! Byte-stream framing: `COBS(message ‖ crc16) ‖ 0x00`.
//!
//! USART, USB bulk and RTT carry the same frames. `0x00` appears only
//! between frames, so a receiver that joins mid-stream resynchronizes at the
//! next delimiter. No frame is acknowledged or resent at this layer.

use super::wire::MAX_MESSAGE;

/// Encoded bytes of the longest frame, without its delimiter: 250 message
/// bytes, 2 CRC bytes and one COBS code.
pub const MAX_ENCODED: usize = MAX_MESSAGE + 3;
/// The longest frame with its delimiter and a leading synchronization delimiter.
pub const MAX_FRAME: usize = MAX_ENCODED + 2;

/// CRC-16/IBM-3740: polynomial `0x1021`, initial value `0xFFFF`, no
/// reflection. The check value of `123456789` is `0x29B1`.
pub const fn crc16(bytes: &[u8]) -> u16 {
    let mut crc = 0xffff_u16;
    let mut i = 0;
    while i < bytes.len() {
        crc ^= (bytes[i] as u16) << 8;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
            bit += 1;
        }
        i += 1;
    }
    crc
}

/// Why a received frame was dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameError {
    /// More than [`MAX_ENCODED`] bytes arrived before the delimiter.
    TooLong,
    /// A COBS code points past the end of the frame.
    BadCode,
    /// Too short to hold a kind byte and a CRC.
    Short,
    /// The CRC does not match the message.
    Crc,
}

/// Writes the frame of `message` to `out`, with its delimiter, and returns
/// the frame length. With `sync`, an extra delimiter comes first so a peer
/// holding half a frame from before a reset recovers.
///
/// Returns `None` for a message over [`MAX_MESSAGE`] bytes or a buffer under
/// `message.len() + 5` bytes.
pub fn encode(message: &[u8], sync: bool, out: &mut [u8]) -> Option<usize> {
    let start = usize::from(sync);
    if message.len() > MAX_MESSAGE || out.len() < message.len() + 4 + start {
        return None;
    }
    if sync {
        out[0] = 0;
    }
    // The input is at most 252 bytes, so no run reaches 254 and one code
    // byte per zero is enough.
    let (mut code_at, mut code, mut at) = (start, 1_u8, start + 1);
    for &byte in message.iter().chain(&crc16(message).to_le_bytes()) {
        if byte == 0 {
            out[code_at] = code;
            (code_at, code) = (at, 1);
        } else {
            out[at] = byte;
            code += 1;
        }
        at += 1;
    }
    out[code_at] = code;
    out[at] = 0;
    Some(at + 1)
}

/// Decodes one frame in place, without its delimiter, and returns the
/// message it carried.
///
/// # Errors
/// Returns why the frame cannot be trusted. The buffer contents are then
/// unspecified.
pub fn decode(frame: &mut [u8]) -> Result<&[u8], FrameError> {
    let (mut read, mut write, mut zero) = (0, 0, false);
    while read < frame.len() {
        let code = usize::from(frame[read]);
        read += 1;
        // The zero of the previous block lands on a byte already consumed.
        if zero {
            frame[write] = 0;
            write += 1;
        }
        let run = code.checked_sub(1).ok_or(FrameError::BadCode)?;
        if read + run > frame.len() {
            return Err(FrameError::BadCode);
        }
        frame.copy_within(read..read + run, write);
        (read, write) = (read + run, write + run);
        zero = code != 0xff;
    }
    let Some((message, crc)) = frame[..write].split_last_chunk::<2>() else {
        return Err(FrameError::Short);
    };
    if message.is_empty() {
        return Err(FrameError::Short);
    }
    if crc16(message) != u16::from_le_bytes(*crc) {
        return Err(FrameError::Crc);
    }
    Ok(message)
}

#[derive(Clone, Copy)]
enum Discard {
    Overflow,
    ReportedFault,
}

/// Collects bytes up to each delimiter and yields whole, checked messages.
pub struct Decoder {
    frame: [u8; MAX_ENCODED],
    len: usize,
    /// Discard input up to the next delimiter.
    skip: Option<Discard>,
}

impl Decoder {
    pub const fn new() -> Self {
        Self {
            frame: [0; MAX_ENCODED],
            len: 0,
            skip: None,
        }
    }

    /// Takes one received byte. A delimiter ends a frame and returns its
    /// message, or the reason the frame was dropped. An empty frame returns
    /// `None`, as every other byte does.
    pub fn push(&mut self, byte: u8) -> Option<Result<&[u8], FrameError>> {
        if byte != 0 {
            if self.skip.is_none() {
                if let Some(slot) = self.frame.get_mut(self.len) {
                    *slot = byte;
                    self.len += 1;
                } else {
                    self.skip = Some(Discard::Overflow);
                }
            }
            return None;
        }
        let len = core::mem::take(&mut self.len);
        match self.skip.take() {
            Some(Discard::Overflow) => Some(Err(FrameError::TooLong)),
            Some(Discard::ReportedFault) => None,
            None => (len != 0).then(|| decode(&mut self.frame[..len])),
        }
    }

    /// Drops the partial frame and everything up to the next delimiter. Call
    /// after a break, framing error or overrun.
    pub fn resync(&mut self) {
        (self.len, self.skip) = (0, Some(Discard::ReportedFault));
    }

    /// Forgets the partial frame. The next byte starts a new one.
    pub fn reset(&mut self) {
        (self.len, self.skip) = (0, None);
    }
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    fn hex(text: &str) -> Vec<u8> {
        text.split_whitespace()
            .map(|byte| u8::from_str_radix(byte, 16).unwrap())
            .collect()
    }

    fn frames(stream: &[u8]) -> Vec<Result<Vec<u8>, FrameError>> {
        let mut decoder = Decoder::new();
        stream
            .iter()
            .filter_map(|&byte| decoder.push(byte).map(|frame| frame.map(<[u8]>::to_vec)))
            .collect()
    }

    /// The message and wire rows of the three examples in the design document.
    const EXAMPLES: [(&str, &str); 3] = [
        (
            "01 78 56 34 12 01 00 00 00 01",
            "07 01 78 56 34 12 01 01 01 04 01 08 f4 00",
        ),
        (
            "04 78 56 34 12 08 00 00 00 00 0a 00 02 05 00 06 00",
            "07 04 78 56 34 12 08 01 01 01 02 0a 03 02 05 02 06 03 56 4e 00",
        ),
        (
            "c0 78 56 34 12 01 00 00 00 00 00 40 16 40 00 00 00 00 00 00 00 00 41 00 00 c0 3f",
            "07 c0 78 56 34 12 01 01 01 01 01 04 40 16 40 01 01 01 01 01 01 01 02 41 01 05 c0 3f 9d 53 00",
        ),
    ];

    #[test]
    fn the_crc_has_the_published_check_value() {
        assert_eq!(crc16(b"123456789"), 0x29b1);
        assert_eq!(crc16(b""), 0xffff);
    }

    #[test]
    fn the_documented_examples_encode_and_decode() {
        for (message, wire) in EXAMPLES {
            let (message, wire) = (hex(message), hex(wire));
            let mut out = [0xaa; MAX_FRAME];
            let n = encode(&message, false, &mut out).unwrap();
            assert_eq!(out[..n], wire[..], "{message:02x?}");
            assert_eq!(frames(&wire), [Ok(message.clone())]);

            let n = encode(&message, true, &mut out).unwrap();
            assert_eq!((out[0], &out[1..n]), (0, &wire[..]));
            assert_eq!(frames(&out[..n]), [Ok(message)]);
        }
    }

    #[test]
    fn every_length_and_zero_pattern_round_trips() {
        let mut out = [0; MAX_FRAME];
        for len in 1..=MAX_MESSAGE {
            for fill in [0x00, 0x01, 0xff] {
                let mut message = std::vec![fill; len];
                message[len / 2] = len as u8;
                let n = encode(&message, false, &mut out).unwrap();
                assert!(n <= MAX_ENCODED + 1 && n == len + 4, "{len}");
                assert!(out[..n - 1].iter().all(|&byte| byte != 0));
                assert_eq!(frames(&out[..n]), [Ok(message)]);
            }
        }
        assert_eq!(encode(&[1; MAX_MESSAGE + 1], false, &mut out), None);
        assert_eq!(encode(&[1; 8], false, &mut out[..11]), None);
        assert_eq!(encode(&[1; 8], true, &mut out[..12]), None);
        assert_eq!(encode(&[1; 8], false, &mut out[..12]), Some(12));
    }

    #[test]
    fn every_single_byte_corruption_and_truncation_is_rejected_without_a_panic() {
        for (message, wire) in EXAMPLES {
            let (message, wire) = (hex(message), hex(wire));
            let body = &wire[..wire.len() - 1];
            for at in 0..body.len() {
                for flip in 1..=255_u8 {
                    let mut bad = body.to_vec();
                    bad[at] ^= flip;
                    bad.push(0);
                    // A corrupted byte can become a delimiter and split the frame.
                    for frame in frames(&bad) {
                        assert_ne!(frame, Ok(message.clone()), "byte {at} ^ {flip:#x}");
                        assert!(
                            frame.is_err(),
                            "byte {at} ^ {flip:#x} passed as {frame:02x?}"
                        );
                    }
                }
                let mut short = body[..at].to_vec();
                short.push(0);
                assert!(frames(&short).iter().all(Result::is_err), "cut at {at}");
            }
        }
    }

    #[test]
    fn a_decoder_joining_at_any_offset_yields_only_whole_frames() {
        let stream: Vec<u8> = EXAMPLES.iter().flat_map(|(_, wire)| hex(wire)).collect();
        let messages: Vec<Vec<u8>> = EXAMPLES.iter().map(|(message, _)| hex(message)).collect();
        // Where each frame starts in the stream.
        let mut next = 0;
        let starts: Vec<usize> = EXAMPLES
            .iter()
            .map(|(_, wire)| {
                let start = next;
                next += hex(wire).len();
                start
            })
            .collect();
        for offset in 0..stream.len() {
            let whole: Vec<_> = frames(&stream[offset..]).into_iter().flatten().collect();
            let first = starts
                .iter()
                .position(|&start| start >= offset)
                .unwrap_or(3);
            assert_eq!(whole, messages[first..], "offset {offset}");
        }
    }

    #[test]
    fn overlong_and_empty_frames_are_counted_or_ignored() {
        let mut stream = std::vec![0, 0, 0];
        assert_eq!(frames(&stream), []);
        stream.extend([7; MAX_ENCODED + 1]);
        stream.push(0);
        stream.extend(hex(EXAMPLES[0].1));
        assert_eq!(
            frames(&stream),
            [Err(FrameError::TooLong), Ok(hex(EXAMPLES[0].0))]
        );
        assert_eq!(frames(&[2, 1, 0]), [Err(FrameError::Short)]);
        assert_eq!(frames(&[5, 1, 0]), [Err(FrameError::BadCode)]);
    }

    #[test]
    fn a_line_fault_discards_input_up_to_the_next_delimiter() {
        let wire = hex(EXAMPLES[0].1);
        let mut decoder = Decoder::new();
        for &byte in &wire[..5] {
            assert!(decoder.push(byte).is_none());
        }
        decoder.resync();
        let mut seen = Vec::new();
        for &byte in wire[5..].iter().chain(&wire) {
            if let Some(frame) = decoder.push(byte) {
                seen.push(frame.map(<[u8]>::to_vec));
            }
        }
        assert_eq!(seen, [Ok(hex(EXAMPLES[0].0))]);
    }
}
