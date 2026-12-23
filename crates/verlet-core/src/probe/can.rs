//! Reads the CAN observers of an image. Only the managed worker touches
//! target RAM, and it only reads. Readers of one observer share each copied
//! frame, so a reader behind the newest one costs no transfer.
//!
//! The firmware updates an observer while the probe reads it. Two facts make
//! a copied slot trustworthy without a stable ring. The slot's guard names
//! its sequence, and frame `n + capacity` can only start to replace frame `n`
//! once the header counts `n + capacity` frames. A count read after the copy
//! therefore shows which copied slots nothing had touched.

use std::collections::BTreeMap;

use verlet_firmware::can::wire;

use super::{BootCheck, Memory, ProbeMemory};
use crate::can::{
    Batch, CapturedFrame, Event, HISTORY_EVENTS, LossCause, MAX_BATCH_EVENTS, Observer, Observers,
    ProblemKind, Stats,
};
use crate::{CapabilityId, Error, Session, SourceError};

/// Slot words copied in one worker turn. A turn stays short enough that due
/// watches keep their schedule.
const TURN_WORDS: usize = 128;
/// Reads of a changing header before a turn gives up.
const ATTEMPTS: usize = 3;
/// Above any number of frames, bytes or microseconds between two reads of
/// one turn. A torn 64-bit counter is off by about 2^32.
const PLAUSIBLE_STEP: u64 = 1 << 31;

impl ProbeMemory {
    /// Offer the CAN observers of the running image. An observer outside
    /// writable RAM is set aside with a problem. Nothing is read until a
    /// client asks.
    ///
    /// The observers bind the session to the build identity of their image,
    /// as its signals do. A layout with an observer needs no signal.
    #[must_use]
    pub fn with_can(mut self, mut observers: Observers) -> Self {
        observers.reject(|observer| {
            (!self.ram.writable(observer.address, observer.size())).then(|| {
                (
                    ProblemKind::OutsideRam,
                    format!("{:#x} is outside writable RAM", observer.address),
                )
            })
        });
        self.can = observers;
        self
    }

    /// The observers that can share a session with these signals. A conflict
    /// costs the observer, never a signal.
    pub(super) fn shared_can(&self, signals: &[super::ProbeEntry]) -> Observers {
        let mut can = self.can.clone();
        let expected = can.identity();
        if signals
            .iter()
            .any(|s| s.identity.is_some() && s.identity != expected)
        {
            can.reject(|_| {
                Some((
                    ProblemKind::IdentityMismatch,
                    "the signals belong to another image".into(),
                ))
            });
        }
        if let Some(identity) = expected {
            if !identity.accessible(&self.ram) {
                can.reject(|_| {
                    Some((
                        ProblemKind::OutsideRam,
                        "the firmware identity is outside accessible RAM".into(),
                    ))
                });
            }
            let size = (verlet_firmware::swd::wire::IDENTITY_WORDS * 4) as u64;
            let block = identity.address..identity.address.saturating_add(size);
            can.reject_overlaps(std::slice::from_ref(&block));
        }
        can.reject(|observer| {
            signals
                .iter()
                .any(|s| s.writes_to(&observer.range()))
                .then(|| {
                    (
                        ProblemKind::Overlap,
                        "shares storage with an editable signal".into(),
                    )
                })
        });
        can
    }
}

impl Session {
    /// The CAN observers of the attached image, and what failed a check.
    /// `None` for a session without a probe. Reads no target RAM.
    pub fn can(&self) -> Option<&Observers> {
        Some(&self.probe.as_ref()?.can)
    }

    /// Read the counters of one observer. This copies no frame and moves no
    /// reader.
    ///
    /// # Errors
    /// Requires a managed probe and an observer from [`Self::can`]. Reports
    /// firmware that has not initialized it and transfer failures.
    pub fn read_can_stats(&self, id: &CapabilityId) -> Result<Stats, Error> {
        self.shared.read_can_stats(self.can_index(id)?)
    }

    /// Read up to `limit` events of one observer. Start without a cursor to
    /// get everything retained, then pass [`Batch::next`].
    ///
    /// Only a read at the end of the shared history touches the target. It
    /// copies a bounded number of new frames, which can exceed `limit`. Poll
    /// again at once while [`Batch::more`] is set. An observer without a
    /// ring returns its counters and no events.
    ///
    /// # Errors
    /// Requires a managed probe, an observer from [`Self::can`], a limit
    /// from 1 to [`MAX_BATCH_EVENTS`] and a cursor from this attachment.
    /// Reports firmware that has not initialized the observer and transfer
    /// failures. The cursor stays valid after a failed read.
    pub fn read_can(
        &self,
        id: &CapabilityId,
        cursor: Option<u64>,
        limit: usize,
    ) -> Result<Batch, Error> {
        let index = self.can_index(id)?;
        if !(1..=MAX_BATCH_EVENTS).contains(&limit) {
            return Err(Error::InvalidMetadata(
                "CAN batch limit, expected 1 to 256 events",
            ));
        }
        self.shared.read_can(index, cursor, limit)
    }

    fn can_index(&self, id: &CapabilityId) -> Result<usize, Error> {
        self.can()
            .and_then(|can| can.observers().iter().position(|o| o.id == *id))
            .ok_or_else(|| Error::UnknownCapability(id.clone()))
    }
}

fn gap(reason: &str) -> SourceError {
    SourceError::Gap(reason.into())
}

fn joined(low: u32, high: u32) -> u64 {
    u64::from(low) | u64::from(high) << 32
}

/// A header that belongs to the observer in the ELF.
#[derive(Clone, Copy)]
struct Header {
    words: [u32; wire::HEADER_WORDS],
    coherent: bool,
}

impl Header {
    fn frames(&self) -> u64 {
        joined(self.words[wire::RX_LO], self.words[wire::RX_HI])
    }

    fn bytes(&self) -> u64 {
        joined(self.words[wire::BYTES_LO], self.words[wire::BYTES_HI])
    }

    fn last_us(&self) -> u64 {
        joined(self.words[wire::LAST_LO], self.words[wire::LAST_HI])
    }

    fn stats(&self, time_us: u64, restarts: u64) -> Stats {
        let word = |index: usize| self.words[index];
        Stats {
            time_us,
            coherent: self.coherent,
            frames: self.frames(),
            bytes: self.bytes(),
            errors: word(wire::ERRORS),
            fifo_losses: word(wire::FIFO_LOSS),
            queue_drops: word(wire::QUEUE_DROPS),
            overwrites: word(wire::WRAPS),
            last_us: (self.frames() > 0).then(|| self.last_us()),
            restarts,
        }
    }

    /// Whether every 64-bit counter here is whole. The probe can read one
    /// half before a carry and the other after it. That moves the value by
    /// about 2^32 against an earlier or later read. Only a writer stopped in
    /// the middle of an update could tear two reads alike, and then both
    /// have the same odd guard.
    fn follows(&self, earlier: &Self) -> bool {
        let step = |now: u64, then: u64| now.wrapping_sub(then) < PLAUSIBLE_STEP;
        let guard = self.words[wire::GUARD];
        !(guard % 2 == 1 && guard == earlier.words[wire::GUARD])
            && step(self.frames(), earlier.frames())
            && step(self.bytes(), earlier.bytes())
            && step(self.last_us(), earlier.last_us())
    }
}

enum Fault {
    /// The transfer failed, or the firmware was busy. Nothing was observed.
    Transfer(SourceError),
    /// This is not the observer that the ELF describes, at least not now.
    Invalid(&'static str),
}

impl From<SourceError> for Fault {
    fn from(error: SourceError) -> Self {
        Self::Transfer(error)
    }
}

/// Read the header, then its guard once more. On a busy bus every attempt
/// can meet an update, so fall back to counters that two reads bracket.
fn read_header(memory: &mut dyn Memory, observer: &Observer) -> Result<Header, Fault> {
    let guard = observer.address + 4 * wire::GUARD as u64;
    let mut earlier: Option<Header> = None;
    let mut usable = None;
    for _ in 0..ATTEMPTS {
        let mut words = [0; wire::HEADER_WORDS];
        memory.read(observer.address, &mut words)?;
        if words[wire::MAGIC_WORD] != wire::MAGIC {
            return Err(Fault::Invalid(
                "CAN observer is not initialized; check the running firmware",
            ));
        }
        if words[wire::CAPACITY] != observer.capacity
            || words[wire::PAYLOAD] != observer.payload
            || words[wire::WRAPS + 1..].iter().any(|&word| word != 0)
        {
            return Err(Fault::Invalid(
                "CAN observer differs from its ELF; check the running firmware",
            ));
        }
        let coherent =
            words[wire::GUARD].is_multiple_of(2) && memory.read_word(guard)? == words[wire::GUARD];
        let header = Header { words, coherent };
        if coherent {
            return Ok(header);
        }
        if earlier.is_some_and(|earlier| header.follows(&earlier)) {
            usable = Some(header);
        }
        earlier = Some(header);
    }
    usable.ok_or_else(|| gap("CAN observer changed during every read").into())
}

/// The frame count after a copy. `before` was whole, so a torn read cannot
/// be close above it.
fn count_after(memory: &mut dyn Memory, observer: &Observer, before: u64) -> Result<u64, Fault> {
    for _ in 0..ATTEMPTS {
        let mut words = [0; 2];
        memory.read(observer.address + 4 * wire::RX_LO as u64, &mut words)?;
        let now = joined(words[0], words[1]);
        if now >= before && now - before < PLAUSIBLE_STEP {
            return Ok(now);
        }
    }
    Err(Fault::Invalid(
        "CAN observer restarted or changed during the read",
    ))
}

fn slot_words(observer: &Observer) -> usize {
    wire::SLOT_WORDS + observer.payload as usize / 4
}

fn slot_address(observer: &Observer, sequence: u64) -> u64 {
    let index = sequence % u64::from(observer.capacity);
    observer.address + 4 * (wire::HEADER_WORDS as u64 + index * slot_words(observer) as u64)
}

/// The even guard of a complete slot.
fn committed(sequence: u64) -> u32 {
    (sequence as u32).wrapping_add(1).wrapping_mul(2)
}

fn decode(observer: &Observer, sequence: u64, slot: &[u32]) -> Option<CapturedFrame> {
    if slot[wire::SLOT_GUARD] != committed(sequence) {
        return None;
    }
    let build = |data: &[u8]| {
        CapturedFrame::new(
            sequence,
            joined(slot[wire::TIME_LO], slot[wire::TIME_HI]),
            slot[wire::ID],
            slot[wire::FLAGS],
            data,
        )
    };
    // The header fields alone give the length on the bus.
    let stored = build(&[])?.len().min(observer.payload as usize);
    let bytes: Vec<u8> = slot[wire::SLOT_WORDS..]
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .take(stored)
        .collect();
    build(&bytes)
}

/// Appends a loss, joined to the one directly before it.
fn lose(events: &mut Vec<Event>, sequence: u64, frames: u64, why: LossCause) {
    if let Some(Event::Lost {
        first,
        count,
        cause,
    }) = events.last_mut()
        && *cause == why
        && *first + *count == sequence
    {
        *count += frames;
    } else {
        events.push(Event::Lost {
            first: sequence,
            count: frames,
            cause: why,
        });
    }
}

type History = crate::history::retained::History<Event, HISTORY_EVENTS>;

/// What the worker keeps per observer, by position in [`Observers`].
#[derive(Default)]
pub(crate) struct CanStreams(BTreeMap<usize, Stream>);

#[derive(Default)]
struct Stream {
    history: History,
    /// The next frame to copy. `None` until the first copy, so that frames
    /// from before the capture never count as lost.
    next: Option<u64>,
    stats: Option<Stats>,
    /// An unusable header appeared since the last good one.
    suspect: bool,
    /// Frames were replaced faster than the last turn copied them.
    outrun: bool,
}

impl CanStreams {
    pub(crate) fn stats(
        &mut self,
        session: &Session,
        memory: &mut dyn Memory,
        index: usize,
    ) -> Result<Stats, SourceError> {
        let observer = observer(session, index)?;
        self.0
            .entry(index)
            .or_default()
            .observe(session, memory, observer)
    }

    pub(crate) fn read(
        &mut self,
        session: &Session,
        memory: &mut dyn Memory,
        index: usize,
        cursor: Option<u64>,
        limit: usize,
    ) -> Result<Batch, SourceError> {
        let observer = observer(session, index)?;
        let stream = self.0.entry(index).or_default();
        let asked = cursor.unwrap_or_else(|| stream.history.first());
        if asked > stream.history.end() {
            return Err(gap("CAN cursor past the end of this observer"));
        }
        let mut stats = stream.stats;
        if asked == stream.history.end() {
            stats = Some(stream.copy(session, memory, observer)?);
        }
        let stats = stats.ok_or_else(|| gap("CAN observer was never read"))?;
        let mut page = stream
            .history
            .page(cursor, limit, stats)
            .ok_or_else(|| gap("CAN cursor past the end of this observer"))?;
        page.more |= stream.next.is_some_and(|next| next < stats.frames);
        Ok(page)
    }
}

fn observer(session: &Session, index: usize) -> Result<&Observer, SourceError> {
    session
        .can()
        .and_then(|can| can.observers().get(index))
        .ok_or(SourceError::Disconnected)
}

/// A changed boot retires the session, as it does for a checked write.
fn check_identity(session: &Session, memory: &mut dyn Memory) -> Result<(), SourceError> {
    let Some(status) = session.firmware_status() else {
        return Ok(());
    };
    let expected = session
        .firmware_identity()
        .ok_or_else(|| gap("firmware identity unavailable"))?;
    status
        .expected
        .check(memory, BootCheck { session, expected })
}

impl Stream {
    fn error(&mut self, fault: Fault) -> SourceError {
        match fault {
            Fault::Transfer(error) => error,
            Fault::Invalid(reason) => {
                self.suspect = true;
                gap(reason)
            }
        }
    }

    /// Read the counters and notice a restart.
    fn observe(
        &mut self,
        session: &Session,
        memory: &mut dyn Memory,
        observer: &Observer,
    ) -> Result<Stats, SourceError> {
        let header = read_header(memory, observer).map_err(|fault| self.error(fault))?;
        check_identity(session, memory)?;
        let mut restarts = 0;
        if let Some(old) = &self.stats {
            restarts = old.restarts;
            if self.suspect || header.frames() < old.frames || header.bytes() < old.bytes {
                restarts += 1;
                if self.next.is_some() {
                    self.history.push(&[Event::Restarted]);
                    self.next = Some(0);
                }
                self.outrun = false;
            }
        }
        self.suspect = false;
        let time_us = session
            .shared
            .with_driver(|driver| Ok(driver.now()))
            .map_err(|_| SourceError::Disconnected)?;
        let stats = header.stats(time_us, restarts);
        self.stats = Some(stats);
        Ok(stats)
    }

    /// Copy the next frames of the ring, at most [`TURN_WORDS`] of it.
    fn copy(
        &mut self,
        session: &Session,
        memory: &mut dyn Memory,
        observer: &Observer,
    ) -> Result<Stats, SourceError> {
        let stats = self.observe(session, memory, observer)?;
        let capacity = u64::from(observer.capacity);
        if capacity == 0 {
            return Ok(stats);
        }
        let oldest = stats.frames.saturating_sub(capacity);
        let mut events = Vec::new();
        let from = match self.next {
            None => oldest,
            Some(next) if next >= oldest => next,
            Some(next) => {
                // Chasing the oldest slot fails for as long as the bus is
                // faster than this read. Give up half the ring instead.
                let from = oldest + if self.outrun { capacity / 2 } else { 0 };
                lose(&mut events, next, from - next, LossCause::Overwritten);
                from
            }
        };
        let words = slot_words(observer);
        let count = (stats.frames - from).min((TURN_WORDS / words) as u64);
        if count > 0 {
            let mut slots = vec![0; count as usize * words];
            let until_wrap = (capacity - from % capacity).min(count) as usize * words;
            let (head, tail) = slots.split_at_mut(until_wrap);
            memory.read(slot_address(observer, from), head)?;
            if !tail.is_empty() {
                memory.read(slot_address(observer, 0), tail)?;
            }
            let after =
                count_after(memory, observer, stats.frames).map_err(|fault| self.error(fault))?;
            let mut replaced = 0;
            for (sequence, slot) in (from..from + count).zip(slots.chunks_exact(words)) {
                let age = after - sequence;
                // At equality the firmware may have started on this slot.
                // Its guard turns odd before anything else in it changes.
                let intact = age < capacity
                    || (age == capacity
                        && memory.read_word(slot_address(observer, sequence))?
                            == committed(sequence));
                if !intact {
                    replaced += 1;
                    lose(&mut events, sequence, 1, LossCause::Overwritten);
                } else if let Some(frame) = decode(observer, sequence, slot) {
                    events.push(Event::Frame(frame));
                } else {
                    lose(&mut events, sequence, 1, LossCause::Invalid);
                }
            }
            check_identity(session, memory)?;
            self.outrun = replaced * 2 > count;
        }
        // What the ring replaced before the first capture is not a loss.
        if self.next.is_none()
            && let Some(Event::Lost {
                cause: LossCause::Overwritten,
                ..
            }) = events.first()
        {
            events.remove(0);
        }
        self.next = Some(from + count);
        self.history.push(&events);
        Ok(stats)
    }
}

#[cfg(test)]
mod tests;
