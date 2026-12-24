//! Turns a device catalog into session capabilities with a `runtime` source.

use std::sync::{Arc, Mutex, Weak};
use web_time::Instant;

use verlet_firmware::runtime::wire::status;

use super::client::{Diagnostics, Entry, Info, LinkError, Sink, TraceRecord};
use crate::owner::{Producer, SessionOwner};
use crate::provider::{Driver, Plan, StreamHandle};
use crate::{
    Acquisition, Availability, Binding, BindingId, Capability, ClockSource, Descriptor, Error,
    MAX_RATE_HZ, Operation, Session, Signature, Source, SourceError, SubscriptionSpec, Target,
    Value,
};

/// The trace calls of a link, without the type of its pipe.
pub(super) trait Tracer: Send + Sync {
    fn drain(&self, limit: u16) -> Result<Vec<TraceRecord>, LinkError>;
    fn rewind(&self);
}

pub(super) struct Stream(pub(super) Producer);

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

pub(super) fn source_error(error: LinkError) -> SourceError {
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
pub(crate) struct Report {
    info: Info,
    diagnostics: Mutex<Diagnostics>,
    /// A session handle must not keep the pipe open. `None` if only the owner
    /// of the link can ask for a trace.
    trace: Option<Weak<dyn Tracer>>,
    /// Whether the device answered a trace request on this lease. `None`
    /// until a reply or a refusal. A timeout leaves it alone.
    trace_supported: Mutex<Option<bool>>,
}

impl std::fmt::Debug for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Report")
            .field("info", &self.info)
            .field("diagnostics", &self.diagnostics)
            .finish_non_exhaustive()
    }
}

impl Report {
    pub(super) fn new(info: Info, trace: Option<Weak<dyn Tracer>>) -> Arc<Self> {
        Arc::new(Self {
            info,
            diagnostics: Mutex::default(),
            trace,
            trace_supported: Mutex::default(),
        })
    }

    pub(super) fn update(&self, diagnostics: Diagnostics) {
        *self.diagnostics.lock().expect("link report poisoned") = diagnostics;
    }

    /// Notes what a trace request for `limit` records says about the device.
    pub(super) fn traced(
        &self,
        limit: u16,
        result: Result<Vec<TraceRecord>, LinkError>,
    ) -> Result<Vec<TraceRecord>, Error> {
        // Records only reach the host in a trace reply, so a batch proves
        // support even when it is empty. Zero asked the device nothing.
        let supported = match &result {
            Ok(_) if limit != 0 => Some(true),
            Err(LinkError::Refused(status::UNKNOWN | status::NOT_EXPOSED)) => Some(false),
            _ => None,
        };
        if supported.is_some() {
            *self.trace_supported.lock().expect("link report poisoned") = supported;
        }
        result.map_err(|error| match error {
            LinkError::Refused(status::UNKNOWN | status::NOT_EXPOSED) => Error::TraceUnsupported,
            error => Error::Source(source_error(error)),
        })
    }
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

    /// Profiler support as the trace reads of this lease observed it.
    /// `None` for a session without a link. Asks the device nothing. A
    /// local session has no reader slot, so it is never busy.
    pub(crate) fn trace_access(&self) -> Option<crate::TraceAccess> {
        let report = self.link.as_ref()?;
        let supported = *report.trace_supported.lock().expect("link report poisoned");
        Some(crate::TraceAccess::new(supported, false))
    }

    fn tracer(&self) -> Result<Arc<dyn Tracer>, Error> {
        let report = self.link.as_ref().ok_or(Error::TraceUnsupported)?;
        let tracer = report.trace.as_ref().ok_or(Error::TraceUnsupported)?;
        tracer
            .upgrade()
            .ok_or(Error::Source(SourceError::Disconnected))
    }

    /// Takes up to `limit` records of the target's task profiler, oldest
    /// first: scheduler events on the target clock and the labels of
    /// tasks. `limit` is capped at [`TRACE_BATCH`](super::TRACE_BATCH), and
    /// zero asks the target nothing. The result is empty when the target
    /// has no record.
    ///
    /// The target sends nothing on its own. Each call makes requests on
    /// the link this session reads and watches through, about one per 30
    /// events, and ends at `limit`, at the first reply without a record
    /// or at a failure after the first record. The device also holds
    /// records back when the link has no room beside the subscribed
    /// samples, so fewer than `limit` does not prove the target is idle.
    ///
    /// Loss is a record: an event of kind `Lost` counts the events the
    /// target overwrote before a call took them, and the records of a
    /// reply that did not arrive. A task label follows the `Spawn` of its
    /// task. The first call on a link starts with every label the target
    /// knows, and so does the call after [`Session::rewind_trace`].
    ///
    /// The records leave the target with the call. Use one reader per
    /// session.
    ///
    /// # Errors
    /// [`Error::TraceUnsupported`] for a session without a firmware link
    /// and for firmware without a profiler on the link, older firmware
    /// included. [`Error::Source`] if no reply arrives or the link ended.
    pub fn drain_trace(&self, limit: u16) -> Result<Vec<TraceRecord>, Error> {
        let result = self.tracer()?.drain(limit);
        match &self.link {
            Some(report) => report.traced(limit, result),
            None => Err(Error::TraceUnsupported),
        }
    }

    /// Makes the next [`Session::drain_trace`] start with the label of
    /// every task the target knows. A reader that starts on a session
    /// another reader has drained calls it once. It sends nothing.
    ///
    /// # Errors
    /// As for [`Session::drain_trace`], without the link failures.
    pub fn rewind_trace(&self) -> Result<(), Error> {
        self.tracer()?.rewind();
        Ok(())
    }
}

/// How a link serves one handle to a session.
pub(super) trait Serve: Send + Sync + 'static {
    /// One value with the target time of its reply.
    fn read(&self, handle: u16) -> Result<(u64, Value), SourceError>;

    /// Streams into `sink` every `period` control ticks until the handle drops.
    fn start(
        self: Arc<Self>,
        handle: u16,
        period: u16,
        sink: Stream,
    ) -> Result<StreamHandle, Error>;
}

/// Makes a session of the rows that the link serves.
pub(super) fn publish(
    target: Target,
    report: Arc<Report>,
    entries: &[Entry],
    link: &Arc<impl Serve>,
) -> Result<SessionOwner, LinkError> {
    let tick_us = report.info.tick_us;
    let mut owner = SessionOwner::new(target, Driver::Uncached(Instant::now()));
    owner.session.link = Some(report);
    // A whole number of ticks per second, or no subscriptions.
    let tick_hz = (tick_us != 0 && 1_000_000 % tick_us == 0).then(|| 1_000_000 / tick_us);
    for (handle, entry) in entries.iter().enumerate() {
        let subscribe = tick_hz.filter(|_| entry.subscribe);
        if !entry.read && subscribe.is_none() {
            continue;
        }
        let registration = register(link, handle as u16, entry, subscribe);
        registration
            .and_then(|(capability, routes)| owner.register(capability, routes))
            .map_err(|error| LinkError::Catalog(format!("{}: {error}", entry.id)))?;
    }
    Ok(owner)
}

type Routes = Vec<(Binding, Plan)>;

fn register(
    link: &Arc<impl Serve>,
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
            Plan::Timed(Arc::new(move || link.read(handle))),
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
                Arc::clone(&link).start(handle, period, Stream(producer))
            })),
        ));
    }
    let capability = Capability::new(entry.id.parse()?, entry.roles.clone(), signatures);
    Ok((capability, routes))
}
