use core::{
    cell::UnsafeCell,
    fmt,
    sync::atomic::{AtomicU8, AtomicU16, AtomicU32, Ordering::Relaxed},
};

mod sealed {
    pub trait Access: Copy {
        /// # Safety
        /// `slot` must be valid, aligned and only accessed through this trait.
        unsafe fn store(slot: *mut Self, value: Self);
        /// # Safety
        /// As for `store`, and `slot` must hold a valid value.
        unsafe fn load(slot: *mut Self) -> Self;
    }
}

/// A value the host can read from RAM in one aligned transfer.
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
    ($($ty:ident, $atomic:ident, $zero:literal, $encode:expr, $decode:expr;)*) => {$(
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
        }

        impl Scalar for $ty {
            const NAME: &'static str = stringify!($ty);
            const ZERO: Self = $zero;
        }
    )*};
}

scalar! {
    bool, AtomicU8, false, u8::from, |bits| bits != 0;
    u8, AtomicU8, 0, |value| value, |bits| bits;
    i8, AtomicU8, 0, i8::cast_unsigned, u8::cast_signed;
    u16, AtomicU16, 0, |value| value, |bits| bits;
    i16, AtomicU16, 0, i16::cast_unsigned, u16::cast_signed;
    u32, AtomicU32, 0, |value| value, |bits| bits;
    i32, AtomicU32, 0, i32::cast_unsigned, u32::cast_signed;
    f32, AtomicU32, 0.0, f32::to_bits, f32::from_bits;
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
    fn floats_keep_their_bits() {
        let slot = Mirror::new();
        for bits in [0x8000_0000, 0x7fc0_1234, 0x0000_0001] {
            slot.publish(f32::from_bits(bits));
            assert_eq!(slot.last().to_bits(), bits);
        }
    }
}
