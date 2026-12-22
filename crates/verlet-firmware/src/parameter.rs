use core::fmt;

use crate::{Scalar, snapshot::Snapshot};

const VALUE: usize = 0;
const REVISION: usize = 1;
const TICK: usize = 2;

/// Why the control tick left a parameter unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reject {
    /// The handle names no parameter of this control handle.
    UnknownHandle,
    /// The word encodes no value of the parameter's type, or a float that is
    /// infinite or NaN.
    Invalid,
    /// The value lies outside the parameter's limits.
    OutOfRange,
    /// The request expected a revision other than the active one.
    Stale,
    /// The application's check refused the value.
    Refused,
}

impl fmt::Display for Reject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::UnknownHandle => "unknown handle",
            Self::Invalid => "invalid value",
            Self::OutOfRange => "out of range",
            Self::Stale => "stale revision",
            Self::Refused => "refused",
        })
    }
}

impl core::error::Error for Reject {}

/// A parameter's value with the evidence of its last change.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct State<T> {
    /// The active value.
    pub value: T,
    /// Accepted writes since the parameter was created, wrapping at `u32::MAX`.
    pub revision: u32,
    /// The control tick that applied this value. Zero for the default.
    pub tick: u32,
}

/// The outcome of one request, with the state it left behind.
pub(crate) struct Decision {
    pub result: Result<(), Reject>,
    pub bits: u32,
    pub revision: u32,
}

/// The type-erased write path. Only [`Writer`] reaches it.
pub(crate) trait Apply: Sync {
    fn apply(&self, bits: u32, expect: u32, tick: u32) -> Decision;
}

/// A scalar setting that one control context replaces and any context reads.
///
/// The value changes only when a [`Control`](crate::exchange::Control) handle accepts a
/// request, so it stays fixed for the whole of a control step. Every accepted
/// write advances the revision by one.
///
/// ```
/// use verlet_firmware::Parameter;
///
/// let mut kp = Parameter::new(0.5_f32).limits(0.0, 100.0);
/// let (_writer, kp) = kp.split();
/// assert_eq!(kp.get(), 0.5);
/// assert_eq!(kp.state().unwrap().revision, 0);
/// ```
///
/// One parameter has one writer at a time.
///
/// ```compile_fail
/// let mut kp = verlet_firmware::Parameter::new(0.5_f32);
/// let (first, _) = kp.split();
/// let (second, _) = kp.split();
/// drop(first);
/// ```
#[derive(Debug)]
pub struct Parameter<T: Scalar> {
    state: Snapshot<3>,
    default: T,
    limits: Option<(T, T)>,
    check: Option<fn(T) -> bool>,
}

impl<T: Scalar> Parameter<T> {
    /// Creates a parameter that holds `default` at revision 0.
    ///
    /// Limits and the check apply to requests. Nothing checks the default.
    pub const fn new(default: T) -> Self {
        Self {
            state: Snapshot::new(),
            default,
            limits: None,
            check: None,
        }
    }

    /// Rejects a value below `min` or above `max` with [`Reject::OutOfRange`].
    ///
    /// Both ends are allowed. If `min` exceeds `max`, or either is NaN, every
    /// request is out of range.
    #[must_use]
    pub const fn limits(mut self, min: T, max: T) -> Self {
        self.limits = Some((min, max));
        self
    }

    /// Runs `check` on the control tick after every other test passed, and
    /// rejects the value with [`Reject::Refused`] if it returns false.
    #[must_use]
    pub const fn check(mut self, check: fn(T) -> bool) -> Self {
        self.check = Some(check);
        self
    }

    /// Hands out the only writer and a reader.
    ///
    /// The exclusive borrow lasts as long as either half, so a second writer
    /// for this parameter cannot exist. Splitting again after both are gone
    /// keeps the value and its revision.
    pub fn split(&mut self) -> (Writer<'_>, Reader<'_, T>) {
        // No handle exists yet, so this store cannot race with a reader.
        if !self.state.published() {
            self.state.publish([self.default.encode(), 0, 0]);
        }
        let this = &*self;
        (Writer(this), Reader(this))
    }
}

impl<T: Scalar> Apply for Parameter<T> {
    fn apply(&self, bits: u32, expect: u32, tick: u32) -> Decision {
        // The caller is the only writer, so these words belong together.
        let [active, revision, _] = self.state.latest();
        let reject = |reason| Decision {
            result: Err(reason),
            bits: active,
            revision,
        };
        let Some(value) = T::decode(bits).filter(|value| value.finite()) else {
            return reject(Reject::Invalid);
        };
        if let Some((min, max)) = self.limits
            && !(min..=max).contains(&value)
        {
            return reject(Reject::OutOfRange);
        }
        if expect != revision {
            return reject(Reject::Stale);
        }
        if self.check.is_some_and(|check| !check(value)) {
            return reject(Reject::Refused);
        }
        let revision = revision.wrapping_add(1);
        self.state.publish([bits, revision, tick]);
        Decision {
            result: Ok(()),
            bits,
            revision,
        }
    }
}

/// The only handle that can change a [`Parameter`].
///
/// It has no methods. Give it to [`Exchange::split`](crate::exchange::Exchange::split),
/// whose [`Control`](crate::exchange::Control) handle then owns the parameter's writes.
/// It cannot be copied, so two control handles never share a parameter.
pub struct Writer<'a>(&'a dyn Apply);

impl Writer<'_> {
    pub(crate) fn apply(&mut self, bits: u32, expect: u32, tick: u32) -> Decision {
        self.0.apply(bits, expect, tick)
    }
}

impl fmt::Debug for Writer<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Writer").finish_non_exhaustive()
    }
}

/// Reads a [`Parameter`] from any context. Copy it freely.
#[derive(Debug)]
pub struct Reader<'a, T: Scalar>(&'a Parameter<T>);

impl<T: Scalar> Clone for Reader<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: Scalar> Copy for Reader<'_, T> {}

impl<T: Scalar> Reader<'_, T> {
    /// Returns the active value with one relaxed load.
    ///
    /// The value is whole. In the control context it also stays the same from
    /// one [`Control::service`](crate::exchange::Control::service) call to the next.
    #[inline]
    pub fn get(&self) -> T {
        decode(self.0.state.word(VALUE))
    }

    /// Returns the value, its revision and the tick that applied it, all from
    /// the same write.
    ///
    /// `None` means a write was in progress. That happens when this call
    /// interrupted the control tick, or when writes kept arriving during a
    /// few attempts. Call again later.
    pub fn state(&self) -> Option<State<T>> {
        let words = self.0.state.read()?;
        Some(State {
            value: decode(words[VALUE]),
            revision: words[REVISION],
            tick: words[TICK],
        })
    }
}

/// Decodes a stored word. Every stored word came from `encode` or passed
/// `decode`, so the fallback is unreachable.
fn decode<T: Scalar>(bits: u32) -> T {
    T::decode(bits).unwrap_or(T::ZERO)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state<T: Scalar>(value: T, revision: u32, tick: u32) -> Option<State<T>> {
        Some(State {
            value,
            revision,
            tick,
        })
    }

    #[test]
    fn a_new_parameter_holds_its_default_at_revision_zero() {
        let mut flag = Parameter::new(true);
        let (_, flag) = flag.split();
        assert!(flag.get());
        assert_eq!(flag.state(), state(true, 0, 0));

        let mut offset = Parameter::new(-3_i16);
        let (_, offset) = offset.split();
        assert_eq!(offset.state(), state(-3, 0, 0));
    }

    #[test]
    fn an_accepted_write_advances_the_revision_and_records_the_tick() {
        let mut kp = Parameter::new(0.5_f32).limits(0.0, 100.0);
        let (mut writer, kp) = kp.split();
        let done = writer.apply(1.8_f32.to_bits(), 0, 42);
        assert_eq!(
            (done.result, done.bits, done.revision),
            (Ok(()), 1.8_f32.to_bits(), 1)
        );
        assert_eq!(kp.state(), state(1.8, 1, 42));
        // Both ends of the range are allowed.
        assert_eq!(writer.apply(100.0_f32.to_bits(), 1, 43).result, Ok(()));
        assert_eq!(writer.apply(0.0_f32.to_bits(), 2, 44).result, Ok(()));
        assert_eq!(kp.state(), state(0.0, 3, 44));
    }

    #[test]
    fn a_rejected_write_changes_nothing_and_reports_the_active_state() {
        let mut kp = Parameter::new(0.5_f32)
            .limits(0.0, 100.0)
            .check(|value| value != 13.0);
        let (mut writer, kp) = kp.split();
        assert_eq!(writer.apply(2.0_f32.to_bits(), 0, 5).result, Ok(()));
        for (value, expect, reason) in [
            (f32::NAN, 1, Reject::Invalid),
            (f32::INFINITY, 1, Reject::Invalid),
            (f32::NEG_INFINITY, 1, Reject::Invalid),
            (100.5, 1, Reject::OutOfRange),
            (-0.5, 1, Reject::OutOfRange),
            (3.0, 0, Reject::Stale),
            (3.0, 2, Reject::Stale),
            (13.0, 1, Reject::Refused),
            // A malformed or out-of-range value reports that before staleness.
            (f32::NAN, 0, Reject::Invalid),
            (500.0, 0, Reject::OutOfRange),
            // The check runs last.
            (13.0, 0, Reject::Stale),
        ] {
            let done = writer.apply(value.to_bits(), expect, 9);
            assert_eq!(
                (done.result, done.bits, done.revision),
                (Err(reason), 2.0_f32.to_bits(), 1),
                "{value} expecting {expect}"
            );
            assert_eq!(kp.state(), state(2.0, 1, 5));
        }
    }

    #[test]
    fn a_word_outside_the_type_is_invalid() {
        let mut flag = Parameter::new(false);
        let (mut writer, flag) = flag.split();
        assert_eq!(writer.apply(2, 0, 1).result, Err(Reject::Invalid));
        assert_eq!(writer.apply(1, 0, 1).result, Ok(()));
        assert_eq!(flag.state(), state(true, 1, 1));

        let mut level = Parameter::new(0_i8).limits(-4, 4);
        let (mut writer, level) = level.split();
        assert_eq!(writer.apply(0xffff_fffc, 0, 1).result, Err(Reject::Invalid));
        assert_eq!(writer.apply(0xfb, 0, 1).result, Err(Reject::OutOfRange));
        assert_eq!(writer.apply(0xfc, 0, 1).result, Ok(()));
        assert_eq!(level.get(), -4);
    }

    #[test]
    fn unusable_limits_reject_every_value() {
        for (min, max) in [(1.0, 0.0), (f32::NAN, 1.0), (0.0, f32::NAN)] {
            let mut gain = Parameter::new(0.5_f32).limits(min, max);
            let (mut writer, _) = gain.split();
            let done = writer.apply(0.5_f32.to_bits(), 0, 1);
            assert_eq!(done.result, Err(Reject::OutOfRange), "{min}..={max}");
        }
    }

    #[test]
    fn an_unchecked_default_stays_readable() {
        let mut gain = Parameter::new(f32::NAN).limits(0.0, 1.0);
        let (mut writer, gain) = gain.split();
        assert!(gain.get().is_nan());
        assert_eq!(writer.apply(1.0_f32.to_bits(), 0, 3).result, Ok(()));
        assert_eq!(gain.get(), 1.0);
    }

    #[test]
    fn the_revision_wraps_to_zero() {
        let mut count = Parameter::new(7_u32);
        count.state.publish([7, u32::MAX, 0]);
        let (mut writer, count) = count.split();
        assert_eq!(writer.apply(8, 0, 1).result, Err(Reject::Stale));
        let done = writer.apply(8, u32::MAX, 1);
        assert_eq!((done.result, done.revision), (Ok(()), 0));
        assert_eq!(count.state(), state(8, 0, 1));
        assert_eq!(writer.apply(9, 0, 2).revision, 1);
    }

    #[test]
    fn splitting_again_keeps_the_value_and_revision() {
        let mut gain = Parameter::new(0.5_f32);
        let (mut writer, _) = gain.split();
        assert_eq!(writer.apply(2.0_f32.to_bits(), 0, 6).result, Ok(()));
        let (_, reader) = gain.split();
        assert_eq!(reader.state(), state(2.0, 1, 6));
    }

    #[test]
    fn handles_can_move_to_another_context() {
        fn sendable<T: Send>() {}
        sendable::<Writer<'static>>();
        sendable::<Reader<'static, f32>>();
    }
}
