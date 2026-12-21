//! Typed sessions for embedded instrumentation.
//!
//! Configure one [`MockTarget`] per board. Hand it to [`Runtime::attach_mock`]
//! for automatic acquisition and independent [`Client`] handles, or drive it
//! manually for deterministic tests. [`MockHandlers::scheduled_stream`] generates
//! frames from mock time. [`MockStream`] supplies external frames.
//! [`Watch::poll`] and [`Watch::recv_timeout`] consume the same buffered events.
//!
//! # Examples
//!
//! ```
//! use verlet_core::{CapabilityId, MockSignal, MockTarget, Unit, Value, WatchEvent};
//!
//! # fn main() -> Result<(), verlet_core::Error> {
//! let mut board = MockTarget::new("bench".parse()?);
//! let id: CapabilityId = "encoder.pulses".parse()?;
//! board.add_signal(MockSignal::u64(id.clone(), Unit::Count, |us| us / 1_000))?;
//! let session = board.open()?;
//! let mut capture = session.watch(&id, 10)?;
//! let mut plot = board.open()?.watch(&id, 10)?;
//! board.sample_due();
//! assert!(matches!(capture.poll()?, Some(WatchEvent::Sample(_))));
//! assert!(capture.poll()?.is_none());
//!
//! // The plot reads both points later, at its own pace.
//! board.advance_us(100_000)?;
//! board.sample_due();
//! for time in [0, 100_000] {
//!     let Some(WatchEvent::Sample(point)) = plot.poll()? else { panic!("missing sample") };
//!     assert_eq!(point.time_us, time);
//! }
//!
//! assert_eq!(session.read(&id)?.value, Value::U64(100));
//! board.set_value(&id, Value::U64(7))?;
//! assert_eq!(session.read(&id)?.value, Value::U64(7));
//! # Ok(())
//! # }
//! ```

mod binding;
mod capability;
mod catalog;
#[cfg(feature = "mock")]
pub mod demo;
#[cfg(feature = "elf")]
pub mod elf;
mod error;
mod id;
mod journal;
mod memory;
mod mock;
mod owner;
mod presentation;
#[cfg(feature = "probe-rs")]
pub mod probe;
mod provider;
mod runtime;
mod schema;
mod session;
mod subscription;
mod target;
mod value;

pub use binding::{Acquisition, Binding, ClockSource, SubscriptionSpec, WatchOptions};
pub use capability::{
    Availability, Capability, CustomRole, CustomUnit, Operation, Role, Source, Unit,
};
pub use catalog::{Catalog, Signature};
pub use error::{CallError, Error, GapReason, SourceError};
pub use id::{BindingId, CapabilityId, TargetId};
pub use journal::{CheckedEvidence, Observed, WriteEvent, WriteJournal, WriteObservation};
pub use memory::{MemoryRead, MemoryType};
pub use mock::{MockHandlers, MockSignal, MockStream, MockTarget};
pub use presentation::short_labels;
pub use runtime::{Client, Runtime, RuntimeError, SessionId, SessionInfo, SessionState};
pub use schema::{Descriptor, Field, Length, Limits, Schema, Selector, Type, TypeId};
pub use session::{
    CheckedWrite, MAX_RATE_HZ, Reading, Receive, Sample, Session, Watch, WatchEvent,
};
pub use target::{Connection, Device, Interface, Target, Transport};
pub use value::{ScalarType, Value};
