//! Names the STM32 part of an image and the signals that report on each of
//! its peripherals.
//!
//! ```
//! verlet_firmware::stm32::chip!("STM32H723VG");
//!
//! verlet_firmware::capabilities! {
//!     "telemetry.rx.overruns": u32 {
//!         roles: [signal], operations: [read, subscribe],
//!         mirror: static RX_OVERRUNS [read, subscribe],
//!     }
//! }
//!
//! // Next to the driver that owns USART1.
//! verlet_firmware::stm32::peripherals! {
//!     USART1 {
//!         rx_overrun: "telemetry.rx.overruns",
//!     }
//! }
//! # RX_OVERRUNS.publish(1);
//! ```
//!
//! Both macros write one line of host metadata per declaration. `verlet.x`
//! keeps it in a section that is not loadable, so it uses no flash or RAM.
//! They touch no register and take no peripheral. An association grants the
//! host no operation: a signal keeps the reads and subscriptions it already
//! had. Moving a driver to another instance changes its block and no signal ID.
//!
//! Linking fails if one image names two parts or declares an instance twice.
//! The host resolves the signal IDs in the linked ELF. Run
//! `verlet capabilities --check` on the release image to catch a missing ID,
//! a wrong type or an instance that the part does not have.

use crate::declaration::{check_id, equal};

/// Names the exact part this image is built for, once per image.
///
/// Write the whole part as `--chip` takes it, in uppercase. The host compares
/// the two without regard to case.
///
/// ```compile_fail
/// verlet_firmware::stm32::chip!("STM32H7");
/// ```
#[doc(inline)]
pub use crate::__stm32_chip as chip;

/// Associates signals with the peripheral instance whose driver reports them.
///
/// Each row is a metric key and the ID of a signal declared anywhere in the
/// image. The host knows three keys on a USART, UART or LPUART: `rx_overrun`,
/// `rx_framing` and `rx_noise`. Each needs a readable `u32`. Any other
/// `snake_case` key keeps its spelling and the type of its signal. A block
/// can be empty.
///
/// ```compile_fail
/// verlet_firmware::stm32::peripherals! {
///     USART1 { rx_noise: "rx.noise", rx_noise: "rx.other" }
/// }
/// ```
///
/// ```compile_fail
/// verlet_firmware::stm32::peripherals! { USART1 { RxNoise: "rx.noise" } }
/// ```
///
/// ```compile_fail
/// verlet_firmware::stm32::peripherals! { usart1 { rx_noise: "rx.noise" } }
/// ```
///
/// ```compile_fail
/// verlet_firmware::stm32::peripherals! { USART1 { rx_noise: "rx noise" } }
/// ```
///
/// ```compile_fail
/// verlet_firmware::stm32::peripherals! { USART1 {} USART1 {} }
/// ```
#[doc(inline)]
pub use crate::__stm32_peripherals as peripherals;

/// `STM32H723VG` has 11 bytes. A shorter name is a family or a line.
#[doc(hidden)]
pub const fn check_chip(name: &str) {
    let name = name.as_bytes();
    assert!(
        name.len() >= 11 && name.len() <= 24 && matches!(name, [b'S', b'T', b'M', b'3', b'2', ..]),
        "name the whole part, such as `STM32H723VG`"
    );
    let mut i = 0;
    while i < name.len() {
        assert!(
            name[i].is_ascii_uppercase() || name[i].is_ascii_digit(),
            "a part name uses uppercase letters and digits only"
        );
        i += 1;
    }
}

const fn check_instance(name: &str) {
    let name = name.as_bytes();
    assert!(name.len() <= 32, "an instance name has at most 32 bytes");
    let mut i = 0;
    while i < name.len() {
        assert!(
            name[i].is_ascii_uppercase()
                || (i > 0 && (name[i].is_ascii_digit() || name[i] == b'_')),
            "write the instance as the reference manual does, such as `USART1`"
        );
        i += 1;
    }
}

#[doc(hidden)]
pub const fn check_instances(names: &[&str]) {
    let mut i = 0;
    while i < names.len() {
        check_instance(names[i]);
        let mut j = 0;
        while j < i {
            assert!(!equal(names[i], names[j]), "an instance is declared twice");
            j += 1;
        }
        i += 1;
    }
}

#[doc(hidden)]
pub const fn check_metrics(metrics: &[(&str, &str)]) {
    assert!(metrics.len() <= 64, "an instance has at most 64 metrics");
    let mut i = 0;
    while i < metrics.len() {
        let (key, id) = metrics[i];
        check_id(id.as_bytes());
        let bytes = key.as_bytes();
        assert!(bytes.len() <= 64, "a metric key has at most 64 bytes");
        let mut n = 0;
        while n < bytes.len() {
            assert!(
                bytes[n].is_ascii_lowercase()
                    || (n > 0 && (bytes[n].is_ascii_digit() || bytes[n] == b'_')),
                "a metric key is snake_case"
            );
            n += 1;
        }
        let mut j = 0;
        while j < i {
            assert!(!equal(key, metrics[j].0), "a metric key is listed twice");
            j += 1;
        }
        i += 1;
    }
}

#[doc(hidden)]
#[macro_export]
macro_rules! __stm32_chip {
    ($name:literal $(,)?) => {
        const _: () = {
            $crate::stm32::check_chip($name);
            #[cfg(target_os = "none")]
            const TEXT: &str = concat!("{\"domain\":\"stm32\",\"v\":1,\"chip\":\"", $name, "\"}\n");
            // One symbol for every part, so that a second declaration
            // fails to link.
            #[cfg(target_os = "none")]
            #[used]
            #[unsafe(link_section = ".verlet.ext.stm32")]
            #[unsafe(export_name = "verlet-stm32-chip")]
            static CHIP: [u8; TEXT.len()] = $crate::__private::bytes(TEXT);
        };
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __stm32_peripherals {
    ($($instance:ident { $($key:ident: $id:literal),* $(,)? })*) => {
        const _: () = $crate::stm32::check_instances(&[$(stringify!($instance)),*]);
    $(
        const _: () = {
            $crate::stm32::check_metrics(&[$((stringify!($key), $id)),*]);
            #[cfg(target_os = "none")]
            const TEXT: &str = concat!(
                "{\"domain\":\"stm32\",\"v\":1,\"instance\":\"", stringify!($instance),
                "\",\"metrics\":{", $crate::__stm32_metrics!($($key $id)*), "}}\n"
            );
            #[cfg(target_os = "none")]
            #[used]
            #[unsafe(link_section = ".verlet.ext.stm32")]
            #[unsafe(export_name = concat!("verlet-stm32.", stringify!($instance)))]
            static INSTANCE: [u8; TEXT.len()] = $crate::__private::bytes(TEXT);
        };
    )*
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __stm32_metrics {
    () => { "" };
    ($first:ident $id:literal $($key:ident $more:literal)*) => {
        concat!(
            "\"", stringify!($first), "\":\"", $id, "\""
            $(, ",\"", stringify!($key), "\":\"", $more, "\"")*
        )
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_custom_key_and_an_empty_block_are_declarations() {
        crate::stm32::chip!("STM32H723VG");
        crate::stm32::peripherals! {
            USART1 { rx_overrun: "telemetry.rx.overruns", dma_restarts_2: "telemetry.rx.dma" }
            USB_OTG_HS {}
        }
        assert_eq!(
            crate::__stm32_metrics!(rx_noise "rx.noise" idle "rx.idle"),
            r#""rx_noise":"rx.noise","idle":"rx.idle""#
        );
    }

    macro_rules! rejects {
        ($($name:ident: $message:literal, $check:expr;)*) => {$(
            #[test]
            #[should_panic(expected = $message)]
            fn $name() {
                $check
            }
        )*};
    }

    rejects! {
        family_name: "whole part", check_chip("STM32H7");
        other_vendor: "whole part", check_chip("GD32F407VGT");
        lowercase_part: "uppercase", check_chip("STM32h723vg");
        quoted_part: "uppercase", check_chip("STM32H723VG\"");
        lowercase_instance: "reference manual", check_instances(&["usart1"]);
        repeated_instance: "declared twice", check_instances(&["USART1", "UART4", "USART1"]);
        camel_case_key: "snake_case", check_metrics(&[("rxNoise", "rx.noise")]);
        repeated_key: "listed twice", check_metrics(&[("idle", "a"), ("idle", "b")]);
        malformed_id: "empty segment", check_metrics(&[("idle", "rx..idle")]);
    }
}
