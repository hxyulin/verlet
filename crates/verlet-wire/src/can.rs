use crate::{BAD, Error, session::pb};
use verlet_core::can::{Batch, CapturedFrame, Event, LossCause, Observer, Stats};

/// Encode the counters.
pub fn stats(s: &Stats) -> pb::CanStats {
    pb::CanStats {
        time_us: s.time_us,
        coherent: s.coherent,
        frames: s.frames,
        bytes: s.bytes,
        errors: s.errors,
        fifo_losses: s.fifo_losses,
        queue_drops: s.queue_drops,
        overwrites: s.overwrites,
        last_us: s.last_us,
        restarts: s.restarts,
    }
}

/// Decode counters.
///
/// # Errors
/// Rejects a timestamp inconsistent with the count.
pub fn parse_stats(s: pb::CanStats) -> Result<Stats, Error> {
    if s.last_us.is_some() != (s.frames > 0) {
        return Err(BAD);
    }
    Ok(Stats {
        time_us: s.time_us,
        coherent: s.coherent,
        frames: s.frames,
        bytes: s.bytes,
        errors: s.errors,
        fifo_losses: s.fifo_losses,
        queue_drops: s.queue_drops,
        overwrites: s.overwrites,
        last_us: s.last_us,
        restarts: s.restarts,
    })
}

/// Encode an observer page.
pub fn batch(b: &Batch) -> pb::CanBatch {
    let event = |event: &Event| pb::CanEvent {
        body: Some(match event {
            Event::Frame(f) => pb::can_event::Body::Frame(pb::CanFrame {
                sequence: f.sequence(),
                time_us: f.time_us(),
                id: f.id().raw(),
                flags: f.flags(),
                data: f.data().to_vec(),
            }),
            Event::Lost {
                first,
                count,
                cause,
            } => pb::can_event::Body::Lost(pb::CanLost {
                first: *first,
                count: *count,
                cause: cause.to_string(),
            }),
            Event::Restarted => pb::can_event::Body::Restarted(crate::pb::ObserverRestart {}),
        }),
    };
    pb::CanBatch {
        position: b.position,
        missed: b.missed,
        events: b.events.iter().map(event).collect(),
        more: b.more,
        stats: Some(stats(&b.stats)),
    }
}

/// Checks that a reply answers this request about this observer. Events
/// must account for every sequence, so a client can trust a missing one.
///
/// # Errors
/// Rejects invalid frames, sequences, lengths and cursor positions.
pub fn parse_batch(
    b: pb::CanBatch,
    observer: &Observer,
    cursor: Option<u64>,
    limit: usize,
) -> Result<Batch, Error> {
    let length = b.events.len();
    if b.position.checked_sub(b.missed) != Some(cursor.unwrap_or(b.position))
        || length > limit
        || b.position.checked_add(length as u64).is_none()
        || (!observer.stores_frames() && (length > 0 || b.more))
    {
        return Err(BAD);
    }
    let mut next = None;
    let events = b
        .events
        .into_iter()
        .map(|event| {
            let (event, first, count) = match event.body? {
                pb::can_event::Body::Frame(f) => {
                    let frame = CapturedFrame::new(f.sequence, f.time_us, f.id, f.flags, &f.data)?;
                    if frame.data().len() != frame.len().min(observer.payload as usize) {
                        return None;
                    }
                    (Event::Frame(frame), f.sequence, 1)
                }
                pb::can_event::Body::Lost(l) => {
                    let event = Event::Lost {
                        first: l.first,
                        count: l.count,
                        cause: l.cause.parse::<LossCause>().ok()?,
                    };
                    (event, l.first, l.count)
                }
                pb::can_event::Body::Restarted(_) => {
                    next = Some(0);
                    return Some(Event::Restarted);
                }
            };
            if count == 0 || next.is_some_and(|next| next != first) {
                return None;
            }
            next = Some(first.checked_add(count)?);
            Some(event)
        })
        .collect::<Option<_>>()
        .ok_or(BAD)?;
    Ok(Batch {
        position: b.position,
        missed: b.missed,
        events,
        more: b.more,
        stats: parse_stats(b.stats.ok_or(BAD)?)?,
    })
}
