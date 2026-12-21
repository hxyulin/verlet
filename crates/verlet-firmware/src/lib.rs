//! Static capability declarations and scalar mirrors for `no_std` firmware.
//!
//! [`capabilities!`] writes a description of each capability into the ELF's
//! `.verlet` section. With `verlet.x` on the linker command line that section
//! is not loadable, so a declaration uses no flash or RAM. An entry with a
//! `mirror` also creates a [`Mirror`], a RAM slot the firmware stores to and
//! a debug probe can read.
//!
//! ```
//! verlet_firmware::capabilities! {
//!     // Described in the ELF only.
//!     "motor.current": f32 {
//!         roles: [signal],
//!         unit: "A",
//!         operations: [read, subscribe],
//!     }
//!     // Also published through four bytes of RAM.
//!     "motor.speed": f32 {
//!         roles: [signal],
//!         unit: "rad/s",
//!         operations: [read, subscribe],
//!         mirror: static SPEED [read, subscribe],
//!     }
//! }
//!
//! SPEED.publish(12.5);
//! assert_eq!(SPEED.last(), 12.5);
//! ```
//!
//! The descriptions and symbol names are emitted for bare-metal targets
//! (`target_os = "none"`). Other targets run the same compile-time checks and
//! get working mirrors, which lets firmware logic be tested on the host.

#![no_std]

mod declaration;
mod mirror;

pub use mirror::{Mirror, Scalar};

#[doc(hidden)]
pub mod __private {
    pub use crate::declaration::{Declaration, bytes};
}
