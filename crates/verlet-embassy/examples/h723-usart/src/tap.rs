//! Counts the receive errors the USART driver reports, before `serve`
//! reduces each one to a generic link fault.
//!
//! The wrapper reads no register and clears no flag. It forwards each read
//! once and looks only at the result the driver returned.

use super::signals::{RX_FRAMING, RX_NOISE, RX_OVERRUNS};
use embedded_io_async::{ErrorType, Read};
use verlet_firmware::Mirror;

/// A driver error that has its own counter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Report {
    Overrun,
    Framing,
    Noise,
}

/// Adds one and wraps to zero after `u32::MAX`.
///
/// The load and the store are separate. Call it from one context only, or
/// two writers can lose a count.
fn increment(slot: &Mirror<u32>) {
    slot.publish(slot.last().wrapping_add(1));
}

/// A receiver that counts the errors `classify` names and returns every
/// result unchanged.
///
/// The task that reads from it is the only writer of its counters.
pub struct Tap<R: ErrorType> {
    rx: R,
    classify: fn(&R::Error) -> Option<Report>,
}

impl<R: ErrorType> Tap<R> {
    pub fn new(rx: R, classify: fn(&R::Error) -> Option<Report>) -> Self {
        Self { rx, classify }
    }
}

impl<R: ErrorType> ErrorType for Tap<R> {
    type Error = R::Error;
}

impl<R: Read> Read for Tap<R> {
    /// A read dropped before the driver returns counts nothing.
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, R::Error> {
        let result = self.rx.read(buf).await;
        if let Err(error) = &result {
            match (self.classify)(error) {
                Some(Report::Overrun) => increment(&RX_OVERRUNS),
                Some(Report::Framing) => increment(&RX_FRAMING),
                Some(Report::Noise) => increment(&RX_NOISE),
                None => {}
            }
        }
        result
    }
}
