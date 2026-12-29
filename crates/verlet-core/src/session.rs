use std::sync::Arc;
use web_time::Duration;

#[cfg(test)]
mod checked_tests;

use crate::diagnostic::{Diagnostic, DiagnosticJournal};
use crate::journal::{CheckedEvidence, Observed, WriteJournal, WriteObservation};
use crate::owner::{Attachment, Sent, Shared, SubscriptionId};
use crate::provider::RouteId;
use crate::stm32::Associations;
use crate::subscription::{HistoryEntry, Record, Timing};
use crate::{
    Acquisition, Availability, Binding, Capability, CapabilityId, ClockSource, Descriptor, Error,
    GapReason, Operation, Selector, Signature, Source, Target, Value, WatchOptions,
};

/// Upper bound on requested subscription rates, independent of transport throughput.
pub const MAX_RATE_HZ: u32 = 1_000;

/// A fresh parameter value bound to its original session and capability.
///
/// Keep this snapshot while editing and pass it to [Session::write_parameter_if].
/// It holds catalog metadata only and cannot keep a probe open.
#[derive(Debug, Clone)]
pub struct ParameterSnapshot {
    entry: Arc<Entry>,
    observed: Observed,
    #[cfg(feature = "probe-rs")]
    generation: u64,
    #[cfg(feature = "probe-rs")]
    pub(crate) evidence: Option<(crate::probe::FirmwareIdentity, u32)>,
}

impl ParameterSnapshot {
    /// The exact observed value, before any display conversion.
    pub fn value(&self) -> &Value {
        &self.observed.value
    }

    /// The slot revision for a boot-checked SDK parameter.
    pub fn revision(&self) -> Option<u32> {
        #[cfg(feature = "probe-rs")]
        if let Some((_, revision)) = self.evidence {
            return Some(revision);
        }
        None
    }

    /// The firmware evidence checked on both sides of the slot read.
    #[cfg(feature = "probe-rs")]
    pub fn firmware_identity(&self) -> Option<crate::probe::FirmwareIdentity> {
        self.evidence.map(|(identity, _)| identity)
    }
}

/// Evidence from a checked replacement. Only `Applied` dispatched a write.
#[derive(Debug, Clone, PartialEq)]
pub enum CheckedWrite {
    /// A fresh read disagreed with the baseline.
    Conflict(Value),
    /// Both the baseline and replacement already match.
    Unchanged,
    /// The handler confirmed application. Verification can independently fail.
    Applied { readback: Result<Value, Error> },
}

#[derive(Debug)]
pub(crate) struct Entry {
    pub capability: Capability,
    pub bindings: Vec<Binding>,
    /// Plans are appended as one contiguous block in binding order.
    pub first_route: RouteId,
}

impl Entry {
    pub fn route(&self, binding: &Binding) -> RouteId {
        let offset = self
            .bindings
            .iter()
            .position(|b| b.operation == binding.operation && b.id == binding.id)
            .expect("resolved binding belongs to this entry");
        RouteId(self.first_route.0 + offset)
    }

    pub fn output(&self, operation: Operation) -> Result<&Descriptor, Error> {
        self.capability
            .signature(operation)
            .and_then(Signature::output)
            .ok_or(Error::InvalidMetadata("missing output descriptor"))
    }
}

/// A client handle with an immutable catalog snapshot and a shared connection.
#[derive(Debug, Clone)]
pub struct Session {
    pub(crate) target: Target,
    pub(crate) entries: Arc<Vec<Arc<Entry>>>,
    pub(crate) shared: Shared,
    /// Stated by a mock. A probe session keeps its own.
    pub(crate) mock_chip: Option<Arc<(String, Associations)>>,
    #[cfg(all(feature = "mock", feature = "probe-rs"))]
    pub(crate) mock_board: Option<Arc<crate::probe::live::MockSession>>,
    #[cfg(feature = "probe-rs")]
    pub(crate) probe: Option<Arc<crate::probe::ProbeCatalog>>,
    #[cfg(feature = "link")]
    pub(crate) link: Option<Arc<crate::link::Report>>,
    #[cfg(feature = "serial")]
    pub(crate) serial_console: Option<Arc<crate::link::serial::Console>>,
}

impl Session {
    /// The shared attachment ID, or `None` for an unmanaged target.
    pub fn id(&self) -> Option<crate::SessionId> {
        self.shared.id()
    }

    /// Returns the target this session has open.
    pub fn target(&self) -> &Target {
        &self.target
    }

    /// The exact chip this probe session was opened for, or the chip that a
    /// mock stands for. `None` for other sessions.
    pub fn chip(&self) -> Option<&str> {
        #[cfg(feature = "probe-rs")]
        if let Some(probe) = &self.probe {
            return Some(&probe.chip);
        }
        Some(&self.mock_chip.as_ref()?.0)
    }

    /// STM32 peripherals declared by the image behind this probe session or by
    /// a mock, checked against this catalog. `None` whenever
    /// [`chip`](Self::chip) is.
    pub fn stm32(&self) -> Option<&Associations> {
        #[cfg(feature = "probe-rs")]
        if let Some(probe) = &self.probe {
            return Some(&probe.stm32);
        }
        Some(&self.mock_chip.as_ref()?.1)
    }

    /// Lists the catalog as it was when this session opened.
    pub fn capabilities(&self) -> impl Iterator<Item = &Capability> {
        self.entries.iter().map(|entry| &entry.capability)
    }

    pub(crate) fn entry(&self, id: &CapabilityId) -> Result<&Arc<Entry>, Error> {
        self.entries
            .iter()
            .find(|entry| entry.capability.id == *id)
            .ok_or_else(|| Error::UnknownCapability(id.clone()))
    }

    /// Lists runtime declarations with their live bindings, without sampling.
    pub fn discovery(&self) -> impl Iterator<Item = (&Capability, &[Binding])> {
        self.entries
            .iter()
            .map(|entry| (&entry.capability, entry.bindings.as_slice()))
    }

    /// Live bindings for the advertised operations of a capability.
    pub fn bindings(&self, id: &CapabilityId) -> &[Binding] {
        self.entry(id)
            .map_or(&[], |entry| entry.bindings.as_slice())
    }

    fn resolve(
        &self,
        id: &CapabilityId,
        operation: Operation,
    ) -> Result<(&Arc<Entry>, &Binding), Error> {
        let entry = self.entry(id)?;
        let binding = entry
            .bindings
            .iter()
            .find(|b| b.operation == operation)
            .ok_or_else(|| Error::UnsupportedOperation(id.clone(), operation))?;
        if binding.status != Availability::Available {
            return Err(Error::Unavailable(
                id.clone(),
                operation,
                binding.status.clone(),
            ));
        }
        Ok((entry, binding))
    }

    /// Reads one observation on the binding's clock.
    ///
    /// # Errors
    ///
    /// Returns lookup, binding and source errors, including missing observations.
    /// A managed probe rejects excess pending reads with [`Error::QueueFull`].
    pub fn read(&self, id: &CapabilityId) -> Result<Reading<'_>, Error> {
        self.read_selected(id, &[])
    }

    /// Read independent values in caller order. A managed probe may group
    /// direct RAM words and reuse a word for repeated IDs or byte lanes.
    /// Values in one transfer share a host timestamp, without atomicity.
    /// Call [`Self::read`] separately when acquisition order matters.
    ///
    /// # Errors
    /// Checks every read binding before sampling. Returns the first failure
    /// without a partial result. Earlier transfers may have completed.
    pub fn read_many(&self, ids: &[CapabilityId]) -> Result<Vec<Reading<'_>>, Error> {
        let entries = ids
            .iter()
            .map(|id| self.resolve(id, Operation::Read))
            .collect::<Result<Vec<_>, _>>()?;
        let mut readings = Vec::with_capacity(entries.len());
        #[cfg(feature = "probe-rs")]
        let limit = crate::probe::MAX_SCATTER_WORDS;
        #[cfg(not(feature = "probe-rs"))]
        let limit = 1;
        for group in entries.chunks(limit) {
            #[cfg(feature = "probe-rs")]
            if group.len() > 1
                && let Some(result) = self.shared.read_batch(group)
            {
                for (&(entry, binding), (time_us, value)) in group.iter().zip(result?) {
                    readings.push(Reading {
                        capability: &entry.capability,
                        source: binding.source,
                        binding,
                        clock: ClockSource::Host,
                        time_us,
                        descriptor: entry.output(Operation::Read)?,
                        selection: Vec::new(),
                        value: (*value).clone(),
                    });
                }
                continue;
            }
            for &(entry, _) in group {
                readings.push(self.read(&entry.capability.id)?);
            }
        }
        Ok(readings)
    }

    /// Reads part of an operation result, sharing the original observation.
    ///
    /// # Errors
    /// Rejects invalid paths before sampling. Short bounded arrays are checked on arrival.
    pub fn read_selected(
        &self,
        id: &CapabilityId,
        path: &[Selector],
    ) -> Result<Reading<'_>, Error> {
        self.read_path(id, path, false)
    }

    /// Read the entire value, bypassing previously cached observations.
    ///
    /// # Errors
    /// Returns the same access and observation errors as [Self::read].
    pub fn read_fresh(&self, id: &CapabilityId) -> Result<Reading<'_>, Error> {
        self.read_path(id, &[], true)
    }

    /// Capture a fresh baseline for a checked edit.
    ///
    /// Boot-checked SDK slots also require an idle mailbox and consistent
    /// firmware evidence. Other routes carry the same value as [Self::read_fresh].
    ///
    /// # Errors
    /// Returns lookup, binding and source errors, including stale firmware evidence.
    pub fn read_parameter(&self, id: &CapabilityId) -> Result<ParameterSnapshot, Error> {
        let (entry, _) = self.resolve(id, Operation::Read)?;
        #[cfg(feature = "probe-rs")]
        let generation = self.shared.probe_generation()?;
        #[cfg(feature = "probe-rs")]
        if let Some(write) = entry
            .bindings
            .iter()
            .find(|b| b.operation == Operation::Write)
            && let crate::provider::Plan::ParameterWrite(port) =
                self.shared.plan(entry.route(write))?
            && port.identity.is_some()
        {
            let firmware = self.firmware_identity().ok_or(Error::IdentityUnavailable)?;
            let (observed, revision) = self.shared.read_parameter(port, firmware)?;
            return Ok(ParameterSnapshot {
                entry: Arc::clone(entry),
                observed,
                generation,
                evidence: Some((firmware, revision)),
            });
        }
        let reading = self.read_fresh(id)?;
        Ok(ParameterSnapshot {
            entry: Arc::clone(entry),
            observed: Observed {
                clock: reading.clock,
                time_us: reading.time_us,
                value: reading.value,
            },
            #[cfg(feature = "probe-rs")]
            generation,
            #[cfg(feature = "probe-rs")]
            evidence: None,
        })
    }

    fn read_path(
        &self,
        id: &CapabilityId,
        path: &[Selector],
        fresh: bool,
    ) -> Result<Reading<'_>, Error> {
        let (entry, binding) = self.resolve(id, Operation::Read)?;
        let descriptor = entry.output(Operation::Read)?.select(path)?;
        let (clock, time_us, value) = self.shared.read(entry, entry.route(binding), fresh)?;
        Ok(Reading {
            capability: &entry.capability,
            source: binding.source,
            binding,
            clock,
            time_us,
            descriptor,
            selection: path.to_vec(),
            value: value.select(path)?.clone(),
        })
    }

    /// Opens an independent reader at the current target time.
    ///
    /// Watches on the same capability, binding and rate share one subscription.
    /// New readers join at the next eligible poll or incoming frame, with sequence
    /// zero. Dropping a watch detaches that reader only.
    ///
    /// # Errors
    ///
    /// Fails if the target is disconnected, the operation is unavailable or the rate is invalid.
    pub fn watch(&self, id: &CapabilityId, rate_hz: u32) -> Result<Watch, Error> {
        self.watch_selected(id, &[], rate_hz)
    }

    /// Starts a subscription to a selected field or array element.
    ///
    /// # Errors
    /// Rejects an invalid selection, operation or subscription rate.
    pub fn watch_selected(
        &self,
        id: &CapabilityId,
        path: &[Selector],
        rate_hz: u32,
    ) -> Result<Watch, Error> {
        self.watch_with(id, path, WatchOptions::new(rate_hz))
    }

    /// Resolves the requirements once. The watch stays on that binding until it ends.
    ///
    /// # Errors
    /// Fails before attachment for an invalid selection, unavailable route, unsupported
    /// clock or rate, or a disconnected target.
    pub fn watch_with(
        &self,
        id: &CapabilityId,
        path: &[Selector],
        options: WatchOptions,
    ) -> Result<Watch, Error> {
        let entry = self.entry(id)?;
        let binding = options.resolve(id, &entry.bindings)?;
        let descriptor = entry.output(Operation::Subscribe)?.select(path)?.clone();
        let Attachment {
            subscription,
            timing,
            first_slot,
        } = self.shared.attach(entry, binding, options.rate_hz)?;
        Ok(Watch {
            entry: Arc::clone(entry),
            selection: path.to_vec(),
            descriptor,
            binding: binding.clone(),
            rate_hz: options.rate_hz,
            shared: self.shared.clone(),
            subscription,
            timing,
            first_slot,
            cursor: first_slot,
            last_observation_us: 0,
            state: WatchState::Open,
        })
    }
    /// Dispatches a complete replacement through an exposed write binding.
    ///
    /// # Errors
    /// Access and input errors occur before dispatch. [`Error::Call`] preserves
    /// the handler's rejection or uncertainty about the write's outcome.
    pub fn write(&self, id: &CapabilityId, value: Value) -> Result<(), Error> {
        let (route, binding, input) = self.write_route(id, &value)?;
        if binding.source == Source::Memory {
            return Err(Error::InvalidMetadata(
                "memory writes require write_checked",
            ));
        }
        let guard = self.shared.reserve_write(id)?;
        let mut sent = self.shared.write(&guard, route, value, None)?;
        self.publish(&mut sent, id, binding, input, || None);
        sent.result(&guard)
    }

    /// Opens a reader of the writes this session dispatches from now on.
    ///
    /// All handles of the session share one bounded journal. See [`WriteJournal`].
    pub fn write_journal(&self) -> WriteJournal {
        WriteJournal::open(self.shared.clone())
    }

    /// The session clock that schedules polls and stamps writes, in
    /// microseconds. `None` once the session has closed.
    pub fn now_us(&self) -> Option<u64> {
        self.shared.now()
    }

    /// Hands one explicit capture to every open [`DiagnosticJournal`], such as
    /// that of a recorder. Without a reader the session keeps nothing.
    ///
    /// Call this from the operation that read the target, once per request.
    /// Publishing never touches the target.
    ///
    /// # Errors
    /// Rejects a capture that [`Diagnostic::check`] rejects.
    pub fn publish_diagnostic(&self, diagnostic: Diagnostic) -> Result<(), Error> {
        diagnostic.check()?;
        self.shared.diagnostics(|d| d.publish(diagnostic));
        Ok(())
    }

    /// Opens a reader of the captures this session publishes from now on.
    pub fn diagnostics(&self) -> DiagnosticJournal {
        DiagnosticJournal::open(self.shared.clone())
    }

    /// Journals a dispatched write if a reader was attached when it left.
    fn publish(
        &self,
        sent: &mut Sent,
        id: &CapabilityId,
        binding: &Binding,
        input: &Descriptor,
        checked: impl FnOnce() -> Option<CheckedEvidence>,
    ) {
        let Some((ticket, value)) = sent.journal.take() else {
            return;
        };
        let write = WriteObservation {
            id: id.clone(),
            binding: binding.id.clone(),
            descriptor: input.clone(),
            value,
            dispatched_us: sent.dispatched_us,
            received_us: sent.received_us,
            reply: sent.reply.clone(),
            checked: checked(),
        };
        self.shared.journal(|j| j.publish(ticket, write));
    }

    fn write_route(
        &self,
        id: &CapabilityId,
        value: &Value,
    ) -> Result<(RouteId, &Binding, &Descriptor), Error> {
        let (entry, binding) = self.resolve(id, Operation::Write)?;
        self.shared.check_open()?;
        let Some(Signature::Write(input)) = entry.capability.signature(Operation::Write) else {
            return Err(Error::UnsupportedOperation(id.clone(), Operation::Write));
        };
        if !input.accepts_input(value)
            || (binding.source == Source::Memory
                && matches!(value, Value::F32(v) if !v.is_finite()))
        {
            return Err(Error::TypeMismatch(id.clone()));
        }
        Ok((entry.route(binding), binding, input))
    }

    /// Replace an entire value only if the fresh observation still matches.
    /// Serializes cooperating session writers. The target itself can still
    /// change between the read and dispatch.
    ///
    /// # Errors
    /// Returns preflight failures or [Error::Call] after a failed dispatch.
    pub fn write_checked(
        &self,
        id: &CapabilityId,
        expected: &Value,
        value: Value,
    ) -> Result<CheckedWrite, Error> {
        self.write_checked_if(id, expected, value, || true)
    }

    /// Like [Self::write_checked], with one last cancellation check before dispatch.
    ///
    /// # Errors
    /// Also returns [Error::WriteCancelled] if the caller revoked authorization.
    pub fn write_checked_if(
        &self,
        id: &CapabilityId,
        expected: &Value,
        value: Value,
        authorized: impl FnOnce() -> bool,
    ) -> Result<CheckedWrite, Error> {
        self.replace_if(id, expected, None, value, authorized)
    }

    /// Apply an edit only if the original session, value and slot evidence still match.
    ///
    /// # Errors
    /// As [Self::write_checked_if]. A different session or invalidated firmware
    /// generation cancels the edit before dispatch.
    pub fn write_parameter_if(
        &self,
        baseline: &ParameterSnapshot,
        value: Value,
        authorized: impl FnOnce() -> bool,
    ) -> Result<CheckedWrite, Error> {
        let id = &baseline.entry.capability.id;
        if !Arc::ptr_eq(self.entry(id)?, &baseline.entry) {
            return Err(Error::WriteCancelled(id.clone()));
        }
        self.replace_if(id, baseline.value(), Some(baseline), value, authorized)
    }

    fn replace_if(
        &self,
        id: &CapabilityId,
        expected: &Value,
        baseline: Option<&ParameterSnapshot>,
        value: Value,
        authorized: impl FnOnce() -> bool,
    ) -> Result<CheckedWrite, Error> {
        let (route, binding, input) = self.write_route(id, &value)?;
        let (entry, _) = self.resolve(id, Operation::Read)?;
        let read = entry.output(Operation::Read)?;
        if !read.compatible_with(input) || !read.accepts(expected) {
            return Err(Error::TypeMismatch(id.clone()));
        }
        let guard = self.shared.reserve_write(id)?;
        let before = self.read_parameter(id)?;
        #[cfg(feature = "probe-rs")]
        if guard.generation != before.generation
            || baseline.is_some_and(|old| old.generation != before.generation)
            || before.firmware_identity().is_some_and(|f| f.boot_id == 0)
            || baseline.is_some_and(|old| old.firmware_identity() != before.firmware_identity())
        {
            return Err(Error::WriteCancelled(id.clone()));
        }
        if !before.value().identical(expected)
            || baseline.is_some_and(|old| old.revision() != before.revision())
        {
            return Ok(CheckedWrite::Conflict(before.observed.value));
        }
        if before.value().identical(&value) {
            return Ok(CheckedWrite::Unchanged);
        }
        if !authorized() {
            return Err(Error::WriteCancelled(id.clone()));
        }
        let mut sent = self.shared.write(&guard, route, value, Some(&before))?;
        // The journal reuses these two reads. It never adds one.
        let readback = sent.reply.is_ok().then(|| {
            let after = self.read_parameter(id)?;
            #[cfg(feature = "probe-rs")]
            if after.generation != before.generation
                || after.evidence
                    != before
                        .evidence
                        .map(|(firmware, revision)| (firmware, revision.wrapping_add(1)))
            {
                return Err(Error::Source(crate::SourceError::Gap(
                    "SDK parameter changed before readback".into(),
                )));
            }
            Ok(after.observed)
        });
        self.publish(&mut sent, id, binding, input, || {
            Some(CheckedEvidence {
                descriptor: read.clone(),
                before: before.observed,
                readback: readback.clone(),
            })
        });
        // Publish an explicit stale-boot rejection before retiring all readers.
        #[cfg(feature = "probe-rs")]
        if self
            .firmware_status()
            .is_some_and(|status| status.health == crate::probe::Health::Restarted)
        {
            self.shared.disconnect();
        }
        sent.result(&guard)?;
        Ok(CheckedWrite::Applied {
            readback: readback
                .expect("an acknowledged write is read back")
                .map(|r| r.value),
        })
    }

    /// Calls a declared and exposed procedure exactly once.
    ///
    /// # Errors
    /// Access and input errors occur before dispatch. [`Error::Call`] and
    /// [`Error::InvalidResult`] occur after dispatch. Never retry automatically.
    pub fn invoke(&self, id: &CapabilityId, value: Value) -> Result<Value, Error> {
        let (entry, binding) = self.resolve(id, Operation::Invoke)?;
        self.shared.check_open()?;
        let Some(Signature::Invoke { input, output }) =
            entry.capability.signature(Operation::Invoke)
        else {
            return Err(Error::UnsupportedOperation(id.clone(), Operation::Invoke));
        };
        if !input.accepts_input(&value) {
            return Err(Error::TypeMismatch(id.clone()));
        }
        let result = self.shared.invoke(id, entry.route(binding), value)?;
        if !output.accepts(&result) {
            return Err(Error::InvalidResult(id.clone(), Operation::Invoke));
        }
        Ok(result)
    }
}

/// A single read with its binding and observation time.
#[derive(Debug, PartialEq)]
pub struct Reading<'a> {
    /// Descriptor used to decode the observation.
    pub capability: &'a Capability,
    /// Type and metadata of the selected value.
    pub descriptor: &'a Descriptor,
    /// Path within the capability result.
    pub selection: Vec<Selector>,
    /// Route selected for this read.
    pub binding: &'a Binding,
    /// Source that supplied the observation.
    pub source: Source,
    /// Clock domain of this observation.
    pub clock: ClockSource,
    /// Observation time in microseconds.
    pub time_us: u64,
    /// Value at this time.
    pub value: Value,
}

/// One observation on a subscription.
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    /// Position in this watch, starting at zero.
    pub sequence: u64,
    /// Time in microseconds on the clock reported by [`Watch::clock_source`].
    pub time_us: u64,
    /// Decoded value.
    pub value: Value,
}

/// A delivered sample or a range of missing observations.
#[derive(Debug, Clone, PartialEq)]
pub enum WatchEvent {
    /// The source supplied a value.
    Sample(Sample),
    /// The watch continues after missing one or more observations.
    Gap {
        /// First missing sequence number.
        sequence: u64,
        /// First missing timestamp, bounded below by the preceding observation
        /// for polls that completed after the next deadline.
        time_us: u64,
        /// Number of missing observations.
        count: u64,
        /// Reason for the loss.
        reason: GapReason,
    },
}

impl WatchEvent {
    /// Source time of the sample or the first missing observation, in microseconds.
    pub fn time_us(&self) -> u64 {
        match self {
            Self::Sample(sample) => sample.time_us,
            Self::Gap { time_us, .. } => *time_us,
        }
    }

    /// Project a recorded observation using the same rules as a live watch.
    ///
    /// A missing array element becomes a one-sample gap at the parent timestamp.
    /// Existing gaps pass through unchanged, without checking the path.
    ///
    /// # Errors
    /// Returns [`Error::InvalidSelection`] for a missing field or incompatible step.
    pub fn select(&self, path: &[Selector]) -> Result<Self, Error> {
        match self {
            Self::Sample(sample) => {
                Self::project(sample.sequence, sample.time_us, &sample.value, path)
            }
            Self::Gap { .. } => Ok(self.clone()),
        }
    }

    fn project(
        sequence: u64,
        time_us: u64,
        parent: &Value,
        path: &[Selector],
    ) -> Result<Self, Error> {
        match parent.select(path) {
            Ok(value) => Ok(Self::Sample(Sample {
                sequence,
                time_us,
                value: value.clone(),
            })),
            Err(Error::ElementAbsent { index, len }) => Ok(Self::Gap {
                sequence,
                time_us,
                count: 1,
                reason: GapReason::ElementAbsent { index, len },
            }),
            Err(error) => Err(error),
        }
    }
}

/// Result of waiting on one watch cursor.
#[derive(Debug, Clone, PartialEq)]
pub enum Receive {
    /// The next sample or gap.
    Event(WatchEvent),
    /// No event arrived in time. The cursor is unchanged.
    TimedOut,
    /// The schedule ended or the terminal error was already delivered.
    Closed,
}

/// One reader of a shared subscription, with its own selection and sequence.
///
/// Polling and incoming frames fill the same kind of bounded buffer.
/// A watch that falls behind it loses the oldest observations without delaying
/// the source or other readers.
#[derive(Debug)]
pub struct Watch {
    entry: Arc<Entry>,
    selection: Vec<Selector>,
    descriptor: Descriptor,
    binding: Binding,
    rate_hz: u32,
    pub(crate) shared: Shared,
    pub(crate) subscription: SubscriptionId,
    timing: Timing,
    first_slot: u64,
    cursor: u64,
    last_observation_us: u64,
    state: WatchState,
}

#[derive(Debug)]
enum WatchState {
    Open,
    Draining(u64),
    Closed,
}

impl Watch {
    /// Descriptor for the selected capability.
    pub fn capability(&self) -> &Capability {
        &self.entry.capability
    }

    /// Type and metadata of the selected sample.
    pub fn descriptor(&self) -> &Descriptor {
        &self.descriptor
    }

    /// Path within the capability sample.
    pub fn selection(&self) -> &[Selector] {
        &self.selection
    }

    /// Provider supplying the selected binding.
    pub fn source(&self) -> Source {
        self.binding.source
    }

    /// Binding selected for the lifetime of this watch.
    pub fn binding(&self) -> &Binding {
        &self.binding
    }

    /// Rate requested for this subscription, in hertz.
    pub fn rate_hz(&self) -> u32 {
        self.rate_hz
    }

    /// Clock used by samples and gaps on this watch.
    pub fn clock_source(&self) -> ClockSource {
        self.binding
            .subscription
            .expect("validated subscribe binding")
            .clock
    }

    /// Whether a driver polls the source or receives incoming frames.
    pub fn acquisition(&self) -> Acquisition {
        self.binding
            .subscription
            .expect("validated subscribe binding")
            .acquisition
    }

    /// Scheduled deadline of the next unread position on the watch's clock, in microseconds.
    ///
    /// A slow read can finish after this deadline. Inspect it before polling
    /// to recover the original start of a skipped range. Streams and
    /// completed watches have no deadline. Use
    /// [`MockTarget::next_due_us`](crate::MockTarget::next_due_us) to schedule acquisition.
    pub fn next_due_us(&self) -> Option<u64> {
        if self.finished() {
            return None;
        }
        self.timing.deadline(self.cursor)
    }

    /// End this reader after the observations already published. Other readers
    /// continue sampling. A pending source failure still follows its history.
    /// Calling this again cannot extend the cutoff.
    pub fn stop_after_pending(&mut self) {
        if matches!(self.state, WatchState::Open)
            && let Some(end) = self.shared.published_end(self.subscription)
        {
            self.state = WatchState::Draining(end);
        }
    }

    fn finished(&self) -> bool {
        match self.state {
            WatchState::Open => false,
            WatchState::Draining(end) => self.cursor >= end,
            WatchState::Closed => true,
        }
    }

    /// Takes the next buffered event without sampling, sleeping or advancing time.
    ///
    /// Returns `None` when caught up or after termination. A gap covers only the
    /// part of a missing range that this watch has not read.
    ///
    /// # Errors
    ///
    /// A disconnection or terminal source failure ends the watch. The error arrives
    /// once, after all buffered events.
    pub fn poll(&mut self) -> Result<Option<WatchEvent>, Error> {
        match self.recv_timeout(Duration::ZERO)? {
            Receive::Event(event) => Ok(Some(event)),
            Receive::TimedOut | Receive::Closed => Ok(None),
        }
    }

    /// Wait for the next event using the same cursor as [`Self::poll`].
    ///
    /// Waiting never drives the target. A zero timeout checks buffered events
    /// immediately. Timeouts use the host clock even for a manual mock.
    ///
    /// # Errors
    /// After earlier events drain, a terminal error is returned once.
    /// Subsequent calls return [`Receive::Closed`] without waiting.
    pub fn recv_timeout(&mut self, timeout: Duration) -> Result<Receive, Error> {
        if self.finished() {
            return Ok(Receive::Closed);
        }
        let result = self.next_event(timeout);
        if matches!(result, Err(_) | Ok(Receive::Closed)) {
            self.state = WatchState::Closed;
        }
        result
    }

    fn next_event(&mut self, timeout: Duration) -> Result<Receive, Error> {
        // A claimed last slot is still readable until this cursor passes it.
        if matches!(self.timing, Timing::Poll(_)) && self.timing.deadline(self.cursor).is_none() {
            return Ok(Receive::Closed);
        }
        let Some(HistoryEntry {
            mut slots,
            record,
            timing,
        }) = self
            .shared
            .read_history(self.subscription, self.cursor, &mut self.timing, timeout)?
        else {
            return Ok(Receive::TimedOut);
        };
        // An overrun while draining can span slots published after Stop.
        if let WatchState::Draining(end) = self.state {
            slots.end = slots.end.min(end);
        }
        self.cursor = slots.end;
        let sequence = slots.start - self.first_slot;
        let reason = match record {
            Record::Gap(reason) => reason,
            Record::Observed { time_us, value } => {
                self.last_observation_us = time_us;
                return WatchEvent::project(sequence, time_us, &value, &self.selection)
                    .map(Receive::Event);
            }
        };
        let time_us = timing.time_us(slots.start).ok_or(Error::TimeOverflow)?;
        // A blocking read may span later deadlines. Keep those slots and
        // counts, but never send this reader back before its last sample.
        let time_us = match timing {
            Timing::Poll(_) => time_us.max(self.last_observation_us),
            Timing::Stream(_) => time_us,
        };
        Ok(Receive::Event(WatchEvent::Gap {
            sequence,
            time_us,
            count: slots.end - slots.start,
            reason,
        }))
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.shared.detach(self.subscription);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        CallError, Field, Length, Limits, MockHandlers, MockSignal, MockTarget, Role, ScalarType,
        SourceError, Unit,
    };
    use std::sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    fn board() -> MockTarget {
        MockTarget::new("bench".parse().unwrap())
    }

    fn sample(watch: &mut Watch) -> Sample {
        let Some(WatchEvent::Sample(sample)) = watch.poll().unwrap() else {
            panic!("missing sample")
        };
        sample
    }

    #[test]
    fn replay_selection_keeps_exact_values_and_loss_boundaries() {
        let event = WatchEvent::Sample(Sample {
            sequence: 17,
            time_us: 91,
            value: Value::Array(vec![Value::U64(u64::MAX)]),
        });
        assert_eq!(event.select(&[]).unwrap(), event);
        assert_eq!(
            event.select(&[Selector::Index(0)]).unwrap(),
            WatchEvent::Sample(Sample {
                sequence: 17,
                time_us: 91,
                value: Value::U64(u64::MAX),
            })
        );
        let absent = event.select(&[Selector::Index(1)]).unwrap();
        assert_eq!(
            absent,
            WatchEvent::Gap {
                sequence: 17,
                time_us: 91,
                count: 1,
                reason: GapReason::ElementAbsent { index: 1, len: 1 },
            }
        );
        assert_eq!(absent.time_us(), event.time_us());
        let field = Selector::Field("speed".into());
        assert_eq!(
            event.select(std::slice::from_ref(&field)),
            Err(Error::InvalidSelection(field.clone()))
        );
        let gap = WatchEvent::Gap {
            sequence: 18,
            time_us: 105,
            count: 9,
            reason: GapReason::BufferOverrun,
        };
        assert_eq!(gap.select(&[field]).unwrap(), gap);
    }

    #[test]
    fn selection_shares_the_parent_snapshot_and_keeps_the_original_identity() {
        let mut target = board();
        let id: CapabilityId = "motor.state".parse().unwrap();
        let alias: CapabilityId = "motor.state.speed".parse().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let state = Descriptor::record(
            "MotorState",
            vec![
                Field::new(
                    "speed",
                    Descriptor::scalar(ScalarType::F32).with_unit(Unit::RadiansPerSecond),
                ),
                Field::new(
                    "ticks",
                    Descriptor::scalar(ScalarType::U64).with_unit(Unit::Count),
                ),
            ],
        );
        target
            .add_signal(MockSignal::structured(id.clone(), state, move |time| {
                counter.fetch_add(1, Ordering::Relaxed);
                if time > 0 {
                    return Err(SourceError::Gap("no_frame".into()));
                }
                Ok(Value::Record(
                    [
                        ("speed".into(), Value::F32(2.5)),
                        ("ticks".into(), Value::U64(u64::MAX)),
                    ]
                    .into(),
                ))
            }))
            .unwrap();
        target
            .add_signal(MockSignal::u64(alias.clone(), Unit::Count, |_| 42))
            .unwrap();
        let session = target.open().unwrap();
        let speed = [Selector::Field("speed".into())];
        let ticks = [Selector::Field("ticks".into())];
        assert!(
            session
                .read_selected(&id, &[Selector::Field("unknown".into())])
                .is_err()
        );
        assert!(
            session
                .watch_selected(&id, &[Selector::Index(0)], 10)
                .is_err()
        );
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        let mut a = session.watch_selected(&id, &speed, 10).unwrap();
        let mut b = target
            .open()
            .unwrap()
            .watch_selected(&id, &ticks, 10)
            .unwrap();
        let mut whole = session.watch(&id, 10).unwrap();
        assert_eq!(a.descriptor().unit, Some(Unit::RadiansPerSecond));
        assert_eq!(b.descriptor().unit, Some(Unit::Count));
        target.sample_due();
        let record = sample(&mut whole);
        let selected = sample(&mut a);
        assert_eq!(selected.time_us, record.time_us);
        assert_eq!(&selected.value, record.value.select(&speed).unwrap());
        assert_eq!(sample(&mut b).value, Value::U64(u64::MAX));
        assert_eq!(
            session.read_selected(&id, &speed).unwrap().value,
            Value::F32(2.5)
        );
        assert_eq!(session.read(&alias).unwrap().value, Value::U64(42));
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        target.advance_us(100_000).unwrap();
        target.sample_due();
        for watch in [&mut a, &mut b, &mut whole] {
            assert!(matches!(
                watch.poll(),
                Ok(Some(WatchEvent::Gap { sequence: 1, .. }))
            ));
        }
        assert_eq!(calls.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn nested_array_paths_check_bounds_before_and_after_sampling() {
        let mut target = board();
        let id: CapabilityId = "bank.state".parse().unwrap();
        let descriptor = Descriptor::record(
            "Bank",
            vec![Field::new(
                "motors",
                Descriptor::array(
                    Descriptor::record(
                        "Motor",
                        vec![Field::new(
                            "currents",
                            Descriptor::array(
                                Descriptor::scalar(ScalarType::F32),
                                Length::Fixed(2),
                            ),
                        )],
                    ),
                    Length::AtMost(4),
                ),
            )],
        );
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        target
            .add_signal(MockSignal::structured(
                id.clone(),
                descriptor,
                move |time| {
                    count.fetch_add(1, Ordering::Relaxed);
                    let currents = Value::Array(vec![Value::F32(0.0), Value::F32(2.0)]);
                    let motor = Value::Record([("currents".into(), currents)].into());
                    let len = if time == 1_000 { 1 } else { 2 };
                    Ok(Value::Record(
                        [("motors".into(), Value::Array(vec![motor; len]))].into(),
                    ))
                },
            ))
            .unwrap();
        let session = target.open().unwrap();
        let path = |i, j| {
            [
                Selector::Field("motors".into()),
                Selector::Index(i),
                Selector::Field("currents".into()),
                Selector::Index(j),
            ]
        };
        for bad in [path(4, 0), path(0, 2)] {
            assert_eq!(
                session.watch_selected(&id, &bad, 1).unwrap_err().code(),
                "invalid_selection"
            );
        }
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        let mut first = session.watch_selected(&id, &path(0, 1), 1000).unwrap();
        let mut second = session.watch_selected(&id, &path(1, 0), 1000).unwrap();
        target.sample_due();
        assert_eq!(sample(&mut first).sequence, 0);
        assert_eq!(sample(&mut second).sequence, 0);
        target.advance_us(1000).unwrap();
        target.sample_due();
        let err = session.read_selected(&id, &path(1, 0)).unwrap_err();
        assert_eq!(err, Error::ElementAbsent { index: 1, len: 1 });
        assert_eq!(err.code(), "element_absent");
        assert_eq!(
            second.poll().unwrap(),
            Some(WatchEvent::Gap {
                sequence: 1,
                time_us: 1000,
                count: 1,
                reason: GapReason::ElementAbsent { index: 1, len: 1 },
            })
        );
        assert_eq!(sample(&mut first).value, Value::F32(2.0));
        target.advance_us(1000).unwrap();
        target.sample_due();
        assert_eq!(sample(&mut first).sequence, 2);
        assert_eq!(sample(&mut second).sequence, 2);
        assert_eq!(calls.load(Ordering::Relaxed), 3);
        assert!(
            target
                .set_value(&id, Value::Record(Default::default()))
                .is_err()
        );
    }

    #[test]
    fn unexposed_handlers_are_never_called_even_with_the_full_catalog() {
        let mut target = board();
        let id: CapabilityId = "motor.config".parse().unwrap();
        let desc = Descriptor::scalar(ScalarType::F32);
        let config = Capability::new(
            id.clone(),
            vec![Role::Parameter],
            vec![
                Signature::Read(desc.clone()),
                Signature::Write(desc.clone()),
            ],
        );
        target
            .add_capability(
                config,
                &[Operation::Read],
                MockHandlers::default()
                    .sample(|_| Ok(Value::F32(0.5)))
                    .write(|_| panic!("forbidden write")),
            )
            .unwrap();
        let home: CapabilityId = "motor.home".parse().unwrap();
        let procedure = Capability::new(
            home.clone(),
            vec![Role::Procedure],
            vec![Signature::Invoke {
                input: desc,
                output: Descriptor::scalar(ScalarType::U64),
            }],
        );
        target
            .add_capability(
                procedure,
                &[],
                MockHandlers::default().invoke(|_| panic!("forbidden invoke")),
            )
            .unwrap();
        let session = target.open().unwrap();
        assert_eq!(target.catalog().capabilities().count(), 2);
        assert_eq!(session.capabilities().count(), 1);
        assert_eq!(session.bindings(&id).len(), 1);
        assert_eq!(session.read(&id).unwrap().value, Value::F32(0.5));
        assert_eq!(
            session.write(&id, Value::F32(1.0)).unwrap_err().code(),
            "unsupported_operation"
        );
        assert_eq!(
            session.invoke(&home, Value::F32(0.0)).unwrap_err().code(),
            "unknown_capability"
        );
        target.disconnect();
        assert!(
            target
                .catalog()
                .get(&id)
                .unwrap()
                .signature(Operation::Write)
                .is_some()
        );
    }

    #[test]
    fn complete_config_writes_are_validated_before_dispatch_and_refresh_reads() {
        let mut target = board();
        let id: CapabilityId = "motor.config".parse().unwrap();
        let gain = Descriptor::scalar(ScalarType::F32).with_limits(Limits::F32(0.0, 10.0));
        let config = Descriptor::record(
            "MotorConfig",
            vec![Field::new("kp", gain.clone()), Field::new("ki", gain)],
        );
        let declaration = Capability::new(
            id.clone(),
            vec![Role::Parameter],
            vec![Signature::Read(config.clone()), Signature::Write(config)],
        );
        let gains = |kp, ki| {
            Value::Record([("kp".into(), Value::F32(kp)), ("ki".into(), Value::F32(ki))].into())
        };
        let active = Arc::new(Mutex::new(gains(1.0, 0.1)));
        let state = active.clone();
        let writes = Arc::new(AtomicUsize::new(0));
        let count = writes.clone();
        let handlers = MockHandlers::default()
            .sample(move |_| Ok(state.lock().unwrap().clone()))
            .write(move |value| {
                count.fetch_add(1, Ordering::Relaxed);
                if value == gains(3.0, 0.2) {
                    return Err(CallError::Rejected("armed".into()));
                }
                *active.lock().unwrap() = value;
                Ok(())
            });
        target
            .add_capability(declaration, &[Operation::Read, Operation::Write], handlers)
            .unwrap();
        let session = target.open().unwrap();
        assert_eq!(session.read(&id).unwrap().value, gains(1.0, 0.1));
        for value in [
            gains(2.0, 11.0),
            gains(f32::NAN, 1.0),
            Value::Record([("kp".into(), Value::F32(2.0))].into()),
        ] {
            assert_eq!(
                session.write(&id, value),
                Err(Error::TypeMismatch(id.clone()))
            );
        }
        assert_eq!(writes.load(Ordering::Relaxed), 0);
        let error = session.write(&id, gains(3.0, 0.2)).unwrap_err();
        assert_eq!(error.code(), "rejected");
        assert_eq!(
            error,
            Error::Call {
                id: id.clone(),
                operation: Operation::Write,
                cause: CallError::Rejected("armed".into())
            }
        );
        assert_eq!(writes.load(Ordering::Relaxed), 1);
        target.advance_us(1).unwrap();
        assert_eq!(session.read(&id).unwrap().value, gains(1.0, 0.1));
        session.write(&id, gains(2.0, 0.2)).unwrap();
        assert_eq!(session.read(&id).unwrap().value, gains(2.0, 0.2));
        assert_eq!(writes.load(Ordering::Relaxed), 2);
    }
    #[test]
    fn invoke_checks_arguments_and_distinguishes_acceptance_from_a_numeric_result() {
        let mut target = board();
        let id: CapabilityId = "test.trigger".parse().unwrap();
        let declaration = Capability::new(
            id.clone(),
            vec![],
            vec![Signature::Invoke {
                input: Descriptor::scalar(ScalarType::U64).with_limits(Limits::U64(0, 3)),
                output: Descriptor::invocation_id(),
            }],
        );
        let calls = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&calls);
        let signal: CapabilityId = "test.count".parse().unwrap();
        let applied = Arc::new(AtomicUsize::new(0));
        let observed = applied.clone();
        let samples = Arc::new(AtomicUsize::new(0));
        let generated = samples.clone();
        target
            .add_signal(MockSignal::u64(signal.clone(), Unit::Count, move |_| {
                generated.fetch_add(1, Ordering::Relaxed);
                observed.load(Ordering::Relaxed) as u64
            }))
            .unwrap();
        target
            .add_capability(
                declaration,
                &[Operation::Invoke],
                MockHandlers::default().invoke(move |arg| {
                    count.fetch_add(1, Ordering::Relaxed);
                    if arg == Value::U64(3) {
                        return Err(CallError::Rejected("busy".into()));
                    }
                    applied.fetch_add(1, Ordering::Relaxed);
                    match arg {
                        Value::U64(0) => Ok(Value::InvocationId(42)),
                        Value::U64(1) => Ok(Value::U64(42)),
                        _ => Err(CallError::Failed("lost reply".into())),
                    }
                }),
            )
            .unwrap();
        let session = target.open().unwrap();
        let reader = target.open().unwrap();
        let check_count = |n| {
            for client in [&session, &reader] {
                let reading = client.read(&signal).unwrap();
                assert_eq!(reading.time_us, 0);
                assert_eq!(reading.value, Value::U64(n));
            }
            assert_eq!(samples.load(Ordering::Relaxed) as u64, n + 1);
        };
        check_count(0);
        let err = session.invoke(&id, Value::U64(4)).unwrap_err();
        assert_eq!(err, Error::TypeMismatch(id.clone()));
        assert_eq!(err.code(), "type_mismatch");
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        check_count(0);
        assert_eq!(
            session.invoke(&id, Value::U64(0)).unwrap(),
            Value::InvocationId(42)
        );
        check_count(1);
        let err = session.invoke(&id, Value::U64(1)).unwrap_err();
        assert_eq!(err, Error::InvalidResult(id.clone(), Operation::Invoke));
        assert_eq!(err.code(), "invalid_result");
        check_count(2);
        let err = session.invoke(&id, Value::U64(2)).unwrap_err();
        assert_eq!(
            err,
            Error::Call {
                id: id.clone(),
                operation: Operation::Invoke,
                cause: CallError::Failed("lost reply".into())
            }
        );
        assert_eq!(err.code(), "outcome_unknown");
        check_count(3);
        assert_eq!(
            session.invoke(&id, Value::U64(3)).unwrap_err().code(),
            "rejected"
        );
        assert_eq!(calls.load(Ordering::Relaxed), 4);
        check_count(3);
    }

    #[test]
    fn saved_fields_resolve_by_name_after_reordering_and_fail_if_removed() {
        let path = [Selector::Field("speed".into())];
        let speed = Field::new("speed", Descriptor::scalar(ScalarType::F32));
        let ticks = Field::new("ticks", Descriptor::scalar(ScalarType::U64));
        for fields in [
            vec![speed.clone(), ticks.clone()],
            vec![ticks.clone(), speed.clone()],
        ] {
            let schema = Descriptor::record("State", fields);
            assert_eq!(schema.select(&path).unwrap(), &speed.value);
        }
        assert!(
            Descriptor::record("State", vec![ticks])
                .select(&path)
                .is_err()
        );
    }
}
