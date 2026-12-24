//! A configurable target for manual tests and managed sessions.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use crate::owner::{Producer, SessionOwner};
use crate::provider::{Driver, Handler, Observation, Plan, Sampler, StreamHandle};
use crate::session::Entry;
use crate::stm32::Associations;
use crate::{
    Acquisition, Availability, Binding, BindingId, CallError, Capability, CapabilityId, Catalog,
    ClockSource, Connection, Descriptor, Device, Error, Interface, MAX_RATE_HZ, Operation, Role,
    ScalarType, Session, Signature, Source, SourceError, Target, TargetId, Transport, Unit, Value,
    Watch,
};

type SampleCell = Arc<OnceLock<Observation>>;

/// Callbacks for a mock declaration. Passing a handler does not expose its operation.
#[derive(Default)]
pub struct MockHandlers {
    subscriptions: Option<Vec<Binding>>,
    scheduled: Vec<BindingId>,
    sample: Option<Sampler>,
    write: Option<Handler<(u64, Value), (), CallError>>,
    invoke: Option<Handler<Value, Value, CallError>>,
}

impl std::fmt::Debug for MockHandlers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MockHandlers")
            .field("subscriptions", &self.subscriptions)
            .field("scheduled", &self.scheduled)
            .field("sample", &self.sample.is_some())
            .field("write", &self.write.is_some())
            .field("invoke", &self.invoke.is_some())
            .finish()
    }
}

impl MockHandlers {
    /// Replaces the default subscription binding in preference order.
    /// At most one polling route uses the sample callback. Each streaming route
    /// accepts external frames unless opted into [`Self::scheduled_stream`].
    ///
    /// # Examples
    ///
    /// ```
    /// use verlet_core::{Binding, Capability, CapabilityId, ClockSource, Descriptor,
    ///     MockHandlers, MockTarget, Operation, ScalarType, Signature, Value, WatchEvent};
    ///
    /// # fn main() -> Result<(), verlet_core::Error> {
    /// let mut target = MockTarget::new("bench".parse()?);
    /// let id: CapabilityId = "encoder.count".parse()?;
    /// let output = Descriptor::scalar(ScalarType::U64);
    /// let handlers = MockHandlers::default()
    ///     .sample(|us| Ok(Value::U64(us)))
    ///     .subscriptions([
    ///         Binding::poll("memory".parse()?, 100, ClockSource::Host),
    ///         Binding::stream("telemetry".parse()?, 1000, ClockSource::Target),
    ///     ]);
    /// target.add_capability(
    ///     Capability::new(id.clone(), vec![], vec![Signature::Subscribe(output)]),
    ///     &[Operation::Subscribe],
    ///     handlers,
    /// )?;
    /// let mut watch = target.open()?.watch(&id, 500)?;
    /// assert_eq!(watch.binding().id.as_str(), "telemetry");
    /// let stream = target.stream(&watch)?;
    /// stream.push(12_345, Value::U64(42))?;
    /// let Some(WatchEvent::Sample(point)) = watch.poll()? else { panic!("missing frame") };
    /// assert_eq!((point.time_us, point.value), (12_345, Value::U64(42)));
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn subscriptions(mut self, routes: impl IntoIterator<Item = Binding>) -> Self {
        self.subscriptions = Some(routes.into_iter().collect());
        self
    }

    /// Generate frames on this stream from [`Self::sample`] at the requested rate.
    /// A shared subscription has one producer. Its frames use mock time and
    /// cannot be mixed with external pushes. The binding must be a declared stream.
    #[must_use]
    pub fn scheduled_stream(mut self, binding: BindingId) -> Self {
        self.scheduled.push(binding);
        self
    }

    /// Sets the source for reads, polls and scheduled streams. The argument is mock microseconds.
    /// Keep dependencies between generators acyclic. The mock detects recursion
    /// on one thread, but a cycle across threads can deadlock.
    #[must_use]
    pub fn sample(
        mut self,
        f: impl Fn(u64) -> Result<Value, SourceError> + Send + Sync + 'static,
    ) -> Self {
        self.sample = Some(Arc::new(f));
        self
    }

    /// Receives a complete, validated input.
    #[must_use]
    pub fn write(
        mut self,
        f: impl Fn(Value) -> Result<(), CallError> + Send + Sync + 'static,
    ) -> Self {
        self.write = Some(Arc::new(move |(_, value)| f(value)));
        self
    }

    /// Receives mock target time in microseconds at dispatch and a complete input.
    #[must_use]
    pub fn write_at(
        mut self,
        f: impl Fn(u64, Value) -> Result<(), CallError> + Send + Sync + 'static,
    ) -> Self {
        self.write = Some(Arc::new(move |(now, value)| f(now, value)));
        self
    }

    /// Receives validated procedure arguments and returns a result.
    #[must_use]
    pub fn invoke(
        mut self,
        f: impl Fn(Value) -> Result<Value, CallError> + Send + Sync + 'static,
    ) -> Self {
        self.invoke = Some(Arc::new(f));
        self
    }
}

/// Manual time and observation cache, synchronized with subscription claims.
#[derive(Debug, Default)]
pub(crate) struct MockDriver {
    time_us: u64,
    overrides: HashMap<CapabilityId, SampleCell>,
    observations: HashMap<CapabilityId, SampleCell>,
}

impl MockDriver {
    pub fn now(&self) -> u64 {
        self.time_us
    }

    pub fn advance_to(&mut self, time_us: u64) {
        if time_us > self.time_us {
            self.time_us = time_us;
            self.invalidate();
        }
    }

    pub fn invalidate(&mut self) {
        self.observations.clear();
    }

    pub fn forget(&mut self, id: &CapabilityId) {
        self.observations.remove(id);
    }

    pub fn reserve(&mut self, entry: &Arc<Entry>, sample: &Sampler) -> MockSnapshot {
        let id = &entry.capability.id;
        let cell = self
            .observations
            .entry(id.clone())
            .or_insert_with(|| self.overrides.get(id).cloned().unwrap_or_default());
        MockSnapshot {
            time_us: self.time_us,
            cell: Arc::clone(cell),
            entry: Arc::clone(entry),
            sample: Arc::clone(sample),
        }
    }
}

/// A reserved observation can run after the session lock is released.
pub(crate) struct MockSnapshot {
    time_us: u64,
    cell: SampleCell,
    entry: Arc<Entry>,
    sample: Sampler,
}

thread_local! {
    static SAMPLING: RefCell<Vec<Arc<Entry>>> = const { RefCell::new(Vec::new()) };
}

// The entry survives cache invalidation inside a generator and distinguishes
// signals with the same capability ID on different targets.
struct SamplingGuard;

impl SamplingGuard {
    fn enter(entry: &Arc<Entry>) -> Result<Self, Error> {
        SAMPLING.with_borrow_mut(|stack| {
            if stack.iter().any(|active| Arc::ptr_eq(active, entry)) {
                return Err(Error::Source(SourceError::Failed(
                    "recursive sampling".into(),
                )));
            }
            stack.push(Arc::clone(entry));
            Ok(Self)
        })
    }
}

impl Drop for SamplingGuard {
    fn drop(&mut self) {
        SAMPLING.with_borrow_mut(|stack| {
            stack.pop();
        });
    }
}

impl MockSnapshot {
    pub fn observe(&self, operation: Operation) -> Result<(u64, Arc<Value>), Error> {
        let observation = if let Some(observation) = self.cell.get() {
            observation
        } else {
            let _guard = SamplingGuard::enter(&self.entry)?;
            let descriptor = self.entry.output(operation)?;
            self.cell
                .get_or_init(|| Observation::validate((self.sample)(self.time_us), descriptor))
        };
        let value = observation.value(&self.entry.capability.id, operation)?;
        Ok((self.time_us, Arc::clone(value)))
    }
}

#[derive(Debug)]
struct Declaration {
    capability: Capability,
    bindings: Vec<Binding>,
    handlers: MockHandlers,
}

fn validate_routes(routes: &[Binding]) -> Result<(), Error> {
    let mut has_poll = false;
    for (i, binding) in routes.iter().enumerate() {
        let Some(spec) = binding.subscription else {
            return Err(Error::InvalidMetadata("subscription binding"));
        };
        binding.validate()?;
        if binding.operation != Operation::Subscribe || binding.source != Source::Mock {
            return Err(Error::InvalidMetadata("subscription binding"));
        }
        if routes[..i].iter().any(|b| b.id == binding.id) {
            return Err(Error::InvalidMetadata("duplicate subscription binding"));
        }
        if spec.acquisition == Acquisition::Poll {
            if has_poll {
                return Err(Error::InvalidMetadata("multiple mock polling routes"));
            }
            has_poll = true;
        }
    }
    Ok(())
}

impl Declaration {
    fn mock(capability: Capability, handlers: MockHandlers) -> Self {
        let bindings = capability
            .operations
            .iter()
            .map(|s| {
                let id = "mock".parse().expect("valid built-in binding ID");
                if s.operation() == Operation::Subscribe {
                    Binding::poll(id, MAX_RATE_HZ, ClockSource::Target)
                } else {
                    Binding {
                        id,
                        operation: s.operation(),
                        source: Source::Mock,
                        status: Availability::Available,
                        subscription: None,
                    }
                }
            })
            .collect();
        Self {
            capability,
            bindings,
            handlers,
        }
    }
}

/// One configurable target. Sessions share its time, values and connection state.
///
/// Advance its clock with [`advance_us`](Self::advance_us), then call
/// [`sample_due`](Self::sample_due) for polls and scheduled streams.
/// Use [`stream`](Self::stream) to deliver external frames independently.
/// Dropping it disconnects every session and watch.
#[derive(Debug)]
pub struct MockTarget {
    catalog: Catalog,
    // Select the descriptor for overrides before handlers move into private plans.
    sample_sources: HashMap<CapabilityId, Operation>,
    owner: SessionOwner,
}

impl MockTarget {
    /// Creates a connected target at time zero with an empty catalog.
    pub fn new(id: TargetId) -> Self {
        let connection = Connection {
            device: Device::Mock,
            interface: Interface::Virtual,
            transport: Transport::InProcess,
        };
        Self {
            catalog: Catalog::default(),
            sample_sources: HashMap::new(),
            owner: SessionOwner::new(
                Target { id, connection },
                Driver::Mock(MockDriver::default()),
            ),
        }
    }

    pub(crate) fn into_owner(self) -> SessionOwner {
        self.owner
    }

    /// Descriptor for target discovery. No generator runs during discovery.
    pub fn descriptor(&self) -> &Target {
        self.owner.session.target()
    }

    /// Opens a handle to the current catalog. Subsequent additions appear on the next open.
    ///
    /// # Errors
    ///
    /// Fails if the target has disconnected.
    pub fn open(&self) -> Result<Session, Error> {
        self.owner.open()
    }

    /// Registers a typed signal on this target.
    ///
    /// # Errors
    ///
    /// Rejects duplicate IDs, malformed display paths and missing status reasons.
    pub fn add_signal(&mut self, signal: MockSignal) -> Result<(), Error> {
        let entry = signal.0;
        let expose: Vec<_> = entry.bindings.iter().map(|b| b.operation).collect();
        self.register(entry, &expose)
    }

    /// Full declarations, including offline-only operations. Available after disconnection.
    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// Registers a declaration and the exact operations visible to the mock session.
    /// An empty exposure keeps the declaration offline.
    ///
    /// # Errors
    /// Rejects invalid metadata, unknown operations and missing handlers.
    pub fn add_capability(
        &mut self,
        capability: Capability,
        expose: &[Operation],
        handlers: MockHandlers,
    ) -> Result<(), Error> {
        self.register(Declaration::mock(capability, handlers), expose)
    }

    /// States the chip this mock stands for and the peripherals its signals
    /// report on. They are names only. No probe or register access follows.
    ///
    /// Call it after registering the signals. The associations are checked
    /// against the chip and the exposed catalog, and whatever fails becomes a
    /// [`Problem`](crate::stm32::Problem). Sessions opened later see them.
    pub fn set_chip(&mut self, chip: impl Into<String>, associations: Associations) {
        let chip = chip.into();
        let session = &mut self.owner.session;
        let checked = associations
            .check_chip(&chip)
            .check_signals(|id| session.entry(id).ok().map(|e| &e.capability));
        #[cfg(all(feature = "mock", feature = "probe-rs"))]
        {
            session.mock_board = crate::probe::live::MockSession::for_chip(&chip);
        }
        session.mock_chip = Some(Arc::new((chip, checked)));
    }

    fn register(&mut self, mut entry: Declaration, expose: &[Operation]) -> Result<(), Error> {
        if let Some(routes) = entry.handlers.subscriptions.take() {
            if routes.is_empty() || entry.capability.signature(Operation::Subscribe).is_none() {
                return Err(Error::InvalidMetadata("subscription routes"));
            }
            validate_routes(&routes)?;
            entry
                .bindings
                .retain(|b| b.operation != Operation::Subscribe);
            entry.bindings.extend(routes);
        }
        for (i, id) in entry.handlers.scheduled.iter().enumerate() {
            if entry.handlers.scheduled[..i].contains(id)
                || !entry.bindings.iter().any(|b| {
                    &b.id == id
                        && b.subscription
                            .is_some_and(|s| s.acquisition == Acquisition::Stream)
                })
            {
                return Err(Error::InvalidMetadata("scheduled stream binding"));
            }
        }
        entry.capability.validate()?;
        let runtime = entry.capability.subset(expose)?;
        entry.bindings.retain(|b| expose.contains(&b.operation));
        if let (Some(Signature::Read(read)), Some(Signature::Subscribe(subscribe))) = (
            runtime.signature(Operation::Read),
            runtime.signature(Operation::Subscribe),
        ) && read != subscribe
        {
            return Err(Error::InvalidMetadata("inconsistent shared sample types"));
        }
        if self.catalog.get(&entry.capability.id).is_some() {
            return Err(Error::DuplicateCapability(entry.capability.id));
        }
        if !runtime.operations.is_empty() {
            let mut routes = Vec::with_capacity(entry.bindings.len());
            let missing = || Error::InvalidMetadata("missing operation handler");
            let mut source = None;
            for binding in entry.bindings {
                let mut sample = || {
                    source = Some(binding.operation);
                    entry.handlers.sample.clone().ok_or_else(missing)
                };
                let plan = match binding.operation {
                    Operation::Read => Plan::Read {
                        clock: ClockSource::Target,
                        sample: sample()?,
                    },
                    Operation::Subscribe => match binding
                        .subscription
                        .expect("validated subscription")
                        .acquisition
                    {
                        Acquisition::Poll => Plan::Poll(sample()?),
                        Acquisition::Stream if entry.handlers.scheduled.contains(&binding.id) => {
                            let sample = sample()?;
                            Plan::Stream(Arc::new(move |_, schedule| {
                                Ok(StreamHandle::Scheduled {
                                    sample: Arc::clone(&sample),
                                    schedule,
                                    next: 0,
                                })
                            }))
                        }
                        Acquisition::Stream => {
                            Plan::Stream(Arc::new(|_, _| Ok(StreamHandle::Incoming(None))))
                        }
                    },
                    Operation::Write => {
                        Plan::Write(entry.handlers.write.take().ok_or_else(missing)?)
                    }
                    Operation::Invoke => {
                        Plan::Invoke(entry.handlers.invoke.take().ok_or_else(missing)?)
                    }
                };
                routes.push((binding, plan));
            }
            self.owner.register(runtime, routes)?;
            if let Some(operation) = source {
                self.sample_sources
                    .insert(entry.capability.id.clone(), operation);
            }
        }
        self.catalog.declare(entry.capability)
    }

    fn with_driver<T>(
        &self,
        update: impl FnOnce(&mut MockDriver) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.owner
            .session
            .shared
            .with_driver(|driver| update(driver.mock_mut()))
    }

    /// Current target time, in microseconds.
    ///
    /// # Errors
    ///
    /// Fails after disconnection.
    pub fn time_us(&self) -> Result<u64, Error> {
        self.with_driver(|driver| Ok(driver.now()))
    }

    /// Advances the shared clock without sleeping or evaluating any generator.
    ///
    /// # Errors
    ///
    /// Rejects overflow and disconnected targets without changing the clock.
    pub fn advance_us(&self, delta: u64) -> Result<(), Error> {
        self.with_driver(|driver| {
            driver.advance_to(driver.now().checked_add(delta).ok_or(Error::TimeOverflow)?);
            Ok(())
        })
    }

    /// Earliest unclaimed deadline across open subscriptions, in target microseconds.
    /// An overdue deadline can be in the past.
    pub fn next_due_us(&self) -> Option<u64> {
        self.owner.next_due_us()
    }

    /// Samples each due subscription once, without sleeping or advancing time.
    ///
    /// A late poll reports missed slots as one [`GapReason::LatePoll`](crate::GapReason::LatePoll)
    /// gap. A due scheduled stream emits one frame at the current time. Source errors reach
    /// the affected watches. Repeating a pass at the same time samples nothing new.
    ///
    /// # Panics
    /// Generator panics propagate. On unwind, unfinished slots become source gaps.
    pub fn sample_due(&mut self) {
        self.owner.sample_due();
    }

    /// Obtains the producer for this watch's shared stream. It does not count as a reader.
    ///
    /// # Errors
    /// Rejects polls, scheduled streams, foreign watches and closed streams.
    pub fn stream(&self, watch: &Watch) -> Result<MockStream, Error> {
        self.owner
            .session
            .shared
            .stream_producer(watch)
            .map(MockStream)
    }

    /// Overrides reads, polls and scheduled frames until cleared. External frames are independent.
    ///
    /// # Errors
    ///
    /// Rejects an unknown ID, disconnected target or mismatched value type.
    pub fn set_value(&self, id: &CapabilityId, value: Value) -> Result<(), Error> {
        let entry = self.owner.session.entry(id)?;
        let source = self
            .sample_sources
            .get(id)
            .ok_or(Error::InvalidMetadata("missing sample handler"))?;
        if !entry.output(*source)?.accepts(&value) {
            return Err(Error::TypeMismatch(id.clone()));
        }
        let cell = Arc::new(OnceLock::from(Observation::Value(Arc::new(value))));
        self.with_driver(|driver| {
            driver.overrides.insert(id.clone(), cell);
            driver.observations.remove(id);
            Ok(())
        })
    }

    /// Resumes the generator for this signal.
    ///
    /// # Errors
    ///
    /// Rejects an unknown ID or disconnected target.
    pub fn clear_override(&self, id: &CapabilityId) -> Result<(), Error> {
        self.owner.session.entry(id)?;
        self.with_driver(|driver| {
            if driver.overrides.remove(id).is_some() {
                driver.observations.remove(id);
            }
            Ok(())
        })
    }

    /// Permanently disconnects this target, including all existing sessions and watches.
    pub fn disconnect(&self) {
        self.owner.session.shared.disconnect();
    }
}

/// Producer for one active subscription. Stale handles cannot feed a new capture.
#[derive(Debug, Clone)]
pub struct MockStream(pub(crate) Producer);

impl MockStream {
    /// Delivers a complete parent observation at a source timestamp.
    ///
    /// # Errors
    /// Rejects stale producers and decreasing timestamps. A malformed parent ends
    /// the subscription with [`Error::InvalidResult`] for every reader.
    pub fn push(&self, time_us: u64, value: Value) -> Result<(), Error> {
        self.0.push(time_us, value)
    }

    /// Reports consecutive missing frames at the time of the first loss.
    ///
    /// # Errors
    /// Rejects closed streams, zero counts, sequence overflow and decreasing timestamps.
    pub fn gap(&self, time_us: u64, count: u64, reason: impl Into<String>) -> Result<(), Error> {
        self.0.gap(time_us, count, reason.into())
    }

    /// Stops only this subscription. Readers drain prior frames before the error.
    ///
    /// # Errors
    /// Fails if the stream has already closed or the target disconnected.
    pub fn fail(&self, reason: impl Into<String>) -> Result<(), Error> {
        self.0.fail(reason.into())
    }
}

/// A typed source. Generators receive only target time in microseconds.
/// Reads and watches share each observation until time, overrides or a mutation
/// invalidate it.
#[derive(Debug)]
#[must_use = "register the signal with MockTarget::add_signal"]
pub struct MockSignal(Declaration);

impl MockSignal {
    /// Generates a 32-bit floating-point value.
    pub fn f32(
        id: CapabilityId,
        unit: Unit,
        generate: impl Fn(u64) -> f32 + Send + Sync + 'static,
    ) -> Self {
        Self::try_f32(id, unit, move |time| Ok(generate(time)))
    }

    /// Generates an unsigned 64-bit integer.
    pub fn u64(
        id: CapabilityId,
        unit: Unit,
        generate: impl Fn(u64) -> u64 + Send + Sync + 'static,
    ) -> Self {
        Self::try_u64(id, unit, move |time| Ok(generate(time)))
    }

    /// Generates a floating-point value, gap or failure.
    pub fn try_f32(
        id: CapabilityId,
        unit: Unit,
        generate: impl Fn(u64) -> Result<f32, SourceError> + Send + Sync + 'static,
    ) -> Self {
        Self::new(id, unit, ScalarType::F32, move |time| {
            generate(time).map(Value::F32)
        })
    }

    /// Generates an unsigned integer, gap or failure.
    pub fn try_u64(
        id: CapabilityId,
        unit: Unit,
        generate: impl Fn(u64) -> Result<u64, SourceError> + Send + Sync + 'static,
    ) -> Self {
        Self::new(id, unit, ScalarType::U64, move |time| {
            generate(time).map(Value::U64)
        })
    }

    fn new(
        id: CapabilityId,
        unit: Unit,
        ty: ScalarType,
        generate: impl Fn(u64) -> Result<Value, SourceError> + Send + Sync + 'static,
    ) -> Self {
        let descriptor = Descriptor::scalar(ty).with_unit(unit);
        Self::structured(id, descriptor, generate)
    }

    /// Generates a scalar, record or array for both reads and subscriptions.
    /// The mock validates the entire value once before selecting individual fields.
    pub fn structured(
        id: CapabilityId,
        descriptor: Descriptor,
        generate: impl Fn(u64) -> Result<Value, SourceError> + Send + Sync + 'static,
    ) -> Self {
        let capability = Capability::new(
            id,
            vec![Role::Signal],
            vec![
                Signature::Read(descriptor.clone()),
                Signature::Subscribe(descriptor),
            ],
        );
        Self(Declaration::mock(
            capability,
            MockHandlers::default().sample(generate),
        ))
    }

    /// Groups the signal under a dotted display path without changing its ID.
    pub fn with_path(mut self, path: impl Into<String>) -> Self {
        self.0.capability.path = path.into();
        self
    }

    /// Replaces the default signal role. An empty list clears all hints.
    pub fn with_roles(mut self, roles: impl IntoIterator<Item = Role>) -> Self {
        let hints = &mut self.0.capability.roles;
        hints.clear();
        for role in roles {
            if !hints.contains(&role) {
                hints.push(role);
            }
        }
        self
    }

    /// Restricts this signal to one operation.
    pub fn only(mut self, operation: Operation) -> Self {
        self.0
            .capability
            .operations
            .retain(|s| s.operation() == operation);
        self.0
            .bindings
            .retain(|binding| binding.operation == operation);
        self
    }

    /// Sets readiness for an advertised operation. Does not add a removed operation.
    pub fn with_status(mut self, operation: Operation, status: Availability) -> Self {
        if let Some(binding) = self
            .0
            .bindings
            .iter_mut()
            .find(|b| b.operation == operation)
        {
            binding.status = status;
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GapReason, Sample, Selector, Watch, WatchEvent};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn id() -> CapabilityId {
        "sensor.raw".parse().unwrap()
    }

    fn fixture(signal: MockSignal) -> MockTarget {
        let mut target = MockTarget::new("bench".parse().unwrap());
        target.add_signal(signal).unwrap();
        target
    }

    fn sample(watch: &mut Watch) -> Sample {
        let Some(WatchEvent::Sample(sample)) = watch.poll().unwrap() else {
            panic!("expected a sample");
        };
        sample
    }

    #[test]
    fn independent_sessions_share_observations_and_survive_other_clients_closing() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let mut target = fixture(MockSignal::u64(id(), Unit::Count, move |time| {
            counter.fetch_add(1, Ordering::Relaxed);
            time
        }));
        let session = target.open().unwrap();
        let mut a = session.watch(&id(), 10).unwrap();
        target.sample_due();
        assert_eq!(sample(&mut a).value, Value::U64(0));
        assert!(a.poll().unwrap().is_none());
        target.advance_us(100_000).unwrap();
        let mut b = target.open().unwrap().watch(&id(), 2).unwrap();
        target.sample_due();
        let first = sample(&mut b);
        let second = sample(&mut a);
        assert_eq!((first.sequence, second.sequence), (0, 1));
        assert_eq!(first.time_us, 100_000);
        assert_eq!(first.value, second.value);
        assert_eq!(session.read(&id()).unwrap().value, first.value);
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        drop(b);
        drop(session);
        target.advance_us(100_000).unwrap();
        target.sample_due();
        assert_eq!(sample(&mut a).value, Value::U64(200_000));
        assert_eq!(calls.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn disconnect_before_during_and_after_a_write_preserves_the_known_outcome() {
        for input in 0..=2 {
            let mut target = fixture(MockSignal::u64(id(), Unit::Count, |_| 0));
            let key: CapabilityId = "test.config".parse().unwrap();
            let shared = target.owner.session.shared.clone();
            let calls = Arc::new(AtomicUsize::new(0));
            let count = calls.clone();
            target
                .add_capability(
                    Capability::new(
                        key.clone(),
                        vec![],
                        vec![Signature::Write(Descriptor::scalar(ScalarType::U64))],
                    ),
                    &[Operation::Write],
                    MockHandlers::default().write(move |value| {
                        count.fetch_add(1, Ordering::Relaxed);
                        if value == Value::U64(1) {
                            return Err(CallError::Disconnected);
                        }
                        shared.disconnect();
                        Ok(())
                    }),
                )
                .unwrap();
            let session = target.open().unwrap();
            let reader = target.open().unwrap();
            if input == 0 {
                target.disconnect();
            }
            let result = session.write(&key, Value::U64(input));
            match input {
                0 => assert_eq!(result.unwrap_err().code(), "disconnected"),
                1 => {
                    let error = result.unwrap_err();
                    assert_eq!(error.code(), "outcome_unknown");
                    assert_eq!(
                        error,
                        Error::Call {
                            id: key,
                            operation: Operation::Write,
                            cause: CallError::Disconnected
                        }
                    );
                }
                _ => result.unwrap(),
            }
            assert_eq!(calls.load(Ordering::Relaxed), usize::from(input != 0));
            assert_eq!(reader.read(&id()).unwrap_err().code(), "disconnected");
        }
    }

    #[test]
    fn malformed_observations_report_each_consumers_operation() {
        for first in [Operation::Read, Operation::Subscribe] {
            let calls = Arc::new(AtomicUsize::new(0));
            let count = calls.clone();
            let mut target = fixture(MockSignal::structured(
                id(),
                Descriptor::array(Descriptor::scalar(ScalarType::U64), crate::Length::Fixed(1)),
                move |_| {
                    count.fetch_add(1, Ordering::Relaxed);
                    Ok(Value::Array(vec![]))
                },
            ));
            let session = target.open().unwrap();
            let path = [Selector::Index(0)];
            let mut watch = session.watch_selected(&id(), &path, 1000).unwrap();
            let read = || session.read_selected(&id(), &path).unwrap_err();
            let (read_error, watch_error) = if first == Operation::Read {
                let error = read();
                target.sample_due();
                (error, watch.poll().unwrap_err())
            } else {
                target.sample_due();
                let error = watch.poll().unwrap_err();
                (read(), error)
            };
            assert_eq!(read_error, Error::InvalidResult(id(), Operation::Read));
            assert_eq!(
                watch_error,
                Error::InvalidResult(id(), Operation::Subscribe)
            );
            assert_eq!(calls.load(Ordering::Relaxed), 1);
            assert!(watch.next_due_us().is_none());
            assert!(watch.poll().unwrap().is_none());
        }
    }

    #[test]
    fn recursive_sampling_returns_a_source_failure_instead_of_waiting() {
        use std::{
            sync::{Weak, mpsc},
            thread,
        };
        use web_time::Duration;

        let (tx, rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            for indirect in [false, true] {
                let mut target = MockTarget::new("bench".parse().unwrap());
                let other: CapabilityId = "sensor.other".parse().unwrap();
                let handle = Arc::new(OnceLock::<Weak<Session>>::new());
                let next = if indirect { other.clone() } else { id() };
                for (key, dependency) in [(id(), next), (other, id())] {
                    let handle = handle.clone();
                    target
                        .add_signal(MockSignal::try_u64(key, Unit::Count, move |_| {
                            let session = handle.get().unwrap().upgrade().unwrap();
                            match session.read(&dependency) {
                                Err(Error::Source(cause)) => Err(cause),
                                result => panic!("expected recursive read failure, got {result:?}"),
                            }
                        }))
                        .unwrap();
                }
                let session = Arc::new(target.open().unwrap());
                handle.set(Arc::downgrade(&session)).unwrap();
                assert_eq!(session.read(&id()).unwrap_err().code(), "source_failed");
            }
            tx.send(()).unwrap();
        });
        rx.recv_timeout(Duration::from_secs(3))
            .expect("recursive sampling did not finish");
        worker.join().unwrap();
    }

    #[test]
    fn a_write_cannot_hide_recursive_sampling_by_clearing_the_cache() {
        let handle = Arc::new(OnceLock::<std::sync::Weak<Session>>::new());
        let reader = handle.clone();
        let calls = AtomicUsize::new(0);
        let config: CapabilityId = "sensor.config".parse().unwrap();
        let key = config.clone();
        let mut target = fixture(MockSignal::try_u64(id(), Unit::Count, move |_| {
            // Bound the reproduction even if the recursion guard regresses.
            assert_eq!(
                calls.fetch_add(1, Ordering::Relaxed),
                0,
                "generator re-entered"
            );
            let session = reader.get().unwrap().upgrade().unwrap();
            session.write(&key, Value::U64(1)).unwrap();
            match session.read(&id()) {
                Err(Error::Source(error)) => Err(error),
                result => panic!("expected recursive read failure, got {result:?}"),
            }
        }));
        target
            .add_capability(
                Capability::new(
                    config,
                    vec![],
                    vec![Signature::Write(Descriptor::scalar(ScalarType::U64))],
                ),
                &[Operation::Write],
                MockHandlers::default().write(|_| Ok(())),
            )
            .unwrap();
        let session = Arc::new(target.open().unwrap());
        handle.set(Arc::downgrade(&session)).unwrap();
        let mut watch = session.watch(&id(), 100).unwrap();
        target.sample_due();
        assert_eq!(watch.poll().unwrap_err().code(), "source_failed");
        assert_eq!(watch.poll(), Ok(None));
    }

    #[test]
    fn a_generator_can_read_the_same_capability_id_on_another_target() {
        let peer = fixture(MockSignal::u64(id(), Unit::Count, |_| 42));
        let session = peer.open().unwrap();
        let target = fixture(MockSignal::u64(id(), Unit::Count, move |_| {
            let Value::U64(value) = session.read(&id()).unwrap().value else {
                panic!("expected the peer's counter");
            };
            value
        }));
        assert_eq!(
            target.open().unwrap().read(&id()).unwrap().value,
            Value::U64(42)
        );
    }

    #[test]
    fn concurrent_readers_share_one_generator_call() {
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let target = fixture(MockSignal::u64(id(), Unit::Count, move |_| {
            count.fetch_add(1, Ordering::Relaxed) as u64
        }));
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    let session = target.open().unwrap();
                    start.wait();
                    assert_eq!(session.read(&id()).unwrap().value, Value::U64(0));
                });
            }
        });
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn overrides_are_typed_and_isolated_between_targets() {
        let make = || fixture(MockSignal::u64(id(), Unit::Count, |us| us));
        let mut a = make();
        let b = make();
        let session = a.open().unwrap();
        let mut watch = session.watch(&id(), 1000).unwrap();
        a.sample_due();
        assert_eq!(sample(&mut watch).value, Value::U64(0));
        a.set_value(&id(), Value::U64(u64::MAX)).unwrap();
        assert_eq!(
            a.set_value(&id(), Value::F32(1.0)),
            Err(Error::TypeMismatch(id()))
        );
        a.advance_us(1000).unwrap();
        a.sample_due();
        assert_eq!(sample(&mut watch).value, Value::U64(u64::MAX));
        assert_eq!(b.open().unwrap().read(&id()).unwrap().value, Value::U64(0));
        a.clear_override(&id()).unwrap();
        let reading = session.read(&id()).unwrap();
        assert_eq!((reading.time_us, reading.value), (1000, Value::U64(1000)));
    }

    #[test]
    fn skipped_deadlines_emit_one_gap_and_fractional_periods_do_not_drift() {
        let mut target = fixture(MockSignal::u64(id(), Unit::Count, |us| us));
        let mut watch = target.open().unwrap().watch(&id(), 3).unwrap();
        target.sample_due();
        sample(&mut watch);
        target.advance_us(333_332).unwrap();
        target.sample_due();
        assert!(watch.poll().unwrap().is_none());
        target.advance_us(1).unwrap();
        target.sample_due();
        assert_eq!(sample(&mut watch).sequence, 1);
        target.advance_us(1_000_001).unwrap();
        target.sample_due();
        assert_eq!(
            watch.poll().unwrap(),
            Some(WatchEvent::Gap {
                sequence: 2,
                time_us: 666_666,
                count: 2,
                reason: GapReason::LatePoll,
            })
        );
        let current = sample(&mut watch);
        assert_eq!((current.sequence, current.time_us), (4, 1_333_334));
        assert_eq!(watch.next_due_us(), Some(1_666_666));
    }

    #[test]
    fn a_source_gap_recovers_but_a_terminal_failure_ends_the_watch() {
        let mut target = fixture(MockSignal::try_f32(id(), Unit::Count, |us| match us {
            0 => Err(SourceError::Gap("no frame".into())),
            1000 => Ok(2.0),
            _ => Err(SourceError::Failed("sensor offline".into())),
        }));
        let session = target.open().unwrap();
        let mut watch = session.watch(&id(), 1000).unwrap();
        assert_eq!(session.read(&id()).unwrap_err().code(), "sample_gap");
        target.sample_due();
        assert!(matches!(
            watch.poll(),
            Ok(Some(WatchEvent::Gap {
                sequence: 0,
                count: 1,
                ..
            }))
        ));
        target.advance_us(1000).unwrap();
        target.sample_due();
        assert_eq!(sample(&mut watch).value, Value::F32(2.0));
        target.advance_us(1000).unwrap();
        target.sample_due();
        assert_eq!(watch.poll().unwrap_err().code(), "source_failed");
        assert!(watch.next_due_us().is_none());
        assert!(watch.poll().unwrap().is_none());
        assert_eq!(session.read(&id()).unwrap_err().code(), "source_failed");
    }

    #[test]
    fn disconnection_reaches_every_session_even_before_the_next_deadline() {
        let mut target = fixture(MockSignal::u64(id(), Unit::Count, |_| 0));
        let session = target.open().unwrap();
        let mut watch = target.open().unwrap().watch(&id(), 1).unwrap();
        target.sample_due();
        sample(&mut watch);
        target.disconnect();
        assert_eq!(target.open().unwrap_err().code(), "disconnected");
        assert_eq!(session.read(&id()).unwrap_err().code(), "disconnected");
        assert_eq!(watch.poll().unwrap_err().code(), "disconnected");
        assert!(watch.poll().unwrap().is_none());
    }

    #[test]
    fn roles_and_paths_never_grant_operations() {
        let target = fixture(
            MockSignal::u64(id(), Unit::Count, |_| panic!("unexpected access"))
                .with_roles([Role::Parameter, Role::Signal, Role::Signal])
                .with_path("display.level")
                .only(Operation::Read)
                .with_status(Operation::Read, Availability::Blocked("no_power".into())),
        );
        let session = target.open().unwrap();
        assert_eq!(
            session.capabilities().next().unwrap().roles,
            [Role::Parameter, Role::Signal]
        );
        assert_eq!(
            session
                .read(&"display.level".parse().unwrap())
                .unwrap_err()
                .code(),
            "unknown_capability"
        );
        let blocked = session.read(&id()).unwrap_err();
        assert_eq!(blocked.code(), "binding_unavailable");
        assert!(blocked.to_string().contains("no_power"));
        assert_eq!(
            session.watch(&id(), 10).unwrap_err().code(),
            "unsupported_operation"
        );
    }

    #[test]
    fn invalid_catalog_entries_never_replace_existing_sources() {
        let mut target = fixture(MockSignal::u64(id(), Unit::Count, |_| 17));
        let duplicate = MockSignal::f32(id(), Unit::Count, |_| 0.0);
        assert_eq!(
            target.add_signal(duplicate),
            Err(Error::DuplicateCapability(id()))
        );
        let invalid =
            MockSignal::u64("test.bad".parse().unwrap(), Unit::Count, |_| 0).with_path("a..b");
        assert_eq!(
            target.add_signal(invalid).unwrap_err().code(),
            "invalid_metadata"
        );
        let session = target.open().unwrap();
        assert_eq!(session.capabilities().count(), 1);
        assert_eq!(session.read(&id()).unwrap().value, Value::U64(17));
    }

    #[test]
    fn rate_and_clock_bounds_are_checked() {
        let mut target = fixture(MockSignal::u64(id(), Unit::Count, |us| us));
        let session = target.open().unwrap();
        for rate in [0, 1001, u32::MAX] {
            assert_eq!(
                session.watch(&id(), rate).unwrap_err(),
                Error::InvalidRate(rate)
            );
        }
        target.advance_us(u64::MAX).unwrap();
        assert_eq!(target.advance_us(1), Err(Error::TimeOverflow));
        let mut watch = session.watch(&id(), 1).unwrap();
        target.sample_due();
        assert_eq!(sample(&mut watch).time_us, u64::MAX);
        assert!(watch.next_due_us().is_none());
    }

    fn starts_and_live(target: &MockTarget) -> (u64, usize) {
        target.owner.session.shared.counts()
    }

    fn event(watch: &mut Watch) -> (u64, u64, u64, &'static str) {
        match watch.poll().unwrap().expect("missing event") {
            WatchEvent::Sample(s) => (s.sequence, s.time_us, 1, "sample"),
            WatchEvent::Gap {
                sequence,
                time_us,
                count,
                reason,
            } => (sequence, time_us, count, reason.code()),
        }
    }

    #[test]
    fn a_paused_reader_drains_retained_history_while_the_capture_loses_nothing() {
        for last_ms in [50, 60] {
            let mut target = fixture(MockSignal::try_u64(id(), Unit::Count, |us| match us {
                30_000 => Err(SourceError::Gap("no frame".into())),
                _ => Ok(us),
            }));
            target.owner.session.shared.set_history_capacity(3);
            let mut capture = target.open().unwrap().watch(&id(), 100).unwrap();
            target.sample_due();
            assert_eq!(event(&mut capture), (0, 0, 1, "sample"));
            target.advance_us(5_000).unwrap();
            let mut plot = target.open().unwrap().watch(&id(), 100).unwrap();
            assert_eq!(plot.next_due_us(), Some(10_000));
            target.sample_due();
            assert_eq!(plot.poll(), Ok(None));
            target.advance_us(5_000).unwrap();
            for ms in (10..=last_ms).step_by(10) {
                target.sample_due();
                let kind = if ms == 30 { "sample_gap" } else { "sample" };
                assert_eq!(event(&mut capture), (ms / 10, ms * 1000, 1, kind));
                assert_eq!(capture.poll(), Ok(None));
                if ms == 10 {
                    assert_eq!(event(&mut plot), (0, 10_000, 1, "sample"));
                }
                if ms < last_ms {
                    target.advance_us(10_000).unwrap();
                }
            }
            if last_ms == 50 {
                assert_eq!(event(&mut plot), (1, 20_000, 1, "buffer_overrun"));
                assert_eq!(event(&mut plot), (2, 30_000, 1, "sample_gap"));
            } else {
                assert_eq!(event(&mut plot), (1, 20_000, 2, "buffer_overrun"));
            }
            for ms in (40..=last_ms).step_by(10) {
                assert_eq!(event(&mut plot), (ms / 10 - 1, ms * 1000, 1, "sample"));
            }
            assert_eq!(plot.poll(), Ok(None));
        }
    }

    #[test]
    fn a_full_buffer_still_delivers_the_terminal_error_to_every_reader() {
        let mut target = fixture(MockSignal::u64(id(), Unit::Count, |us| us));
        target.owner.session.shared.set_history_capacity(2);
        let session = target.open().unwrap();
        let mut a = session.watch(&id(), 1000).unwrap();
        let mut b = session.watch(&id(), 1000).unwrap();
        for _ in 0..4 {
            target.sample_due();
            target.advance_us(1000).unwrap();
        }
        target.disconnect();
        assert_eq!(target.next_due_us(), None);
        for watch in [&mut a, &mut b] {
            assert_eq!(event(watch), (0, 0, 2, "buffer_overrun"));
            assert_eq!(event(watch), (2, 2000, 1, "sample"));
            assert_eq!(event(watch), (3, 3000, 1, "sample"));
            assert_eq!(watch.poll().unwrap_err().code(), "disconnected");
            assert_eq!(watch.poll(), Ok(None));
            assert_eq!(watch.next_due_us(), None);
        }
    }

    #[test]
    fn compatible_watches_share_one_source_until_the_last_detaches() {
        for capture_first in [false, true] {
            let mut target = fixture(MockSignal::u64(id(), Unit::Count, |us| us));
            let session = target.open().unwrap();
            assert!(session.watch(&id(), 0).is_err());
            assert!(
                session
                    .watch_selected(&id(), &[Selector::Index(0)], 10)
                    .is_err()
            );
            assert_eq!(starts_and_live(&target), (0, 0));
            let capture = session.watch(&id(), 10).unwrap();
            let plot = target.open().unwrap().watch(&id(), 10).unwrap();
            assert_eq!(starts_and_live(&target), (1, 1));
            let (first, mut last) = if capture_first {
                (capture, plot)
            } else {
                (plot, capture)
            };
            drop(session);
            drop(first);
            target.sample_due();
            assert_eq!(event(&mut last), (0, 0, 1, "sample"));
            assert_eq!(starts_and_live(&target), (1, 1));
            let other_rate = target.open().unwrap().watch(&id(), 5).unwrap();
            assert_eq!(starts_and_live(&target), (2, 2));
            drop(last);
            assert_eq!(starts_and_live(&target), (2, 1));
            drop(other_rate);
            assert_eq!(starts_and_live(&target), (2, 0));
            assert_eq!(target.owner.session.shared.registry_len(), 0);
            assert_eq!(target.next_due_us(), None);
        }
    }

    #[test]
    fn a_result_acquired_for_a_detached_watch_never_reaches_its_replacement() {
        let slot: Arc<Mutex<Option<Watch>>> = Arc::default();
        let replacement = Arc::clone(&slot);
        let handle = Arc::new(OnceLock::<Session>::new());
        let opener = Arc::clone(&handle);
        let calls = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&calls);
        let mut target = fixture(MockSignal::u64(id(), Unit::Count, move |us| {
            if count.fetch_add(1, Ordering::Relaxed) == 0 {
                drop(replacement.lock().unwrap().take());
                let watch = opener.get().unwrap().watch(&id(), 10).unwrap();
                *replacement.lock().unwrap() = Some(watch);
            }
            us
        }));
        let session = target.open().unwrap();
        *slot.lock().unwrap() = Some(session.watch(&id(), 10).unwrap());
        assert!(handle.set(session).is_ok());

        target.sample_due();
        let mut watch = slot.lock().unwrap().take().unwrap();
        assert_eq!(watch.poll(), Ok(None));
        assert_eq!(starts_and_live(&target), (2, 1));
        // The replacement starts its own schedule at the same instant.
        assert_eq!(target.next_due_us(), Some(0));
        target.sample_due();
        assert_eq!(event(&mut watch), (0, 0, 1, "sample"));
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }
}
