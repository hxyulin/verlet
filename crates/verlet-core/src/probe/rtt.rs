//! SEGGER RTT on a 32-bit little-endian target. Only the managed worker
//! touches the ring. A reader behind the tail gets history without USB I/O.

use std::collections::{BTreeMap, VecDeque};

use super::{BootCheck, Memory, ProbeMemory, Ram};
use crate::{Error, Session, SourceError, Value};

const HEADER: u64 = 24;
const DESCRIPTOR: u64 = 24;
const MAX_CHANNELS: u32 = 32;
const TURN: usize = 512;
const HISTORY: usize = 64 * 1024;

/// Bytes from one up channel. Offsets count bytes consumed by this
/// attachment, independent of the target's wrapping read index.
#[derive(Debug, PartialEq, Eq)]
pub struct RttChunk {
    /// First returned byte. A value greater than the requested cursor means
    /// that the intervening bytes expired from host history.
    pub offset: u64,
    /// Empty at the current tail. Pass offset + length on the next poll.
    pub bytes: Vec<u8>,
}

impl ProbeMemory {
    /// Permit console reads to advance up-channel read offsets at this
    /// control block. No scan, mode change or down-channel access.
    ///
    /// # Errors
    /// The header and first up descriptor must fit in aligned writable RAM.
    pub fn with_rtt(mut self, address: u64) -> Result<Self, Error> {
        if !address.is_multiple_of(4) || !fits(&self.ram, address, HEADER + DESCRIPTOR) {
            return Err(Error::InvalidMetadata(
                "RTT header outside aligned writable RAM",
            ));
        }
        self.rtt = Some(address);
        Ok(self)
    }
}

impl Session {
    /// Configured RTT control block, without reading target RAM.
    pub fn rtt_address(&self) -> Option<u64> {
        self.probe.as_ref()?.rtt
    }

    /// Poll one RTT up channel, starting at byte zero for a new reader.
    /// A poll at the tail may consume up to 512 target bytes. Readers of
    /// the same channel share the last 64 KiB and advance independently.
    ///
    /// # Errors
    /// Requires a managed probe configured with [`ProbeMemory::with_rtt`].
    /// Invalid or changed control blocks and transfer failures stop the read.
    pub fn read_rtt(&self, channel: u32, cursor: u64) -> Result<RttChunk, Error> {
        if self.rtt_address().is_none() {
            return Err(Error::InvalidMetadata(
                "RTT disabled; attach the probe with --rtt",
            ));
        }
        if channel >= MAX_CHANNELS {
            return Err(Error::InvalidMetadata("RTT channel index must be below 32"));
        }
        self.shared.read_rtt(channel, cursor)
    }
}

fn fits(ram: &Ram, base: u64, len: u64) -> bool {
    base < 1 << 32 && len <= (1 << 32) - base && ram.writable(base, len)
}

fn invalid(reason: &str) -> SourceError {
    SourceError::Gap(reason.into())
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Ring {
    counts: [u32; 2],
    name: u32,
    buffer: u64,
    size: u64,
    flags: u32,
    read: u64,
}

struct Snapshot {
    ring: Ring,
    write: u64,
    cursor_address: u64,
}

fn snapshot(
    memory: &mut dyn Memory,
    ram: &Ram,
    base: u64,
    channel: u32,
) -> Result<Snapshot, SourceError> {
    // Channel zero is adjacent to the header. Read them in one SWD block.
    let mut header = [0; 12];
    if channel == 0 {
        memory.read(base, &mut header)?;
    } else {
        memory.read(base, &mut header[..6])?;
    }
    if header[..4]
        != [
            u32::from_le_bytes(*b"SEGG"),
            u32::from_le_bytes(*b"ER R"),
            u32::from_le_bytes(*b"TT\0\0"),
            0,
        ]
    {
        return Err(invalid(
            "missing SEGGER RTT signature; check the running firmware and address",
        ));
    }
    let [up, down] = [header[4], header[5]];
    if up > MAX_CHANNELS || down > MAX_CHANNELS || channel >= up {
        return Err(invalid("invalid RTT channel count or missing up channel"));
    }
    let span = HEADER + DESCRIPTOR * u64::from(up + down);
    if !fits(ram, base, span) {
        return Err(invalid("RTT descriptors outside writable RAM"));
    }
    let descriptor = base + HEADER + DESCRIPTOR * u64::from(channel);
    if channel != 0 {
        memory.read(descriptor, &mut header[6..])?;
    }
    let [_, _, _, _, _, _, name, buffer, size, write, read, flags] = header;
    let buffer = u64::from(buffer);
    let size = u64::from(size);
    let read = u64::from(read);
    let write = u64::from(write);
    // The port reads whole words, including any unaligned edge lanes.
    let start = buffer & !3;
    let end = (buffer + size).next_multiple_of(4);
    if size < 2
        || buffer == 0
        || !fits(ram, start, end - start)
        || (buffer < base + span && base < buffer + size)
        || read >= size
        || write >= size
        || flags & 3 == 3
    {
        return Err(invalid("invalid RTT buffer, offsets or mode"));
    }
    Ok(Snapshot {
        ring: Ring {
            counts: [up, down],
            name,
            buffer,
            size,
            flags,
            read,
        },
        write,
        cursor_address: descriptor + 16,
    })
}

#[derive(Default)]
pub(crate) struct RttStreams(BTreeMap<u32, Stream>);

#[derive(Default)]
struct Stream {
    ring: Option<Ring>,
    uncertain: bool,
    end: u64,
    history: VecDeque<u8>,
}

impl RttStreams {
    pub(crate) fn read(
        &mut self,
        session: &Session,
        memory: &mut dyn Memory,
        channel: u32,
        cursor: u64,
    ) -> Result<RttChunk, SourceError> {
        let stream = self.0.entry(channel).or_default();
        if cursor > stream.end {
            return Err(invalid("RTT cursor past the end of this channel"));
        }
        if cursor == stream.end {
            stream.drain(session, memory, channel)?;
        }
        let start = stream.end - stream.history.len() as u64;
        let offset = cursor.max(start);
        let bytes = stream
            .history
            .iter()
            .skip((offset - start) as usize)
            .take(TURN)
            .copied()
            .collect();
        Ok(RttChunk { offset, bytes })
    }
}
impl Stream {
    fn drain(
        &mut self,
        session: &Session,
        memory: &mut dyn Memory,
        channel: u32,
    ) -> Result<(), SourceError> {
        let catalog = session.probe.as_ref().ok_or(SourceError::Disconnected)?;
        let base = catalog.rtt.ok_or_else(|| invalid("RTT disabled"))?;
        if self.uncertain {
            return Err(invalid(
                "RTT cursor write failed; reattach before draining more data",
            ));
        }
        let expected = session.firmware_identity();
        let current = snapshot(memory, &catalog.ram, base, channel)?;
        let mut ring = current.ring;
        if self.ring.is_some_and(|previous| previous != ring) {
            return Err(invalid(
                "RTT descriptor or read offset changed; reattach the probe",
            ));
        }
        self.ring = Some(ring);
        let count = ((current.write + ring.size - ring.read) % ring.size).min(TURN as u64);
        if count == 0 {
            return Ok(());
        }
        let mut bytes = Vec::with_capacity(count as usize);
        let first = count.min(ring.size - ring.read);
        copy(memory, ring.buffer + ring.read, first, &mut bytes)?;
        if first < count {
            copy(memory, ring.buffer, count - first, &mut bytes)?;
        }
        // A producer may append while we copy. Its write cursor may
        // advance, but it cannot retract the bytes we just copied.
        let check = snapshot(memory, &catalog.ram, base, channel)?;
        if check.ring != ring || (check.write + ring.size - ring.read) % ring.size < count {
            return Err(invalid("RTT ring changed during read; reattach the probe"));
        }
        if let Some(monitor) = &catalog.monitor {
            monitor.expected.check(
                memory,
                BootCheck {
                    session,
                    expected: expected.ok_or_else(|| invalid("firmware identity unavailable"))?,
                },
            )?;
        }
        ring.read = (ring.read + count) % ring.size;
        // A failed flush can still have reached RAM. Never retry the store.
        self.uncertain = true;
        memory.write(current.cursor_address, &Value::U32(ring.read as u32))?;
        self.uncertain = false;
        self.ring = Some(ring);
        self.end += count;
        let discard = (self.history.len() + bytes.len()).saturating_sub(HISTORY);
        self.history.drain(..discard);
        self.history.extend(bytes);
        Ok(())
    }
}

fn copy(
    memory: &mut dyn Memory,
    address: u64,
    count: u64,
    out: &mut Vec<u8>,
) -> Result<(), SourceError> {
    let skip = (address % 4) as usize;
    let mut words = [0; TURN / 4 + 1];
    let words = &mut words[..(skip + count as usize).div_ceil(4)];
    memory.read(address & !3, words)?;
    out.extend(
        words
            .iter()
            .flat_map(|w| w.to_le_bytes())
            .skip(skip)
            .take(count as usize),
    );
    Ok(())
}

#[cfg(test)]
mod tests;
