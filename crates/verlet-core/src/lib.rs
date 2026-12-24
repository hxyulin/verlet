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

#![cfg_attr(not(test), deny(clippy::unwrap_used))]

// Define each protocol spelling once. The exhaustive Display match makes
// adding a variant without a spelling a compile error.
macro_rules! wire_names {
    ($ty:ident, $($variant:ident => $name:literal),+ $(,)?) => {
        impl std::fmt::Display for $ty {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.pad(match self { $(Self::$variant => $name,)+ })
            }
        }

        impl std::str::FromStr for $ty {
            type Err = crate::Error;

            fn from_str(text: &str) -> Result<Self, Self::Err> {
                match text {
                    $($name => Ok(Self::$variant),)+
                    _ => Err(crate::Error::InvalidMetadata(stringify!($ty))),
                }
            }
        }
    };
}

mod binding;
#[cfg(feature = "firmware-build")]
#[cfg_attr(target_family = "wasm", allow(dead_code, unused_imports))]
pub mod build;
mod byte_history;
#[cfg(any(feature = "elf", feature = "probe-rs", feature = "can"))]
pub mod can;
mod capability;
mod catalog;
pub use byte_history::ConsoleChunk;
#[cfg(feature = "console")]
pub mod console;
#[cfg(feature = "mock")]
pub mod demo;
pub mod diagnostic;
#[cfg(feature = "elf")]
pub mod elf;
mod error;
mod history;
pub use history::{HistoryBatch, HistoryKind};
mod id;
/// The RAM publication and linked image expected by an ELF-derived route.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub address: u64,
    pub build_id: [u8; 20],
}

mod journal;
#[cfg(feature = "link")]
pub mod link;
mod map;
mod memory;
mod mock;
#[cfg(feature = "mock")]
pub mod mock_profile;
mod owner;
mod presentation;
#[cfg(feature = "probe-rs")]
pub mod probe;
/// Probe data types. The `probe-rs` feature adds the driver.
#[cfg(not(feature = "probe-rs"))]
pub mod probe {
    pub use crate::probe_types::*;
}
mod probe_types;
mod provider;
mod runtime;
mod schema;
mod variants;
pub use variants::{VariantPolicy, VariantTable};
#[cfg(any(feature = "elf", feature = "probe-rs"))]
mod sdk_storage;
mod session;
pub mod stm32;
mod subscription;
mod target;
pub mod tree;
mod value;
#[cfg(not(target_family = "wasm"))]
mod wait;
#[cfg(not(target_family = "wasm"))]
pub use wait::wait;

pub use binding::{Acquisition, Binding, ClockSource, SubscriptionSpec, WatchOptions};
pub use capability::{
    Availability, Capability, CustomRole, CustomUnit, Operation, Role, Source, Unit,
};
pub use catalog::{Catalog, Signature};
pub use error::{CallError, Error, GapReason, SourceError};
pub use id::{BindingId, CapabilityId, TargetId};
pub use journal::{CheckedEvidence, Observed, WriteEvent, WriteJournal, WriteObservation};
#[cfg(feature = "link")]
pub use link::TraceRecord;
pub use map::{
    ActionReason, CONSOLE_HISTORY_BYTES, Effect, RTT_CHANNEL_LIMIT, RTT_HISTORY_BYTES,
    RTT_MAX_DRAIN_BYTES, RttAccess, SERIAL_CHUNK_BYTES, SessionAction, SessionFacts, SessionMap,
    Sharing, TraceAccess,
};
pub use memory::{GuardMode, MemoryGuard, MemoryRead, MemoryType, Tag};
pub use mock::{MockHandlers, MockSignal, MockStream, MockTarget};
pub use presentation::short_labels;
pub use runtime::{Client, Runtime, RuntimeError, SessionId, SessionInfo, SessionState};
pub use schema::{Descriptor, Field, Length, Limits, Schema, Selector, Type, TypeId};
pub use session::{
    CheckedWrite, MAX_RATE_HZ, ParameterSnapshot, Reading, Receive, Sample, Session, Watch,
    WatchEvent,
};
pub use target::{Connection, Device, Interface, Target, Transport};
pub use value::{ScalarType, Value};

#[cfg(test)]
mod wire_tests {
    use super::*;

    #[test]
    fn protocol_names_round_trip_without_aliases() {
        fn check<T: std::fmt::Debug + std::fmt::Display + std::str::FromStr<Err = Error> + Eq>(
            values: &[T],
        ) {
            for value in values {
                let name = value.to_string();
                assert_eq!(&name.parse::<T>().unwrap(), value);
                assert!(name.to_uppercase().parse::<T>().is_err());
            }
            assert!("".parse::<T>().is_err());
        }
        check(&[Device::Mock, Device::Probe, Device::Serial]);
        check(&[
            Interface::Debug,
            Interface::Virtual,
            Interface::Runtime,
            Interface::Console,
        ]);
        check(&[Transport::Swd, Transport::InProcess, Transport::Usart]);
        check(&[
            Operation::Read,
            Operation::Subscribe,
            Operation::Write,
            Operation::Invoke,
        ]);
        check(&[Source::Memory, Source::Mock, Source::Runtime]);
        check(&[Acquisition::Poll, Acquisition::Stream]);
        check(&[ClockSource::Host, ClockSource::Target]);
        check(&[SessionState::Running, SessionState::Closing]);
        check(&[Sharing::Shared, Sharing::Exclusive]);
        check(&[Effect::AdvanceTargetReadOffset, Effect::ConsumeTraceRecords]);
        check(&[
            ActionReason::ChannelUnchecked,
            ActionReason::ProfilerUnchecked,
            ActionReason::RttDisabled,
            ActionReason::IdentityUnavailable,
            ActionReason::SessionClosed,
            ActionReason::CursorUncertain,
            ActionReason::ChannelOutOfRange,
            ActionReason::TraceBusy,
            ActionReason::TraceUnsupported,
        ]);
    }
}
