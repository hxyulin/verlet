//! A link on a worker thread of the [`Runtime`], shared by its clients.

use std::thread;
use web_time::{Duration, Instant};

use verlet_firmware::runtime::wire::{self, status};

use super::{LinkError, Pipe, attach};
use crate::{Runtime, RuntimeError, SessionId, Target};

/// A device keeps the lease of a host that left for this long. A new
/// attachment waits it out, with room for one reply.
const TAKEOVER: Duration = Duration::from_micros(wire::LEASE_US + 500_000);
const TAKEOVER_PAUSE: Duration = Duration::from_millis(100);

impl Runtime {
    /// Opens a pipe on a worker thread, takes the device's lease and
    /// publishes its catalog as a session for `target`. The worker serves
    /// the link until the session is detached or the link fails. Either
    /// way it closes the pipe.
    ///
    /// `open` runs on the worker. It runs again if the device still holds
    /// the lease of a host that has just left, for up to 3.5 seconds.
    ///
    /// # Errors
    /// The failure of `open`, or [`RuntimeError::Link`] if the device does
    /// not answer, stays busy or reports a catalog the session cannot
    /// hold. No session is published on failure.
    pub fn attach_link<P, O>(&self, target: Target, mut open: O) -> Result<SessionId, RuntimeError>
    where
        P: Pipe + Send + 'static,
        O: FnMut() -> Result<P, RuntimeError> + Send + 'static,
    {
        self.start_worker(move |cancelled| {
            let started = Instant::now();
            let attached = loop {
                // A failed attempt drops its pipe before the next one opens.
                match attach(open()?, target.clone()) {
                    Ok(attached) => break attached,
                    Err(LinkError::Refused(status::BUSY)) if started.elapsed() < TAKEOVER => {
                        if cancelled() {
                            return Err(RuntimeError::Stopped);
                        }
                        thread::sleep(TAKEOVER_PAUSE);
                    }
                    Err(error) => return Err(RuntimeError::Link(error)),
                }
            };
            let session = attached.open()?;
            Ok((session, move || {
                // The session reports the end: every watch gets one error.
                let _ = attached.serve();
            }))
        })
    }

    /// Opens the serial port `path` at `baud`, 8N1 with no flow control,
    /// and attaches the firmware runtime behind it. The session needs no
    /// ELF and no probe. One attachment owns the port until it ends.
    ///
    /// # Errors
    /// [`RuntimeError::Port`] for an invalid name or rate, before any
    /// worker starts, and for a port that is missing, busy or refused.
    /// [`RuntimeError::Link`] as for [`Self::attach_link`].
    #[cfg(feature = "serial")]
    pub fn attach_serial(
        &self,
        target: crate::TargetId,
        path: &str,
        baud: u32,
    ) -> Result<SessionId, RuntimeError> {
        use super::serial;
        use crate::{Connection, Device, Interface, Transport};

        serial::validate(path, baud).map_err(RuntimeError::Port)?;
        let target = Target {
            id: target,
            connection: Connection {
                device: Device::Serial,
                interface: Interface::Runtime,
                transport: Transport::Usart,
            },
        };
        let path = path.to_owned();
        self.attach_link(target, move || {
            serial::open(&path, baud).map_err(RuntimeError::Port)
        })
    }
}
