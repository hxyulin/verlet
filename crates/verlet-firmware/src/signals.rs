//! Read-only probe signals backed by existing storage or an expression.

/// Publish one scalar each time the expression runs and return its value.
///
/// A call site owns one [mirror](crate::Mirror), shared across threads, loop
/// iterations and generic instantiations. It holds zero before the first store
/// and the last published value while the call site is skipped.
///
/// ```
/// let mut n = 0;
/// let value = verlet_firmware::watch!("loop.count": u32 = { n += 1; n });
/// assert_eq!((n, value), (1, 1));
/// ```
#[macro_export]
macro_rules! watch {
    ($id:literal: $ty:ident = $value:expr $(, unit = $unit:literal)? $(,)?) => {{
        let value: $ty = $value;
        {
            $crate::capabilities! {
                $id: $ty {
                    roles: [signal],
                    $(unit: $unit,)?
                    operations: [read, subscribe],
                    mirror: static SLOT [read, subscribe],
                }
            }
            SLOT.publish(value);
        }
        value
    }};
}

/// Give existing scalar storage a stable ID for probe reads and subscriptions.
///
/// Declare each root in the same module as its static. Selectors describe
/// storage in the linked ELF. They never evaluate a Rust expression or keep
/// an unused object alive. Check the release ELF with `verlet capabilities`
/// to catch missing fields, optimized-out storage and type mismatches.
///
/// ```
/// use core::sync::atomic::AtomicU32;
/// static TICKS: AtomicU32 = AtomicU32::new(0);
/// verlet_firmware::signals! {
///     "loop.ticks": u32 = TICKS;
/// }
/// ```
///
/// The ID names a symbol, so it takes ASCII letters, digits, `_`, `-` and
/// `.` only.
///
/// ```compile_fail
/// static TICKS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
/// verlet_firmware::signals! { "loop/ticks": u32 = TICKS; }
/// ```
///
/// One ID cannot extend another with a dot.
///
/// ```compile_fail
/// use core::sync::atomic::AtomicU32;
/// static TICKS: [AtomicU32; 2] = [const { AtomicU32::new(0) }; 2];
/// verlet_firmware::signals! {
///     "loop": u32 = TICKS[0];
///     "loop.ticks": u32 = TICKS[1];
/// }
/// ```
///
/// ```compile_fail
/// verlet_firmware::signals! { "bad.index": f32 = MOTOR.speed[1 + 2]; }
/// ```
///
/// ```compile_fail
/// verlet_firmware::signals! { "bad.index": f32 = MOTOR.speed[0xff]; }
/// ```
#[macro_export]
macro_rules! signals {
    ($($id:literal: $ty:ident = $root:ident $([$first:literal])* $(.$field:ident $([$index:literal])*)*
        $(, unit = $unit:literal)?;)+) => {
        const _: () = $crate::__private::check_ids(&[$($id),+]);
    $(
        const _: () = {
            $crate::__private::Declaration {
                id: $id,
                ty: [stringify!($ty), <$ty as $crate::Scalar>::NAME],
                unit: [$(::core::option::Option::Some($unit),)? ::core::option::Option::None][0],
                roles: &["signal"],
                operations: &["read", "subscribe"],
                exposed: &["read", "subscribe"],
            }.check();
            $($crate::__private::check_index(stringify!($first));)*
            $($($crate::__private::check_index(stringify!($index));)*)*
            #[cfg(target_os = "none")]
            const TEXT: &str = concat!(
                "{\"v\":4,\"id\":\"", $id, "\",\"type\":\"", stringify!($ty), "\"",
                $(",\"unit\":\"", $unit, "\"",)?
                ",\"roles\":[\"signal\"],\"operations\":[\"read\",\"subscribe\"]",
                ",\"direct\":{\"root\":\"", module_path!(), "::", stringify!($root),
                "\",\"path\":[", $crate::__signal_steps!(""; $([$first])* $(.$field $([$index])*)*),
                "],\"operations\":[\"read\",\"subscribe\"]}}\n"
            );
            #[cfg(target_os = "none")]
            #[used]
            #[unsafe(link_section = ".verlet")]
            #[unsafe(export_name = concat!("verlet-declaration.", $id))]
            static DECLARATION: [u8; TEXT.len()] = $crate::__private::bytes(TEXT);
        };
    )+
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __signal_steps {
    ($sep:literal;) => { "" };
    ($sep:literal; .$f:ident $($tail:tt)*) => {
        concat!($sep, "{\"field\":\"", stringify!($f), "\"}", $crate::__signal_steps!(","; $($tail)*))
    };
    ($sep:literal; [$i:literal] $($tail:tt)*) => {
        concat!($sep, "{\"index\":", stringify!($i), "}", $crate::__signal_steps!(","; $($tail)*))
    };
}

pub const fn check_index(text: &str) {
    let bytes = text.as_bytes();
    assert!(
        !bytes.is_empty() && (bytes.len() == 1 || bytes[0] != b'0'),
        "expected a decimal index"
    );
    let mut i = 0;
    let mut value = 0u32;
    while i < bytes.len() {
        assert!(bytes[i].is_ascii_digit(), "expected a decimal index");
        value = value * 10 + (bytes[i] - b'0') as u32;
        i += 1;
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn expressions_run_once_and_keep_float_bits() {
        let mut calls = 0;
        for bits in [0x8000_0000, 0x7fc0_002a] {
            let v = crate::watch!("speed": f32 = {
                calls += 1;
                f32::from_bits(bits)
            }, unit = "rad/s");
            assert_eq!(v.to_bits(), bits);
        }
        assert_eq!(calls, 2);
    }

    #[test]
    fn early_return_skips_publication() {
        fn sample(input: Option<u32>) -> Option<u32> {
            Some(crate::watch!("counter": u32 = input?))
        }
        assert_eq!(sample(None), None);
        assert_eq!(sample(Some(42)), Some(42));
    }
}
