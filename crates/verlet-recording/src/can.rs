//! Bus captures: the raw events of one CAN bus on their own channel.
use crate::{
    DESCRIPTOR, Error, MAX_BYTES, MAX_EVENTS, MAX_FRAME,
    capture::{Budget, create, write},
    wire::Finish,
};
use prost::Message;
use std::{
    collections::HashMap,
    num::NonZeroU64,
    path::Path,
    time::{Duration, Instant},
};
use verlet_can::{
    Body, BusErrorKind, BusEvent, BusInfo, CanId, Clock, ControllerState, Decoder, Description,
    ErrorLevel, Frame, FrameKind, FrameReceive, Frames, IdMask, MAX_DESCRIPTIONS, Mode, Stage,
};
use verlet_wire::pb::{
    CanBatch, CanDeclaration, CanDescription, CanDropped, CanEvent, CanEvents, CanFrame, CanIdMask,
    CanState, can_batch, can_event,
};

const SCHEMA: &str = "verlet.v1.CanBatch";
const TOPIC: &str = "/verlet/can/";
/// The most bus channels one file holds.
const MAX_BUSES: usize = 16;
// A reader decodes one batch before it can count the events. These two
// bound that step. The writer stays well inside both.
const MAX_BATCH_BYTES: usize = 256 * 1024;
const MAX_BATCH_EVENTS: usize = 1024;
const WRITE_BATCH_EVENTS: usize = 256;
// More than the bytes that wrap a batch of events in its message.
const BATCH_OVERHEAD: usize = 8;

/// Final counts of one bus capture.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct BusStats {
    /// Events written, of every kind.
    pub events: u64,
    /// Received and echoed frames among them.
    pub frames: u64,
    /// Loss reports among them, from any stage.
    pub loss_reports: u64,
}

/// One reader of a bus, ready to be written to a file.
pub struct BusCapture {
    declaration: CanBatch,
    topic: String,
    metadata: [(String, String); 3],
    frames: Frames,
}

impl std::fmt::Debug for BusCapture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BusCapture")
            .field("topic", &self.topic)
            .finish_non_exhaustive()
    }
}

impl BusCapture {
    /// Prepares a capture of the events `frames` receives from now on.
    ///
    /// `info` holds the bus facts that the adapter confirmed. The file
    /// stores each description in full, so replay can decode the frames
    /// without the project directory. Pass none to record frames only.
    ///
    /// # Errors
    /// Rejects invalid bus facts, descriptions that overlap and a
    /// declaration beyond the recording limits.
    pub fn new(
        info: &BusInfo,
        descriptions: &[Description],
        frames: Frames,
    ) -> Result<Self, Error> {
        if !info.is_valid() {
            return Err(Error::Invalid("invalid bus declaration"));
        }
        Decoder::new(descriptions).map_err(|_| Error::Invalid("conflicting bus descriptions"))?;
        let declaration = CanBatch {
            body: Some(can_batch::Body::Start(CanDeclaration {
                bus: info.name.clone(),
                adapter: info.adapter.clone(),
                bitrate: info.bitrate,
                data_bitrate: info.data_bitrate,
                mode: info.mode.to_string(),
                clock: info.clock.to_string(),
                source_filters: info
                    .source_filters
                    .iter()
                    .map(|filter| CanIdMask {
                        id: filter.id.raw(),
                        extended: filter.id.is_extended(),
                        mask: filter.mask,
                    })
                    .collect(),
                descriptions: descriptions
                    .iter()
                    .map(|d| CanDescription {
                        sha256: d.sha256().to_vec(),
                        source: d.source().into(),
                    })
                    .collect(),
            })),
        };
        if declaration.encoded_len() > MAX_FRAME {
            return Err(Error::Invalid("bus declaration exceeds recording limits"));
        }
        Ok(Self {
            declaration,
            topic: format!("{TOPIC}{}", info.name),
            metadata: [
                ("adapter".into(), info.adapter.clone()),
                ("mode".into(), info.mode.to_string()),
                ("clock".into(), info.clock.to_string()),
            ],
            frames,
        })
    }

    /// Records until `stop` returns true, the bus closes or the optional
    /// event count is reached. Call on a worker thread. An existing file is
    /// never replaced.
    ///
    /// `stop` runs on the writer thread before each batch, at least every
    /// few milliseconds, with the counts so far. The first call follows
    /// successful file creation.
    ///
    /// # Errors
    /// Returns file errors. Returns [`Error::Limit`] once the capture
    /// reaches a recording limit. The file is then complete and playable,
    /// and its bus carries the `recording_limit` diagnostic.
    pub fn write(
        self,
        path: impl AsRef<Path>,
        limit: Option<NonZeroU64>,
        stop: impl FnMut(BusStats) -> bool,
    ) -> Result<BusStats, Error> {
        let budget = Budget {
            bytes: MAX_BYTES,
            events: MAX_EVENTS,
        };
        self.write_bounded(path.as_ref(), limit, stop, budget)
    }

    fn write_bounded(
        mut self,
        path: &Path,
        limit: Option<NonZeroU64>,
        mut stop: impl FnMut(BusStats) -> bool,
        mut budget: Budget,
    ) -> Result<BusStats, Error> {
        // The declaration counts against the bytes and is no event.
        budget.bytes = budget
            .bytes
            .checked_sub(self.declaration.encoded_len())
            .ok_or(Error::Invalid("bus declaration exceeds recording limits"))?;
        let (mut writer, start) = create(path)?;
        let schema = writer.add_schema(SCHEMA, "protobuf", DESCRIPTOR)?;
        let channel = writer.add_channel(
            schema,
            &self.topic,
            "protobuf",
            &self.metadata.into_iter().collect(),
        )?;
        write(&mut writer, channel, start, &self.declaration)?;
        let clock = Instant::now();
        let now = || start.saturating_add(clock.elapsed().as_nanos() as u64);
        let room = |stats: &BusStats| limit.is_none_or(|n| stats.events < n.get());
        let mut stats = BusStats::default();
        let mut limited = false;
        let mut open = true;
        while open && !limited && room(&stats) && !stop(stats) {
            let mut events = vec![];
            while events.len() < WRITE_BATCH_EVENTS && room(&stats) {
                // Wait briefly for the first event, then take what is ready.
                let received = if events.is_empty() {
                    self.frames.recv_timeout(Duration::from_millis(5))
                } else {
                    self.frames.try_recv()
                };
                let event = match received {
                    FrameReceive::Event(event) => event,
                    FrameReceive::TimedOut => break,
                    FrameReceive::Closed => {
                        open = false;
                        break;
                    }
                };
                let encoded = encode(&event);
                // The event's bytes inside the batch, plus the batch itself once.
                let len = encoded.encoded_len();
                let mut cost = len + 1 + prost::length_delimiter_len(len);
                if events.is_empty() {
                    cost += BATCH_OVERHEAD;
                }
                if !budget.take(cost) {
                    limited = true;
                    break;
                }
                stats.events += 1;
                match event.body {
                    Body::Rx(_) | Body::TxEcho(_) => stats.frames += 1,
                    Body::Dropped { .. } => stats.loss_reports += 1,
                    Body::State(_) | Body::BusError(_) => {}
                }
                events.push(encoded);
            }
            if !events.is_empty() {
                let batch = CanBatch {
                    body: Some(can_batch::Body::Events(CanEvents { events })),
                };
                write(&mut writer, channel, now(), &batch)?;
            }
        }
        let mut end = Finish::default();
        if limited {
            end.code = "recording_limit".into();
            end.message = Error::Limit.to_string();
        }
        let end = CanBatch {
            body: Some(can_batch::Body::Finish(end)),
        };
        write(&mut writer, channel, now(), &end)?;
        writer.finish()?;
        std::io::Write::flush(&mut writer.into_inner())?;
        if limited {
            return Err(Error::Limit);
        }
        Ok(stats)
    }
}

fn encode_frame(frame: &Frame) -> CanFrame {
    let (fd, remote, brs, esi) = match frame.kind() {
        FrameKind::Classic { remote } => (false, remote, false, false),
        FrameKind::Fd { brs, esi } => (true, false, brs, esi),
    };
    CanFrame {
        id: frame.id().raw(),
        extended: frame.id().is_extended(),
        fd,
        remote,
        brs,
        esi,
        dlc: frame.dlc().map(u32::from),
        data: frame.data().to_vec(),
    }
}

fn encode(event: &BusEvent) -> CanEvent {
    let body = match &event.body {
        Body::Rx(frame) => can_event::Body::Rx(encode_frame(frame)),
        Body::TxEcho(frame) => can_event::Body::TxEcho(encode_frame(frame)),
        Body::Dropped { stage, count } => can_event::Body::Dropped(CanDropped {
            stage: stage.to_string(),
            count: *count,
        }),
        Body::State(state) => can_event::Body::State(CanState {
            level: state.level.to_string(),
            tx_errors: state.tx_errors.map(u32::from),
            rx_errors: state.rx_errors.map(u32::from),
        }),
        Body::BusError(kind) => can_event::Body::BusError(kind.to_string()),
    };
    CanEvent {
        sequence: event.sequence,
        host_us: event.host_us,
        adapter_us: event.adapter_us,
        body: Some(body),
    }
}

const BAD_EVENT: Error = Error::Invalid("invalid bus event");

fn decode_frame(frame: CanFrame) -> Result<Frame, Error> {
    let kind = match (frame.fd, frame.remote, frame.brs || frame.esi) {
        (false, remote, false) => FrameKind::Classic { remote },
        (true, false, _) => FrameKind::Fd {
            brs: frame.brs,
            esi: frame.esi,
        },
        _ => return Err(BAD_EVENT),
    };
    let id = CanId::new(frame.id, frame.extended).ok_or(BAD_EVENT)?;
    let dlc = match frame.dlc {
        Some(dlc) => Some(u8::try_from(dlc).map_err(|_| BAD_EVENT)?),
        None => None,
    };
    Frame::new(id, kind, dlc, &frame.data).map_err(|_| BAD_EVENT)
}

fn decode(event: CanEvent) -> Result<BusEvent, Error> {
    let counter = |n: Option<u32>| match n {
        Some(n) => u16::try_from(n).map(Some).map_err(|_| BAD_EVENT),
        None => Ok(None),
    };
    let body = match event.body.ok_or(BAD_EVENT)? {
        can_event::Body::Rx(frame) => Body::Rx(decode_frame(frame)?),
        can_event::Body::TxEcho(frame) => Body::TxEcho(decode_frame(frame)?),
        can_event::Body::Dropped(dropped) => Body::Dropped {
            stage: Stage::from_name(&dropped.stage).ok_or(BAD_EVENT)?,
            count: dropped.count,
        },
        can_event::Body::State(state) => Body::State(ControllerState {
            level: ErrorLevel::from_name(&state.level).ok_or(BAD_EVENT)?,
            tx_errors: counter(state.tx_errors)?,
            rx_errors: counter(state.rx_errors)?,
        }),
        can_event::Body::BusError(kind) => {
            Body::BusError(BusErrorKind::from_name(&kind).ok_or(BAD_EVENT)?)
        }
    };
    Ok(BusEvent {
        sequence: event.sequence,
        host_us: event.host_us,
        adapter_us: event.adapter_us,
        body,
    })
}

/// One recorded bus: its declaration and every event, in bus order.
#[derive(Clone, Debug)]
pub struct Bus {
    info: BusInfo,
    descriptions: Vec<Description>,
    events: Vec<BusEvent>,
    /// Recorder offset of each batch and the index of its first event.
    batches: Vec<(u64, usize)>,
    failure: Option<(String, String)>,
}

impl Bus {
    /// The bus facts the adapter confirmed at capture.
    pub fn info(&self) -> &BusInfo {
        &self.info
    }
    /// The descriptions in use at capture, as stored in the file. Replay
    /// may decode with these or with any other description.
    pub fn descriptions(&self) -> &[Description] {
        &self.descriptions
    }
    /// Every event, exactly as captured. Sequences increase. A step
    /// larger than one means the recorder filtered or lost events there.
    pub fn events(&self) -> &[BusEvent] {
        &self.events
    }
    /// Events from the first batch the recorder wrote at or after a host
    /// offset in microseconds. A batch shares one recorder time. Use each
    /// event's own times to order events within it.
    pub fn seek(&self, elapsed_us: u64) -> &[BusEvent] {
        let batch = self.batches.partition_point(|(at, _)| *at < elapsed_us);
        let first = self.batches.get(batch).map_or(self.events.len(), |b| b.1);
        &self.events[first..]
    }
    /// The code and message of a capture that ended on a diagnostic.
    pub fn failure(&self) -> Option<(&str, &str)> {
        let (code, message) = self.failure.as_ref()?;
        Some((code, message))
    }
}

fn bus(declaration: CanDeclaration, topic: &str) -> Result<Bus, Error> {
    const BAD: Error = Error::Invalid("invalid bus declaration");
    let source_filters = declaration
        .source_filters
        .iter()
        .map(|filter| {
            Some(IdMask {
                id: CanId::new(filter.id, filter.extended)?,
                mask: filter.mask,
            })
        })
        .collect::<Option<_>>()
        .ok_or(BAD)?;
    let info = BusInfo {
        name: declaration.bus,
        adapter: declaration.adapter,
        bitrate: declaration.bitrate,
        data_bitrate: declaration.data_bitrate,
        mode: Mode::from_name(&declaration.mode).ok_or(BAD)?,
        clock: Clock::from_name(&declaration.clock).ok_or(BAD)?,
        source_filters,
    };
    if !info.is_valid()
        || topic.strip_prefix(TOPIC) != Some(&info.name)
        || declaration.descriptions.len() > MAX_DESCRIPTIONS
    {
        return Err(BAD);
    }
    let descriptions = declaration
        .descriptions
        .into_iter()
        .map(|stored| {
            let description = Description::parse(&stored.source).map_err(|_| BAD)?;
            if description.sha256()[..] != stored.sha256[..] {
                return Err(BAD);
            }
            Ok(description)
        })
        .collect::<Result<Vec<_>, _>>()?;
    Decoder::new(&descriptions).map_err(|_| BAD)?;
    Ok(Bus {
        info,
        descriptions,
        events: vec![],
        batches: vec![],
        failure: None,
    })
}

// Field numbers of the parts of a `CanBatch`.
const EVENTS: u8 = 2;

/// The field number of a message that holds exactly one length-delimited
/// field, which is how every writer encodes a `CanBatch` or `TraceBatch`.
pub(crate) fn part(mut data: &[u8]) -> Option<u8> {
    let tag = *data.split_off_first()?;
    let len = prost::encoding::decode_varint(&mut data).ok()?;
    (tag & 0x87 == 2 && len == data.len() as u64).then_some(tag >> 3)
}

/// Whether a message belongs to a bus channel. The topic and the schema
/// only go together, which [`Buses::read`] checks.
pub(crate) fn claims(message: &mcap::Message<'_>) -> bool {
    let channel = &message.channel;
    channel.topic.starts_with(TOPIC) || channel.schema.as_ref().is_some_and(|s| s.name == SCHEMA)
}

/// The bus channels of a file while it is read.
#[derive(Default)]
pub(crate) struct Buses {
    buses: Vec<Bus>,
    /// Channel ID to bus index. `None` once the channel finished.
    open: HashMap<u16, Option<usize>>,
    events: usize,
}

impl Buses {
    /// Events decoded so far, across all buses.
    pub(crate) fn events(&self) -> usize {
        self.events
    }

    /// Checks one message of a bus channel and keeps its events. `room` is
    /// the number of events the playback budget still allows. Returns the
    /// bytes the message counts against that budget.
    pub(crate) fn read(
        &mut self,
        message: &mcap::Message<'_>,
        elapsed_us: u64,
        room: usize,
    ) -> Result<usize, Error> {
        let channel = &message.channel;
        if !channel.topic.starts_with(TOPIC)
            || channel.message_encoding != "protobuf"
            || !channel
                .schema
                .as_ref()
                .is_some_and(|s| s.name == SCHEMA && s.encoding == "protobuf")
        {
            return Err(Error::Invalid("unsupported MCAP schema"));
        }
        // Find the message's part before decoding it. A batch of events must
        // be small, so that decoding one cannot outgrow the playback budget.
        let part = part(&message.data).ok_or(Error::Invalid("invalid Verlet protobuf"))?;
        if part == EVENTS && message.data.len() > MAX_BATCH_BYTES {
            return Err(Error::Invalid("capture exceeds playback budget"));
        }
        let batch = CanBatch::decode(message.data.as_ref())
            .map_err(|_| Error::Invalid("invalid Verlet protobuf"))?;
        match batch
            .body
            .ok_or(Error::Invalid("invalid Verlet protobuf"))?
        {
            can_batch::Body::Start(declaration) => {
                let bus = bus(declaration, &channel.topic)?;
                if self.buses.len() == MAX_BUSES
                    || self.buses.iter().any(|b| b.info.name == bus.info.name)
                    || self
                        .open
                        .insert(channel.id, Some(self.buses.len()))
                        .is_some()
                {
                    return Err(Error::Invalid("invalid bus declaration"));
                }
                self.buses.push(bus);
                Ok(message.data.len())
            }
            can_batch::Body::Finish(end) => {
                let (slot, bus) = self.open_bus(channel.id)?;
                *slot = None;
                if !end.code.is_empty() {
                    bus.failure = Some((end.code, end.message));
                }
                Ok(0)
            }
            can_batch::Body::Events(batch) => {
                let count = batch.events.len();
                if count == 0 || count > MAX_BATCH_EVENTS {
                    return Err(Error::Invalid("invalid bus batch"));
                }
                if count > room {
                    return Err(Error::Invalid("capture exceeds playback budget"));
                }
                let (_, bus) = self.open_bus(channel.id)?;
                bus.batches.push((elapsed_us, bus.events.len()));
                for event in batch.events {
                    let event = decode(event)?;
                    if bus.events.last().is_some_and(|last| {
                        event.sequence <= last.sequence || event.host_us < last.host_us
                    }) {
                        return Err(Error::Invalid("inconsistent bus sequence or host clock"));
                    }
                    bus.events.push(event);
                }
                self.events += count;
                Ok(message.data.len())
            }
        }
    }

    fn open_bus(&mut self, channel: u16) -> Result<(&mut Option<usize>, &mut Bus), Error> {
        const CLOSED: Error = Error::Invalid("event outside an open bus");
        let slot = self.open.get_mut(&channel).ok_or(CLOSED)?;
        let bus = &mut self.buses[slot.ok_or(CLOSED)?];
        Ok((slot, bus))
    }

    /// The buses of a complete file.
    pub(crate) fn finish(self) -> Result<Vec<Bus>, Error> {
        if self.open.values().any(Option::is_some) {
            return Err(Error::Invalid("unfinished recording"));
        }
        Ok(self.buses)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Capture, Recording, Request};
    use std::{borrow::Cow, fs::File, io::BufReader, io::BufWriter, num::NonZeroUsize, sync::Arc};
    use verlet_can::{Filter, Report, Ring};

    const BENCH: &str = "/verlet/can/bench";

    fn message(topic: &str, schema: &str, channel: u16, data: Vec<u8>) -> mcap::Message<'static> {
        mcap::Message {
            channel: Arc::new(mcap::Channel {
                id: channel,
                topic: topic.into(),
                schema: Some(Arc::new(mcap::Schema {
                    id: 1,
                    name: schema.into(),
                    encoding: "protobuf".into(),
                    data: Cow::Borrowed(&[]),
                })),
                message_encoding: "protobuf".into(),
                metadata: Default::default(),
            }),
            sequence: 0,
            log_time: 0,
            publish_time: 0,
            data: Cow::Owned(data),
        }
    }

    fn declaration() -> CanDeclaration {
        CanDeclaration {
            bus: "bench".into(),
            adapter: "virtual".into(),
            bitrate: 1_000_000,
            data_bitrate: Some(5_000_000),
            mode: "read_only".into(),
            clock: "host".into(),
            source_filters: vec![CanIdMask {
                id: 0x120,
                extended: false,
                mask: 0x7F0,
            }],
            descriptions: vec![],
        }
    }

    fn start(declaration: CanDeclaration) -> CanBatch {
        CanBatch {
            body: Some(can_batch::Body::Start(declaration)),
        }
    }

    fn events(events: Vec<CanEvent>) -> CanBatch {
        CanBatch {
            body: Some(can_batch::Body::Events(CanEvents { events })),
        }
    }

    fn finish() -> CanBatch {
        CanBatch {
            body: Some(can_batch::Body::Finish(Finish::default())),
        }
    }

    fn frame() -> Frame {
        Frame::classic(CanId::Standard(0x123), &[1, 2, 3]).unwrap()
    }

    fn rx(sequence: u64, host_us: u64) -> CanEvent {
        encode(&BusEvent {
            sequence,
            host_us,
            adapter_us: None,
            body: Body::Rx(frame()),
        })
    }

    /// Reads the batches of one channel, each at its index as recorder time.
    fn read(batches: &[CanBatch]) -> Result<Vec<Bus>, Error> {
        let mut buses = Buses::default();
        for (at, batch) in batches.iter().enumerate() {
            let message = message(BENCH, SCHEMA, 1, batch.encode_to_vec());
            buses.read(&message, at as u64, MAX_EVENTS)?;
        }
        buses.finish()
    }

    /// A complete channel around one changed event.
    fn with_event(change: impl Fn(&mut CanEvent)) -> Result<Vec<Bus>, Error> {
        let mut event = rx(1, 10);
        change(&mut event);
        let batch = events(vec![rx(0, 10), event, rx(5, 20)]);
        read(&[start(declaration()), batch, finish()])
    }

    fn with_frame(change: impl Fn(&mut CanFrame)) -> Result<Vec<Bus>, Error> {
        with_event(|event| match &mut event.body {
            Some(can_event::Body::Rx(frame)) => change(frame),
            _ => panic!("a received frame"),
        })
    }

    fn with_declaration(change: impl Fn(&mut CanDeclaration)) -> Result<Vec<Bus>, Error> {
        let mut declaration = declaration();
        change(&mut declaration);
        read(&[start(declaration), finish()])
    }

    #[test]
    fn a_complete_channel_reads_and_seeks_by_batch() {
        let batches = [
            start(declaration()),
            events(vec![rx(0, 10), rx(1, 10)]),
            events(vec![rx(5, 20)]),
            finish(),
        ];
        let buses = read(&batches).unwrap();
        let [bus] = &buses[..] else {
            panic!("one bus");
        };
        assert_eq!(bus.info().mode, Mode::ReadOnly);
        assert_eq!(bus.info().data_bitrate, Some(5_000_000));
        assert_eq!(
            bus.info().source_filters,
            [IdMask {
                id: CanId::Standard(0x120),
                mask: 0x7F0
            }]
        );
        let sequences =
            |events: &[BusEvent]| -> Vec<u64> { events.iter().map(|e| e.sequence).collect() };
        assert_eq!(sequences(bus.events()), [0, 1, 5]);
        // The batches were written at recorder offsets 1 and 2.
        assert_eq!(sequences(bus.seek(1)), [0, 1, 5]);
        assert_eq!(sequences(bus.seek(2)), [5]);
        assert!(bus.seek(3).is_empty());
        assert!(with_event(|_| {}).is_ok());

        // A finish may carry a diagnostic. A declaration alone is a valid capture.
        let mut end = finish();
        end.body = Some(can_batch::Body::Finish(Finish {
            code: "recording_limit".into(),
            message: "full".into(),
        }));
        let buses = read(&[start(declaration()), end]).unwrap();
        assert_eq!(buses[0].failure(), Some(("recording_limit", "full")));
        assert!(buses[0].events().is_empty());
    }

    #[test]
    fn a_broken_channel_is_rejected() {
        let batch = || events(vec![rx(0, 10)]);
        let broken: [(&str, Vec<CanBatch>); 9] = [
            ("no declaration", vec![batch(), finish()]),
            ("finish only", vec![finish()]),
            ("unfinished", vec![start(declaration()), batch()]),
            (
                "events after the finish",
                vec![start(declaration()), finish(), batch()],
            ),
            (
                "two finishes",
                vec![start(declaration()), finish(), finish()],
            ),
            (
                "two declarations",
                vec![start(declaration()), start(declaration()), finish()],
            ),
            (
                "empty batch",
                vec![start(declaration()), events(vec![]), finish()],
            ),
            (
                "oversized batch",
                vec![
                    start(declaration()),
                    events((0..=MAX_BATCH_EVENTS as u64).map(|n| rx(n, 0)).collect()),
                    finish(),
                ],
            ),
            (
                "sequence repeats across batches",
                vec![start(declaration()), batch(), batch(), finish()],
            ),
        ];
        for (case, batches) in broken {
            assert!(read(&batches).is_err(), "{case}");
        }
        let full = events((0..MAX_BATCH_EVENTS as u64).map(|n| rx(n, 0)).collect());
        assert!(read(&[start(declaration()), full, finish()]).is_ok());

        type Event = fn(&mut CanEvent);
        let events: [(&str, Event); 9] = [
            ("sequence repeats", |e| e.sequence = 0),
            ("sequence passes the next", |e| e.sequence = 5),
            ("host time moves back", |e| e.host_us = 9),
            ("host time passes the next", |e| e.host_us = 21),
            ("no body", |e| e.body = None),
            ("unknown stage", |e| {
                e.body = Some(can_event::Body::Dropped(CanDropped {
                    stage: "cable".into(),
                    count: None,
                }))
            }),
            ("unknown level", |e| {
                e.body = Some(can_event::Body::State(CanState {
                    level: "sleeping".into(),
                    ..Default::default()
                }))
            }),
            ("counter out of range", |e| {
                e.body = Some(can_event::Body::State(CanState {
                    level: "bus_off".into(),
                    tx_errors: Some(65_536),
                    rx_errors: None,
                }))
            }),
            ("unknown bus error", |e| {
                e.body = Some(can_event::Body::BusError("noise".into()))
            }),
        ];
        for (case, change) in events {
            assert!(with_event(change).is_err(), "{case}");
        }
        // The valid neighbors of those events.
        assert!(with_event(|e| e.sequence = 4).is_ok());
        assert!(with_event(|e| e.adapter_us = Some(0)).is_ok());
        assert!(
            with_event(|e| {
                e.body = Some(can_event::Body::State(CanState {
                    level: "bus_off".into(),
                    tx_errors: Some(65_535),
                    rx_errors: None,
                }))
            })
            .is_ok()
        );

        type Change = fn(&mut CanFrame);
        let frames: [(&str, Change); 10] = [
            ("standard identifier too wide", |f| f.id = 0x800),
            ("extended identifier too wide", |f| {
                f.extended = true;
                f.id = 0x2000_0000;
            }),
            ("remote frame with data", |f| f.remote = true),
            ("remote FD frame", |f| {
                f.fd = true;
                f.remote = true;
            }),
            ("Classic frame with an FD flag", |f| f.brs = true),
            ("code for another length", |f| f.dlc = Some(4)),
            ("code above 15", |f| f.dlc = Some(16)),
            ("code above a byte", |f| f.dlc = Some(259)),
            ("Classic frame above 8 bytes", |f| {
                f.dlc = None;
                f.data = vec![0; 9];
            }),
            ("FD frame with an illegal length", |f| {
                f.fd = true;
                f.dlc = None;
                f.data = vec![0; 9];
            }),
        ];
        for (case, change) in frames {
            assert!(with_frame(change).is_err(), "{case}");
        }
        assert!(with_frame(|f| f.extended = true).is_ok());
        assert!(with_frame(|f| f.dlc = None).is_ok());

        let description = Description::parse(
            "[[message]]\ncapability = \"bus.x\"\nid = 1\nlength = 1\nfields = [{ name = \"a\", byte = 0, type = \"u8\" }]\n",
        )
        .unwrap();
        let stored = CanDescription {
            sha256: description.sha256().to_vec(),
            source: description.source().into(),
        };
        type Declare = Box<dyn Fn(&mut CanDeclaration)>;
        let declarations: Vec<(&str, Declare)> = vec![
            ("unknown mode", Box::new(|d| d.mode = "passive".into())),
            ("unknown clock", Box::new(|d| d.clock = "target".into())),
            (
                "another bus than the topic",
                Box::new(|d| d.bus = "other".into()),
            ),
            ("empty adapter", Box::new(|d| d.adapter.clear())),
            (
                "filter too wide",
                Box::new(|d| d.source_filters[0].id = 0x800),
            ),
            ("description is not TOML", {
                let mut stored = stored.clone();
                stored.source = "[[message]".into();
                Box::new(move |d| d.descriptions = vec![stored.clone()])
            }),
            ("description hash differs", {
                let mut stored = stored.clone();
                stored.sha256[0] ^= 1;
                Box::new(move |d| d.descriptions = vec![stored.clone()])
            }),
            ("descriptions overlap", {
                let stored = stored.clone();
                Box::new(move |d| d.descriptions = vec![stored.clone(); 2])
            }),
            (
                "too many descriptions",
                Box::new(|d| {
                    d.descriptions = vec![CanDescription::default(); MAX_DESCRIPTIONS + 1]
                }),
            ),
        ];
        for (case, change) in declarations {
            assert!(with_declaration(change).is_err(), "{case}");
        }
        let buses = with_declaration(|d| d.descriptions = vec![stored.clone()]).unwrap();
        assert_eq!(buses[0].descriptions(), [description]);
    }

    #[test]
    fn channels_schemas_and_budgets_are_checked() {
        let frame_schema = crate::SCHEMA;
        let declare = |topic: &str, schema: &str, channel: u16, bus: &str| {
            let mut declaration = declaration();
            declaration.bus = bus.into();
            message(topic, schema, channel, start(declaration).encode_to_vec())
        };
        let bench = || declare(BENCH, SCHEMA, 1, "bench");
        // The bus schema and topic only go together.
        for (topic, schema) in [(BENCH, frame_schema), ("/verlet/other", SCHEMA)] {
            let message = declare(topic, schema, 1, "bench");
            assert!(claims(&message));
            assert!(matches!(
                Buses::default().read(&message, 0, MAX_EVENTS),
                Err(Error::Invalid("unsupported MCAP schema"))
            ));
        }
        assert!(!claims(&declare("/verlet/other", frame_schema, 1, "bench")));
        let mut json = bench();
        Arc::make_mut(&mut json.channel).message_encoding = "json".into();
        assert!(Buses::default().read(&json, 0, MAX_EVENTS).is_err());

        // Buses have distinct names and channels, up to a fixed number.
        let mut buses = Buses::default();
        assert_eq!(
            buses.read(&bench(), 0, MAX_EVENTS).unwrap(),
            bench().data.len()
        );
        let same_name = declare(BENCH, SCHEMA, 2, "bench");
        assert!(buses.read(&same_name, 0, MAX_EVENTS).is_err());
        let mut buses = Buses::default();
        for n in 0..MAX_BUSES as u16 {
            let name = format!("bus{n}");
            let message = declare(&format!("{TOPIC}{name}"), SCHEMA, n, &name);
            buses.read(&message, 0, MAX_EVENTS).unwrap();
        }
        let one_more = declare("/verlet/can/more", SCHEMA, 99, "more");
        assert!(buses.read(&one_more, 0, MAX_EVENTS).is_err());

        // A batch never exceeds the events the playback budget still allows.
        let batch = events(vec![rx(0, 0), rx(1, 0), rx(2, 0)]).encode_to_vec();
        let mut buses = Buses::default();
        buses.read(&bench(), 0, MAX_EVENTS).unwrap();
        assert!(matches!(
            buses.read(&message(BENCH, SCHEMA, 1, batch.clone()), 0, 2),
            Err(Error::Invalid("capture exceeds playback budget"))
        ));
        let mut buses = Buses::default();
        buses.read(&bench(), 0, MAX_EVENTS).unwrap();
        let counted = buses.read(&message(BENCH, SCHEMA, 1, batch.clone()), 0, 3);
        assert_eq!((counted.unwrap(), buses.events()), (batch.len(), 3));
        let end = message(BENCH, SCHEMA, 1, finish().encode_to_vec());
        assert_eq!(buses.read(&end, 0, 0).unwrap(), 0);

        // A large batch is refused before it is decoded.
        let mut buses = Buses::default();
        buses.read(&bench(), 0, MAX_EVENTS).unwrap();
        let huge = events(vec![CanEvent::default(); MAX_BATCH_BYTES / 2 + 1]).encode_to_vec();
        assert!(huge.len() > MAX_BATCH_BYTES);
        assert!(matches!(
            buses.read(&message(BENCH, SCHEMA, 1, huge), 0, MAX_EVENTS),
            Err(Error::Invalid("capture exceeds playback budget"))
        ));
        // Only a message with exactly one part has a known part.
        let two_parts = [start(declaration()).encode_to_vec(), batch.clone()].concat();
        for data in [
            two_parts,
            vec![],
            vec![0x12],
            batch[..batch.len() - 1].to_vec(),
        ] {
            assert!(matches!(
                Buses::default().read(&message(BENCH, SCHEMA, 1, data), 0, MAX_EVENTS),
                Err(Error::Invalid("invalid Verlet protobuf"))
            ));
        }
    }

    /// A closed ring that holds `count` frames, with a reader at its start.
    fn recorded(count: u8) -> (BusInfo, Frames) {
        let info = BusInfo {
            name: "bench".into(),
            adapter: "virtual".into(),
            bitrate: 1_000_000,
            data_bitrate: None,
            mode: Mode::ListenOnly,
            clock: Clock::Host,
            source_filters: vec![],
        };
        let mut ring = Ring::new(NonZeroUsize::new(64).unwrap());
        let frames = ring.frames(Filter::all());
        for n in 0..count {
            ring.ingest(Report {
                host_us: u64::from(n),
                adapter: None,
                body: Body::Rx(frame()),
            });
        }
        (info, frames)
    }

    #[test]
    fn a_recording_limit_leaves_a_playable_file() {
        let dir = tempfile::tempdir().unwrap();
        let limited = |name: &str, budget: Budget| {
            let path = dir.path().join(name);
            let (info, frames) = recorded(5);
            let capture = BusCapture::new(&info, &[], frames).unwrap();
            assert!(matches!(
                capture.write_bounded(&path, None, |_| false, budget),
                Err(Error::Limit)
            ));
            let recording = Recording::open_buses(&path).unwrap();
            let bus = &recording.buses()[0];
            assert_eq!(bus.failure().unwrap().0, "recording_limit");
            bus.events().len()
        };
        let events = Budget {
            bytes: MAX_BYTES,
            events: 3,
        };
        assert_eq!(limited("events.mcap", events), 3);
        // Room for the declaration and one batch of the first two events.
        // Each event costs two bytes more inside its batch.
        let (info, frames) = recorded(0);
        let declaration = BusCapture::new(&info, &[], frames).unwrap().declaration;
        let two = rx(0, 0).encoded_len() + rx(1, 1).encoded_len() + 4;
        let bytes = Budget {
            bytes: declaration.encoded_len() + BATCH_OVERHEAD + two,
            events: MAX_EVENTS,
        };
        assert_eq!(limited("bytes.mcap", bytes), 2);

        // A declaration that does not fit creates no file.
        let path = dir.path().join("none.mcap");
        let (info, frames) = recorded(1);
        let capture = BusCapture::new(&info, &[], frames).unwrap();
        let none = Budget {
            bytes: 1,
            events: MAX_EVENTS,
        };
        assert!(matches!(
            capture.write_bounded(&path, None, |_| false, none),
            Err(Error::Invalid(_))
        ));
        assert!(!path.exists());

        let (mut info, frames) = recorded(0);
        info.name = "two words".into();
        assert!(BusCapture::new(&info, &[], frames).is_err());
    }

    #[test]
    fn watch_streams_and_a_bus_share_one_file() {
        let dir = tempfile::tempdir().unwrap();
        let watches = dir.path().join("watches.mcap");
        let mut target = verlet_core::demo::target().unwrap();
        let request = Request {
            id: "sim.speed".parse().unwrap(),
            selection: vec![],
            options: verlet_core::WatchOptions::new(100),
            origin_json: None,
        };
        let capture = Capture::subscribe(&target.open().unwrap(), [request]).unwrap();
        for _ in 0..2 {
            target.sample_due();
            target.advance_us(10_000).unwrap();
        }
        capture
            .write(&watches, NonZeroU64::new(2), || false)
            .unwrap();

        let frames_only = dir.path().join("bus.mcap");
        let (info, frames) = recorded(3);
        let capture = BusCapture::new(&info, &[], frames).unwrap();
        capture.write(&frames_only, None, |_| false).unwrap();

        // Copy both files into one, on one increasing recorder clock. Each
        // file numbers its schemas and channels from one, so move the second.
        let both = dir.path().join("both.mcap");
        let mut writer = mcap::WriteOptions::new()
            .profile("verlet.v1")
            .create(BufWriter::new(File::create_new(&both).unwrap()))
            .unwrap();
        let mut time = 0;
        for (shift, path) in [(0, &watches), (100, &frames_only)] {
            for message in mcap::io::MessageReader::new(BufReader::new(File::open(path).unwrap())) {
                let mut message = message.unwrap();
                let channel = Arc::make_mut(&mut message.channel);
                channel.id += shift;
                if let Some(schema) = &mut channel.schema {
                    Arc::make_mut(schema).id += shift;
                }
                time += 1_000;
                (message.log_time, message.publish_time) = (time, time);
                writer.write(&message).unwrap();
            }
        }
        writer.finish().unwrap();
        drop(writer);

        // A reader of watch streams keeps working and can ignore the bus.
        for recording in [
            Recording::open(&both).unwrap(),
            Recording::open_buses(&both).unwrap(),
        ] {
            assert_eq!(recording.streams().len(), 1);
            assert_eq!(recording.seek(0).len(), 2);
            assert_eq!(recording.buses().len(), 1);
            assert_eq!(recording.buses()[0].events().len(), 3);
        }
        let plain = Recording::open(&watches).unwrap();
        assert!(plain.buses().is_empty());
        assert!(matches!(
            Recording::open_buses(&watches),
            Err(Error::Invalid("no bus capture"))
        ));
    }
}
