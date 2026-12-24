//! A link that several threads share. Requests wait for their turn.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use web_time::Duration;

use super::client::{Client, Diagnostics, Entry, Info, LinkError, MemberId, Pipe, TraceRecord};
use super::session::{Report, Serve, Stream, Tracer, publish, source_error};
use crate::owner::SessionOwner;
use crate::provider::StreamHandle;
use crate::{Error, Session, SourceError, Target, Value, wait};

/// The driver and the watches whose stop it has not applied yet.
///
/// A stream can stop while the driver is delivering to it, on the thread
/// that holds the driver. The stop therefore only leaves a note.
struct Link<P> {
    client: Mutex<Client<P>>,
    stopped: Mutex<Vec<MemberId>>,
    /// Threads waiting for the driver. The serving thread lets them go first.
    waiting: AtomicUsize,
}

impl<P: Pipe + Send> Link<P> {
    /// The driver, with every stop since the last call applied.
    fn client(&self) -> MutexGuard<'_, Client<P>> {
        self.waiting.fetch_add(1, Ordering::SeqCst);
        let client = self.client.lock();
        self.waiting.fetch_sub(1, Ordering::SeqCst);
        let mut client = client.expect("link driver lock poisoned");
        let stopped = std::mem::take(&mut *self.stopped.lock().expect("link stop lock poisoned"));
        for id in stopped {
            // A failure ends the attachment, which the caller then finds.
            let _ = wait(client.unwatch(id));
        }
        client
    }
}

impl<P: Pipe + Send> Tracer for Link<P> {
    fn drain(&self, limit: u16) -> Result<Vec<TraceRecord>, LinkError> {
        wait(self.client().drain_trace(limit))
    }

    fn rewind(&self) {
        self.client().rewind_trace();
    }
}

impl<P: Pipe + Send + 'static> Serve for Link<P> {
    fn read(&self, handle: u16) -> Result<(u64, Value), SourceError> {
        let (time_us, mut values) = wait(self.client().read(&[handle])).map_err(source_error)?;
        let value = values.pop().ok_or(SourceError::Disconnected)?;
        Ok((time_us, value))
    }

    fn start(
        self: Arc<Self>,
        handle: u16,
        period: u16,
        sink: Stream,
    ) -> Result<StreamHandle, Error> {
        let member = wait(self.client().watch(handle, period, Box::new(sink)))
            .map_err(|error| Error::Source(source_error(error)))?;
        Ok(StreamHandle::from(move || {
            let mut stopped = self.stopped.lock().expect("link stop lock poisoned");
            stopped.push(member);
        }))
    }
}

/// How long one turn of [`Attached::serve`] waits for samples. A stop
/// request and a request from another thread wait at most this long.
const SERVE_WAIT: Duration = Duration::from_millis(5);

/// A live link and the session it serves. Dropping it closes the session.
pub struct Attached<P> {
    owner: SessionOwner,
    link: Arc<Link<P>>,
    report: Arc<Report>,
    info: Info,
    entries: Vec<Entry>,
}

/// Takes a lease on the device behind `pipe` and serves its catalog as a
/// session for `target`.
///
/// Every row the link serves becomes a capability with one `runtime`
/// binding per operation. A read carries the target time of its reply. A
/// watch is a stream on the target clock, at a rate that divides the
/// device's tick rate. Watches at one rate share a device set, so their
/// samples come from the same control tick.
///
/// # Errors
/// [`LinkError::Refused`] with busy while another host holds the lease,
/// [`LinkError::Timeout`] if nothing answers, and [`LinkError::Catalog`] if
/// a row cannot be a capability.
pub fn attach<P: Pipe + Send + 'static>(pipe: P, target: Target) -> Result<Attached<P>, LinkError> {
    let client = wait(Client::attach(pipe, super::fresh_lease()))?;
    let (info, entries) = (client.info().clone(), client.entries().to_vec());
    let link = Arc::new(Link {
        client: Mutex::new(client),
        stopped: Mutex::default(),
        waiting: AtomicUsize::new(0),
    });
    let tracer: Arc<dyn Tracer> = link.clone();
    let report = Report::new(info.clone(), Some(Arc::downgrade(&tracer)));
    let owner = publish(target, Arc::clone(&report), &entries, &link)?;
    Ok(Attached {
        owner,
        link,
        report,
        info,
        entries,
    })
}

impl<P: Pipe + Send> Attached<P> {
    /// A session handle. Every handle shares this link.
    ///
    /// # Errors
    /// Fails once the link has ended.
    pub fn open(&self) -> Result<Session, Error> {
        self.owner.open()
    }

    /// The limits and identity the device reported for this lease.
    pub fn info(&self) -> &Info {
        &self.info
    }

    /// The device's catalog in handle order, with rows the link does not serve.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Counters for a status display.
    pub fn diagnostics(&self) -> Diagnostics {
        self.link.client().diagnostics().clone()
    }

    /// Receives samples for up to `turn` and renews the lease once a second.
    /// Call it in a loop from one thread while the link lives.
    ///
    /// # Errors
    /// A fatal error ends the link: the session disconnects and every watch
    /// ends with one terminal error. Attach again for a new session.
    pub fn service(&self, turn: Duration) -> Result<(), LinkError> {
        let (result, diagnostics) = {
            let mut client = self.link.client();
            (
                crate::wait(client.service(turn)),
                client.diagnostics().clone(),
            )
        };
        self.report.update(diagnostics);
        if result.as_ref().is_err_and(LinkError::is_fatal) {
            self.owner.session.shared.disconnect();
        }
        result
    }

    /// Calls [`Self::service`] on this thread until the session closes.
    /// A read or a new watch from another thread takes its turn between
    /// two calls. Once the session has closed, this ends the device's
    /// streams and returns. The device drops the lease by itself.
    ///
    /// # Errors
    /// The fatal error that ended the link. The session has then closed
    /// and every watch has ended with one terminal error.
    pub fn serve(&self) -> Result<(), LinkError> {
        loop {
            if self.owner.session.shared.check_open().is_err() {
                // The closed session has ended every watch. A device that
                // no longer answers keeps its streams until the lease ends.
                let _ = wait(self.link.client().release());
                return Ok(());
            }
            // The lock is not fair. Without this a waiting request could
            // lose every race against the next turn.
            while self.link.waiting.load(Ordering::SeqCst) != 0 {
                thread::yield_now();
            }
            match self.service(SERVE_WAIT) {
                Err(error) if error.is_fatal() => return Err(error),
                // A late reply or a refusal changes nothing on the device.
                Ok(()) | Err(_) => {}
            }
        }
    }
}
