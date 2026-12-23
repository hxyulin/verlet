//! Stable signal IDs and checked parameter writes for `no_std` firmware,
//! read by a debug probe through the matching ELF.
//!
//! Use [`variants!`] to attach enum names to an integer signal.
//! Start with three macros.
//!
//! | Macro | Use it for | Host operations |
//! | --- | --- | --- |
//! | [`signals!`] | A field the firmware already stores | read, subscribe |
//! | [`watch!`] | An expression at one line of code | read, subscribe |
//! | [`swd_parameters!`] | An `f32` the control tick lets a probe replace | read, subscribe, write |
//!
//! ```
//! use core::sync::atomic::{AtomicU32, Ordering};
//!
//! static TICKS: AtomicU32 = AtomicU32::new(0);
//!
//! verlet_firmware::signals! {
//!     "loop.ticks": u32 = TICKS;
//! }
//!
//! verlet_firmware::swd_parameters! {
//!     static PORT;
//!     fn start(initial: f32);
//!     KP: "motor.kp": f32 = initial, range = 0.0..=2.0, unit = "A/(rad/s)";
//! }
//!
//! let mut kp = 0.5;
//! let mut control = start(kp);
//! // Each control tick:
//! let tick = TICKS.fetch_add(1, Ordering::Relaxed);
//! control.service(tick, |_, value| kp = value);
//! let error = verlet_firmware::watch!("motor.error": f32 = 3.0 - 2.5, unit = "rad/s");
//! # assert_eq!((kp, error), (0.5, 0.5));
//! ```
//!
//! Each macro writes one description into the ELF's `.verlet` section. With
//! `verlet.x` on the linker command line that section is not loadable, so a
//! description uses no flash or RAM. The three macros above also bind every
//! operation they declare to storage, so the host can use it.
//!
//! [`capabilities!`] is the longer form underneath [`watch!`]. It can declare
//! an operation without binding it. Such a declaration is catalog-only: the
//! host lists it and cannot read, subscribe to or write it. Only an entry
//! with a `mirror` creates a [`Mirror`], and the mirror binds only the
//! operations listed after its name.
//!
//! IDs use ASCII letters, digits, `_`, `-` and `.`, with no empty segment
//! between dots. An ID cannot extend another ID with a dot: declare
//! `motor.kp` or `motor`, not both. Values are the [`Scalar`] types.
//!
//! The descriptions and symbol names are emitted for bare-metal targets
//! (`target_os = "none"`). Other targets run the same compile-time checks and
//! get working storage, which lets firmware logic be tested on the host.
//!
//! The [`exchange`] module carries the same checked replacement of a
//! [`Parameter`] from a transport of your own to the control tick. The host
//! has no binding for it.
//!
//! The [`runtime`] module serves values to a host on a cable, with no ELF
//! and no probe. [`expose!`] lists the IDs that host may read and subscribe
//! to. With section garbage collection, an ID outside that list adds no
//! flash.
//!
//! The `stm32` feature adds the `stm32` module. It names the part and the
//! peripheral instance that a driver's signals describe. It has no code and
//! no dependency on a chip crate.
//!
//! The `can` feature adds the `can` module. It counts and stores the CAN
//! frames an application receives, for a probe to read.

#![no_std]

#[cfg(test)]
extern crate std;

#[cfg(feature = "can")]
pub mod can;
mod declaration;
pub mod exchange;
mod mirror;
mod parameter;
pub mod runtime;
mod signals;
mod snapshot;
#[cfg(feature = "stm32")]
pub mod stm32;
pub mod swd;
mod variants;

pub use variants::Variants;
#[cfg(feature = "derive")]
pub use verlet_firmware_macros::Variants;

pub use mirror::{Mirror, Scalar};
pub use parameter::{Parameter, Reader, Reject, State, Writer};

#[doc(hidden)]
pub mod __private {
    pub use crate::declaration::{
        Declaration, bounds, bytes, check_ids, range, swd_bytes, swd_len,
    };
    pub use crate::runtime::catalog::names::{bound, exposed, role};
    pub use crate::runtime::catalog::{Exposed, Slot};
    pub use crate::signals::check_index;
    pub use crate::variants::Record;
}
