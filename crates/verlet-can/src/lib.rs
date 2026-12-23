//! CAN frames and bus captures for Verlet.
//!
//! - [`Frame`] and [`BusEvent`] keep everything an adapter reports.
//! - [`Ring`] is the bounded capture that one bus owner fills. Each reader
//!   holds a [`Frames`] cursor and loses only its own events when it falls
//!   behind.
//! - [`VirtualBus`] is an in-process bus with a simulated clock.
//! - [`Description`] and [`Decoder`] turn frames into typed records.
//!
//! The crate has no transmit path. The optional Damiao driver runs out of process.
//!
//! ```
//! use std::num::NonZeroUsize;
//! use verlet_can::{CanId, Decoded, Decoder, Description, Filter, Frame, FrameReceive};
//! use verlet_can::{Body, Ring, Value, VirtualBus, VirtualOptions};
//!
//! let bus = VirtualBus::new("bench", 1_000_000);
//! let mut adapter = bus.attach(VirtualOptions::default());
//! let mut ring = Ring::new(NonZeroUsize::new(1024).unwrap());
//! let mut frames = ring.frames(Filter::all());
//!
//! bus.transmit(Frame::classic(CanId::Standard(0x123), &[0x01, 0x02])?);
//! while let Some(report) = adapter.poll() {
//!     ring.ingest(report);
//! }
//!
//! let description = Description::parse(
//!     r#"
//!     [[message]]
//!     capability = "bus.motor.speed"
//!     id = 0x123
//!     length = 2
//!     fields = [{ name = "rpm", byte = 0, type = "i16", endian = "big" }]
//!     "#,
//! )?;
//! let mut decoder = Decoder::new(&[description])?;
//! let FrameReceive::Event(event) = frames.try_recv() else {
//!     panic!("the frame is waiting");
//! };
//! let Body::Rx(frame) = event.body else {
//!     panic!("a received frame");
//! };
//! assert_eq!(
//!     decoder.decode(&frame),
//!     Some(Decoded::Record { signal: 0, values: vec![Value::I16(0x0102)] })
//! );
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
#![warn(missing_docs)]

#[cfg(not(target_family = "wasm"))]
pub mod damiao;
mod decode;
pub mod description;
mod event;
mod filter;
mod frame;
mod ring;
mod time;
mod virtual_bus;

pub use decode::{DecodeStats, Decoded, Decoder, MAX_DESCRIPTIONS, Value};
pub use description::{Description, DescriptionError};
pub use event::{
    Body, BusErrorKind, BusEvent, BusInfo, Clock, ControllerState, ErrorLevel, IdMask, Mode,
    Report, Stage, Stamp,
};
pub use filter::{Direction, Filter, Format};
pub use frame::{CanId, Data, Frame, FrameError, FrameKind, dlc_len, len_dlc};
pub use ring::{FrameReceive, Frames, Loss, Ring, Stats};
pub use time::Unwrapper;
pub use virtual_bus::{LossReport, VirtualAdapter, VirtualBus, VirtualOptions};
