//! What each server of the protocol answers from a core session.

use std::num::NonZeroU64;

use prost::Message as _;
use verlet_core::{Receive, Session, Watch, WatchOptions};
use verlet_recording::Request;
use verlet_wire as wire;
use verlet_wire::session::{MAX_MESSAGE, pb};
use web_time::Duration;

use super::{capability, clock, stm32};
use crate::Error;

/// Events of one watch in one message.
pub const BATCH_EVENTS: usize = 64;
/// Encoded size at which a batch closes early.
const BATCH_BYTES: usize = 256 * 1024;

/// What waits in a watch, up to one message, and how the watch ended if it did.
pub fn batch(watch: &mut Watch) -> (Vec<wire::Frame>, Option<Option<wire::pb::Failure>>) {
    let mut batch = Vec::new();
    let mut bytes = 0;
    while batch.len() < BATCH_EVENTS && bytes < BATCH_BYTES {
        match watch.recv_timeout(Duration::ZERO) {
            Ok(Receive::Event(event)) => {
                let frame = wire::frame(&event, watch.descriptor());
                bytes += frame.encoded_len();
                batch.push(frame);
            }
            Ok(Receive::TimedOut) => break,
            Ok(Receive::Closed) => return (batch, Some(None)),
            Err(error) => return (batch, Some(Some(Error::from(error).into()))),
        }
    }
    (batch, None)
}

/// One page of a session's catalog, or all of it without an offset. `can` goes
/// on the first page.
pub fn catalog(
    session: &Session,
    offset: Option<u32>,
    can: Option<&verlet_core::can::Observers>,
) -> Result<pb::Catalog, Error> {
    // A snapshot can span many add-signals requests. Leave room for
    // the envelope, request ID, continuation and length prefixes.
    let mut remaining = MAX_MESSAGE - 64;
    let start = offset.unwrap_or(0) as usize;
    let mut page = pb::Catalog::default();
    // A client that takes one unpaged reply predates these.
    if offset == Some(0) {
        page.chip = session.chip().map(str::to_owned);
        page.stm32 = session.stm32().and_then(stm32);
        page.can = can.map(super::can);
        remaining = remaining
            .checked_sub(page.encoded_len())
            .ok_or_else(|| Error::new("catalog_too_large", "catalog metadata exceeds one reply"))?;
    }
    for (cap, bindings) in session.discovery().skip(start) {
        let row = capability(cap, bindings);
        let bytes = prost::encoding::message::encoded_len(1, &row);
        if bytes > remaining {
            if page.capabilities.is_empty() || offset.is_none() {
                return Err(Error::new(
                    "catalog_too_large",
                    "catalog does not fit a single reply",
                ));
            }
            page.next = Some((start + page.capabilities.len()) as u32);
            break;
        }
        remaining -= bytes;
        page.capabilities.push(row);
    }
    Ok(page)
}

/// The streams and the event count of a recording request.
pub fn recording(
    streams: Vec<pb::RecordingStream>,
    count: Option<u64>,
) -> Result<(Vec<Request>, Option<NonZeroU64>), Error> {
    if !(1..=crate::MAX_WATCHES).contains(&streams.len()) {
        return Err(Error::invalid("recording requires 1 to 64 streams"));
    }
    let count = count
        .map(|n| {
            NonZeroU64::new(n).ok_or_else(|| Error::invalid("recording count must be positive"))
        })
        .transpose()?;
    let requests = streams
        .into_iter()
        .map(|s| {
            Ok(Request {
                id: s.capability.parse()?,
                selection: wire::selection(s.selection)
                    .map_err(|_| Error::invalid("invalid selection"))?,
                options: WatchOptions {
                    rate_hz: s.rate_hz,
                    binding: s.binding.map(|b| b.parse()).transpose()?,
                    clock: clock(s.clock.as_deref())?,
                },
                origin_json: s.origin_json,
            })
        })
        .collect::<Result<Vec<_>, Error>>()?;
    Ok((requests, count))
}

pub fn recording_failure(error: verlet_recording::Error) -> Error {
    use verlet_recording::Error as E;
    let code = match &error {
        E::Live(e) => e.code(),
        E::Limit => "recording_limit",
        E::Io(_) => "io_error",
        _ => "recording_error",
    };
    // A session listing holds many of these in a single reply.
    Error::new(
        code,
        error.to_string().chars().take(4096).collect::<String>(),
    )
}

pub fn trace_record(record: verlet_core::TraceRecord) -> wire::pb::TraceRecord {
    use verlet_core::TraceRecord as Live;
    use verlet_recording::{TraceRecord, TraceTask};
    match record {
        Live::Event(event) => TraceRecord::Event(event),
        Live::Task {
            task,
            name,
            period_us,
            deadline_us,
        } => TraceRecord::Task(TraceTask {
            task,
            name,
            period_us,
            deadline_us,
        }),
    }
    .into()
}
