//! Turns a device catalog into session capabilities with a `runtime` source.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use super::client::{Client, Diagnostics, Entry, Info, LinkError, MemberId, Pipe, Sink};
use crate::owner::{Producer, SessionOwner};
use crate::provider::{Driver, Plan, StreamHandle};
use crate::{
    Acquisition, Availability, Binding, BindingId, Capability, ClockSource, Descriptor, Error,
    MAX_RATE_HZ, Operation, Session, Signature, Source, SourceError, SubscriptionSpec, Target,
    Value,
};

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

impl<P: Pipe> Link<P> {
    /// The driver, with every stop since the last call applied.
    fn client(&self) -> MutexGuard<'_, Client<P>> {
        self.waiting.fetch_add(1, Ordering::SeqCst);
        let client = self.client.lock();
        self.waiting.fetch_sub(1, Ordering::SeqCst);
        let mut client = client.expect("link driver lock poisoned");
        let stopped = std::mem::take(&mut *self.stopped.lock().expect("link stop lock poisoned"));
        for id in stopped {
            // A failure ends the attachment, which the caller then finds.
            let _ = client.unwatch(id);
        }
        client
    }
}

struct Stream(Producer);

impl Sink for Stream {
    // The session closes a stream by its own rules. The stop callback then
    // removes this sink, so a refused delivery needs no handling here.
    fn sample(&mut self, time_us: u64, value: Value) {
        let _ = self.0.push(time_us, value);
    }

    fn gap(&mut self, time_us: u64, count: u64, reason: &str) {
        let _ = self.0.gap(time_us, count, reason.into());
    }

    fn fail(&mut self, reason: &str) {
        let _ = self.0.fail(reason.into());
    }
}

fn source_error(error: LinkError) -> SourceError {
    if error.is_fatal() {
        SourceError::Disconnected
    } else {
        SourceError::Failed(error.to_string())
    }
}

/// What a session reports about its link without touching the device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// The limits and identity the device reported for this lease.
    pub info: Info,
    /// Counters as of the last service turn of the link.
    pub diagnostics: Diagnostics,
}

/// The status every session handle of one link shares.
#[derive(Debug)]
pub(crate) struct Report {
    info: Info,
    diagnostics: Mutex<Diagnostics>,
}

impl Session {
    /// Identity and counters of the firmware link behind this session, as
    /// of its last service turn. `None` for a session without a link.
    pub fn link_status(&self) -> Option<Status> {
        let report = self.link.as_ref()?;
        let diagnostics = report.diagnostics.lock().expect("link report poisoned");
        Some(Status {
            info: report.info.clone(),
            diagnostics: diagnostics.clone(),
        })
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
pub fn attach<P: Pipe + 'static>(pipe: P, target: Target) -> Result<Attached<P>, LinkError> {
    let client = Client::attach(pipe, super::fresh_lease())?;
    let (info, entries) = (client.info().clone(), client.entries().to_vec());
    let link = Arc::new(Link {
        client: Mutex::new(client),
        stopped: Mutex::default(),
        waiting: AtomicUsize::new(0),
    });
    let report = Arc::new(Report {
        info: info.clone(),
        diagnostics: Mutex::default(),
    });
    let mut owner = SessionOwner::new(target, Driver::Uncached(Instant::now()));
    owner.session.link = Some(Arc::clone(&report));
    // A whole number of ticks per second, or no subscriptions.
    let tick_hz =
        (info.tick_us != 0 && 1_000_000 % info.tick_us == 0).then(|| 1_000_000 / info.tick_us);
    for (handle, entry) in entries.iter().enumerate() {
        let subscribe = tick_hz.filter(|_| entry.subscribe);
        if !entry.read && subscribe.is_none() {
            continue;
        }
        let registration = register(&link, handle as u16, entry, subscribe);
        registration
            .and_then(|(capability, routes)| owner.register(capability, routes))
            .map_err(|error| LinkError::Catalog(format!("{}: {error}", entry.id)))?;
    }
    Ok(Attached {
        owner,
        link,
        report,
        info,
        entries,
    })
}

type Routes = Vec<(Binding, Plan)>;

fn register<P: Pipe + 'static>(
    link: &Arc<Link<P>>,
    handle: u16,
    entry: &Entry,
    tick_hz: Option<u32>,
) -> Result<(Capability, Routes), Error> {
    let mut descriptor = Descriptor::scalar(entry.ty);
    if let Some(unit) = &entry.unit {
        descriptor = descriptor.with_unit(unit.parse()?);
    }
    let id: BindingId = "runtime".parse()?;
    let binding = |operation, subscription| Binding {
        id: id.clone(),
        source: Source::Runtime,
        operation,
        status: Availability::Available,
        subscription,
    };
    let (mut signatures, mut routes) = (Vec::new(), Vec::new());
    if entry.read {
        let link = Arc::clone(link);
        signatures.push(Signature::Read(descriptor.clone()));
        routes.push((
            binding(Operation::Read, None),
            Plan::Timed(Arc::new(move || {
                let (time_us, mut values) = link.client().read(&[handle]).map_err(source_error)?;
                let value = values.pop().ok_or(SourceError::Disconnected)?;
                Ok((time_us, value))
            })),
        ));
    }
    if let Some(tick_hz) = tick_hz {
        let link = Arc::clone(link);
        signatures.push(Signature::Subscribe(descriptor));
        let spec = SubscriptionSpec {
            acquisition: Acquisition::Stream,
            clock: ClockSource::Target,
            max_rate_hz: tick_hz.min(MAX_RATE_HZ),
        };
        routes.push((
            binding(Operation::Subscribe, Some(spec)),
            Plan::Stream(Arc::new(move |producer, schedule| {
                // The device counts periods in whole control ticks.
                let rate_hz = schedule.rate_hz;
                let period = (tick_hz % rate_hz == 0)
                    .then(|| u16::try_from(tick_hz / rate_hz).ok())
                    .flatten()
                    .ok_or(Error::InvalidRate(rate_hz))?;
                let member = link
                    .client()
                    .watch(handle, period, Box::new(Stream(producer)))
                    .map_err(|error| Error::Source(source_error(error)))?;
                let link = Arc::clone(&link);
                Ok(StreamHandle::from(move || {
                    let mut stopped = link.stopped.lock().expect("link stop lock poisoned");
                    stopped.push(member);
                }))
            })),
        ));
    }
    let capability = Capability::new(entry.id.parse()?, entry.roles.clone(), signatures);
    Ok((capability, routes))
}

impl<P: Pipe> Attached<P> {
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

    /// Receives samples for up to `wait` and renews the lease once a second.
    /// Call it in a loop from one thread while the link lives.
    ///
    /// # Errors
    /// A fatal error ends the link: the session disconnects and every watch
    /// ends with one terminal error. Attach again for a new session.
    pub fn service(&self, wait: Duration) -> Result<(), LinkError> {
        let (result, diagnostics) = {
            let mut client = self.link.client();
            (client.service(wait), client.diagnostics().clone())
        };
        *self
            .report
            .diagnostics
            .lock()
            .expect("link report poisoned") = diagnostics;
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
                let _ = self.link.client().release();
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
