//! One open interface. Catalog snapshots and buffered history outlive its live routes.

use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, Weak};
use web_time::{Duration, Instant};

use crate::diagnostic::Diagnostics;
use crate::journal::Journal;
use crate::provider::{Driver, Plan, RouteId, Snapshot, StreamHandle};
use crate::session::Entry;
use crate::subscription::{HISTORY_CAPACITY, HistoryEntry, Record, Schedule, Subscription, Timing};
use crate::{
    Acquisition, Binding, CallError, Capability, CapabilityId, ClockSource, Error, GapReason,
    Operation, Session, SourceError, Target, Value, Watch,
};

#[cfg(feature = "probe-rs")]
mod worker;
#[cfg(feature = "probe-rs")]
pub(crate) use worker::Ending;

fn disconnected() -> Error {
    Error::Source(SourceError::Disconnected)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct SubscriptionId(u64);

pub(crate) struct Registration {
    pub capability: Capability,
    pub routes: Vec<(Binding, Plan)>,
}

/// The only handle whose destruction closes the device.
#[derive(Debug)]
pub(crate) struct SessionOwner {
    pub session: Session,
}

impl SessionOwner {
    pub fn new(target: Target, driver: Driver) -> Self {
        let state = SessionState {
            live: Some(Live {
                writes: Default::default(),
                driver,
                plans: Vec::new(),
                #[cfg(feature = "probe-rs")]
                queue: None,
            }),
            subscriptions: BTreeMap::new(),
            next_subscription: 0,
            history_capacity: HISTORY_CAPACITY,
            journal: Journal::default(),
            diagnostics: Diagnostics::default(),
        };
        Self {
            session: Session {
                target,
                entries: Arc::default(),
                mock_chip: None,
                #[cfg(all(feature = "mock", feature = "probe-rs"))]
                mock_board: None,
                #[cfg(feature = "probe-rs")]
                probe: None,
                #[cfg(feature = "link")]
                link: None,
                #[cfg(feature = "serial")]
                serial_console: None,
                shared: Shared(Arc::new(ConnectionState {
                    state: Mutex::new(state),
                    schedule: Condvar::new(),
                    id: OnceLock::new(),
                })),
            },
        }
    }

    pub fn open(&self) -> Result<Session, Error> {
        self.session.shared.check_open()?;
        Ok(self.session.clone())
    }

    /// Check the entire registration before publishing any plan or metadata.
    pub fn register(
        &mut self,
        capability: Capability,
        routes: Vec<(Binding, Plan)>,
    ) -> Result<(), Error> {
        Self::register_batch(&mut self.session, vec![Registration { capability, routes }])
    }

    // Validate the complete update before touching either the live plan table
    // or the discovery snapshot. Route IDs remain stable for existing readers.
    pub(crate) fn register_batch(
        session: &mut Session,
        batch: Vec<Registration>,
    ) -> Result<(), Error> {
        for (i, Registration { capability, routes }) in batch.iter().enumerate() {
            if session
                .entries
                .iter()
                .any(|e| e.capability.id == capability.id)
                || batch[..i].iter().any(|r| r.capability.id == capability.id)
            {
                return Err(Error::DuplicateCapability(capability.id.clone()));
            }
            capability.validate()?;
            for (i, (binding, plan)) in routes.iter().enumerate() {
                binding.validate()?;
                if !plan.matches(binding) || capability.signature(binding.operation).is_none() {
                    return Err(Error::InvalidMetadata("operation plan"));
                }
                if routes[..i]
                    .iter()
                    .any(|(b, _)| b.operation == binding.operation && b.id == binding.id)
                {
                    return Err(Error::InvalidMetadata("duplicate binding"));
                }
            }
            if capability
                .operations
                .iter()
                .any(|s| !routes.iter().any(|(b, _)| b.operation == s.operation()))
            {
                return Err(Error::InvalidMetadata("missing operation plan"));
            }
        }
        let mut state = session.shared.lock();
        let live = state.live.as_mut().ok_or_else(disconnected)?;
        for Registration { capability, routes } in batch {
            let first_route = RouteId(live.plans.len());
            let mut bindings = Vec::with_capacity(routes.len());
            for (binding, plan) in routes {
                bindings.push(binding);
                live.plans.push(plan);
            }
            Arc::make_mut(&mut session.entries).push(Arc::new(Entry {
                capability,
                bindings,
                first_route,
            }));
        }
        Ok(())
    }

    pub fn next_due_us(&self) -> Option<u64> {
        self.session.shared.lock().next_due_us()
    }

    /// Reserve the entire pass under one lock, then run each generator outside it.
    pub fn sample_due(&mut self) {
        let shared = &self.session.shared;
        let claims = shared.lock().claim_due();
        self.execute(&claims);
    }

    /// The worker alone advances virtual time. Recheck the earliest deadline
    /// under the same lock as attachment, clock advancement and reservation.
    pub fn run_mock(self) {
        let shared = &self.session.shared;
        let schedule = &shared.0.schedule;
        let mut anchor = Instant::now();
        let mut state = shared.lock();
        loop {
            match state.mock_step(anchor.elapsed()) {
                MockStep::Closed => return,
                MockStep::Idle => {
                    state = schedule.wait(state).expect("session state lock poisoned");
                    anchor = Instant::now();
                }
                MockStep::Wait(delay) => {
                    (state, _) = schedule
                        .wait_timeout(state, delay)
                        .expect("session state lock poisoned");
                }
                MockStep::Sample { claims, advanced } => {
                    drop(state);
                    if advanced {
                        // Rebase at the simulated step, even after a long host stall.
                        anchor = Instant::now();
                    }
                    self.execute(&claims);
                    state = shared.lock();
                }
            }
        }
    }

    fn execute(&self, claims: &[Claim]) {
        let shared = &self.session.shared;
        let mut pass = AcquisitionPass {
            shared,
            pending: claims,
        };
        while let Some((claim, rest)) = pass.pending.split_first() {
            shared.acquire(claim);
            pass.pending = rest;
        }
    }
}

impl Drop for SessionOwner {
    fn drop(&mut self) {
        self.session.shared.disconnect();
    }
}

struct Live {
    writes: std::collections::HashSet<CapabilityId>,
    driver: Driver,
    plans: Vec<Plan>,
    #[cfg(feature = "probe-rs")]
    queue: Option<worker::RequestQueue>,
}

struct Active {
    history: Subscription,
    starting: Option<Arc<Starting>>,
    stream: Option<StreamHandle>,
}

impl Active {
    fn next_due_us(&self) -> Option<u64> {
        match &self.stream {
            Some(StreamHandle::Scheduled { schedule, next, .. }) if self.history.is_open() => {
                schedule.deadline(*next)
            }
            _ => self.history.next_due_us(),
        }
    }

    fn publish(&mut self, delivery: Delivery, outcome: Result<Record, Error>) {
        match delivery {
            Delivery::Poll(slot) => self.history.publish(slot, outcome),
            Delivery::Frame(time_us) => {
                if !self.history.is_open() {
                    return;
                }
                // Use the incoming-frame path so joins, markers and loss ranges
                // have exactly the same semantics as externally supplied frames.
                if let Err(error) =
                    outcome.and_then(|record| self.history.receive(time_us, 1, record))
                {
                    self.history.close(error);
                } else if self.next_due_us().is_none() {
                    self.history.close(Error::TimeOverflow);
                }
            }
        }
    }
}

struct SessionState {
    live: Option<Live>,
    subscriptions: BTreeMap<SubscriptionId, Active>,
    next_subscription: u64,
    history_capacity: usize,
    /// Outlives the connection so readers can drain it after a close.
    journal: Journal,
    diagnostics: Diagnostics,
}

enum MockStep {
    Closed,
    Idle,
    Wait(Duration),
    Sample { claims: Vec<Claim>, advanced: bool },
}

impl SessionState {
    fn live(&self) -> Result<&Live, Error> {
        self.live.as_ref().ok_or_else(disconnected)
    }

    fn next_due_us(&self) -> Option<u64> {
        self.subscriptions
            .values()
            .filter_map(Active::next_due_us)
            .min()
    }

    /// Elapsed wall time is measured from the last change of virtual time.
    /// A new subscription at the current tick must not delay older deadlines.
    fn mock_step(&mut self, elapsed: Duration) -> MockStep {
        let due = self.next_due_us();
        let Some(live) = &mut self.live else {
            return MockStep::Closed;
        };
        let Some(due) = due else {
            return MockStep::Idle;
        };
        let driver = live.driver.mock_mut();
        let delta = due.saturating_sub(driver.now());
        let wait = Duration::from_micros(delta).saturating_sub(elapsed);
        if !wait.is_zero() {
            return MockStep::Wait(wait);
        }
        driver.advance_to(due);
        MockStep::Sample {
            claims: self.claim_due(),
            advanced: delta != 0,
        }
    }

    fn claim_due(&mut self) -> Vec<Claim> {
        let Some(live) = &mut self.live else {
            return Vec::new();
        };
        let now = live.driver.now();
        self.subscriptions
            .iter_mut()
            .filter_map(|(&id, active)| live.claim(id, active, now))
            .collect()
    }
}

impl Live {
    /// Start time and first eligible slot of a new polling schedule.
    ///
    /// A probe worker serves all its schedules on one grid, counted from the
    /// connection's clock origin. Watches opened at different moments then fall
    /// due together and can share a transfer. The current slot is already due,
    /// so the first sample does not wait for the grid.
    fn first_poll(&self, now: u64, rate_hz: u32) -> (u64, u64) {
        #[cfg(feature = "probe-rs")]
        if self.queue.is_some() {
            let grid = Schedule {
                start_us: 0,
                rate_hz,
            };
            return (0, grid.latest_due(now));
        }
        let _ = rate_hz;
        (now, 0)
    }

    fn claim(
        &mut self,
        subscription: SubscriptionId,
        active: &mut Active,
        now: u64,
    ) -> Option<Claim> {
        let sub = &mut active.history;
        let (delivery, snapshot) = match &mut active.stream {
            Some(StreamHandle::Scheduled {
                schedule,
                next,
                sample,
            }) => {
                if !sub.is_open() || schedule.deadline(*next)? > now {
                    return None;
                }
                // A late manual step generates one actual frame. Never
                // infer lost incoming frames from elapsed time.
                *next = schedule.latest_due(now) + 1;
                (
                    Delivery::Frame(now),
                    self.driver.reserve(&sub.entry, sample),
                )
            }
            _ => {
                let slot = sub.claim(now)?;
                let snapshot = match &self.plans[sub.route.0] {
                    Plan::Poll(sample) => self.driver.reserve(&sub.entry, sample),
                    #[cfg(feature = "probe-rs")]
                    Plan::MemoryPoll(read) => self.driver.reserve_memory(&sub.entry, read),
                    _ => unreachable!("a polling schedule requires a poll plan"),
                };
                (Delivery::Poll(slot), snapshot)
            }
        };
        Some(Claim {
            subscription,
            delivery,
            snapshot,
        })
    }
}

struct ConnectionState {
    state: Mutex<SessionState>,
    schedule: Condvar,
    id: OnceLock<crate::SessionId>,
}

/// Readers may retain this allocation after close. Executable plans are removed on close.
#[derive(Clone)]
pub(crate) struct Shared(Arc<ConnectionState>);

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shared").finish_non_exhaustive()
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, SessionState> {
        self.0.state.lock().expect("session state lock poisoned")
    }

    pub fn id(&self) -> Option<crate::SessionId> {
        self.0.id.get().copied()
    }

    pub fn set_id(&self, id: crate::SessionId) {
        self.0
            .id
            .set(id)
            .expect("a target can only be handed off once");
    }

    #[cfg(feature = "probe-rs")]
    pub(crate) fn probe_sources(&self) -> Option<Vec<crate::probe::SampleStats>> {
        let mut state = self.lock();
        state.live.as_ref()?;
        let now = web_time::Instant::now();
        Some(
            state
                .subscriptions
                .values_mut()
                .filter_map(|active| {
                    let sub = &mut active.history;
                    if sub.readers == 0 || !sub.is_open() {
                        return None;
                    }
                    Some(sub.samples.as_mut()?.snapshot(
                        sub.entry.capability.id.clone(),
                        sub.rate_hz,
                        now,
                    ))
                })
                .collect(),
        )
    }

    #[cfg(feature = "probe-rs")]
    pub(crate) fn probe_generation(&self) -> Result<u64, Error> {
        Ok(self
            .lock()
            .live()?
            .queue
            .as_ref()
            .map_or(0, |q| q.generation))
    }

    pub fn check_open(&self) -> Result<(), Error> {
        self.lock().live().map(|_| ())
    }

    /// Only for short driver state changes. Never invoke user code here.
    pub fn with_driver<T>(
        &self,
        update: impl FnOnce(&mut Driver) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let mut state = self.lock();
        update(&mut state.live.as_mut().ok_or_else(disconnected)?.driver)
    }

    pub fn disconnect(&self) {
        let mut state = self.lock();
        let Some(live) = state.live.take() else {
            return;
        };
        let mut stops = Vec::new();
        for active in state.subscriptions.values_mut() {
            active.history.close(disconnected());
            if let Some(starting) = active.starting.take() {
                starting.complete(Err(disconnected()));
            }
            stops.extend(active.stream.take());
        }
        self.0.schedule.notify_one();
        // Destructors can themselves detach watches or close the connection.
        drop(state);
        drop(stops);
        #[cfg(feature = "probe-rs")]
        if let Some(queue) = &live.queue {
            queue.cancel_pending_edits();
        }
        drop(live);
    }

    pub fn read(
        &self,
        entry: &Arc<Entry>,
        route: RouteId,
        fresh: bool,
    ) -> Result<(ClockSource, u64, Arc<Value>), Error> {
        let (clock, snapshot) = {
            let mut state = self.lock();
            let live = state.live.as_mut().ok_or_else(disconnected)?;
            if fresh {
                live.driver.forget(&entry.capability.id);
            }
            let (clock, snapshot) = match &live.plans[route.0] {
                Plan::Read { clock, sample } => (*clock, live.driver.reserve(entry, sample)),
                #[cfg(feature = "link")]
                Plan::Timed(read) => (
                    ClockSource::Target,
                    Snapshot::Timed(Arc::clone(entry), Arc::clone(read)),
                ),
                #[cfg(feature = "probe-rs")]
                Plan::MemoryRead(read) => {
                    (ClockSource::Host, live.driver.reserve_memory(entry, read))
                }
                _ => return Err(Error::InvalidMetadata("read plan")),
            };
            #[cfg(feature = "probe-rs")]
            if let Some(queue) = &mut live.queue {
                let reply = queue.submit(worker::Request::One(snapshot))?;
                self.0.schedule.notify_one();
                drop(state);
                let (time_us, value) = reply
                    .recv()
                    .map_err(|_| disconnected())??
                    .samples()
                    .pop()
                    .expect("one read");
                return Ok((clock, time_us, value));
            }
            (clock, snapshot)
        };
        let (time_us, value) = self.observe(&snapshot, Operation::Read)?;
        Ok((clock, time_us, value))
    }

    fn observe(
        &self,
        snapshot: &Snapshot,
        operation: Operation,
    ) -> Result<(u64, Arc<Value>), Error> {
        self.check_loss(snapshot.observe(operation))
    }

    /// Any observation can discover that the whole target has gone away.
    fn check_loss<T>(&self, result: Result<T, Error>) -> Result<T, Error> {
        if matches!(result, Err(Error::Source(SourceError::Disconnected))) {
            self.disconnect();
        }
        result
    }

    pub fn reserve_write<'a>(&'a self, id: &'a CapabilityId) -> Result<WriteGuard<'a>, Error> {
        let mut state = self.lock();
        let live = state.live.as_mut().ok_or_else(disconnected)?;
        #[cfg(feature = "probe-rs")]
        if live.queue.as_ref().is_some_and(|queue| queue.recovering) {
            return Err(Error::WriteCancelled(id.clone()));
        }
        if !live.writes.insert(id.clone()) {
            return Err(Error::WriteBusy(id.clone()));
        }
        Ok(WriteGuard {
            shared: self,
            id,
            #[cfg(feature = "probe-rs")]
            generation: live.queue.as_ref().map_or(0, |q| q.generation),
        })
    }

    /// An error means nothing was sent. The reply carries the handler's own failure.
    /// The guard proves that the caller reserved the capability.
    pub fn write(
        &self,
        _guard: &WriteGuard<'_>,
        route: RouteId,
        value: Value,
        _expected: Option<&crate::ParameterSnapshot>,
    ) -> Result<Sent, Error> {
        let plan = self.plan(route)?;
        let (reply, dispatched_us, ticket) = match plan {
            Plan::Write(write) => {
                let (now, ticket) = {
                    let state = self.lock();
                    (state.live()?.driver.now(), state.journal.dispatch())
                };
                (write((now, value.clone())), now, ticket)
            }
            #[cfg(feature = "probe-rs")]
            Plan::MemoryWrite(_) | Plan::ParameterWrite(_) => {
                let request = match (&plan, _expected, &value) {
                    (Plan::MemoryWrite(address), _, _) => {
                        worker::Request::Write(_guard.id.clone(), *address, value.clone())
                    }
                    (Plan::ParameterWrite(port), Some(before), Value::F32(after)) => {
                        let Value::F32(active) = before.value() else {
                            return Err(Error::InvalidMetadata("expected f32 slot"));
                        };
                        worker::Request::Parameter {
                            port: *port,
                            id: _guard.id.clone(),
                            before: *active,
                            after: *after,
                            evidence: before.evidence,
                        }
                    }
                    _ => return Err(Error::InvalidMetadata("expected checked f32 parameter")),
                };
                let (receiver, now, ticket) = {
                    let mut state = self.lock();
                    let live = state.live.as_mut().ok_or_else(disconnected)?;
                    let queue = live
                        .queue
                        .as_mut()
                        .ok_or(Error::InvalidMetadata("missing probe worker"))?;
                    if queue.recovering || _guard.generation != queue.generation {
                        return Err(Error::WriteCancelled(_guard.id.clone()));
                    }
                    let receiver = queue.submit(request)?;
                    (receiver, live.driver.now(), state.journal.dispatch())
                };
                self.0.schedule.notify_one();
                let reply = match receiver.recv() {
                    Ok(Err(error @ Error::WriteCancelled(_))) => return Err(error),
                    Ok(Ok(_)) => Ok(()),
                    // SDK staging is reversible up to the submit store. A
                    // preflight failure never enters the write journal.
                    Ok(Err(error))
                        if matches!(plan, Plan::ParameterWrite(_))
                            && !matches!(error, Error::Call { .. }) =>
                    {
                        return self.check_loss(Err(error));
                    }
                    Err(_) | Ok(Err(Error::Source(SourceError::Disconnected))) => {
                        Err(CallError::Disconnected)
                    }
                    Ok(Err(Error::Call { cause, .. })) => Err(cause),
                    Ok(Err(error)) => Err(CallError::Failed(error.to_string())),
                };
                (reply, now, ticket)
            }
            _ => return Err(Error::InvalidMetadata("write plan")),
        };
        let journal = ticket.map(|ticket| (ticket, value));
        let received_us = self.lock().live.as_ref().map(|live| live.driver.now());
        // Invalidate successful writes before verification. Settle failures
        // after publication so a disconnect cannot wake the recorder first.
        if reply.is_ok() {
            self.settle(&reply);
        }
        Ok(Sent {
            journal,
            dispatched_us,
            received_us,
            reply,
        })
    }

    pub fn journal<T>(&self, update: impl FnOnce(&mut Journal) -> T) -> T {
        update(&mut self.lock().journal)
    }

    pub fn diagnostics<T>(&self, update: impl FnOnce(&mut Diagnostics) -> T) -> T {
        update(&mut self.lock().diagnostics)
    }

    pub fn now(&self) -> Option<u64> {
        self.lock().live.as_ref().map(|live| live.driver.now())
    }

    pub fn invoke(&self, id: &CapabilityId, route: RouteId, value: Value) -> Result<Value, Error> {
        let Plan::Invoke(invoke) = self.plan(route)? else {
            return Err(Error::InvalidMetadata("invoke plan"));
        };
        self.finish_call(id, Operation::Invoke, invoke(value))
    }

    pub(crate) fn plan(&self, route: RouteId) -> Result<Plan, Error> {
        Ok(self.lock().live()?.plans[route.0].clone())
    }

    fn finish_call<T>(
        &self,
        id: &CapabilityId,
        operation: Operation,
        result: Result<T, CallError>,
    ) -> Result<T, Error> {
        self.settle(&result);
        result.map_err(|cause| Error::Call {
            id: id.clone(),
            operation,
            cause,
        })
    }

    fn settle<T>(&self, result: &Result<T, CallError>) {
        match result {
            Err(CallError::Disconnected) => self.disconnect(),
            Err(CallError::Rejected(_)) => {}
            _ => {
                if let Some(live) = &mut self.lock().live {
                    live.driver.invalidate();
                }
            }
        }
    }

    pub fn stream_producer(&self, watch: &Watch) -> Result<Producer, Error> {
        if !Arc::ptr_eq(&self.0, &watch.shared.0) || watch.acquisition() != Acquisition::Stream {
            return Err(Error::InvalidMetadata("stream watch"));
        }
        let state = self.lock();
        state.live()?;
        let active = state
            .subscriptions
            .get(&watch.subscription)
            .filter(|s| s.history.is_open())
            .ok_or(Error::StreamClosed)?;
        if matches!(active.stream, Some(StreamHandle::Scheduled { .. })) {
            return Err(Error::InvalidMetadata("scheduled stream"));
        }
        Ok(self.producer(watch.subscription, &active.history.entry))
    }

    fn producer(&self, id: SubscriptionId, entry: &Arc<Entry>) -> Producer {
        Producer {
            shared: Arc::downgrade(&self.0),
            id,
            entry: Arc::clone(entry),
        }
    }

    pub fn attach(
        &self,
        entry: &Arc<Entry>,
        binding: &Binding,
        rate_hz: u32,
    ) -> Result<Attachment, Error> {
        let route = entry.route(binding);
        let mut state = self.lock();
        let live = state.live()?;
        let now = live.driver.now();
        let (start_us, first_slot) = live.first_poll(now, rate_hz);
        let start = match &live.plans[route.0] {
            Plan::Poll(_) => None,
            #[cfg(feature = "probe-rs")]
            Plan::MemoryPoll(_) => None,
            Plan::Stream(start) => Some(Arc::clone(start)),
            _ => return Err(Error::InvalidMetadata("subscribe plan")),
        };
        for (&id, active) in &mut state.subscriptions {
            let sub = &mut active.history;
            if sub.route != route || sub.rate_hz != rate_hz {
                continue;
            }
            if let Some(first_slot) = sub.first_eligible(now) {
                if active
                    .starting
                    .as_ref()
                    .is_some_and(|pending| pending.thread == std::thread::current().id())
                {
                    return Err(Error::Source(SourceError::Failed(
                        "recursive stream start".into(),
                    )));
                }
                sub.readers += 1;
                let attachment = Attachment {
                    subscription: id,
                    timing: sub.timing.clone(),
                    first_slot,
                };
                let starting = active.starting.clone();
                drop(state);
                if let Some(starting) = starting {
                    starting.wait()?;
                }
                return Ok(attachment);
            }
        }
        let history = Subscription::new(
            Arc::clone(entry),
            binding,
            rate_hz,
            start_us,
            first_slot,
            state.history_capacity,
        );
        #[cfg(feature = "probe-rs")]
        let history = {
            let mut history = history;
            if matches!(state.live()?.plans[route.0], Plan::MemoryPoll(_)) {
                history.samples = Some(crate::probe::Samples::default());
            }
            history
        };
        let id = SubscriptionId(state.next_subscription);
        state.next_subscription = state
            .next_subscription
            .checked_add(1)
            .ok_or(Error::TimeOverflow)?;
        let attachment = Attachment {
            subscription: id,
            timing: history.timing.clone(),
            first_slot,
        };
        let starting = start.as_ref().map(|_| Arc::new(Starting::new()));
        state.subscriptions.insert(
            id,
            Active {
                history,
                starting,
                stream: None,
            },
        );
        if start.is_none() {
            self.0.schedule.notify_one();
        }
        drop(state);

        if let Some(start) = start {
            let mut guard = StartGuard {
                shared: self,
                id,
                pending: true,
            };
            let result = start(
                self.producer(id, entry),
                Schedule {
                    start_us: now,
                    rate_hz,
                },
            );
            guard.pending = false;
            self.finish_start(id, result)?;
        }
        Ok(attachment)
    }

    fn finish_start(
        &self,
        id: SubscriptionId,
        result: Result<StreamHandle, Error>,
    ) -> Result<(), Error> {
        if matches!(result, Err(Error::Source(SourceError::Disconnected))) {
            self.disconnect();
        }
        let mut state = self.lock();
        let active = state
            .subscriptions
            .get_mut(&id)
            .expect("pending start has an attached reader");
        let Some(starting) = active.starting.take() else {
            // Shutdown completed the waiters while the driver was starting.
            state.subscriptions.remove(&id);
            drop(state);
            drop(result);
            return Err(disconnected());
        };
        match result {
            Ok(stream) => {
                // If the producer failed during setup, stop after waking the waiters.
                let mut stream = Some(stream);
                if active.history.is_open() {
                    active.stream = stream.take();
                    if active.next_due_us().is_some() {
                        self.0.schedule.notify_one();
                    }
                }
                starting.complete(Ok(()));
                drop(state);
                drop(stream);
                Ok(())
            }
            Err(error) => {
                state.subscriptions.remove(&id);
                starting.complete(Err(error.clone()));
                Err(error)
            }
        }
    }

    pub fn detach(&self, id: SubscriptionId) {
        let mut state = self.lock();
        if let Some(active) = state.subscriptions.get_mut(&id) {
            active.history.readers -= 1;
            if active.history.readers == 0 {
                let removed = state.subscriptions.remove(&id);
                self.0.schedule.notify_one();
                drop(state);
                drop(removed);
            }
        }
    }

    pub fn published_end(&self, id: SubscriptionId) -> Option<u64> {
        self.lock().subscriptions.get(&id)?.history.published_end()
    }

    pub fn read_history(
        &self,
        id: SubscriptionId,
        cursor: u64,
        timing: &mut Timing,
        timeout: Duration,
    ) -> Result<Option<HistoryEntry>, Error> {
        let mut state = self.lock();
        let mut remaining = timeout;
        let mut start = None;
        loop {
            let active = state.subscriptions.get(&id).ok_or(Error::StreamClosed)?;
            if let Some(event) = active.history.read(cursor, timing)? {
                return Ok(Some(event));
            }
            if remaining.is_zero() {
                return Ok(None);
            }
            let start = start.get_or_insert_with(Instant::now);
            let ready = Arc::clone(&active.history.ready);
            (state, _) = ready
                .wait_timeout(state, remaining)
                .expect("session state lock poisoned");
            remaining = timeout.saturating_sub(start.elapsed());
        }
    }

    fn acquire(&self, claim: &Claim) {
        if !self
            .lock()
            .subscriptions
            .get(&claim.subscription)
            .is_some_and(|s| s.history.is_open())
        {
            return;
        }
        self.publish(claim, self.observe(&claim.snapshot, Operation::Subscribe));
    }

    fn publish(&self, claim: &Claim, result: Result<(u64, Arc<Value>), Error>) {
        let outcome = match result {
            Ok((time_us, value)) => Ok(Record::Observed { time_us, value }),
            Err(Error::Source(SourceError::Gap(reason))) => {
                Ok(Record::Gap(GapReason::Source(reason)))
            }
            Err(error) => Err(error),
        };
        let mut state = self.lock();
        if let Some(active) = state.subscriptions.get_mut(&claim.subscription) {
            active.publish(claim.delivery, outcome);
            if !active.history.is_open() {
                let stream = active.stream.take();
                drop(state);
                drop(stream);
            }
        }
    }

    #[cfg(test)]
    pub fn counts(&self) -> (u64, usize) {
        let state = self.lock();
        (
            state.next_subscription,
            state
                .subscriptions
                .values()
                .filter(|s| s.history.is_open())
                .count(),
        )
    }

    #[cfg(test)]
    pub fn set_history_capacity(&self, capacity: usize) {
        self.lock().history_capacity = capacity;
    }

    #[cfg(test)]
    pub fn registry_len(&self) -> usize {
        self.lock().subscriptions.len()
    }
}

pub(crate) struct WriteGuard<'a> {
    #[cfg(feature = "probe-rs")]
    pub(crate) generation: u64,
    shared: &'a Shared,
    id: &'a CapabilityId,
}

/// A write that reached its handler.
pub(crate) struct Sent {
    /// The dispatch ticket and a copy of the value, while a journal reader is attached.
    pub journal: Option<(u64, Value)>,
    pub dispatched_us: u64,
    pub received_us: Option<u64>,
    pub reply: Result<(), CallError>,
}

impl Sent {
    pub fn result(self, guard: &WriteGuard<'_>) -> Result<(), Error> {
        match self.reply {
            Ok(()) => Ok(()),
            Err(cause) => guard
                .shared
                .finish_call(guard.id, Operation::Write, Err(cause)),
        }
    }
}

impl Drop for WriteGuard<'_> {
    fn drop(&mut self) {
        if let Some(live) = &mut self.shared.lock().live {
            live.writes.remove(self.id);
        }
    }
}

pub(crate) struct Attachment {
    pub subscription: SubscriptionId,
    pub timing: Timing,
    pub first_slot: u64,
}

/// Each compatible join reserves its own cursor before waiting for the same start.
struct Starting {
    thread: std::thread::ThreadId,
    result: Mutex<Option<Result<(), Error>>>,
    ready: Condvar,
}

impl Starting {
    fn new() -> Self {
        Self {
            thread: std::thread::current().id(),
            result: Mutex::new(None),
            ready: Condvar::new(),
        }
    }

    fn complete(&self, result: Result<(), Error>) {
        *self.result.lock().expect("start result lock poisoned") = Some(result);
        self.ready.notify_all();
    }

    fn wait(&self) -> Result<(), Error> {
        let guard = self.result.lock().expect("start result lock poisoned");
        let result = self
            .ready
            .wait_while(guard, |r| r.is_none())
            .expect("start result lock poisoned");
        result.as_ref().expect("waited for start result").clone()
    }
}

struct StartGuard<'a> {
    shared: &'a Shared,
    id: SubscriptionId,
    pending: bool,
}

impl Drop for StartGuard<'_> {
    fn drop(&mut self) {
        if self.pending {
            let error = Error::Source(SourceError::Failed("stream start interrupted".into()));
            let _ = self.shared.finish_start(self.id, Err(error));
        }
    }
}

#[derive(Clone, Copy)]
enum Delivery {
    Poll(u64),
    Frame(u64),
}

struct Claim {
    subscription: SubscriptionId,
    delivery: Delivery,
    snapshot: Snapshot,
}

struct AcquisitionPass<'a> {
    shared: &'a Shared,
    pending: &'a [Claim],
}

impl Drop for AcquisitionPass<'_> {
    fn drop(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let mut state = self.shared.lock();
        for claim in self.pending {
            if let Some(active) = state.subscriptions.get_mut(&claim.subscription) {
                let reason = GapReason::Source("acquisition interrupted".into());
                active.publish(claim.delivery, Ok(Record::Gap(reason)));
            }
        }
    }
}

/// A producer cannot extend the lifetime of a connection or join another stream.
#[derive(Debug, Clone)]
pub(crate) struct Producer {
    shared: Weak<ConnectionState>,
    id: SubscriptionId,
    entry: Arc<Entry>,
}

impl Producer {
    fn update(
        &self,
        action: impl FnOnce(&mut Subscription) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let shared = Shared(self.shared.upgrade().ok_or_else(disconnected)?);
        let mut state = shared.lock();
        state.live()?;
        let active = state
            .subscriptions
            .get_mut(&self.id)
            .filter(|s| s.history.is_open())
            .ok_or(Error::StreamClosed)?;
        let result = action(&mut active.history);
        let stop = if active.history.is_open() {
            None
        } else {
            active.stream.take()
        };
        drop(state);
        drop(stop);
        result
    }

    pub fn push(&self, time_us: u64, value: Value) -> Result<(), Error> {
        if !self.entry.output(Operation::Subscribe)?.accepts(&value) {
            let error =
                Error::InvalidResult(self.entry.capability.id.clone(), Operation::Subscribe);
            return self.update(|sub| {
                sub.close(error.clone());
                Err(error)
            });
        }
        let record = Record::Observed {
            time_us,
            value: Arc::new(value),
        };
        self.update(|sub| sub.receive(time_us, 1, record))
    }

    pub fn gap(&self, time_us: u64, count: u64, reason: String) -> Result<(), Error> {
        let record = Record::Gap(GapReason::Source(reason));
        self.update(|sub| sub.receive(time_us, count, record))
    }

    pub fn fail(&self, reason: String) -> Result<(), Error> {
        self.update(|sub| {
            sub.close(Error::Source(SourceError::Failed(reason)));
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests;
