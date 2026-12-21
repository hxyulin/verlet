use core::{
    cell::UnsafeCell,
    fmt,
    sync::atomic::{AtomicU8, AtomicU16, AtomicU32, Ordering::Relaxed},
};

mod sealed {
    pub trait Access: Copy + PartialOrd + Send + Sync + 'static {
        /// # Safety
        /// `slot` must be valid, aligned and only accessed through this trait.
        unsafe fn store(slot: *mut Self, value: Self);
        /// # Safety
        /// As for `store`, and `slot` must hold a valid value.
        unsafe fn load(slot: *mut Self) -> Self;
        /// The value in the low bits of one word, with the rest zero.
        fn encode(self) -> u32;
        /// The inverse of `encode`. `None` for a word no value encodes to,
        /// such as a `bool` of 2 or a `u8` with high bits set.
        fn decode(bits: u32) -> Option<Self>;
        /// False for an infinite or NaN float.
        fn finite(self) -> bool;
    }
}

/// A value the host can read from RAM in one aligned transfer, and that one
/// request word can carry.
///
/// Implemented for `bool`, `f32` and the 8-, 16- and 32-bit integers. This
/// trait is sealed.
pub trait Scalar: sealed::Access + Default {
    #[doc(hidden)]
    const NAME: &'static str;
    #[doc(hidden)]
    const ZERO: Self;
}

macro_rules! scalar {
    ($($ty:ident, $bits:ident, $atomic:ident, $zero:literal, $encode:expr, $decode:expr, $finite:expr;)*) => {$(
        const _: () = assert!(
            size_of::<$ty>() == size_of::<$atomic>() && align_of::<$ty>() == align_of::<$atomic>()
        );

        impl sealed::Access for $ty {
            unsafe fn store(slot: *mut Self, value: Self) {
                // SAFETY: The caller provides a valid slot with no non-atomic
                // access. The assertion above checks its size and alignment.
                unsafe { $atomic::from_ptr(slot.cast()) }.store($encode(value), Relaxed);
            }

            unsafe fn load(slot: *mut Self) -> Self {
                // SAFETY: As for `store`.
                $decode(unsafe { $atomic::from_ptr(slot.cast()) }.load(Relaxed))
            }

            fn encode(self) -> u32 {
                u32::from($encode(self))
            }

            fn decode(bits: u32) -> Option<Self> {
                let value: Self = $decode($bits::try_from(bits).ok()?);
                (value.encode() == bits).then_some(value)
            }

            fn finite(self) -> bool {
                $finite(self)
            }
        }

        impl Scalar for $ty {
            const NAME: &'static str = stringify!($ty);
            const ZERO: Self = $zero;
        }
    )*};
}

scalar! {
    bool, u8, AtomicU8, false, u8::from, |bits| bits != 0, |_| true;
    u8, u8, AtomicU8, 0, |value| value, |bits| bits, |_| true;
    i8, u8, AtomicU8, 0, i8::cast_unsigned, u8::cast_signed, |_| true;
    u16, u16, AtomicU16, 0, |value| value, |bits| bits, |_| true;
    i16, u16, AtomicU16, 0, i16::cast_unsigned, u16::cast_signed, |_| true;
    u32, u32, AtomicU32, 0, |value| value, |bits| bits, |_| true;
    i32, u32, AtomicU32, 0, i32::cast_unsigned, u32::cast_signed, |_| true;
    f32, u32, AtomicU32, 0.0, f32::to_bits, f32::from_bits, f32::is_finite;
}

/// A scalar in RAM that firmware publishes for a debug probe to read.
///
/// Create one with the `mirror` entry of [`capabilities!`](crate::capabilities).
/// The debug information keeps the native type of `T`, so the host reads an
/// `f32` as an `f32`. The slot starts at zero. A host cannot tell that apart
/// from a published zero.
#[repr(transparent)]
pub struct Mirror<T: Scalar>(UnsafeCell<T>);

// SAFETY: Every access to the cell goes through a relaxed atomic operation.
unsafe impl<T: Scalar> Sync for Mirror<T> {}

impl<T: Scalar> Mirror<T> {
    /// Creates a slot holding zero, or `false`.
    pub const fn new() -> Self {
        Self(UnsafeCell::new(T::ZERO))
    }

    /// Stores `value` with one relaxed atomic store.
    ///
    /// Any context can publish, including an interrupt. The last store wins.
    /// Two mirrors are independent: a host can observe one updated and the
    /// other not.
    #[inline(always)]
    pub fn publish(&self, value: T) {
        // SAFETY: The cell is valid and aligned for `T`, and only this type's
        // atomic methods access it.
        unsafe { T::store(self.0.get(), value) }
    }

    /// Returns the last published value.
    #[inline(always)]
    pub fn last(&self) -> T {
        // SAFETY: As for `publish`. The cell starts valid and only receives
        // encoded values of `T`.
        unsafe { T::load(self.0.get()) }
    }
}

impl<T: Scalar> Default for Mirror<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Scalar + fmt::Debug> fmt::Debug for Mirror<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Mirror").field(&self.last()).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_scalar_starts_at_zero_and_keeps_its_extremes() {
        macro_rules! check {
            ($($ty:ident: $($value:expr),+;)*) => {$(
                let slot = Mirror::<$ty>::new();
                assert_eq!(slot.last(), $ty::default());
                $(
                    slot.publish($value);
                    assert_eq!(slot.last(), $value);
                )+
            )*};
        }
        check! {
            bool: true, false;
            u8: u8::MAX;
            i8: i8::MIN, -1;
            u16: u16::MAX;
            i16: i16::MIN, -1;
            u32: u32::MAX;
            i32: i32::MIN, -1;
            f32: f32::MIN, f32::INFINITY;
        }
    }

    #[test]
    fn a_word_decodes_only_if_a_value_encodes_to_it() {
        use sealed::Access;

        assert_eq!(bool::decode(1), Some(true));
        assert_eq!(bool::decode(2), None);
        assert_eq!(u8::decode(0x100), None);
        assert_eq!(i8::decode(0xff), Some(-1));
        assert_eq!(i8::decode(0xffff_ffff), None);
        assert_eq!(i16::decode(0x8000), Some(i16::MIN));
        assert_eq!(u16::decode(0x1_0000), None);
        assert_eq!(i32::decode(u32::MAX), Some(-1));
        assert_eq!((-1_i8).encode(), 0xff);
        assert_eq!(true.encode(), 1);
        // A float keeps every bit pattern. Finiteness is a separate question.
        let nan = f32::decode(0x7fc0_1234).unwrap();
        assert_eq!(nan.encode(), 0x7fc0_1234);
        assert!(!nan.finite() && !f32::INFINITY.finite() && 1.5_f32.finite());
        assert!(u32::MAX.finite());
    }

    #[test]
    fn floats_keep_their_bits() {
        let slot = Mirror::new();
        for bits in [0x8000_0000, 0x7fc0_1234, 0x0000_0001] {
            slot.publish(f32::from_bits(bits));
            assert_eq!(slot.last().to_bits(), bits);
        }
    }
}
