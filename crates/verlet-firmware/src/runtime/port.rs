//! The transport context's side: requests in, replies and samples out.

use core::sync::atomic::Ordering::{Acquire, Relaxed, Release};

use super::Config;
use super::catalog::{Catalog, DESCRIBE_PREFIX};
use super::frame::{self, Decoder, MAX_FRAME};
use super::sampler::{DISARM, RECORD_PREFIX, View};
use super::wire::{
    self, LEASE_US, MAX_MESSAGE, REPLY, REPLY_HEADER, Reader, SAMPLE_HEADER, SET_HANDLES, Writer,
    ops, status,
};

/// A `SUBSCRIBE` or `UNSUBSCRIBE` whose reply waits for the sampler.
struct Switch {
    kind: u8,
    tag: u32,
    slot: u8,
    /// Configuration the request selects, or [`DISARM`].
    selector: u32,
    /// Zero for an unsubscribe.
    stream: u16,
    cost: u32,
    /// Ring position when the port saw the acknowledgement. Every record of
    /// the stream that ended lies before it.
    barrier: Option<u32>,
}

/// What the port remembers about one set.
pub(crate) struct SetPort {
    /// The stream the host knows, or zero.
    stream: u16,
    /// Configuration the sampler uses, or [`DISARM`].
    active: u32,
    /// Framed bytes per second of this set.
    cost: u32,
}

impl SetPort {
    pub const fn new() -> Self {
        Self {
            stream: 0,
            active: DISARM,
            cost: 0,
        }
    }
}

pub(crate) struct PortState {
    /// Zero without a lease.
    lease: u32,
    /// Leases accepted so far.
    leases: u32,
    deadline_us: u64,
    last_tag: u32,
    hello_tag: u32,
    lease_tick: u32,
    lease_time_us: u64,
    next_stream: u16,
    streams_left: u32,
    rx_errors: u16,
    /// Changes whenever queued output becomes invalid.
    generation: u32,
    switch: Option<Switch>,
    /// Trace records sent in every earlier reply, across leases.
    #[cfg(feature = "trace")]
    trace_next: u32,
    /// Framed bytes the next trace reply may use, as of `trace_time_us`.
    #[cfg(feature = "trace")]
    trace_credit: u32,
    #[cfg(feature = "trace")]
    trace_time_us: u64,
    reply_len: u8,
    out_len: u8,
    out_is_reply: bool,
    in_flight: bool,
    reply: [u8; MAX_MESSAGE],
    out: [u8; MAX_MESSAGE],
}

impl PortState {
    pub const fn new() -> Self {
        Self {
            lease: 0,
            leases: 0,
            deadline_us: 0,
            last_tag: 0,
            hello_tag: 0,
            lease_tick: 0,
            lease_time_us: 0,
            next_stream: 1,
            streams_left: 0,
            rx_errors: 0,
            generation: 0,
            switch: None,
            #[cfg(feature = "trace")]
            trace_next: 0,
            #[cfg(feature = "trace")]
            trace_credit: 0,
            #[cfg(feature = "trace")]
            trace_time_us: 0,
            reply_len: 0,
            out_len: 0,
            out_is_reply: false,
            in_flight: false,
            reply: [0; MAX_MESSAGE],
            out: [0; MAX_MESSAGE],
        }
    }
}

/// One transport context's handle: whole logical messages in and out.
///
/// A byte stream wraps it in a [`FramedPort`]. A transport with its own
/// framing and integrity check, such as CAN, passes messages directly.
pub struct Port<'a> {
    pub(crate) view: View<'a>,
    pub(crate) catalog: &'static Catalog,
    pub(crate) config: Config,
    pub(crate) state: &'a mut PortState,
    pub(crate) sets: &'a mut [SetPort],
}

/// Writes a reply header and its body. A body that does not fit turns the
/// reply into [`status::TOO_LARGE`].
fn write_reply(
    out: &mut [u8],
    head: (u8, u32, u32),
    code: u8,
    body: impl FnOnce(&mut Writer<'_>),
) -> u8 {
    let header = |out: &mut Writer<'_>, code| {
        out.u8(head.0 | REPLY).u32(head.1).u32(head.2).u8(code);
    };
    let mut writer = Writer::new(out);
    header(&mut writer, code);
    body(&mut writer);
    match writer.finish() {
        Some(len) => len as u8,
        None => {
            let mut writer = Writer::new(out);
            header(&mut writer, status::TOO_LARGE);
            REPLY_HEADER as u8
        }
    }
}

/// The handles of a request body whose length the caller has checked.
fn each(handles: &[u8]) -> impl Iterator<Item = u16> + '_ {
    handles
        .as_chunks()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
}

impl Port<'_> {
    fn limit(&self) -> usize {
        usize::from(self.config.max_message)
    }

    fn fault(&mut self) {
        self.state.rx_errors = self.state.rx_errors.saturating_add(1);
    }

    /// Counts a line fault the transport saw: a break, an overrun or a frame
    /// that failed its check. `PING` reports the total.
    pub fn count_fault(&mut self) {
        self.fault();
    }

    /// Ends the lease if its deadline has passed. Call it on a transport
    /// timer even without I/O, and before handling input or output.
    pub fn poll(&mut self, now_us: u64) {
        if self.state.lease != 0 && now_us >= self.state.deadline_us {
            self.drop_lease();
        }
    }

    /// The link is gone: a USB reset, a driver error or a closed port. Ends
    /// the lease at once and discards queued output.
    pub fn link_down(&mut self) {
        self.drop_lease();
    }

    fn drop_lease(&mut self) {
        let control = self.view.control;
        control.lease.store(0, Release);
        for (shared, set) in self.view.sets.iter().zip(self.sets.iter_mut()) {
            // A disarm touches no configuration, so it can follow a request
            // the sampler has not applied yet.
            let request = shared.request.load(Relaxed);
            if request != 0 && request & 3 != DISARM {
                shared.submit(DISARM);
            }
            *set = SetPort::new();
        }
        let state = &mut *self.state;
        state.lease = 0;
        state.switch = None;
        (state.reply_len, state.out_len, state.in_flight) = (0, 0, false);
        state.generation = state.generation.wrapping_add(1);
        self.flush();
    }

    /// Discards every queued record.
    fn flush(&self) {
        let control = self.view.control;
        control.tail.store(control.head.load(Acquire), Release);
    }

    fn byte(&self, at: usize) -> u8 {
        self.view.ring[at].load(Relaxed)
    }

    /// Length and stream of the oldest queued record.
    fn peek(&self) -> Option<(usize, u16)> {
        let control = self.view.control;
        let tail = control.tail.load(Relaxed) as usize;
        if tail == control.head.load(Acquire) as usize {
            return None;
        }
        let low = self.view.next(tail);
        let stream = u16::from_le_bytes([self.byte(low), self.byte(self.view.next(low))]);
        Some((usize::from(self.byte(tail)), stream))
    }

    fn skip(&self, len: usize) {
        let tail = self.view.control.tail.load(Relaxed) as usize;
        let next = (tail + len) % self.view.ring.len();
        self.view.control.tail.store(next as u32, Release);
    }

    /// Moves the oldest record into the output buffer as a `SAMPLE`.
    fn stage_sample(&mut self, len: usize) {
        let mut at = self
            .view
            .next(self.view.control.tail.load(Relaxed) as usize);
        let state = &mut *self.state;
        state.out[0] = wire::SAMPLE;
        state.out[1..5].copy_from_slice(&state.lease.to_le_bytes());
        for slot in &mut state.out[5..4 + len] {
            *slot = self.view.ring[at].load(Relaxed);
            at = self.view.next(at);
        }
        (state.out_len, state.out_is_reply) = ((4 + len) as u8, false);
        self.skip(len);
    }

    /// Fills the output buffer with the next message, if there is one.
    fn stage(&mut self) {
        if let Some(switch) = &mut self.state.switch {
            let shared = &self.view.sets[usize::from(switch.slot)];
            if switch.barrier.is_none() && shared.settled() {
                switch.barrier = Some(self.view.control.head.load(Acquire));
            }
        } else if self.state.reply_len != 0 {
            let state = &mut *self.state;
            let len = usize::from(state.reply_len);
            state.out[..len].copy_from_slice(&state.reply[..len]);
            (state.out_len, state.out_is_reply, state.reply_len) = (len as u8, true, 0);
            return;
        }
        loop {
            let pending = self.state.switch.as_ref().map(|s| (s.stream, s.barrier));
            if let Some((_, Some(barrier))) = pending
                && self.view.control.tail.load(Relaxed) == barrier
            {
                return self.finish_switch();
            }
            let Some((len, stream)) = self.peek() else {
                return;
            };
            if !(RECORD_PREFIX..=MAX_MESSAGE - 4).contains(&len) {
                // Only a firmware fault writes such a record. Start clean.
                self.fault();
                return self.drop_lease();
            }
            if let Some((new, barrier)) = pending
                && new != 0
                && stream == new
            {
                // The host cannot decode the new stream before the reply.
                if barrier.is_some() {
                    self.finish_switch();
                }
                return;
            }
            if self.sets.iter().any(|set| set.stream == stream) {
                return self.stage_sample(len);
            }
            // A record of an earlier lease or of a stream already replaced.
            self.skip(len);
        }
    }

    /// The sampler applied the change and the ended stream is drained.
    fn finish_switch(&mut self) {
        let Some(switch) = self.state.switch.take() else {
            return;
        };
        let shared = &self.view.sets[usize::from(switch.slot)];
        let previous = shared.final_next.load(Relaxed);
        let cutover = u64::from(shared.cutover[0].load(Relaxed))
            | u64::from(shared.cutover[1].load(Relaxed)) << 32;
        self.sets[usize::from(switch.slot)] = SetPort {
            stream: switch.stream,
            active: switch.selector,
            cost: switch.cost,
        };
        let limit = self.limit();
        let state = &mut *self.state;
        let head = (switch.kind, state.lease, switch.tag);
        state.out_len = write_reply(&mut state.out[..limit], head, status::DONE, |out| {
            if switch.kind == wire::SUBSCRIBE {
                out.u16(switch.stream);
            }
            out.u32(previous).u64(cutover);
        });
        state.out_is_reply = true;
    }

    /// The next message to transmit. It stays the same until [`Port::sent`],
    /// so a transport can send it in fragments.
    ///
    /// A reply goes before queued samples. The reply to a subscription
    /// change instead follows the last sample of the stream it ended.
    pub fn pending_message(&mut self) -> Option<&[u8]> {
        if self.state.out_len == 0 {
            self.stage();
        }
        let len = usize::from(self.state.out_len);
        self.state.in_flight = len != 0;
        (len != 0).then(|| &self.state.out[..len])
    }

    /// The transport has sent the pending message.
    ///
    /// A completion for output that the port discarded since, on lease
    /// expiry or [`Port::link_down`], is ignored until the transport asks
    /// for the pending message again.
    pub fn sent(&mut self) {
        if core::mem::take(&mut self.state.in_flight) {
            self.state.out_len = 0;
        }
    }

    fn reply_pending(&self) -> bool {
        let state = &*self.state;
        state.switch.is_some() || state.reply_len != 0 || (state.out_len != 0 && state.out_is_reply)
    }

    fn respond(&mut self, head: (u8, u32, u32), code: u8, body: impl FnOnce(&mut Writer<'_>)) {
        let limit = self.limit();
        self.state.reply_len = write_reply(&mut self.state.reply[..limit], head, code, body);
    }

    /// Handles one complete request at target time `now_us`.
    ///
    /// The host keeps one request in flight. A request that arrives while a
    /// reply is still pending is skipped and counted.
    pub fn receive_message(&mut self, message: &[u8], now_us: u64) {
        self.poll(now_us);
        let mut request = Reader(message);
        let (Some(kind), Some(lease), Some(tag)) = (request.u8(), request.u32(), request.u32())
        else {
            return self.fault();
        };
        if kind & REPLY != 0 || kind == wire::RESERVED || self.reply_pending() {
            return self.fault();
        }
        let (head, body) = ((kind, lease, tag), request.0);
        let code = if kind == wire::HELLO {
            self.hello(head, body, now_us)
        } else if self.state.lease == 0 || lease != self.state.lease {
            status::NO_SESSION
        } else if tag <= self.state.last_tag {
            // A duplicate or delayed request. Its reply went out already.
            return self.fault();
        } else {
            self.state.last_tag = tag;
            match kind {
                wire::DESCRIBE => self.describe(head, body),
                wire::READ => self.read(head, body, now_us),
                wire::SUBSCRIBE => self.subscribe(head, body),
                wire::UNSUBSCRIBE => self.unsubscribe(head, body),
                wire::PING => self.ping(head, body, now_us),
                #[cfg(feature = "trace")]
                wire::TRACE => self.trace(head, body, now_us),
                // Checked writes are a later stage. No row binds one here.
                wire::WRITE => status::NOT_EXPOSED,
                _ => status::UNKNOWN,
            }
        };
        if code != status::DONE {
            self.respond(head, code, |_| {});
        }
    }

    fn hello(&mut self, head: (u8, u32, u32), body: &[u8], now_us: u64) -> u8 {
        let (_, lease, tag) = head;
        let &[version] = body else {
            return status::MALFORMED;
        };
        if lease == 0 {
            return status::MALFORMED;
        }
        if version != wire::VERSION {
            return status::UNKNOWN;
        }
        let state = &mut *self.state;
        if state.lease != 0 {
            // A retry during setup gets the same answer and no extension.
            if lease != state.lease || tag != state.hello_tag || state.last_tag != tag {
                return status::BUSY;
            }
        } else {
            let control = self.view.control;
            state.leases = match state.leases.wrapping_add(1) {
                0 => 1,
                next => next,
            };
            state.lease = lease;
            (state.hello_tag, state.last_tag) = (tag, tag);
            state.deadline_us = now_us.saturating_add(LEASE_US);
            state.lease_tick = control.ticks.load(Relaxed);
            state.lease_time_us = now_us;
            state.streams_left = u32::from(u16::MAX);
            control.deadline.store(state.deadline_us as u32, Relaxed);
            control.lease.store(state.leases, Release);
            self.flush();
        }
        let (boot, build) = self
            .config
            .identity
            .and_then(|identity| identity.published())
            .unwrap_or_default();
        let info = (
            self.config.max_message,
            self.view.sets.len() as u8,
            self.view.ring.len() as u16,
            self.catalog.len() as u16,
            self.catalog.hash(self.config.operations.0),
            self.config.tick_us,
            self.state.lease_tick,
            self.state.lease_time_us,
        );
        self.respond(head, status::DONE, |out| {
            out.u8(wire::VERSION).u8(info.0).u8(info.1);
            out.u8(SET_HANDLES as u8).u16(info.2).u16(info.3);
            out.u32(info.4)
                .u32(info.5)
                .u32(info.6)
                .u64(info.7)
                .u64(boot);
            for word in build {
                out.u32(word);
            }
        });
        status::DONE
    }

    fn describe(&mut self, head: (u8, u32, u32), body: &[u8]) -> u8 {
        let mut body = Reader(body);
        let (Some(first), true) = (body.u16(), body.is_empty()) else {
            return status::MALFORMED;
        };
        let (catalog, mask) = (self.catalog, self.config.operations.0);
        self.respond(head, status::DONE, |out| {
            out.u16(first);
            let count_at = out.len();
            out.u8(0);
            let mut count = 0;
            for row in catalog.rows().skip(usize::from(first)) {
                if count == u8::MAX || row.encoded_len() > out.room() {
                    break;
                }
                row.encode(mask, out);
                count += 1;
            }
            out.patch(count_at, count);
        });
        status::DONE
    }

    /// Checks a handle list for `operation` and returns the bytes of its values.
    fn check(&self, handles: &[u8], operation: u8) -> Result<usize, u8> {
        let mut size = 0;
        for handle in each(handles) {
            let row = self.catalog.row(handle).ok_or(status::UNKNOWN_HANDLE)?;
            if row.ops(self.config.operations.0) & operation == 0 {
                return Err(status::NOT_EXPOSED);
            }
            size += row.width();
        }
        Ok(size)
    }

    fn read(&mut self, head: (u8, u32, u32), body: &[u8], now_us: u64) -> u8 {
        let Some((&count, handles)) = body.split_first() else {
            return status::MALFORMED;
        };
        if handles.len() != 2 * usize::from(count) {
            return status::MALFORMED;
        }
        // Nothing loads a slot before the whole request has passed.
        let size = match self.check(handles, ops::READ) {
            Ok(size) => size,
            Err(code) => return code,
        };
        if REPLY_HEADER + 8 + size > self.limit() {
            return status::TOO_LARGE;
        }
        let catalog = self.catalog;
        self.respond(head, status::DONE, |out| {
            out.u64(now_us);
            for row in each(handles).filter_map(|handle| catalog.row(handle)) {
                out.bytes(&row.load().to_le_bytes()[..row.width()]);
            }
        });
        status::DONE
    }

    fn subscribe(&mut self, head: (u8, u32, u32), body: &[u8]) -> u8 {
        let mut fields = Reader(body);
        let (Some(slot), Some(period), Some(count)) = (fields.u8(), fields.u16(), fields.u8())
        else {
            return status::MALFORMED;
        };
        let handles = fields.0;
        let count = usize::from(count);
        if handles.len() != 2 * count || count == 0 || count > SET_HANDLES {
            return status::MALFORMED;
        }
        let Some(shared) = self.view.sets.get(usize::from(slot)) else {
            return status::MALFORMED;
        };
        if period == 0 {
            return status::ZERO_PERIOD;
        }
        if self.config.tick_us == 0 {
            return status::NOT_EXPOSED;
        }
        let size = match self.check(handles, ops::SUBSCRIBE) {
            Ok(size) => size,
            Err(code) => return code,
        };
        let record = RECORD_PREFIX + size;
        if SAMPLE_HEADER + size > self.limit() || record >= self.view.ring.len() {
            return status::TOO_LARGE;
        }
        // Framed bytes per second, rounded up.
        let cost = (SAMPLE_HEADER + size + 4) as u64 * 1_000_000;
        let cost = cost.div_ceil(u64::from(self.config.tick_us) * u64::from(period));
        let others: u64 = self
            .sets
            .iter()
            .enumerate()
            .filter(|&(other, _)| other != usize::from(slot))
            .map(|(_, set)| u64::from(set.cost))
            .sum();
        if others + cost > u64::from(self.config.link.budget) {
            return status::OVER_BUDGET;
        }
        // The sampler may still read either layout until it has applied the
        // last request, and a lease never reuses a stream ID.
        if !shared.settled() || self.state.streams_left == 0 {
            return status::BUSY;
        }
        let set = &self.sets[usize::from(slot)];
        let selector = if set.active == 0 { 1 } else { 0 };
        let stream = self.state.next_stream;
        self.state.next_stream = if stream == u16::MAX { 1 } else { stream + 1 };
        self.state.streams_left -= 1;

        let config = &shared.configs[selector as usize];
        config.period.store(period, Relaxed);
        config.stream.store(stream, Relaxed);
        config.count.store(count as u16, Relaxed);
        config.record.store(record as u16, Relaxed);
        for (slot, handle) in config.handles.iter().zip(each(handles)) {
            slot.store(handle, Relaxed);
        }
        shared.submit(selector);
        self.state.switch = Some(Switch {
            kind: head.0,
            tag: head.2,
            slot,
            selector,
            stream,
            cost: cost as u32,
            barrier: None,
        });
        status::DONE
    }

    fn unsubscribe(&mut self, head: (u8, u32, u32), body: &[u8]) -> u8 {
        let mut body = Reader(body);
        let (Some(stream), true) = (body.u16(), body.is_empty()) else {
            return status::MALFORMED;
        };
        let Some(slot) = self
            .sets
            .iter()
            .position(|set| stream != 0 && set.stream == stream)
        else {
            return status::UNKNOWN_HANDLE;
        };
        self.view.sets[slot].submit(DISARM);
        self.state.switch = Some(Switch {
            kind: head.0,
            tag: head.2,
            slot: slot as u8,
            selector: DISARM,
            stream: 0,
            cost: 0,
            barrier: None,
        });
        status::DONE
    }

    fn ping(&mut self, head: (u8, u32, u32), body: &[u8], now_us: u64) -> u8 {
        if !body.is_empty() {
            return status::MALFORMED;
        }
        self.state.deadline_us = now_us.saturating_add(LEASE_US);
        self.view
            .control
            .deadline
            .store(self.state.deadline_us as u32, Relaxed);
        let (view, sets, errors) = (self.view, &*self.sets, self.state.rx_errors);
        let limit = self.limit();
        self.state.reply_len =
            write_reply(&mut self.state.reply[..limit], head, status::DONE, |out| {
                out.u64(now_us).u16(errors);
                let active = || {
                    sets.iter()
                        .zip(view.sets)
                        .filter(|(set, _)| set.stream != 0)
                };
                out.u8(active().count() as u8);
                for (set, shared) in active() {
                    out.u16(set.stream).u32(shared.dropped.load(Relaxed));
                }
            });
        status::DONE
    }

    /// Hands out profiler records, at most one message and never faster
    /// than the link can carry them next to the subscribed samples.
    #[cfg(feature = "trace")]
    fn trace(&mut self, head: (u8, u32, u32), body: &[u8], now_us: u64) -> u8 {
        let Some(source) = self.config.trace else {
            return status::NOT_EXPOSED;
        };
        let &[flags, max] = body else {
            return status::MALFORMED;
        };
        if flags & !wire::TRACE_REWIND != 0 {
            return status::MALFORMED;
        }
        // Bytes per second: the sample budget no set has taken, and half of
        // what the link keeps back for requests and replies.
        let budget = u64::from(self.config.link.budget);
        let taken: u64 = self.sets.iter().map(|set| u64::from(set.cost)).sum();
        let rate = budget.saturating_sub(taken) + budget / 8;
        let limit = self.limit();
        let state = &mut *self.state;
        let elapsed = now_us.saturating_sub(state.trace_time_us);
        let gained = elapsed.saturating_mul(rate) / 1_000_000;
        if self.config.link.budget == u32::MAX {
            state.trace_credit = MAX_FRAME as u32;
        } else if gained != 0 {
            // A burst is one frame. A slow link keeps the fraction it earned.
            let credit = gained.saturating_add(u64::from(state.trace_credit));
            state.trace_credit = credit.min(MAX_FRAME as u64) as u32;
            state.trace_time_us = now_us;
        }
        let at = REPLY_HEADER + wire::TRACE_HEADER;
        let fixed = at + MAX_FRAME - MAX_MESSAGE;
        let room = (state.trace_credit as usize)
            .saturating_sub(fixed)
            .min(limit - at);
        let (len, count) = source.drain(
            flags & wire::TRACE_REWIND != 0,
            max,
            &mut state.reply[at..at + room],
        );
        let len = len.min(room);
        state.trace_credit = state.trace_credit.saturating_sub((fixed + len) as u32);
        let first = state.trace_next;
        state.trace_next = first.wrapping_add(u32::from(count));
        write_reply(&mut state.reply[..at], head, status::DONE, |out| {
            out.u32(first).u8(count);
        });
        state.reply_len = (at + len) as u8;
        status::DONE
    }
}

/// A [`Port`] behind the byte-stream framing of USART, USB bulk and RTT.
///
/// It takes received bytes in any split and hands out encoded bytes for as
/// much as the transport can take. Nothing here blocks.
pub struct FramedPort<'a> {
    port: Port<'a>,
    decoder: Decoder,
    /// The frame being transmitted, and how much of it has left.
    frame: [u8; MAX_FRAME],
    len: usize,
    sent: usize,
    generation: u32,
    /// The last frame was cut short, so the next one starts with a delimiter.
    resync: bool,
}

impl<'a> FramedPort<'a> {
    pub fn new(port: Port<'a>) -> Self {
        let generation = port.state.generation;
        Self {
            port,
            decoder: Decoder::new(),
            frame: [0; MAX_FRAME],
            len: 0,
            sent: 0,
            generation,
            resync: false,
        }
    }

    /// Takes received bytes at target time `now_us`. Each whole frame that
    /// passes its check reaches the port. A bad frame is dropped and counted.
    pub fn receive(&mut self, bytes: &[u8], now_us: u64) {
        for &byte in bytes {
            match self.decoder.push(byte) {
                Some(Ok(message)) => self.port.receive_message(message, now_us),
                Some(Err(_)) => self.port.fault(),
                None => {}
            }
        }
    }

    /// The transport reported a break, a framing error or an overrun. Counts
    /// it and discards input up to the next delimiter.
    pub fn receive_fault(&mut self) {
        self.port.fault();
        self.decoder.resync();
    }

    /// Ends an expired lease. See [`Port::poll`].
    pub fn poll(&mut self, now_us: u64) {
        self.port.poll(now_us);
    }

    /// The link is gone. Ends the lease and forgets partial frames in both
    /// directions.
    pub fn link_down(&mut self) {
        self.port.link_down();
        self.decoder.reset();
    }

    /// Encoded bytes ready to transmit, possibly none. Send any prefix, then
    /// report it with [`FramedPort::advance`].
    pub fn pending(&mut self) -> &[u8] {
        if self.generation != self.port.state.generation {
            // The lease that queued this frame is gone. A delimiter before
            // the next frame ends the fragment already on the wire.
            self.resync |= self.sent != 0 && self.sent != self.len;
            (self.generation, self.len, self.sent) = (self.port.state.generation, 0, 0);
        }
        if self.sent == self.len {
            (self.len, self.sent) = (0, 0);
            if let Some(message) = self.port.pending_message() {
                // A hello reply may follow half a frame from before a reset.
                let sync = self.resync || message[0] == (wire::HELLO | REPLY);
                self.len = frame::encode(message, sync, &mut self.frame).unwrap_or(0);
                self.resync = false;
                self.port.sent();
            }
        }
        &self.frame[self.sent..self.len]
    }

    /// The transport took the first `count` bytes of [`FramedPort::pending`].
    pub fn advance(&mut self, count: usize) {
        self.sent = (self.sent + count).min(self.len);
    }

    /// The port underneath, for its fault counter.
    pub fn port(&mut self) -> &mut Port<'a> {
        &mut self.port
    }
}

const _: () = assert!(DESCRIBE_PREFIX + 1 < MAX_MESSAGE);
