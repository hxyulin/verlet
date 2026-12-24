//! Frames, request tags, the lease and subscription sets of one link.

use std::collections::VecDeque;
use std::fmt;
use std::hash::{BuildHasher, Hasher};
use web_time::Duration;

use verlet_firmware::runtime::frame::{self, Decoder, MAX_FRAME};
use verlet_firmware::runtime::wire::{self, Reader, flags, ops, status};
use verlet_trace::wire::{Codec, Record};
use verlet_trace::{Event, Kind};

use crate::{Limits, Role, ScalarType, Value};

/// How long one request waits for its reply.
const REPLY_TIMEOUT: Duration = Duration::from_millis(500);
/// A `PING` renews the lease this often.
const PING_INTERVAL: Duration = Duration::from_secs(1);
/// The device drops a lease this long after its last renewal.
const LEASE: Duration = Duration::from_micros(wire::LEASE_US);
/// A slot can stay busy for one control tick after a lease change.
const BUSY_RETRIES: usize = 5;
const BUSY_WAIT: Duration = Duration::from_millis(10);

const GAP_REASON: &str = "missing samples, time marks first received sample after loss";
const CUTOVER_REASON: &str = "missing samples, time marks the subscription change after loss";

/// One byte stream to a device, owned by one driver. An implementation may
/// write its methods as `async fn`, and block in them if its host can.
pub trait Pipe {
    /// Sends every byte.
    ///
    /// # Errors
    /// Any error ends the attachment.
    fn write(&mut self, bytes: &[u8]) -> impl Future<Output = std::io::Result<()>>;

    /// Waits up to `wait` for bytes and returns how many it stored. Zero
    /// means none arrived in time.
    ///
    /// # Errors
    /// Any error ends the attachment.
    fn read(
        &mut self,
        buffer: &mut [u8],
        wait: Duration,
    ) -> impl Future<Output = std::io::Result<usize>>;

    /// Monotonic host time. The driver measures timeouts and the lease with it.
    fn elapsed(&self) -> Duration;
}

/// Why a link request failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkError {
    /// The pipe failed.
    Io(String),
    /// No reply arrived in time.
    Timeout,
    /// A subscription change may have taken effect. The stream layout is unknown.
    SubscriptionTimeout,
    /// The device has no lease for this host. It reset, or the lease ran out.
    NoSession,
    /// No renewal was confirmed for the length of a lease.
    LeaseLost,
    /// The device answered with this status and changed nothing.
    Refused(u8),
    /// The device sent something this protocol version does not allow.
    Protocol(&'static str),
    /// The board's catalog cannot be a session catalog.
    Catalog(String),
    /// The attachment has already ended.
    Closed,
}

impl LinkError {
    /// Whether the attachment is over. A new attachment needs a new lease.
    pub fn is_fatal(&self) -> bool {
        !matches!(self, Self::Timeout | Self::Refused(_))
    }

    /// Stable code that scripts can match on.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Io(_) => "link_io",
            Self::Timeout | Self::SubscriptionTimeout => "no_reply",
            Self::NoSession | Self::LeaseLost | Self::Closed => "disconnected",
            Self::Refused(status::BUSY) => "device_busy",
            Self::Refused(_) => "link_refused",
            Self::Protocol(_) => "link_protocol",
            Self::Catalog(_) => "invalid_catalog",
        }
    }
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(reason) => write!(f, "link I/O failed: {reason}"),
            Self::Timeout => f.write_str("the device did not reply in time"),
            Self::SubscriptionTimeout => {
                f.write_str("the device did not confirm the subscription change")
            }
            Self::NoSession => f.write_str("the device has no session for this host"),
            Self::LeaseLost => f.write_str("the device did not renew the lease"),
            Self::Refused(code) => f.write_str(match *code {
                status::UNKNOWN => "the device does not know this request",
                status::MALFORMED => "the device found the request malformed",
                status::UNKNOWN_HANDLE => "the device does not know this handle or stream",
                status::NOT_EXPOSED => "the operation is not exposed on this link",
                status::BUSY => "the device is busy",
                status::TOO_LARGE => "the record or reply exceeds the message limit",
                status::OVER_BUDGET => "the subscription exceeds the link budget",
                status::ZERO_PERIOD => "the period is zero",
                _ => "the device refused the request",
            }),
            Self::Protocol(reason) => write!(f, "link protocol violation: {reason}"),
            Self::Catalog(reason) => write!(f, "unusable device catalog: {reason}"),
            Self::Closed => f.write_str("the link attachment has ended"),
        }
    }
}

impl std::error::Error for LinkError {}

/// What the device reported in its `HELLO` reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Info {
    /// Largest message the device accepts and sends.
    pub max_message: u8,
    /// Subscription sets.
    pub sets: u8,
    /// Handles per set.
    pub set_handles: u8,
    /// Bytes of the device's sample ring.
    pub queue: u16,
    /// Catalog rows.
    pub entries: u16,
    /// FNV-1a over the encoded rows.
    pub catalog_hash: u32,
    /// Nominal microseconds per control tick. Zero disables subscriptions.
    pub tick_us: u32,
    /// Control ticks before the lease started.
    pub tick: u32,
    /// Target time at which the lease started.
    pub time_us: u64,
    /// Zero if the board publishes none.
    pub boot_id: u64,
    /// Zeros if the board publishes none.
    pub build_id: [u8; 20],
}

/// One row of the device's catalog. Its index is its handle.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub id: String,
    pub ty: ScalarType,
    /// The device serves a one-shot read on this link.
    pub read: bool,
    /// The device serves subscriptions on this link.
    pub subscribe: bool,
    pub roles: Vec<Role>,
    pub unit: Option<String>,
    /// The limits the firmware checks on a write.
    pub limits: Option<Limits>,
}

impl Entry {
    fn width(&self) -> usize {
        match self.ty {
            ScalarType::Bool | ScalarType::U8 | ScalarType::I8 => 1,
            ScalarType::U16 | ScalarType::I16 => 2,
            _ => 4,
        }
    }

    fn value(&self, bytes: &[u8]) -> Option<Value> {
        Some(match (self.ty, bytes) {
            (ScalarType::Bool, &[byte @ (0 | 1)]) => Value::Bool(byte == 1),
            (ScalarType::U8, &[byte]) => Value::U8(byte),
            (ScalarType::I8, &[byte]) => Value::I8(byte.cast_signed()),
            (ScalarType::U16, &[a, b]) => Value::U16(u16::from_le_bytes([a, b])),
            (ScalarType::I16, &[a, b]) => Value::I16(i16::from_le_bytes([a, b])),
            (ScalarType::U32, &[a, b, c, d]) => Value::U32(u32::from_le_bytes([a, b, c, d])),
            (ScalarType::I32, &[a, b, c, d]) => Value::I32(i32::from_le_bytes([a, b, c, d])),
            (ScalarType::F32, &[a, b, c, d]) => Value::F32(f32::from_le_bytes([a, b, c, d])),
            _ => return None,
        })
    }
}

/// Records one [`Client::drain_trace`] call returns at most.
pub const TRACE_BATCH: u16 = 512;

/// One record of the task profiler on the device, in the order observed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TraceRecord {
    /// A scheduler observation on the target clock.
    Event(Event),
    /// The label of a task ID. It names the lifetime that is open when it
    /// arrives, or else the next one.
    Task {
        /// Opaque task ID, as in the events.
        task: u32,
        /// The name as sent by the firmware, possibly shortened.
        name: String,
        /// Intended interval between activations, in microseconds.
        period_us: Option<u32>,
        /// Declared relative deadline, in microseconds.
        deadline_us: Option<u32>,
    },
}

/// Counters for a status display. None of them moves a watch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Diagnostics {
    /// Frames this host dropped: a bad code, a bad check or too long.
    pub bad_frames: u64,
    /// Valid messages for another lease, an old request or an unknown stream.
    pub stale_messages: u64,
    /// Target time of the last `PING` reply.
    pub device_time_us: Option<u64>,
    /// Frames and requests the device dropped, as of the last `PING`.
    pub device_rx_errors: u16,
    /// Observations each active stream dropped on the device, as of the
    /// last `PING`. A `PING` can overtake queued samples.
    pub device_dropped: Vec<(u16, u32)>,
}

/// Receives the observations of one watched handle.
pub trait Sink: Send {
    /// One value with the target time of its control tick.
    fn sample(&mut self, time_us: u64, value: Value);
    /// `count` observations are missing before `time_us`.
    fn gap(&mut self, time_us: u64, count: u64, reason: &str);
    /// No further observation follows.
    fn fail(&mut self, reason: &str);
}

/// Names one [`Client::watch`] for [`Client::unwatch`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MemberId(u64);

struct Member {
    id: MemberId,
    handle: u16,
    sink: Box<dyn Sink>,
}

/// One device set and the watches packed into it.
struct Set {
    period: u16,
    stream: u16,
    layout: Vec<u16>,
    /// The sequence of the next observation, counted without wrapping.
    next: u64,
    last_time_us: u64,
    members: Vec<Member>,
}

impl Set {
    /// A sample and a final exclusive sequence use the same counter.
    /// Only a sample can be a duplicate (`None`).
    fn missing(&self, sequence: u32, time_us: u64, tick_us: u32) -> Result<Option<u32>, LinkError> {
        const HALF: u32 = 1 << 31;
        let ahead = sequence.wrapping_sub(self.next as u32);
        let period_us = u64::from(tick_us) * u64::from(self.period);
        if ahead == HALF
            || time_us.saturating_sub(self.last_time_us)
                >= period_us.saturating_mul(u64::from(HALF))
        {
            return Err(LinkError::Protocol("ambiguous sample sequence"));
        }
        if ahead > HALF {
            return Ok(None);
        }
        if time_us < self.last_time_us {
            return Err(LinkError::Protocol("target clock went backward"));
        }
        Ok(Some(ahead))
    }
}

/// A lease ID that no earlier host process is likely to have used.
///
/// Do not call this in a browser. On wasm32 the standard library seeds every
/// instance alike, so two tabs would share a lease. Pass random bytes from
/// the page to [`Client::attach`] instead.
pub fn fresh_lease() -> u32 {
    loop {
        let seed = std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish();
        if seed as u32 != 0 {
            return seed as u32;
        }
    }
}

/// The driver of one link: it frames, matches tags, keeps the lease and
/// packs watches into the device's sets. It reconnects nothing by itself.
///
/// Await each call to its end. A request that is dropped halfway can leave the
/// stream layout unknown, so end the attachment then.
pub struct Client<P> {
    pipe: P,
    /// Received bytes not yet decoded.
    input: VecDeque<u8>,
    decoder: Decoder,
    lease: u32,
    tag: u32,
    awaiting: Option<(u8, u32)>,
    reply: Option<(u8, Vec<u8>)>,
    info: Info,
    entries: Vec<Entry>,
    sets: Vec<Option<Set>>,
    next_member: u64,
    last_ping: Duration,
    renewed: Duration,
    closed: Option<LinkError>,
    diagnostics: Diagnostics,
    /// Trace records received and not yet handed out.
    trace: VecDeque<TraceRecord>,
    /// The sequence the next trace reply starts with.
    trace_next: Option<u32>,
    /// The next request asks for every label again.
    trace_rewind: bool,
    /// Time of the newest event received.
    trace_time_us: u64,
    /// The status with which the device refused to serve a trace.
    trace_refused: Option<u8>,
}

impl<P: Pipe> Client<P> {
    /// Takes the lease `lease` and reads the whole catalog.
    ///
    /// # Errors
    /// [`LinkError::Refused`] with busy while another host holds a lease,
    /// which the device drops three seconds after its last renewal.
    pub async fn attach(pipe: P, lease: u32) -> Result<Self, LinkError> {
        if lease == 0 {
            return Err(LinkError::Protocol("a lease ID is not zero"));
        }
        let started = pipe.elapsed();
        let mut client = Self {
            pipe,
            input: VecDeque::new(),
            decoder: Decoder::new(),
            lease,
            tag: 0,
            awaiting: None,
            reply: None,
            info: Info {
                max_message: 0,
                sets: 0,
                set_handles: 0,
                queue: 0,
                entries: 0,
                catalog_hash: 0,
                tick_us: 0,
                tick: 0,
                time_us: 0,
                boot_id: 0,
                build_id: [0; 20],
            },
            entries: Vec::new(),
            sets: Vec::new(),
            next_member: 0,
            last_ping: started,
            renewed: started,
            closed: None,
            diagnostics: Diagnostics::default(),
            trace: VecDeque::new(),
            trace_next: None,
            trace_rewind: true,
            trace_time_us: 0,
            trace_refused: None,
        };
        let info = client.request(wire::HELLO, &[wire::VERSION]).await?;
        client.info = parse_info(&info).ok_or(LinkError::Protocol("malformed hello reply"))?;
        client.sets = (0..client.info.sets).map(|_| None).collect();
        client.describe().await?;
        Ok(client)
    }

    async fn describe(&mut self) -> Result<(), LinkError> {
        let mut hash = wire::FNV_OFFSET;
        while self.entries.len() < usize::from(self.info.entries) {
            let first = self.entries.len() as u16;
            let page = self.request(wire::DESCRIBE, &first.to_le_bytes()).await?;
            let mut page = Reader(&page);
            let (Some(echo), Some(count)) = (page.u16(), page.u8()) else {
                return Err(self.close(LinkError::Protocol("malformed catalog page")));
            };
            // Every page before the end makes progress.
            if echo != first || count == 0 {
                return Err(self.close(LinkError::Protocol("catalog page out of order")));
            }
            for _ in 0..count {
                let before = page.0;
                let Some(entry) = parse_entry(&mut page) else {
                    return Err(self.close(LinkError::Protocol("malformed catalog entry")));
                };
                hash = wire::fnv1a(hash, &before[..before.len() - page.0.len()]);
                self.entries.push(entry);
            }
            if !page.is_empty() {
                return Err(self.close(LinkError::Protocol("malformed catalog page")));
            }
        }
        if self.entries.len() != usize::from(self.info.entries) || hash != self.info.catalog_hash {
            return Err(self.close(LinkError::Protocol("catalog does not match its hash")));
        }
        Ok(())
    }

    /// The limits and identity the device reported for this lease.
    pub fn info(&self) -> &Info {
        &self.info
    }

    /// The catalog, in handle order. It is fixed for the lease.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Counters for a status display.
    pub fn diagnostics(&self) -> &Diagnostics {
        &self.diagnostics
    }

    /// Why the attachment ended, if it has.
    pub fn closed(&self) -> Option<&LinkError> {
        self.closed.as_ref()
    }

    /// Ends the attachment and every watch on it.
    fn close(&mut self, error: LinkError) -> LinkError {
        if self.closed.is_none() {
            let reason = error.to_string();
            for set in self.sets.iter_mut().flatten() {
                for member in &mut set.members {
                    member.sink.fail(&reason);
                }
            }
            self.sets.iter_mut().for_each(|set| *set = None);
            self.closed = Some(error.clone());
        }
        error
    }

    fn check_open(&self) -> Result<(), LinkError> {
        match &self.closed {
            Some(_) => Err(LinkError::Closed),
            None => Ok(()),
        }
    }

    /// Receives for up to `wait` and handles whole frames, up to the reply
    /// a request waits for.
    async fn pump(&mut self, wait: Duration) -> Result<(), LinkError> {
        if self.input.is_empty() {
            let mut buffer = [0; 512];
            let count = match self.pipe.read(&mut buffer, wait).await {
                Ok(count) => count.min(buffer.len()),
                Err(error) => return Err(self.close(LinkError::Io(error.to_string()))),
            };
            self.input.extend(&buffer[..count]);
        }
        // What follows a reply can depend on it: the samples of a new set
        // need the layout its reply confirms. Leave them for the next call.
        while self.reply.is_none()
            && let Some(byte) = self.input.pop_front()
        {
            let message = match self.decoder.push(byte) {
                Some(Ok(message)) => message.to_vec(),
                Some(Err(_)) => {
                    self.diagnostics.bad_frames += 1;
                    continue;
                }
                None => continue,
            };
            self.message(&message)?;
        }
        Ok(())
    }

    fn message(&mut self, message: &[u8]) -> Result<(), LinkError> {
        let mut body = Reader(message);
        let (Some(kind), Some(lease)) = (body.u8(), body.u32()) else {
            self.diagnostics.stale_messages += 1;
            return Ok(());
        };
        // Check the lease before anything in the message is trusted.
        if lease != self.lease {
            self.diagnostics.stale_messages += 1;
        } else if kind == wire::SAMPLE {
            return self.sample(body);
        } else if let (Some(tag), Some(code)) = (body.u32(), body.u8())
            && self.awaiting == Some((kind, tag))
        {
            self.reply = Some((code, body.0.to_vec()));
        } else {
            self.diagnostics.stale_messages += 1;
        }
        Ok(())
    }

    fn sample(&mut self, mut body: Reader<'_>) -> Result<(), LinkError> {
        let (Some(stream), Some(sequence), Some(time_us)) = (body.u16(), body.u32(), body.u64())
        else {
            return Err(self.close(LinkError::Protocol("malformed sample")));
        };
        let entries = &self.entries;
        let Some(set) = (self.sets.iter_mut().flatten()).find(|set| set.stream == stream) else {
            self.diagnostics.stale_messages += 1;
            return Ok(());
        };
        let ahead = match set.missing(sequence, time_us, self.info.tick_us) {
            Ok(Some(ahead)) => ahead,
            Ok(None) => {
                self.diagnostics.stale_messages += 1;
                return Ok(());
            }
            Err(error) => return Err(self.close(error)),
        };
        let size: usize = set
            .layout
            .iter()
            .map(|&h| entries[usize::from(h)].width())
            .sum();
        if body.0.len() != size {
            return Err(self.close(LinkError::Protocol("sample does not match its set")));
        }
        let mut values = Vec::with_capacity(set.layout.len());
        for &handle in &set.layout {
            let entry = &entries[usize::from(handle)];
            let value = body
                .bytes(entry.width())
                .and_then(|bytes| entry.value(bytes));
            let Some(value) = value else {
                return Err(self.close(LinkError::Protocol("invalid sample value")));
            };
            values.push(value);
        }
        for member in &mut set.members {
            if ahead != 0 {
                // No lost frame has an observed time. The next one bounds it.
                member.sink.gap(time_us, u64::from(ahead), GAP_REASON);
            }
            let at = set.layout.iter().position(|&h| h == member.handle);
            if let Some(value) = at.and_then(|at| values.get(at)) {
                member.sink.sample(time_us, value.clone());
            }
        }
        set.next += u64::from(ahead) + 1;
        set.last_time_us = time_us;
        Ok(())
    }

    /// Sends one request and waits for its reply, handling samples meanwhile.
    async fn request(&mut self, kind: u8, body: &[u8]) -> Result<Vec<u8>, LinkError> {
        self.check_open()?;
        if kind != wire::HELLO
            && wire::REQUEST_HEADER + body.len() > usize::from(self.info.max_message)
        {
            return Err(LinkError::Refused(status::TOO_LARGE));
        }
        // A reply that never comes for a read or a renewal changed nothing.
        let attempts = match kind {
            wire::SUBSCRIBE | wire::UNSUBSCRIBE => 1,
            _ => 2,
        };
        for attempt in 0..attempts {
            // A repeated hello keeps its tag, so the device answers it again.
            if attempt == 0 || kind != wire::HELLO {
                let Some(tag) = self.tag.checked_add(1) else {
                    return Err(self.close(LinkError::Protocol("request tags are exhausted")));
                };
                self.tag = tag;
            }
            let mut message = vec![kind];
            message.extend(self.lease.to_le_bytes());
            message.extend(self.tag.to_le_bytes());
            message.extend(body);
            let mut encoded = [0; MAX_FRAME];
            let Some(len) = frame::encode(&message, kind == wire::HELLO, &mut encoded) else {
                return Err(LinkError::Refused(status::TOO_LARGE));
            };
            let sent = self.pipe.elapsed();
            if let Err(error) = self.pipe.write(&encoded[..len]).await {
                return Err(self.close(LinkError::Io(error.to_string())));
            }
            self.awaiting = Some((kind | wire::REPLY, self.tag));
            while let Some(left) = REPLY_TIMEOUT.checked_sub(self.pipe.elapsed() - sent)
                && !left.is_zero()
            {
                if let Err(error) = self.pump(left).await {
                    self.awaiting = None;
                    return Err(error);
                }
                let Some((code, reply)) = self.reply.take() else {
                    continue;
                };
                self.awaiting = None;
                return match code {
                    status::DONE => {
                        if matches!(kind, wire::HELLO | wire::PING) {
                            self.renewed = sent;
                        }
                        Ok(reply)
                    }
                    status::NO_SESSION => Err(self.close(LinkError::NoSession)),
                    code => Err(LinkError::Refused(code)),
                };
            }
            self.awaiting = None;
        }
        match kind {
            // Without the reply the host cannot know which layout is active.
            wire::SUBSCRIBE | wire::UNSUBSCRIBE => Err(self.close(LinkError::SubscriptionTimeout)),
            _ => Err(LinkError::Timeout),
        }
    }

    /// Reads up to 255 handles with one target timestamp.
    ///
    /// The device loads the values one after another in its transport
    /// context. Use a watch for values of one control tick.
    ///
    /// # Errors
    /// [`LinkError::Refused`] for a handle the link does not serve or a
    /// reply over the message limit. A fatal error ends the attachment.
    pub async fn read(&mut self, handles: &[u16]) -> Result<(u64, Vec<Value>), LinkError> {
        self.check_open()?;
        let Ok(count) = u8::try_from(handles.len()) else {
            return Err(LinkError::Refused(status::TOO_LARGE));
        };
        if let Some(code) = self.refusal(handles, |entry| entry.read) {
            return Err(LinkError::Refused(code));
        }
        let mut body = vec![count];
        body.extend(handles.iter().flat_map(|handle| handle.to_le_bytes()));
        let reply = self.request(wire::READ, &body).await?;
        let mut reply = Reader(&reply);
        let values = reply.u64().and_then(|time_us| {
            let values = handles.iter().map(|&handle| {
                let entry = &self.entries[usize::from(handle)];
                reply
                    .bytes(entry.width())
                    .and_then(|bytes| entry.value(bytes))
            });
            Some((time_us, values.collect::<Option<Vec<_>>>()?))
        });
        match values {
            Some(values) if reply.is_empty() => Ok(values),
            _ => Err(self.close(LinkError::Protocol("malformed read reply"))),
        }
    }

    /// Takes up to `limit` records of the device's task profiler, oldest
    /// first, and at most [`TRACE_BATCH`]. Empty when the device has none.
    ///
    /// Each request moves one message of records, about 30 events. The
    /// call stops at `limit`, at the first reply without a record or at a
    /// failure after the first record. The device also sends no more than
    /// the link has left beside the subscribed samples, so a call can
    /// return fewer records than are queued.
    ///
    /// A [`Kind::Lost`] stands for the events the device overwrote before
    /// they were asked for, and for the records of a reply that never
    /// arrived. After the latter the device sends every label again. So it
    /// does on the first call of an attachment and after
    /// [`Client::rewind_trace`].
    ///
    /// # Errors
    /// [`LinkError::Refused`] with unknown or not exposed, on every call,
    /// for a device without a profiler on this link. A fatal error ends
    /// the attachment.
    pub async fn drain_trace(&mut self, limit: u16) -> Result<Vec<TraceRecord>, LinkError> {
        self.check_open()?;
        if let Some(code) = self.trace_refused {
            return Err(LinkError::Refused(code));
        }
        let limit = usize::from(limit.min(TRACE_BATCH));
        let mut records = Vec::new();
        while records.len() < limit {
            if let Some(record) = self.trace.pop_front() {
                records.push(record);
                continue;
            }
            match self.fetch_trace(limit - records.len()).await {
                Ok(0) => break,
                Ok(_) => {}
                // The records already taken left the device for good.
                Err(_) if !records.is_empty() => break,
                Err(error) => return Err(error),
            }
        }
        Ok(records)
    }

    /// Makes the next [`Client::drain_trace`] start with the label of
    /// every task the device knows. A reader that starts late calls it.
    pub fn rewind_trace(&mut self) {
        self.trace_rewind = true;
    }

    /// One trace request for up to `want` records. Returns how many
    /// records it queued, a loss marker included.
    async fn fetch_trace(&mut self, want: usize) -> Result<usize, LinkError> {
        let want = want.min(usize::from(u8::MAX)) as u8;
        let flags = u8::from(self.trace_rewind) * wire::TRACE_REWIND;
        let reply = match self.request(wire::TRACE, &[flags, want]).await {
            Ok(reply) => reply,
            Err(LinkError::Refused(code @ (status::UNKNOWN | status::NOT_EXPOSED))) => {
                self.trace_refused = Some(code);
                return Err(LinkError::Refused(code));
            }
            Err(error) => return Err(error),
        };
        self.trace_rewind = false;
        let mut body = Reader(&reply);
        let (Some(first), Some(count)) = (body.u32(), body.u8()) else {
            return Err(self.close(LinkError::Protocol("malformed trace reply")));
        };
        let (mut codec, mut rest) = (Codec::new(), body.0);
        let batch: Option<Vec<_>> = (0..count).map(|_| codec.decode(&mut rest)).collect();
        let Some(batch) = batch.filter(|_| rest.is_empty() && count <= want) else {
            return Err(self.close(LinkError::Protocol("malformed trace record")));
        };
        let mut times = batch.iter().filter_map(|record| match record {
            Record::Event(event) => Some(event.time_us),
            Record::Task(_) => None,
        });
        let (oldest, newest) = (times.next(), times.next_back());
        let missed = self
            .trace_next
            .map_or(0, |expected| first.wrapping_sub(expected));
        if missed != 0 {
            // A reply did not arrive. Its labels are gone with its events.
            self.trace.push_back(TraceRecord::Event(Event {
                time_us: oldest.unwrap_or(self.trace_time_us),
                executor: 0,
                kind: Kind::Lost(missed),
            }));
            self.trace_rewind = true;
        }
        self.trace_next = Some(first.wrapping_add(u32::from(count)));
        self.trace_time_us = newest.or(oldest).unwrap_or(self.trace_time_us);
        self.trace
            .extend(batch.into_iter().map(|record| match record {
                Record::Event(event) => TraceRecord::Event(event),
                Record::Task(info) => TraceRecord::Task {
                    task: info.task,
                    name: info.name.into(),
                    period_us: info.period_us,
                    deadline_us: info.deadline_us,
                },
            }));
        Ok(usize::from(count) + usize::from(missed != 0))
    }

    /// The status the device would give for these handles.
    fn refusal(&self, handles: &[u16], served: impl Fn(&Entry) -> bool) -> Option<u8> {
        handles
            .iter()
            .find_map(|&handle| match self.entries.get(usize::from(handle)) {
                None => Some(status::UNKNOWN_HANDLE),
                Some(entry) if !served(entry) => Some(status::NOT_EXPOSED),
                Some(_) => None,
            })
    }

    /// Watches one handle every `period` control ticks.
    ///
    /// Watches with one period share a device set, so their values come
    /// from the same tick. Adding a handle replaces the set. Watches already
    /// in it keep their sampling phase and report any loss around the change.
    ///
    /// # Errors
    /// [`LinkError::Refused`] if the device has no free set, the set would
    /// exceed the message limit or the link budget, or the handle is not
    /// served. The watches already running are unchanged then.
    pub async fn watch(
        &mut self,
        handle: u16,
        period: u16,
        sink: Box<dyn Sink>,
    ) -> Result<MemberId, LinkError> {
        self.check_open()?;
        if let Some(code) = self.refusal(&[handle], |entry| entry.subscribe) {
            return Err(LinkError::Refused(code));
        }
        if period == 0 {
            return Err(LinkError::Refused(status::ZERO_PERIOD));
        }
        let room = usize::from(self.info.set_handles);
        let fits = |set: &Set| set.period == period && set.layout.len() < room;
        let has = |set: &Set| set.period == period && set.layout.contains(&handle);
        let position = |test: &dyn Fn(&Set) -> bool| {
            self.sets
                .iter()
                .position(|set| set.as_ref().is_some_and(test))
        };
        let slot = position(&has)
            .or_else(|| position(&fits))
            .or_else(|| self.sets.iter().position(Option::is_none))
            .ok_or(LinkError::Refused(status::BUSY))?;
        let mut layout = self.sets[slot]
            .as_ref()
            .map_or(Vec::new(), |set| set.layout.clone());
        if !layout.contains(&handle) {
            layout.push(handle);
            self.arrange(slot, period, layout).await?;
        }
        let id = MemberId(self.next_member);
        self.next_member += 1;
        let set = self.sets[slot].as_mut().ok_or(LinkError::Closed)?;
        set.members.push(Member { id, handle, sink });
        Ok(id)
    }

    /// Ends one watch. The last watch of a handle removes it from its set,
    /// and the last watch of a set frees the set.
    ///
    /// # Errors
    /// A fatal error ends the attachment. An unknown ID does nothing.
    pub async fn unwatch(&mut self, id: MemberId) -> Result<(), LinkError> {
        self.check_open()?;
        let found = self.sets.iter().enumerate().find_map(|(slot, set)| {
            let at = set
                .as_ref()?
                .members
                .iter()
                .position(|member| member.id == id)?;
            Some((slot, at))
        });
        let Some((slot, at)) = found else {
            return Ok(());
        };
        let set = self.sets[slot].as_mut().ok_or(LinkError::Closed)?;
        let handle = set.members.remove(at).handle;
        if set.members.iter().any(|member| member.handle == handle) {
            return Ok(());
        }
        let period = set.period;
        let layout = set
            .layout
            .iter()
            .copied()
            .filter(|&h| h != handle)
            .collect();
        self.arrange(slot, period, layout).await
    }

    /// Ends every stream on the device and forgets its watches. No sink
    /// hears of it: the owner that calls this has closed them already.
    ///
    /// # Errors
    /// A fatal error ends the attachment.
    pub async fn release(&mut self) -> Result<(), LinkError> {
        self.check_open()?;
        for slot in 0..self.sets.len() {
            let Some(set) = self.sets[slot].as_mut() else {
                continue;
            };
            set.members.clear();
            let period = set.period;
            self.arrange(slot, period, Vec::new()).await?;
        }
        Ok(())
    }

    /// Replaces the layout of one device set and settles the stream it ends.
    async fn arrange(
        &mut self,
        slot: usize,
        period: u16,
        layout: Vec<u16>,
    ) -> Result<(), LinkError> {
        let (kind, body) = if layout.is_empty() {
            let stream = self.sets[slot].as_ref().map_or(0, |set| set.stream);
            (wire::UNSUBSCRIBE, stream.to_le_bytes().to_vec())
        } else {
            let mut body = vec![slot as u8];
            body.extend(period.to_le_bytes());
            body.push(layout.len() as u8);
            body.extend(layout.iter().flat_map(|handle| handle.to_le_bytes()));
            (wire::SUBSCRIBE, body)
        };
        let mut reply = self.request(kind, &body).await;
        for _ in 0..BUSY_RETRIES {
            if reply != Err(LinkError::Refused(status::BUSY)) {
                break;
            }
            let until = self.pipe.elapsed() + BUSY_WAIT;
            while let Some(left) = until.checked_sub(self.pipe.elapsed())
                && !left.is_zero()
            {
                self.pump(left).await?;
            }
            reply = self.request(kind, &body).await;
        }
        let reply = reply?;
        let mut reply = Reader(&reply);
        let stream = if layout.is_empty() {
            Some(0)
        } else {
            reply.u16()
        };
        let (Some(stream), Some(previous), Some(cutover_us)) = (stream, reply.u32(), reply.u64())
        else {
            return Err(self.close(LinkError::Protocol("malformed subscription reply")));
        };
        if !reply.is_empty()
            || (!layout.is_empty()
                && (stream == 0 || self.sets.iter().flatten().any(|s| s.stream == stream)))
        {
            return Err(self.close(LinkError::Protocol("invalid subscription reply")));
        }
        let mut set = Set {
            period,
            stream,
            layout,
            next: 0,
            last_time_us: cutover_us,
            members: Vec::new(),
        };
        if let Some(ended) = self.sets[slot].as_mut() {
            // The device drained the old stream before this reply, so its
            // final sequence settles any loss at the tail.
            // Keep the old members attached until validation succeeds so
            // close() can notify them if the cutover is invalid.
            let missing = match ended.missing(previous, cutover_us, self.info.tick_us) {
                Ok(Some(count)) => count,
                Ok(None) => {
                    return Err(
                        self.close(LinkError::Protocol("subscription change went backward"))
                    );
                }
                Err(error) => return Err(self.close(error)),
            };
            if missing != 0 {
                for member in &mut ended.members {
                    member
                        .sink
                        .gap(cutover_us, u64::from(missing), CUTOVER_REASON);
                }
            }
            set.members = std::mem::take(&mut ended.members);
        }
        self.sets[slot] = (!set.layout.is_empty()).then_some(set);
        Ok(())
    }

    /// Receives for up to `wait`, and renews the lease once a second. Call
    /// it in a loop while the attachment lives.
    ///
    /// # Errors
    /// A fatal error ends the attachment and every watch: a pipe failure, a
    /// device that reset or dropped the lease, or a protocol violation.
    pub async fn service(&mut self, wait: Duration) -> Result<(), LinkError> {
        self.check_open()?;
        let now = self.pipe.elapsed();
        if now - self.renewed >= LEASE {
            return Err(self.close(LinkError::LeaseLost));
        }
        let since = now - self.last_ping;
        if since < PING_INTERVAL {
            return self.pump(wait.min(PING_INTERVAL - since)).await;
        }
        self.last_ping = now;
        match self.request(wire::PING, &[]).await {
            Ok(reply) => {
                let mut reply = Reader(&reply);
                let (Some(time), Some(errors), Some(count)) =
                    (reply.u64(), reply.u16(), reply.u8())
                else {
                    return Err(self.close(LinkError::Protocol("malformed ping reply")));
                };
                let Some(drops) = (0..count)
                    .map(|_| Some((reply.u16()?, reply.u32()?)))
                    .collect::<Option<Vec<_>>>()
                    .filter(|_| reply.is_empty() && count <= self.info.sets)
                else {
                    return Err(self.close(LinkError::Protocol("invalid ping stream list")));
                };
                self.diagnostics.device_time_us = Some(time);
                self.diagnostics.device_rx_errors = errors;
                self.diagnostics.device_dropped = drops;
                Ok(())
            }
            // The next renewal can still arrive inside the lease.
            Err(LinkError::Timeout) => Ok(()),
            Err(error) => Err(error),
        }
    }
}

fn parse_info(body: &[u8]) -> Option<Info> {
    let mut body = Reader(body);
    if body.u8()? != wire::VERSION {
        return None;
    }
    let info = Info {
        max_message: body.u8()?,
        sets: body.u8()?,
        set_handles: body.u8()?,
        queue: body.u16()?,
        entries: body.u16()?,
        catalog_hash: body.u32()?,
        tick_us: body.u32()?,
        tick: body.u32()?,
        time_us: body.u64()?,
        boot_id: body.u64()?,
        build_id: body.bytes(20)?.try_into().ok()?,
    };
    body.is_empty().then_some(info)
}

fn parse_entry(page: &mut Reader<'_>) -> Option<Entry> {
    let ty = match page.u8()? {
        1 => ScalarType::Bool,
        2 => ScalarType::U8,
        3 => ScalarType::I8,
        4 => ScalarType::U16,
        5 => ScalarType::I16,
        6 => ScalarType::U32,
        7 => ScalarType::I32,
        8 => ScalarType::F32,
        _ => return None,
    };
    let (operations, entry_flags) = (page.u8()?, page.u8()?);
    let mut text = || {
        let len = usize::from(page.u8()?);
        String::from_utf8(page.bytes(len)?.to_vec()).ok()
    };
    let (id, unit) = (text()?, text()?);
    let mut bound = || page.u32().map(f32::from_bits);
    let limits = match entry_flags & (flags::RANGE | flags::EITHER) {
        0 => None,
        flags::RANGE => Some(Limits::F32(bound()?, bound()?)),
        flags::EITHER => Some(Limits::F32Either(bound()?, bound()?)),
        _ => return None,
    };
    let role = |bit, role| (entry_flags & bit != 0).then_some(role);
    Some(Entry {
        id,
        ty,
        read: operations & ops::READ != 0,
        subscribe: operations & ops::SUBSCRIBE != 0,
        roles: [
            role(flags::SIGNAL, Role::Signal),
            role(flags::PARAMETER, Role::Parameter),
        ]
        .into_iter()
        .flatten()
        .collect(),
        unit: (!unit.is_empty()).then_some(unit),
        limits,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sequence_wrap_preserves_gaps_but_rejects_ambiguous_spans() {
        let mut set = Set {
            period: 2,
            stream: 1,
            layout: vec![0],
            next: u64::from(u32::MAX),
            last_time_us: 100,
            members: vec![],
        };
        // Lose the last counter value before wrap and the first two after it.
        assert_eq!(set.missing(2, 8100, 1000), Ok(Some(3)));
        set.next += 4;
        set.last_time_us = 8100;
        assert_eq!(set.missing(3, 10100, 1000), Ok(Some(0)));
        assert_eq!(set.missing(u32::MAX, 2100, 1000), Ok(None));
        assert!(set.missing(3, 8099, 1000).is_err());
        assert!(set.missing(3 + (1 << 31), 10100, 1000).is_err());
        let boundary = set.last_time_us + (1_u64 << 31) * 2000;
        assert_eq!(set.missing(3, boundary - 1, 1000), Ok(Some(0)));
        assert!(set.missing(3, boundary, 1000).is_err());
    }
}
