//! The host side of the firmware runtime, over any byte pipe.
//!
//! A board that links `verlet_firmware::runtime` describes and streams its
//! own signals. [`attach`] needs no ELF and no probe: it takes a lease,
//! reads the typed catalog from the board and returns a [`Session`] source
//! whose reads and watches carry target time.
//!
//! A host that cannot block, such as a browser, uses [`Driven`] instead.
//!
//! The driver owns one [`Pipe`]. With the `serial` feature, [`serial::open`]
//! makes one from a host serial port. There is no USB or RTT pipe yet. The
//! owner of an [`Attached`] link calls [`Attached::service`] in a loop, or
//! [`Attached::serve`] once, which receives samples and renews the lease.
//! [`Runtime::attach_link`] does that on a worker thread and publishes the
//! session for every client of the runtime. Checked writes are a later
//! stage.
//!
//! A board that profiles its tasks also hands out scheduler events and
//! task labels. [`Session::drain_trace`] takes one bounded batch at a time
//! through the same driver, between the reads and the samples.
//!
//! [`Session::drain_trace`]: crate::Session::drain_trace
//!
//! [`Session`]: crate::Session
//! [`Runtime::attach_link`]: crate::Runtime::attach_link

#[cfg(not(target_family = "wasm"))]
mod attached;
mod client;
mod driven;
mod port;
#[cfg(not(target_family = "wasm"))]
mod runtime;
#[cfg(feature = "serial")]
pub mod serial;
/// What a client checks before it asks a service to open a port.
#[cfg(not(feature = "serial"))]
pub mod serial {
    pub use super::port::*;
}
mod session;

#[cfg(not(target_family = "wasm"))]
pub use attached::{Attached, attach};
pub use client::{
    Client, Diagnostics, Entry, Info, LinkError, MemberId, Pipe, Sink, TRACE_BATCH, TraceRecord,
    fresh_lease,
};
pub use driven::Driven;
pub(crate) use session::Report;
pub use session::Status;
