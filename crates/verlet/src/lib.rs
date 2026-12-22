//! Typed sessions for embedded instrumentation and the `verlet` CLI.
//!
//! Use [`core`] for the full client API. Disable default features when
//! embedding the library without the CLI. For bare-metal targets, depend
//! directly on the `verlet-firmware` crate.
//!
//! The `serial` feature enables `Runtime::attach_serial` without the CLI.
//! For a custom byte pipe, use the `link` feature and `core::link::Pipe`.
//!
//! ```
//! use verlet::{CapabilityId, MockSignal, MockTarget, Unit, Value};
//!
//! # fn main() -> Result<(), verlet::Error> {
//! let id: CapabilityId = "encoder.count".parse()?;
//! let mut board = MockTarget::new("bench".parse()?);
//! board.add_signal(MockSignal::u64(id.clone(), Unit::Count, |_| 42))?;
//! assert_eq!(board.open()?.read(&id)?.value, Value::U64(42));
//! # Ok(())
//! # }
//! ```

pub use verlet_core as core;
pub use verlet_core::{
    Capability, CapabilityId, Client, Error, MockSignal, MockTarget, Runtime, Session, Unit, Value,
    Watch, WatchEvent, WatchOptions,
};
pub use verlet_firmware as firmware;
