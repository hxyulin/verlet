//! Managed probe I/O. The session mutex guards admission, deadlines and
//! cancellation together. The device thread executes one transfer at a time.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, mpsc};
use web_time::{Duration, Instant};

use super::{AcquisitionPass, disconnected};
use super::{Active, Claim, Live, SessionOwner, SessionState, Shared, SubscriptionId};
use crate::probe::{
    Batch, Block, BootCheck, CanStreams, FirmwareIdentity, Memory, MemoryDevice, RamRead, RttChunk,
    RttStreams, SdkPort,
};
use crate::provider::{Plan, Snapshot};
use crate::{Error, Operation, Session, SourceError, Value};

const MAX_PENDING: usize = 32;
type Reply = Result<(u64, Arc<Value>), Error>;
type Samples = Vec<(u64, Arc<Value>)>;
type TransferResult = Result<Transfer, Error>;

pub(super) enum Transfer {
    Rtt(RttChunk),
    CanStats(crate::can::Stats),
    Can(crate::can::Batch),
    Samples(Samples),
    Parameter(crate::Observed, u32),
    Written,
}

impl Transfer {
    pub(super) fn samples(self) -> Samples {
        let Self::Samples(samples) = self else {
            unreachable!("read requests return samples")
        };
        samples
    }
}

pub(super) enum Request {
    Rtt(u32, u64),
    CanStats(usize),
    Can {
        observer: usize,
        cursor: Option<u64>,
        limit: usize,
    },
    One(Snapshot),
    Write(crate::CapabilityId, u64, Value),
    ReadParameter(SdkPort, FirmwareIdentity),
    Parameter {
        port: SdkPort,
        id: crate::CapabilityId,
        before: f32,
        after: f32,
        evidence: Option<(FirmwareIdentity, u32)>,
    },
    Many(Batch, Vec<Snapshot>),
    /// Needs the device itself, because a capture reopens its port.
    Board {
        control: bool,
        turn: BoardTurn,
    },
}

/// One turn with the whole device. It answers its caller on a channel of its
/// own, so a disconnect cannot hide the outcome of a change that was sent.
pub(crate) type BoardTurn = Box<dyn FnOnce(&mut dyn MemoryDevice) -> Option<Ending> + Send>;

/// Runs after every client has been disconnected. It owns the link, and with
/// it the lease on the probe.
pub(crate) type Ending = Box<dyn FnOnce(crate::probe::Link) + Send>;

#[derive(Default)]
pub(super) struct RequestQueue {
    scatter: bool,
    pub(super) recovering: bool,
    pub(super) generation: u64,
    pending: VecDeque<(Request, mpsc::Sender<TransferResult>)>,
    // Disconnect drops all senders, including for a transfer still in USB.
    in_flight: Option<mpsc::Sender<TransferResult>>,
}

impl RequestQueue {
    /// A queued edit has not reached the mailbox. A dropped in-flight sender
    /// still means that submission may have happened.
    pub(super) fn cancel_pending_edits(&self) {
        for (request, reply) in &self.pending {
            if let Request::Parameter { id, .. } | Request::Write(id, ..) = request {
                let _ = reply.send(Err(Error::WriteCancelled(id.clone())));
            }
        }
    }

    pub(super) fn submit(
        &mut self,
        request: Request,
    ) -> Result<mpsc::Receiver<TransferResult>, Error> {
        if self.recovering {
            return Err(Error::Source(SourceError::Gap(
                "probe link recovering".into(),
            )));
        }
        if self.pending.len() == MAX_PENDING {
            return Err(Error::QueueFull);
        }
        let (send, recv) = mpsc::channel();
        self.pending.push_back((request, send));
        Ok(recv)
    }
}

/// Claims that one turn on the device resolves.
enum Poll {
    /// A callback or a pointer chain, whose addresses are not known in advance.
    Alone(Claim),
    /// Direct reads in one batch. Several claims can share a word.
    Batch(Batch, Vec<Claim>),
}

impl Poll {
    fn claims(&self) -> &[Claim] {
        match self {
            Self::Alone(claim) => std::slice::from_ref(claim),
            Self::Batch(_, claims) => claims,
        }
    }
}

/// Shared histories that outlive one request.
#[derive(Default)]
struct Streams {
    rtt: RttStreams,
    can: CanStreams,
}

#[derive(Default)]
struct Schedule {
    can_reopen: bool,
    streams: Streams,
    last_poll: Option<SubscriptionId>,
    prefer_request: bool,
    /// Words of a failed batch, read one by one to isolate the bad source.
    /// They precede new polls so each history stays in slot order.
    retries: VecDeque<(u64, Vec<Claim>)>,
}

enum Work {
    Health,
    Request(Request),
    Poll(Poll),
}

enum Step {
    Run(Work),
    Wait(Option<Duration>),
    Closed,
}

impl Schedule {
    fn next(&mut self, state: &mut SessionState) -> Step {
        let Some(live) = &mut state.live else {
            return Step::Closed;
        };
        let queue = live
            .queue
            .as_ref()
            .expect("managed probe has a request queue");
        let now = live.driver.now();
        if queue.pending.is_empty() || !self.prefer_request {
            let scatter = queue.scatter;
            let poll = self
                .next_retry(&state.subscriptions)
                .or_else(|| self.next_due(live, &mut state.subscriptions, now, scatter));
            if let Some(poll) = poll {
                self.prefer_request = true;
                return Step::Run(Work::Poll(poll));
            }
        }
        let queue = live
            .queue
            .as_mut()
            .expect("managed probe has a request queue");
        if let Some((request, reply)) = queue.pending.pop_front() {
            self.prefer_request = false;
            queue.in_flight = Some(reply);
            return Step::Run(Work::Request(request));
        }
        Step::Wait(
            state
                .next_due_us()
                .map(|t| Duration::from_micros(t.saturating_sub(now))),
        )
    }

    fn next_retry(&mut self, subscriptions: &BTreeMap<SubscriptionId, Active>) -> Option<Poll> {
        while let Some((word, mut claims)) = self.retries.pop_front() {
            claims.retain(|claim| {
                subscriptions
                    .get(&claim.subscription)
                    .is_some_and(|active| active.history.is_open())
            });
            if !claims.is_empty() {
                return Some(Poll::Batch(Batch::Block(Block::word(word)), claims));
            }
        }
        None
    }

    /// Pick the oldest deadline. All watches served by a block advance past
    /// `now`, so a dense block cannot take one turn per member under load.
    fn next_due(
        &mut self,
        live: &mut Live,
        subscriptions: &mut BTreeMap<SubscriptionId, Active>,
        now: u64,
        scatter: bool,
    ) -> Option<Poll> {
        let (_, _, id) = subscriptions
            .iter()
            .filter_map(|(&id, active)| {
                let deadline = active.next_due_us()?;
                (deadline <= now).then_some((deadline, Some(id) <= self.last_poll, id))
            })
            .min()?;
        self.last_poll = Some(id);
        let first = &subscriptions[&id];
        let Some((read, word)) = live.due_word(first, now) else {
            let active = subscriptions.get_mut(&id).expect("selected under lock");
            return live.claim(id, active, now).map(Poll::Alone);
        };
        let read = Arc::clone(read);
        let due = subscriptions.values().filter_map(|active| {
            live.due_word(active, now)
                .filter(|(other, _)| read.compatible(other))
                .map(|(_, word)| word)
        });
        let batch = read.batch(word, due, scatter);
        let mut claims = Vec::new();
        for (&id, active) in subscriptions {
            if live
                .due_word(active, now)
                .is_some_and(|(other, word)| read.compatible(other) && batch.index(word).is_some())
            {
                claims.extend(live.claim(id, active, now));
            }
        }
        Some(Poll::Batch(batch, claims))
    }

    fn retry_words(&mut self, claims: Vec<Claim>) {
        let mut words = BTreeMap::<u64, Vec<Claim>>::new();
        for claim in claims {
            words.entry(claim.direct().1).or_default().push(claim);
        }
        self.retries.extend(words);
    }
}

impl Live {
    /// The word a due poll reads, if it is known without following a pointer.
    fn due_word(&self, active: &Active, now: u64) -> Option<(&Arc<RamRead>, u64)> {
        if active.next_due_us()? > now {
            return None;
        }
        let Plan::MemoryPoll(read) = &self.plans[active.history.route.0] else {
            return None;
        };
        Some((read, read.direct_word()?))
    }
}

impl Claim {
    fn direct(&self) -> (&RamRead, u64) {
        self.snapshot
            .memory()
            .and_then(|read| Some((read, read.direct_word()?)))
            .expect("batches hold only direct reads")
    }
}

/// Whether the interface can serve another request. Missing pointers and
/// invalid values are ordinary results of successful transfers.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Interface {
    Usable,
    Reopen,
    Lost,
}

impl Interface {
    fn after<T>(result: &Result<T, SourceError>) -> Self {
        match result {
            Ok(_) | Err(SourceError::Gap(_)) => Self::Usable,
            Err(SourceError::Disconnected) => Self::Lost,
            Err(SourceError::Failed(_) | SourceError::Permanent(_)) => Self::Reopen,
        }
    }
}

impl Request {
    fn run(
        self,
        session: &Session,
        memory: &mut dyn Memory,
        streams: &mut Streams,
    ) -> (Interface, TransferResult) {
        let shared = &session.shared;
        match self {
            Self::Board { .. } => unreachable!("board turns run without an open port"),
            Self::Rtt(channel, cursor) => {
                let result = streams.rtt.read(session, memory, channel, cursor);
                let interface = Interface::after(&result);
                (interface, result.map(Transfer::Rtt).map_err(Error::Source))
            }
            Self::CanStats(observer) => {
                let result = streams.can.stats(session, memory, observer);
                let interface = Interface::after(&result);
                let result = result.map(Transfer::CanStats).map_err(Error::Source);
                (interface, result)
            }
            Self::Can {
                observer,
                cursor,
                limit,
            } => {
                let result = streams.can.read(session, memory, observer, cursor, limit);
                let interface = Interface::after(&result);
                let result = result.map(Transfer::Can).map_err(Error::Source);
                (interface, result)
            }
            Self::ReadParameter(port, firmware) => {
                if session.firmware_identity() != Some(firmware) {
                    return (
                        Interface::Usable,
                        Err(Error::Source(SourceError::Gap(
                            "firmware identity changed before parameter read".into(),
                        ))),
                    );
                }
                let result = port.observe(
                    memory,
                    BootCheck {
                        session,
                        expected: firmware,
                    },
                );
                let interface = Interface::after(&result);
                let result = result.map_err(Error::Source).and_then(|(value, revision)| {
                    let time_us = shared.lock().live()?.driver.now();
                    Ok(Transfer::Parameter(
                        crate::Observed {
                            clock: crate::ClockSource::Host,
                            time_us,
                            value: Value::F32(value),
                        },
                        revision,
                    ))
                });
                (interface, result)
            }
            Self::Parameter {
                port,
                id,
                before,
                after,
                evidence,
            } => {
                if evidence
                    .is_some_and(|(firmware, _)| session.firmware_identity() != Some(firmware))
                {
                    return (Interface::Usable, Err(Error::WriteCancelled(id)));
                }
                let result = port
                    .apply(
                        memory,
                        before,
                        after,
                        evidence.map(|(expected, rev)| (BootCheck { session, expected }, rev)),
                    )
                    .map_err(|error| error.into_error(id, session));
                let interface = match &result {
                    Ok(())
                    | Err(
                        Error::Call {
                            cause: crate::CallError::Rejected(_),
                            ..
                        }
                        | Error::Source(SourceError::Gap(_)),
                    ) => Interface::Usable,
                    Err(
                        Error::Source(SourceError::Disconnected)
                        | Error::Call {
                            cause: crate::CallError::Disconnected,
                            ..
                        },
                    ) => Interface::Lost,
                    Err(_) => Interface::Reopen,
                };
                (interface, result.map(|()| Transfer::Written))
            }
            Self::Write(_, address, value) => {
                // A store occupies one turn and is never part of a retry batch.
                let result = memory.write(address, &value);
                (
                    Interface::after(&result),
                    result.map(|()| Transfer::Written).map_err(Error::Source),
                )
            }
            Self::One(snapshot) => {
                let (interface, value) = shared.observe_with(&snapshot, Operation::Read, memory);
                (interface, value.map(|item| Transfer::Samples(vec![item])))
            }
            Self::Many(batch, snapshots) => {
                let words = snapshots[0]
                    .memory()
                    .expect("RAM batch")
                    .read_batch(&batch, memory);
                let end = Instant::now();
                let interface = Interface::after(&words);
                let result = words.map_err(Error::Source).and_then(|words| {
                    snapshots
                        .iter()
                        .map(|snapshot| {
                            let read = snapshot.memory().expect("batch contains only RAM");
                            let index = read
                                .direct_word()
                                .and_then(|w| batch.index(w))
                                .expect("the batch covers each requested word");
                            snapshot.settle(Operation::Read, read.decode(words[index]), end)
                        })
                        .collect()
                });
                (interface, result.map(Transfer::Samples))
            }
        }
    }
}

impl SessionOwner {
    pub(crate) fn enable_queue(&self, scatter: bool) -> Result<Session, Error> {
        let mut state = self.session.shared.lock();
        let live = state.live.as_mut().ok_or_else(disconnected)?;
        live.queue = Some(RequestQueue {
            scatter,
            ..RequestQueue::default()
        });
        Ok(self.session.clone())
    }

    /// Serve the connection until it closes, keeping one interface open between
    /// transfers. The borrow ends here, before the caller tears down the device.
    /// The session has closed on return, so an [`Ending`] has the probe to itself.
    pub(crate) fn run_probe(self, device: &mut dyn MemoryDevice) -> Option<Ending> {
        let mut schedule = Schedule {
            can_reopen: device.can_reopen(),
            ..Schedule::default()
        };
        let mut next = self.next_work(&mut schedule);
        while let Some(work) = next {
            next = match work {
                Work::Request(Request::Board { turn, .. }) => {
                    if let Some(ending) = turn(device) {
                        return Some(ending);
                    }
                    self.next_work(&mut schedule)
                }
                work => self.serve(device, work, &mut schedule),
            };
        }
        None
    }

    /// Run work on one open interface. Return the next work once a transfer has
    /// failed, so the caller reopens the port and reprograms its registers.
    fn serve(
        &self,
        device: &mut dyn MemoryDevice,
        mut work: Work,
        schedule: &mut Schedule,
    ) -> Option<Work> {
        let mut opened = device.open();
        loop {
            let interface = match &mut opened {
                Ok(memory) => self.perform(work, &mut **memory, schedule),
                Err(error) => self.perform(work, &mut Unavailable(error.clone()), schedule),
            };
            if interface == Interface::Lost {
                drop(opened);
                schedule.retries.clear();
                self.recover(device)?;
                return self.next_work(schedule);
            }
            let next = self.next_work(schedule)?;
            if interface == Interface::Reopen
                || matches!(next, Work::Request(Request::Board { .. }))
            {
                return Some(next);
            }
            work = next;
        }
    }

    fn begin_recovery(&self, schedule: &Schedule) -> bool {
        use crate::probe::Health;
        let shared = &self.session.shared;
        if !schedule.can_reopen
            || self.session.waiting_at_reset()
            || !self.session.firmware_status().is_some_and(|s| {
                matches!(s.health, Health::Matched | Health::Unavailable)
                    && s.observed.is_some_and(|id| id.boot_id != 0)
            })
        {
            shared.disconnect();
            return false;
        }
        self.session.suspend_identity();
        let mut state = shared.lock();
        let Some(queue) = state.live.as_mut().and_then(|live| live.queue.as_mut()) else {
            return false;
        };
        queue.recovering = true;
        queue.generation += 1;
        queue.cancel_pending_edits();
        // Never dispatch an old request after the link returns. A queued
        // control request cancels recovery, just like one arriving during backoff.
        let pending = std::mem::take(&mut queue.pending);
        drop(state);
        if pending
            .iter()
            .any(|(r, _)| matches!(r, Request::Board { control: true, .. }))
        {
            shared.disconnect();
            return false;
        }
        for (request, reply) in pending {
            if !matches!(request, Request::Parameter { .. } | Request::Write(..)) {
                let _ = reply.send(Err(Error::Source(SourceError::Gap(
                    "probe link lost".into(),
                ))));
            }
        }
        true
    }

    fn recover(&self, device: &mut dyn MemoryDevice) -> Option<()> {
        self.session.shared.check_open().ok()?;
        let shared = &self.session.shared;
        let deadline = Instant::now() + Duration::from_secs(1);
        let wait = |delay: Duration| {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let (state, _) = shared
                .0
                .schedule
                .wait_timeout_while(shared.lock(), delay.min(remaining), |state| {
                    state.live.is_some()
                })
                .expect("session state lock poisoned");
            (state.live.is_some() && Instant::now() < deadline).then_some(())
        };
        let mut delay = Duration::from_millis(25);
        loop {
            wait(delay)?;
            delay = (delay * 2).min(Duration::from_millis(200));
            if device.reopen().is_err() {
                continue;
            }
            self.session.suspend_identity();
            loop {
                if shared.check_open().is_err() || Instant::now() >= deadline {
                    return None;
                }
                let check = device
                    .open()
                    .and_then(|mut port| self.session.check_health(&mut *port));
                if check.is_err() {
                    break;
                }
                if self.session.firmware_identity().is_some() {
                    let mut state = shared.lock();
                    if Instant::now() >= deadline {
                        return None;
                    }
                    let live = state.live.as_mut()?;
                    live.queue.as_mut()?.recovering = false;
                    let now = live.driver.now();
                    for active in state.subscriptions.values_mut() {
                        active.history.recovered(now);
                    }
                    return Some(());
                }
                wait(Duration::from_millis(5))?;
            }
        }
    }

    /// Wait for a request or a deadline. Return `None` once the session closes.
    fn next_work(&self, schedule: &mut Schedule) -> Option<Work> {
        let shared = &self.session.shared;
        let wake = &shared.0.schedule;
        let mut state = shared.lock();
        loop {
            state.live.as_ref()?;
            let health = self.session.health_delay();
            if health == Some(Duration::ZERO) {
                return Some(Work::Health);
            }
            let delay = match schedule.next(&mut state) {
                Step::Run(work) => return Some(work),
                Step::Closed => return None,
                Step::Wait(delay) => delay.into_iter().chain(health).min(),
            };
            match delay {
                None => state = wake.wait(state).expect("session state lock poisoned"),
                Some(delay) => {
                    (state, _) = wake
                        .wait_timeout(state, delay)
                        .expect("session state lock poisoned");
                }
            }
        }
    }

    /// Run one turn and deliver its results outside the session lock.
    fn perform(&self, work: Work, memory: &mut dyn Memory, schedule: &mut Schedule) -> Interface {
        let shared = &self.session.shared;
        if matches!(work, Work::Health) {
            let interface = Interface::after(&self.session.check_health(memory));
            if interface == Interface::Lost {
                self.begin_recovery(schedule);
            }
            return interface;
        }
        // Continue resolving deadlines as gaps while the heartbeat is stale.
        // Do not issue transfers or leave interactive requests queued indefinitely.
        let mut unavailable;
        let memory = if self.session.identity_suspended() {
            unavailable = Unavailable(SourceError::Gap("firmware identity unavailable".into()));
            &mut unavailable as &mut dyn Memory
        } else {
            memory
        };
        let poll = match work {
            Work::Health => unreachable!(),
            Work::Poll(poll) => poll,
            Work::Request(request) => {
                let (interface, mut result) =
                    request.run(&self.session, memory, &mut schedule.streams);
                // Preserve the completed turn's evidence before a terminal loss
                // drops the queue. In particular, SDK staging can prove no submit.
                let reply = shared
                    .lock()
                    .live
                    .as_mut()
                    .and_then(|live| live.queue.as_mut())
                    .and_then(|queue| queue.in_flight.take());
                if interface == Interface::Lost && self.begin_recovery(schedule) {
                    // The caller must not retire this owner while settling a lost store.
                    result = match result {
                        Err(Error::Call { id, operation, .. }) => Err(Error::Call {
                            id,
                            operation,
                            cause: crate::CallError::Failed("probe link lost".into()),
                        }),
                        _ => Err(Error::Source(SourceError::Gap("probe link lost".into()))),
                    };
                }
                if let Some(reply) = reply {
                    let _ = reply.send(result);
                }
                return interface;
            }
        };
        let mut pass = AcquisitionPass {
            shared,
            pending: poll.claims(),
        };
        match &poll {
            Poll::Alone(claim) => {
                let (interface, result) =
                    shared.observe_with(&claim.snapshot, Operation::Subscribe, memory);
                if interface == Interface::Lost {
                    self.begin_recovery(schedule);
                } else {
                    shared.publish(claim, result);
                }
                pass.pending = &[];
                interface
            }
            Poll::Batch(batch, claims) => {
                let result = claims[0].direct().0.read_batch(batch, memory);
                let end = Instant::now();
                let interface = Interface::after(&result);
                if interface == Interface::Lost {
                    pass.pending = &[];
                    self.begin_recovery(schedule);
                    return interface;
                }
                if !batch.is_single() && matches!(result, Err(SourceError::Failed(_))) {
                    pass.pending = &[];
                    drop(pass);
                    if let Poll::Batch(_, claims) = poll {
                        schedule.retry_words(claims);
                    }
                    return interface;
                }
                for claim in claims {
                    let (read, word) = claim.direct();
                    let index = batch.index(word).expect("claims were chosen by batch");
                    let value = result
                        .as_ref()
                        .map_err(Clone::clone)
                        .and_then(|words| read.decode(words[index]));
                    let value = claim.snapshot.settle(Operation::Subscribe, value, end);
                    shared.publish(claim, value);
                }
                pass.pending = &[];
                interface
            }
        }
    }
}

/// Stands in for an interface that did not open, so its first user reports why.
struct Unavailable(SourceError);

impl Memory for Unavailable {
    fn write(&mut self, _: u64, _: &Value) -> Result<(), SourceError> {
        Err(self.0.clone())
    }

    fn read(&mut self, _: u64, _: &mut [u32]) -> Result<(), SourceError> {
        Err(self.0.clone())
    }
}

impl Shared {
    /// Queue one request for the worker and wait for its turn.
    fn transfer(&self, request: Request) -> Result<Transfer, Error> {
        let mut state = self.lock();
        let live = state.live.as_mut().ok_or_else(disconnected)?;
        let queue = live
            .queue
            .as_mut()
            .ok_or(Error::InvalidMetadata("CAN reads need a managed probe"))?;
        let reply = queue.submit(request)?;
        self.0.schedule.notify_one();
        drop(state);
        reply.recv().map_err(|_| disconnected())?
    }

    /// Queue a turn that borrows the whole device. If the session closes first,
    /// the turn is dropped without running.
    pub(crate) fn queue_board(&self, control: bool, turn: BoardTurn) -> Result<(), Error> {
        let mut state = self.lock();
        let live = state.live.as_mut().ok_or_else(disconnected)?;
        let queue = live
            .queue
            .as_mut()
            .ok_or(Error::InvalidMetadata("board tools need a managed probe"))?;
        if control && queue.recovering {
            drop(state);
            self.disconnect();
            return Err(disconnected());
        }
        queue.submit(Request::Board { control, turn })?;
        self.0.schedule.notify_one();
        Ok(())
    }

    pub(crate) fn read_can_stats(&self, observer: usize) -> Result<crate::can::Stats, Error> {
        let Transfer::CanStats(stats) = self.transfer(Request::CanStats(observer))? else {
            unreachable!("CAN counter requests return counters")
        };
        Ok(stats)
    }

    pub(crate) fn read_can(
        &self,
        observer: usize,
        cursor: Option<u64>,
        limit: usize,
    ) -> Result<crate::can::Batch, Error> {
        let request = Request::Can {
            observer,
            cursor,
            limit,
        };
        let Transfer::Can(batch) = self.transfer(request)? else {
            unreachable!("CAN frame requests return a batch")
        };
        Ok(batch)
    }

    pub(crate) fn read_rtt(&self, channel: u32, cursor: u64) -> Result<RttChunk, Error> {
        let mut state = self.lock();
        let live = state.live.as_mut().ok_or_else(disconnected)?;
        let queue = live
            .queue
            .as_mut()
            .ok_or(Error::InvalidMetadata("RTT needs a managed probe"))?;
        let reply = queue.submit(Request::Rtt(channel, cursor))?;
        self.0.schedule.notify_one();
        drop(state);
        let Transfer::Rtt(chunk) = reply.recv().map_err(|_| disconnected())?? else {
            unreachable!("RTT requests return bytes")
        };
        Ok(chunk)
    }

    pub(crate) fn read_parameter(
        &self,
        port: SdkPort,
        firmware: FirmwareIdentity,
    ) -> Result<(crate::Observed, u32), Error> {
        let mut state = self.lock();
        let live = state.live.as_mut().ok_or_else(disconnected)?;
        let queue = live
            .queue
            .as_mut()
            .ok_or(Error::InvalidMetadata("missing probe worker"))?;
        let reply = queue.submit(Request::ReadParameter(port, firmware))?;
        self.0.schedule.notify_one();
        drop(state);
        let Transfer::Parameter(observed, revision) =
            reply.recv().map_err(|_| disconnected())??
        else {
            unreachable!("slot reads return the value and revision together")
        };
        Ok((observed, revision))
    }

    /// A single queue slot can cover a group only if all words fit one turn.
    /// Otherwise the caller issues ordinary reads, leaving room for due polls.
    pub(crate) fn read_batch(
        &self,
        entries: &[(&Arc<super::Entry>, &crate::Binding)],
    ) -> Option<Result<Samples, Error>> {
        let mut state = self.lock();
        let live = state.live.as_mut()?;
        let queue = live.queue.as_mut()?;
        let mut snapshots = Vec::with_capacity(entries.len());
        let mut addresses = Vec::with_capacity(entries.len());
        for &(entry, binding) in entries {
            let Plan::MemoryRead(read) = &live.plans[entry.route(binding).0] else {
                return None;
            };
            addresses.push(read.direct_word()?);
            snapshots.push(live.driver.reserve_memory(entry, read));
        }
        let first = snapshots.first()?.memory()?;
        if snapshots
            .iter()
            .any(|s| !first.compatible(s.memory().expect("RAM batch")))
        {
            return None;
        }
        let batch = first.batch(addresses[0], addresses.iter().copied(), queue.scatter);
        if addresses.iter().any(|&word| batch.index(word).is_none()) {
            return None;
        }
        let reply = match queue.submit(Request::Many(batch, snapshots)) {
            Ok(reply) => reply,
            Err(error) => return Some(Err(error)),
        };
        self.0.schedule.notify_one();
        drop(state);
        Some(
            reply
                .recv()
                .unwrap_or_else(|_| Err(disconnected()))
                .map(Transfer::samples),
        )
    }

    fn observe_with(
        &self,
        snapshot: &Snapshot,
        operation: Operation,
        memory: &mut dyn Memory,
    ) -> (Interface, Reply) {
        let Some(read) = snapshot.memory() else {
            return (Interface::Usable, self.observe(snapshot, operation));
        };
        let result = read.sample_with(memory);
        let interface = Interface::after(&result);
        let reply = snapshot.settle(operation, result, Instant::now());
        (interface, reply)
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
impl Shared {
    pub(crate) fn queued_reads(&self) -> usize {
        self.lock()
            .live()
            .unwrap()
            .queue
            .as_ref()
            .unwrap()
            .pending
            .len()
    }
}
