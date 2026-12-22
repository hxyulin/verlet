//! A request queue between a transport of your own and the control tick.
//!
//! Use [`swd_parameters!`](crate::swd_parameters) when a debug probe is the
//! transport. This module is for firmware that carries requests itself, over
//! USB or CAN for example. The host has no binding for it.
use core::{
    fmt,
    sync::atomic::{
        AtomicU32, AtomicUsize,
        Ordering::{Acquire, Relaxed, Release},
    },
};

use crate::{
    Scalar,
    parameter::{Decision, Reject, Writer},
};

// The words of a slot. The control tick overwrites the request in place.
const ID: usize = 0;
/// The handle in the low half. The control tick adds the outcome above it.
const META: usize = 1;
/// The proposed value, then the active value.
const BITS: usize = 2;
/// The expected revision, then the active revision.
const REVISION: usize = 3;
const TICK: usize = 4;

/// The outcome as stored above the handle. Zero is a request still waiting.
pub(crate) const fn code(result: Result<(), Reject>) -> u32 {
    match result {
        Ok(()) => 1,
        Err(Reject::UnknownHandle) => 2,
        Err(Reject::Invalid) => 3,
        Err(Reject::OutOfRange) => 4,
        Err(Reject::Stale) => 5,
        Err(Reject::Refused) => 6,
    }
}

pub(crate) const fn outcome(code: u32) -> Option<Result<(), Reject>> {
    Some(match code {
        1 => Ok(()),
        2 => Err(Reject::UnknownHandle),
        3 => Err(Reject::Invalid),
        4 => Err(Reject::OutOfRange),
        5 => Err(Reject::Stale),
        6 => Err(Reject::Refused),
        _ => return None,
    })
}

/// A complete replacement for one parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request {
    /// Chosen by the sender and returned in the [`Reply`]. Any value works,
    /// as long as no other request with it is still waiting or untaken.
    pub id: u32,
    /// The parameter's index in the array given to [`Exchange::split`].
    pub handle: u16,
    /// The value as [`Request::new`] encodes it: in the low bits, with the
    /// rest zero.
    pub bits: u32,
    /// The revision this value replaces. The write is rejected as stale if
    /// the parameter is at any other revision.
    pub expect: u32,
}

impl Request {
    /// Encodes `value` for the parameter at `handle`.
    ///
    /// The handle carries no type. A value of another type is rejected only
    /// if its word is not valid for the parameter's type.
    pub fn new<T: Scalar>(id: u32, handle: u16, value: T, expect: u32) -> Self {
        Self {
            id,
            handle,
            bits: value.encode(),
            expect,
        }
    }
}

/// What the control tick decided about one [`Request`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reply {
    /// The request's ID.
    pub id: u32,
    /// The request's handle.
    pub handle: u16,
    /// `Ok` if the value is now active. A rejection changed nothing.
    pub result: Result<(), Reject>,
    /// The active value after the decision, encoded like [`Request::bits`].
    /// Zero for an unknown handle.
    pub bits: u32,
    /// The active revision after the decision. Zero for an unknown handle.
    pub revision: u32,
    /// The tick passed to the [`Control::service`] call that decided. After
    /// `Ok`, this is the first tick whose control step uses the value.
    pub tick: u32,
}

impl Reply {
    /// Decodes the active value. Returns `None` for an unknown handle or
    /// a word that cannot represent a value of `T`.
    pub fn value<T: Scalar>(&self) -> Option<T> {
        if self.result == Err(Reject::UnknownHandle) {
            return None;
        }
        T::decode(self.bits)
    }
}

/// Why [`Client::submit`] did not accept a request. The control tick never
/// sees a refused request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmitError {
    /// Every slot holds a waiting request or an untaken reply.
    Full,
    /// A request with this ID is waiting, or its reply is untaken. That
    /// request stands and is not applied twice.
    Duplicate,
}

impl fmt::Display for SubmitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Full => "no free request slot",
            Self::Duplicate => "request ID already in use",
        })
    }
}

impl core::error::Error for SubmitError {}

/// Storage for `N` requests on their way to the control tick and back.
///
/// A slot holds a request and later its reply. Accepting a request therefore
/// reserves the space for its reply, and replies come back in request order.
/// Fresh storage is all zeros, so a static one sits in `.bss`.
///
/// ```
/// use verlet_firmware::{Parameter, exchange::{Exchange, Request}};
///
/// let mut kp = Parameter::new(0.5_f32).limits(0.0, 100.0);
/// let mut exchange = Exchange::<4>::new();
/// let (writer, kp) = kp.split();
/// let (mut client, mut control) = exchange.split([writer]);
///
/// // Transport context: a complete value and the revision it replaces.
/// let revision = kp.state().unwrap().revision;
/// client.submit(Request::new(7, 0, 1.8_f32, revision)).unwrap();
///
/// // Control context, at the start of tick 42.
/// let reply = control.service(42).unwrap();
/// assert_eq!((reply.result, reply.revision, reply.tick), (Ok(()), 1, 42));
/// assert_eq!(kp.get(), 1.8);
///
/// // Transport context again.
/// assert_eq!(client.take(), Some(reply));
/// ```
///
/// A writer moves into one control handle, so no second handle can change
/// its parameter.
///
/// ```compile_fail
/// use verlet_firmware::{Parameter, exchange::Exchange};
///
/// let mut kp = Parameter::new(0.5_f32);
/// let (writer, _) = kp.split();
/// let (mut a, mut b) = (Exchange::<1>::new(), Exchange::<1>::new());
/// let first = a.split([writer]);
/// let second = b.split([writer]);
/// ```
///
/// One exchange has one client and one control handle at a time.
///
/// ```compile_fail
/// let mut exchange = verlet_firmware::exchange::Exchange::<1>::new();
/// let first = exchange.split([]);
/// let second = exchange.split([]);
/// drop(first);
/// ```
#[derive(Debug)]
pub struct Exchange<const N: usize> {
    slots: [[AtomicU32; 5]; N],
    // Each cursor counts modulo 2N and has one writer. Counting to 2N keeps
    // an empty ring apart from a full one for any N, and never overflows.
    /// Requests accepted. Written by the client.
    submitted: AtomicUsize,
    /// Requests decided. Written by the control handle.
    serviced: AtomicUsize,
    /// Replies taken. Written by the client.
    taken: AtomicUsize,
}

impl<const N: usize> Exchange<N> {
    /// Creates empty storage. With `N` of zero, every submit is `Full`.
    pub const fn new() -> Self {
        Self {
            slots: [const { [const { AtomicU32::new(0) }; 5] }; N],
            submitted: AtomicUsize::new(0),
            serviced: AtomicUsize::new(0),
            taken: AtomicUsize::new(0),
        }
    }

    /// Hands the transport its [`Client`] and the control context its
    /// [`Control`] handle, which takes over `writers`.
    ///
    /// A request's handle is an index into `writers`. The exclusive borrow
    /// lasts as long as either handle. Each split starts an empty queue.
    /// Drain outstanding replies before dropping the old handles if needed.
    pub fn split<'a, const K: usize>(
        &'a mut self,
        writers: [Writer<'a>; K],
    ) -> (Client<'a, N>, Control<'a, K, N>) {
        // A new table can map the same handle to a different parameter.
        // No request or reply from the old table may cross this boundary.
        *self.submitted.get_mut() = 0;
        *self.serviced.get_mut() = 0;
        *self.taken.get_mut() = 0;
        let ring = &*self;
        (Client(ring), Control { ring, writers })
    }

    /// Steps from `from` to `to`.
    const fn distance(from: usize, to: usize) -> usize {
        if to >= from {
            to - from
        } else {
            to + 2 * N - from
        }
    }

    const fn next(cursor: usize) -> usize {
        if cursor + 1 == 2 * N { 0 } else { cursor + 1 }
    }

    fn slot(&self, cursor: usize) -> Option<&[AtomicU32; 5]> {
        self.slots
            .get(if cursor >= N { cursor - N } else { cursor })
    }
}

impl<const N: usize> Default for Exchange<N> {
    fn default() -> Self {
        Self::new()
    }
}

/// The transport's half of an [`Exchange`]: submits requests and takes
/// replies. One context owns it.
#[derive(Debug)]
pub struct Client<'a, const N: usize>(&'a Exchange<N>);

impl<const N: usize> Client<'_, N> {
    /// Queues `request` for the control tick, or refuses it at once.
    ///
    /// # Errors
    /// [`SubmitError::Duplicate`] if the ID is still in a slot, which is
    /// checked first. [`SubmitError::Full`] if no slot is free. Neither
    /// reaches the control tick.
    pub fn submit(&mut self, request: Request) -> Result<(), SubmitError> {
        let ring = self.0;
        let taken = ring.taken.load(Relaxed);
        let submitted = ring.submitted.load(Relaxed);
        let mut cursor = taken;
        while cursor != submitted {
            // The control tick never writes a slot's ID.
            if ring.slot(cursor).map(|slot| slot[ID].load(Relaxed)) == Some(request.id) {
                return Err(SubmitError::Duplicate);
            }
            cursor = Exchange::<N>::next(cursor);
        }
        if Exchange::<N>::distance(taken, submitted) >= N {
            return Err(SubmitError::Full);
        }
        let slot = ring.slot(submitted).ok_or(SubmitError::Full)?;
        slot[ID].store(request.id, Relaxed);
        slot[META].store(u32::from(request.handle), Relaxed);
        slot[BITS].store(request.bits, Relaxed);
        slot[REVISION].store(request.expect, Relaxed);
        ring.submitted
            .store(Exchange::<N>::next(submitted), Release);
        Ok(())
    }

    /// Takes the oldest reply and frees its slot. `None` if the oldest
    /// request is still waiting, or nothing is in the slots.
    pub fn take(&mut self) -> Option<Reply> {
        let ring = self.0;
        let taken = ring.taken.load(Relaxed);
        if taken == ring.serviced.load(Acquire) {
            return None;
        }
        let slot = ring.slot(taken)?;
        let meta = slot[META].load(Relaxed);
        let reply = Reply {
            id: slot[ID].load(Relaxed),
            handle: meta as u16,
            result: outcome(meta >> 16)?,
            bits: slot[BITS].load(Relaxed),
            revision: slot[REVISION].load(Relaxed),
            tick: slot[TICK].load(Relaxed),
        };
        ring.taken.store(Exchange::<N>::next(taken), Relaxed);
        Some(reply)
    }
}

/// The control context's half of an [`Exchange`]. It alone changes the `K`
/// parameters whose writers it holds.
#[derive(Debug)]
pub struct Control<'a, const K: usize, const N: usize> {
    ring: &'a Exchange<N>,
    writers: [Writer<'a>; K],
}

impl<const K: usize, const N: usize> Control<'_, K, N> {
    /// Decides the oldest waiting request, if any, and stores its reply.
    ///
    /// Call this at the start of a control tick, before the step reads its
    /// parameters. Each call handles at most one request, so its worst case
    /// does not grow with the number waiting. `tick` is the application's
    /// tick count. It is recorded as evidence and never compared.
    pub fn service(&mut self, tick: u32) -> Option<Reply> {
        let serviced = self.ring.serviced.load(Relaxed);
        if serviced == self.ring.submitted.load(Acquire) {
            return None;
        }
        let slot = self.ring.slot(serviced)?;
        let id = slot[ID].load(Relaxed);
        let handle = slot[META].load(Relaxed) as u16;
        let decision = match self.writers.get_mut(usize::from(handle)) {
            Some(writer) => {
                writer.apply(slot[BITS].load(Relaxed), slot[REVISION].load(Relaxed), tick)
            }
            None => Decision {
                result: Err(Reject::UnknownHandle),
                bits: 0,
                revision: 0,
            },
        };
        slot[META].store(u32::from(handle) | code(decision.result) << 16, Relaxed);
        slot[BITS].store(decision.bits, Relaxed);
        slot[REVISION].store(decision.revision, Relaxed);
        slot[TICK].store(tick, Relaxed);
        // Once published, the client can take the reply and reuse the slot.
        self.ring
            .serviced
            .store(Exchange::<N>::next(serviced), Release);
        Some(Reply {
            id,
            handle,
            result: decision.result,
            bits: decision.bits,
            revision: decision.revision,
            tick,
        })
    }
}

#[cfg(test)]
mod tests;
