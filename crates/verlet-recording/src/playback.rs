use crate::{
    Error, MAX_BYTES, MAX_EVENTS, MAX_FRAME, SCHEMA,
    wire::{self, Body, Frame},
};
use prost::Message;
use std::{collections::HashMap, fs::File, io::BufReader, path::Path};
use verlet_core::{
    Acquisition, BindingId, CapabilityId, ClockSource, Descriptor, Selector, Source, TargetId,
    WatchEvent,
};

/// Declaration and completion status of one recorded subscription.
#[derive(Clone, Debug)]
pub struct Stream {
    /// Target name at capture.
    pub target: TargetId,
    /// Parent capability ID.
    pub id: CapabilityId,
    /// Parent display path.
    pub path: String,
    /// Selected path within the parent.
    pub selection: Vec<Selector>,
    /// Actual binding, including automatically resolved routes.
    pub binding: BindingId,
    /// Provider.
    pub source: Source,
    /// Poll or stream.
    pub acquisition: Acquisition,
    /// Domain of the original sample timestamps.
    pub clock: ClockSource,
    /// Requested rate.
    pub rate_hz: u32,
    /// Selected output with units and constraints.
    pub descriptor: Descriptor,
    /// Optional firmware or memory metadata.
    pub origin_json: Option<String>,
    /// Recorded terminal failure code and diagnostic.
    pub failure: Option<(String, String)>,
}

/// One recorded event, in host receipt order.
#[derive(Clone, Debug)]
pub struct Event {
    /// Index into the file's stream declarations.
    pub stream: usize,
    /// Recorder time relative to capture start, in microseconds.
    pub elapsed_us: u64,
    /// Original source clock, sequence and typed payload.
    pub observation: WatchEvent,
}

/// Immutable, seekable recording. No session or target is opened during playback.
#[derive(Debug)]
pub struct Recording {
    streams: Vec<Stream>,
    events: Vec<Event>,
    start_ns: u64,
    duration_us: u64,
}

#[derive(Default)]
struct Channel {
    stream: usize,
    next: u64,
    time: u64,
    closed: bool,
}

impl Recording {
    /// Decode a completed Verlet MCAP and build a time index in memory.
    ///
    /// # Errors
    /// Rejects corrupt or incomplete files, unsupported channels and captures
    /// exceeding the in-memory playback budget.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
        let opts = mcap::sans_io::LinearReaderOptions::default()
            .with_record_length_limit(8 * 1024 * 1024)
            .with_validate_chunk_crcs(true)
            .with_validate_data_section_crc(true)
            .with_validate_summary_section_crc(true);
        let reader =
            mcap::io::MessageReader::new_with_options(BufReader::new(File::open(path)?), opts);
        let mut channels = HashMap::new();
        let mut streams = Vec::new();
        let mut events = Vec::new();
        let mut start = None;
        let mut last = 0;
        let mut bytes = 0;
        for message in reader {
            let m = message?;
            if m.log_time < last {
                return Err(Error::Invalid("recording time moved backwards"));
            }
            let elapsed_us = (m.log_time - *start.get_or_insert(m.log_time)) / 1000;
            last = m.log_time;
            if m.data.len() > MAX_FRAME {
                return Err(Error::Invalid("capture exceeds playback budget"));
            }
            let frame = Frame::decode(m.data.as_ref())
                .map_err(|_| Error::Invalid("invalid Verlet protobuf"))?;
            let body = frame.body.ok_or(Error::Invalid("empty Verlet frame"))?;
            if !matches!(body, Body::Finish(_)) {
                bytes += m.data.len();
                if bytes > MAX_BYTES
                    || (events.len() >= MAX_EVENTS && !matches!(body, Body::Start(_)))
                {
                    return Err(Error::Invalid("capture exceeds playback budget"));
                }
            }
            let id = m.channel.id;
            if let Body::Start(d) = body {
                if m.channel.message_encoding != "protobuf"
                    || !m
                        .channel
                        .schema
                        .as_ref()
                        .is_some_and(|s| s.name == SCHEMA && s.encoding == "protobuf")
                {
                    return Err(Error::Invalid("unsupported MCAP schema"));
                }
                if streams.len() >= 1024
                    || channels
                        .insert(
                            id,
                            Channel {
                                stream: streams.len(),
                                ..Default::default()
                            },
                        )
                        .is_some()
                {
                    return Err(Error::Invalid("invalid channel declaration"));
                }
                streams.push(wire::stream(*d)?);
                continue;
            }
            let ch = channels
                .get_mut(&id)
                .filter(|c| !c.closed)
                .ok_or(Error::Invalid("event outside an open stream"))?;
            let stream = &mut streams[ch.stream];
            if let Body::Finish(end) = body {
                ch.closed = true;
                if !end.code.is_empty() {
                    stream.failure = Some((end.code, end.message));
                }
                continue;
            }
            if ch.next != frame.sequence || frame.source_time_us < ch.time {
                return Err(Error::Invalid("inconsistent sequence or source clock"));
            }
            ch.time = frame.source_time_us;
            let observation = wire::event(body, &stream.descriptor, frame.sequence, ch.time)?;
            let count = match &observation {
                WatchEvent::Gap { count, .. } => *count,
                _ => 1,
            };
            ch.next = ch
                .next
                .checked_add(count)
                .ok_or(Error::Invalid("sequence overflow"))?;
            events.push(Event {
                stream: ch.stream,
                elapsed_us,
                observation,
            });
        }
        let start_ns = start.ok_or(Error::Invalid("no Verlet streams"))?;
        if channels.values().any(|c| !c.closed) {
            return Err(Error::Invalid("unfinished recording"));
        }
        Ok(Self {
            streams,
            events,
            start_ns,
            duration_us: (last - start_ns) / 1000,
        })
    }

    /// All captured declarations, in stream index order.
    pub fn streams(&self) -> &[Stream] {
        &self.streams
    }
    /// Absolute host start time in Unix nanoseconds.
    pub fn start_ns(&self) -> u64 {
        self.start_ns
    }
    /// Host duration, including time before the first sample.
    pub fn duration_us(&self) -> u64 {
        self.duration_us
    }
    /// Observations from the first event at or after a host offset.
    pub fn seek(&self, elapsed_us: u64) -> &[Event] {
        &self.events[self.events.partition_point(|e| e.elapsed_us < elapsed_us)..]
    }
}
