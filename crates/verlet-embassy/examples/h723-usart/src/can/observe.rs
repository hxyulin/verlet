//! Shows the result of a CAN receive to an observer and hands it on.
//!
//! No HAL type appears here, so the host tests compile this file. `main.rs`
//! supplies the conversion from the HAL's envelope.

use verlet_firmware::can::{CanObserver, Fd, Frame, FrameError, Id};

/// A received frame in the terms that HALs report it.
pub struct Parts<'a> {
    /// Receive time on a target clock.
    pub time_us: u64,
    pub id: Id,
    /// The FDF bit of this frame, not a setting of the controller.
    pub fdf: bool,
    pub brs: bool,
    /// Meaningful only without `fdf`. CAN FD has no remote frames.
    pub rtr: bool,
    /// For a remote frame, only the length counts.
    pub data: &'a [u8],
}

impl<'a> Parts<'a> {
    fn frame(&self) -> Result<Frame<'a>, FrameError> {
        if self.fdf {
            // The HAL drops the ESI bit. Say so instead of reporting zero.
            let bits = Fd {
                brs: self.brs,
                esi: None,
            };
            Frame::fd(self.id, self.data, bits)
        } else if self.rtr {
            let dlc = u8::try_from(self.data.len()).map_err(|_| FrameError::Length)?;
            Frame::remote(self.id, dlc)
        } else {
            Frame::classic(self.id, self.data)
        }
    }
}

/// Records a frame or counts the driver's error, then returns `result` as it
/// came.
///
/// Only the caller's context may write to `observer`.
pub fn observe<T, E, const N: usize, const BYTES: usize>(
    observer: &CanObserver<N, BYTES>,
    result: Result<T, E>,
    parts: impl FnOnce(&T) -> Parts<'_>,
) -> Result<T, E> {
    match &result {
        Ok(received) => {
            let parts = parts(received);
            // A frame that the format cannot describe is not counted. The
            // application still gets it.
            if let Ok(frame) = parts.frame() {
                observer.record(parts.time_us, &frame);
            }
        }
        Err(_) => observer.report_error(),
    }
    result
}
