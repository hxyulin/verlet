//! One watched signal of a daemon session, for a browser paired with
//! `verlet serve`.
//!
//! The page owns the WebSocket. It passes each binary message to
//! [`Live::receive`] and sends what [`Live::next_outgoing`] returns.
//! `verlet-client` holds the session exchange. This module holds the selection
//! and the display history, so it runs without a browser.
//!
//! Only a received message or a call from the page can move a request forward.
//! [`Live`] therefore polls its requests itself and needs no executor.

use crate::{MAX_NODES, Signal, Trace, expand};
use std::{
    collections::VecDeque,
    future::Future,
    pin::{Pin, pin},
    rc::Rc,
    task::{Context, Poll, Waker},
    time::Duration,
};
use verlet_client::{Client, Error, Link, Session, SessionStatus, Watch};
#[cfg(any(target_arch = "wasm32", test))]
use verlet_core::Sample;
use verlet_core::{
    Availability, CapabilityId, ClockSource, Descriptor, GapReason, MAX_RATE_HZ, Operation,
    Receive, Selector, Signature, Value, WatchEvent, WatchOptions, probe::Health,
};
#[cfg(any(target_arch = "wasm32", test))]
use verlet_ui::{Snapshot, plot::Window, viewer::Feed};
use verlet_wire::session::MAX_MESSAGE;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;

// Display history is bounded by both count and age.
const HISTORY: usize = 65_536;
const MAX_WINDOW_US: u64 = 60_000_000;

type Request<T> = Pin<Box<dyn Future<Output = Result<T, Error>>>>;

/// The result of a request once it has one. The request is then gone.
fn finish<T>(request: &mut Option<Request<T>>) -> Option<Result<T, Error>> {
    let mut cx = Context::from_waker(Waker::noop());
    match request.as_mut()?.as_mut().poll(&mut cx) {
        Poll::Ready(result) => {
            *request = None;
            Some(result)
        }
        Poll::Pending => None,
    }
}

/// One socket after the daemon's `Welcome`. Dropping a request or a watch
/// releases what the daemon holds for it.
struct Connection {
    link: Link,
    opening: Option<Request<Session>>,
    session: Option<Rc<Session>>,
    starting: Option<Request<Watch>>,
    watch: Option<Watch>,
    asking: Option<Request<SessionStatus>>,
    status: Option<Result<SessionStatus, Error>>,
}

impl Connection {
    fn new(client: Client, link: Link) -> Self {
        Self {
            link,
            opening: Some(Box::pin(async move { client.open_served_async().await })),
            session: None,
            starting: None,
            watch: None,
            asking: None,
            status: None,
        }
    }
}

struct Row {
    id: CapabilityId,
    max_rate_hz: u32,
}

#[derive(Default)]
struct Catalog {
    rows: Vec<Row>,
    signals: Vec<Signal>,
    truncated: bool,
    undecoded: usize,
}

impl Catalog {
    fn new(session: &Session) -> Self {
        let mut catalog = Self {
            undecoded: session.skipped(),
            ..Self::default()
        };
        let mut remaining = MAX_NODES;
        for (capability, bindings) in session.discovery() {
            let Some(output) = capability.operations.iter().find_map(|s| match s {
                Signature::Subscribe(output) => Some(output),
                _ => None,
            }) else {
                continue;
            };
            // The daemon uses the first available binding that supports the rate.
            let ceiling = |available: bool| {
                bindings
                    .iter()
                    .filter(|b| b.operation == Operation::Subscribe)
                    .filter(|b| !available || b.status == Availability::Available)
                    .filter_map(|b| b.subscription)
                    .map(|s| s.max_rate_hz)
                    .max()
            };
            catalog.rows.push(Row {
                id: capability.id.clone(),
                max_rate_hz: ceiling(true)
                    .or_else(|| ceiling(false))
                    .unwrap_or(MAX_RATE_HZ),
            });
            let expanded = expand(
                catalog.rows.len() - 1,
                output,
                capability.id.as_str(),
                &mut Vec::new(),
                &mut catalog.signals,
                &mut remaining,
            );
            if expanded.is_err() {
                catalog.truncated = true;
                break;
            }
        }
        catalog
    }

    fn find(&self, wanted: &Wanted) -> Option<usize> {
        self.signals
            .iter()
            .position(|s| self.rows[s.source].id == wanted.capability && s.path == wanted.path)
    }
}

struct Wanted {
    capability: CapabilityId,
    path: Vec<Selector>,
    rate_hz: u32,
    label: String,
}

enum Mark {
    Sample(Value),
    Missing { count: u64, reason: GapReason },
    // A new watch continued this history. Nothing fills the hole before it.
    Resumed,
}

struct Entry {
    time_us: u64,
    mark: Mark,
}

#[derive(Default)]
struct History {
    // Keep the descriptor with its samples while the socket reconnects.
    source: Option<(ClockSource, Descriptor)>,
    entries: VecDeque<Entry>,
    resumed: bool,
}

impl History {
    fn clear(&mut self) {
        self.source = None;
        self.entries.clear();
    }

    fn push(&mut self, time_us: u64, mark: Mark) {
        if let Some(last) = self.entries.back() {
            if time_us < last.time_us {
                // A restarted clock. Earlier times no longer compare.
                self.entries.clear();
            } else if self.resumed {
                self.entries.push_back(Entry {
                    time_us,
                    mark: Mark::Resumed,
                });
            }
        }
        self.resumed = false;
        self.entries.push_back(Entry { time_us, mark });
        let oldest = time_us.saturating_sub(MAX_WINDOW_US);
        while self.entries.len() > HISTORY
            || self.entries.front().is_some_and(|e| e.time_us < oldest)
        {
            self.entries.pop_front();
        }
    }
}

fn failure(e: &Error) -> String {
    if e.message().is_empty() {
        e.code().into()
    } else {
        format!("{} ({})", e.message(), e.code())
    }
}

/// A read-only client for one session and one watched field. It keeps the
/// selection and the display history across connections.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub struct Live {
    // Reset for each socket.
    hello: Option<Vec<u8>>,
    connection: Option<Connection>,

    target: String,
    catalog: Catalog,
    revision: u32,
    wanted: Option<Wanted>,
    watch_error: Option<String>,
    history: History,
    window_us: u64,
    trace: Rc<Trace>,
    missing: u64,
    dirty: bool,
}

impl Default for Live {
    fn default() -> Self {
        Self {
            hello: None,
            connection: None,
            target: String::new(),
            catalog: Catalog::default(),
            revision: 0,
            wanted: None,
            watch_error: None,
            history: History::default(),
            window_us: 10_000_000,
            trace: Rc::default(),
            missing: 0,
            dirty: true,
        }
    }
}

impl Live {
    /// The window as the chart workspace plots it, on the watch's own clock.
    /// Lost samples and reconnects become gaps that break the trace.
    #[cfg(any(target_arch = "wasm32", test))]
    pub(crate) fn feed(&self) -> Option<Feed> {
        let wanted = self.wanted.as_ref()?;
        let entries = &self.history.entries;
        let end = entries.back()?.time_us;
        let from = entries.partition_point(|e| end.saturating_sub(e.time_us) > self.window_us);
        let events = entries
            .range(from..)
            .zip(0..)
            .map(|(e, sequence)| match &e.mark {
                Mark::Sample(value) => WatchEvent::Sample(Sample {
                    sequence,
                    time_us: e.time_us,
                    value: value.clone(),
                }),
                Mark::Missing { count, reason } => WatchEvent::Gap {
                    sequence,
                    time_us: e.time_us,
                    count: *count,
                    reason: reason.clone(),
                },
                Mark::Resumed => WatchEvent::Gap {
                    sequence,
                    time_us: e.time_us,
                    count: 0,
                    reason: GapReason::Source("Reconnected".into()),
                },
            })
            .collect();
        let (clock, descriptor) = self.history.source.as_ref()?;
        Some(Feed {
            label: wanted
                .label
                .split(" · ")
                .next()
                .unwrap_or_default()
                .to_owned(),
            descriptor: descriptor.clone(),
            clock: *clock,
            data: Snapshot::new(events),
            window: Window::new(end, self.window_us, 0),
        })
    }

    /// Replace the current watch with the wanted one. [`Self::advance`] sends it.
    fn start(&mut self) {
        let (Some(connection), Some(wanted)) = (&mut self.connection, &self.wanted) else {
            return;
        };
        let Some(session) = connection.session.clone() else {
            return;
        };
        connection.watch = None;
        self.watch_error = None;
        let (id, path) = (wanted.capability.clone(), wanted.path.clone());
        let options = WatchOptions::new(wanted.rate_hz);
        connection.starting = Some(Box::pin(async move {
            session.watch_with_async(&id, &path, options).await
        }));
    }

    fn opened(&mut self, session: &Session) {
        let target = session.target().id.to_string();
        if target != self.target {
            self.history.clear();
            self.target = target;
        }
        self.catalog = Catalog::new(session);
        self.revision += 1;
        if let Some(wanted) = &self.wanted {
            if self.catalog.find(wanted).is_some() {
                self.start();
            } else {
                self.watch_error = Some(format!("{} is no longer in the catalog", wanted.label));
                self.wanted = None;
            }
        }
    }

    /// Send new requests, and take what has arrived for an open session.
    fn advance(&mut self) {
        let Some(connection) = &mut self.connection else {
            return;
        };
        match finish(&mut connection.starting) {
            Some(Ok(watch)) => {
                let source = (watch.clock_source(), watch.descriptor().clone());
                if self.history.source.as_ref() != Some(&source) {
                    // Earlier samples can have a different time base, type or unit.
                    self.history.clear();
                    self.history.source = Some(source);
                }
                self.history.resumed = true;
                connection.watch = Some(watch);
            }
            Some(Err(error)) => self.watch_error = Some(failure(&error)),
            None => {}
        }
        while let Some(watch) = &mut connection.watch {
            let end = match watch.recv_timeout(Duration::ZERO) {
                Ok(Receive::Event(WatchEvent::Sample(sample))) => {
                    self.history
                        .push(sample.time_us, Mark::Sample(sample.value));
                    continue;
                }
                Ok(Receive::Event(WatchEvent::Gap {
                    time_us,
                    count,
                    reason,
                    ..
                })) => {
                    self.history.push(time_us, Mark::Missing { count, reason });
                    continue;
                }
                Ok(Receive::TimedOut) => break,
                Ok(Receive::Closed) => "The watch ended".into(),
                Err(error) => format!("The watch ended: {}", failure(&error)),
            };
            connection.watch = None;
            self.watch_error = Some(end);
        }
        if let Some(status) = finish(&mut connection.asking) {
            connection.status = Some(status);
        }
    }

    fn status(&self) -> Option<&SessionStatus> {
        self.connection.as_ref()?.status.as_ref()?.as_ref().ok()
    }

    fn effective_hz(&self) -> Option<u64> {
        let wanted = self.wanted.as_ref().filter(|_| self.watching())?;
        let sources = &self.status()?.probe.as_ref()?.sources;
        let source = |exact: bool| {
            sources.iter().find(|s| {
                s.capability == wanted.capability && (!exact || s.requested_hz == wanted.rate_hz)
            })
        };
        source(true).or_else(|| source(false))?.effective_hz
    }

    fn rebuild(&mut self) {
        let entries = &self.history.entries;
        let Some(end) = entries.back().map(|e| e.time_us) else {
            self.trace = Rc::default();
            self.missing = 0;
            return;
        };
        let window = self.window_us;
        let age = |e: &Entry| end.saturating_sub(e.time_us);
        let from = entries.partition_point(|e| age(e) > window);
        let at = |e: &Entry| 1. - age(e) as f64 / window as f64;
        let samples: Vec<_> = entries
            .range(from..)
            .map(|e| match &e.mark {
                Mark::Sample(value) => (at(e), Some(value)),
                _ => (at(e), None),
            })
            .collect();
        let mut trace = Trace::reduce(&samples);
        let mut missing = 0;
        for e in entries.range(from..) {
            match &e.mark {
                Mark::Sample(_) => continue,
                Mark::Missing { count, .. } => missing += count,
                Mark::Resumed => {}
            }
            // One tick per plotted column.
            let x = at(e) as f32;
            if trace.gaps.last().is_none_or(|last| x - last >= 1. / 2048.) {
                trace.gaps.push(x);
            }
        }
        self.trace = Rc::new(trace);
        self.missing = missing;
    }
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
impl Live {
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(constructor))]
    pub fn new() -> Live {
        Self::default()
    }

    /// Start the exchange on a new socket. Send the pairing code before the
    /// queued `Hello`.
    pub fn connect(&mut self) {
        self.disconnect();
        self.hello = Some(verlet_client::hello(concat!(
            "verlet-web ",
            env!("CARGO_PKG_VERSION")
        )));
    }

    /// Forget the socket. The selection and history stay for the next one.
    pub fn disconnect(&mut self) {
        self.hello = None;
        self.connection = None;
        self.dirty = true;
    }

    /// The next binary message to send, in order.
    pub fn next_outgoing(&mut self) -> Option<Vec<u8>> {
        if let Some(hello) = self.hello.take() {
            return Some(hello);
        }
        let next = pin!(self.connection.as_mut()?.link.outgoing.next());
        match next.poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(message) => message,
            Poll::Pending => None,
        }
    }

    /// Process one binary message. The first is the daemon's `Welcome`.
    ///
    /// # Errors
    /// Explains a message this page cannot follow. Close the socket and do
    /// not reconnect.
    pub fn receive(&mut self, bytes: &[u8]) -> Result<(), String> {
        if bytes.len() > MAX_MESSAGE {
            return Err("The daemon sent a message above 4 MiB".into());
        }
        self.dirty = true;
        let connection = match &mut self.connection {
            Some(connection) => {
                let received = connection.link.incoming.receive(bytes);
                received.map_err(|e| failure(&e))?;
                connection
            }
            None => {
                let (client, link) = verlet_client::connect(bytes)
                    .map_err(|e| format!("Could not connect: {}", failure(&e)))?;
                self.connection.insert(Connection::new(client, link))
            }
        };
        if let Some(session) = finish(&mut connection.opening) {
            let session =
                session.map_err(|e| format!("Could not open the session: {}", failure(&e)))?;
            let session = Rc::new(session);
            connection.session = Some(Rc::clone(&session));
            self.opened(&session);
        }
        self.advance();
        Ok(())
    }

    /// Ask for the session status unless a request is already waiting.
    pub fn poll_status(&mut self) {
        if let Some(connection) = &mut self.connection
            && let Some(session) = &connection.session
            && connection.asking.is_none()
        {
            let session = Rc::clone(session);
            connection.asking = Some(Box::pin(async move { session.status_async().await }));
            self.advance();
        }
    }

    /// True once this connection has opened the session and listed its signals.
    pub fn ready(&self) -> bool {
        self.connection
            .as_ref()
            .is_some_and(|c| c.session.is_some())
    }

    /// True while the daemon is sending the selected signal.
    pub fn watching(&self) -> bool {
        self.connection.as_ref().is_some_and(|c| c.watch.is_some())
    }

    pub fn target(&self) -> String {
        self.target.clone()
    }

    /// Changes whenever [`Self::labels`] does.
    pub fn catalog_revision(&self) -> u32 {
        self.revision
    }

    /// One label per scalar field of each signal the session can stream.
    pub fn labels(&self) -> Vec<String> {
        self.catalog
            .signals
            .iter()
            .map(|s| s.label.clone())
            .collect()
    }

    /// The highest rate a watch of this label can request.
    pub fn max_rate_hz(&self, index: usize) -> u32 {
        self.catalog
            .signals
            .get(index)
            .map_or(MAX_RATE_HZ, |s| self.catalog.rows[s.source].max_rate_hz)
    }

    /// The watched label, if the current catalog still has it.
    pub fn selected(&self) -> Option<usize> {
        self.catalog.find(self.wanted.as_ref()?)
    }

    /// Watch one field at a rate. The watch starts now or when the next
    /// connection is ready, and restarts after each reconnect.
    ///
    /// # Errors
    /// Rejects an unknown label and a rate outside the signal's range.
    pub fn watch(&mut self, index: usize, rate_hz: u32) -> Result<(), String> {
        let signal = self.catalog.signals.get(index).ok_or("Unknown signal")?;
        let row = &self.catalog.rows[signal.source];
        if !(1..=row.max_rate_hz).contains(&rate_hz) {
            return Err(format!("Choose a rate from 1 to {} Hz", row.max_rate_hz));
        }
        let wanted = Wanted {
            capability: row.id.clone(),
            path: signal.path.clone(),
            rate_hz,
            label: signal.label.clone(),
        };
        let same = self
            .wanted
            .as_ref()
            .is_some_and(|w| w.capability == wanted.capability && w.path == wanted.path);
        if !same {
            self.history.clear();
        }
        self.wanted = Some(wanted);
        self.dirty = true;
        self.start();
        self.advance();
        Ok(())
    }

    /// Release this tab's watch, including one awaiting a reply.
    pub fn stop_watching(&mut self) {
        if let Some(connection) = &mut self.connection {
            connection.starting = None;
            connection.watch = None;
        }
        self.wanted = None;
        self.watch_error = None;
        self.history.clear();
        self.dirty = true;
    }

    /// Show this much history, up to 60 seconds.
    pub fn set_window(&mut self, seconds: f64) {
        self.window_us = ((seconds * 1e6) as u64).clamp(1, MAX_WINDOW_US);
        self.dirty = true;
    }

    /// Bring the trace up to date. False if nothing changed since the last call.
    pub fn refresh(&mut self) -> bool {
        if !std::mem::take(&mut self.dirty) {
            return false;
        }
        self.rebuild();
        true
    }

    /// Normalized x/y pairs for the browser's 2D canvas. NaN pairs separate runs.
    pub fn trace_xy(&self) -> Vec<f32> {
        self.trace.xy()
    }

    /// Normalized times of gaps and reconnects in the window.
    pub fn gap_x(&self) -> Vec<f32> {
        self.trace.gaps.clone()
    }

    /// The newest observation, exactly as the daemon sent it.
    pub fn readout(&self) -> String {
        if self.wanted.is_none() {
            return String::new();
        }
        match self.history.entries.back().map(|e| &e.mark) {
            Some(Mark::Sample(value)) => value.to_string(),
            Some(Mark::Missing { count, reason }) => format!("Gap · {count} missing ({reason})"),
            Some(Mark::Resumed) | None => "Awaiting sample".into(),
        }
    }

    pub fn summary(&self) -> String {
        let Some(wanted) = &self.wanted else {
            return String::new();
        };
        let mut parts = Vec::new();
        if !self.trace.range.is_empty() {
            parts.push(self.trace.range.clone());
        }
        parts.push(format!("{} Hz requested", wanted.rate_hz));
        if let Some(hz) = self.effective_hz() {
            parts.push(format!("{hz} Hz effective"));
        }
        if self.missing > 0 {
            parts.push(format!("{} missing", self.missing));
        }
        if let Some(firmware) = self.status().and_then(|s| s.firmware.as_ref()) {
            let health = match firmware.health {
                Health::Matched => "matched",
                Health::Unavailable => "unavailable",
                Health::Restarted => "restarted",
                Health::WrongFirmware => "wrong firmware",
                Health::Disconnected => "disconnected",
            };
            parts.push(format!("Firmware {health}"));
        }
        parts.join("   ·   ")
    }

    /// The clock of the time axis, empty before the first watch.
    pub fn axis(&self) -> String {
        match self.history.source.as_ref().map(|(clock, _)| clock) {
            Some(ClockSource::Host) => "Host time".into(),
            Some(ClockSource::Target) => "Target time".into(),
            None => String::new(),
        }
    }

    /// The last failed watch or status request, empty when both work.
    pub fn error(&self) -> String {
        let status = self.connection.as_ref().and_then(|c| c.status.as_ref());
        let status = status
            .and_then(|s| s.as_ref().err())
            .map(|e| format!("Session status: {}", failure(e)));
        let errors: Vec<_> = self.watch_error.iter().cloned().chain(status).collect();
        errors.join(" · ")
    }

    pub fn notice(&self) -> String {
        let catalog = &self.catalog;
        let mut parts = Vec::new();
        if catalog.truncated {
            parts.push(format!(
                "Showing the first {} fields of a larger catalog.",
                catalog.signals.len()
            ));
        }
        if catalog.undecoded > 0 {
            parts.push(format!(
                "This page could not decode {} catalog entries.",
                catalog.undecoded
            ));
        }
        if self.revision > 0 && catalog.signals.is_empty() {
            parts.push("This session has no signal to watch.".into());
        }
        parts.join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prost::Message as _;
    use verlet_client::Uuid;
    use verlet_core::{
        Acquisition, Binding, Capability, ClockSource, Field, ScalarType, Source, SubscriptionSpec,
        Type, Unit,
    };
    use verlet_wire::{
        Body, describe, encode,
        pb::Failure,
        session::{PROTOCOL, capability, pb},
    };

    fn state() -> Descriptor {
        let mut speed = Descriptor::scalar(ScalarType::F32);
        speed.unit = Some(Unit::RadiansPerSecond);
        Descriptor {
            ty: Type::Record {
                name: "MotorState".into(),
                fields: vec![
                    Field {
                        name: "speed".into(),
                        value: speed,
                    },
                    Field {
                        name: "ticks".into(),
                        value: Descriptor::scalar(ScalarType::U64),
                    },
                ],
            },
            unit: None,
            limits: None,
            variants: None,
        }
    }

    fn row(id: &str, output: Descriptor, max_rate_hz: u32) -> pb::Capability {
        let cap = Capability::new(
            id.parse().unwrap(),
            vec![],
            vec![
                Signature::Read(output.clone()),
                Signature::Subscribe(output),
            ],
        );
        let binding = Binding {
            id: "poll".parse().unwrap(),
            source: Source::Memory,
            operation: Operation::Subscribe,
            status: Availability::Available,
            subscription: Some(SubscriptionSpec {
                acquisition: Acquisition::Poll,
                clock: ClockSource::Host,
                max_rate_hz,
            }),
        };
        capability(&cap, &[binding])
    }

    fn sent(live: &mut Live) -> Vec<pb::Request> {
        std::iter::from_fn(|| live.next_outgoing())
            .map(|bytes| pb::Request::decode(&bytes[..]).unwrap())
            .collect()
    }

    fn only(live: &mut Live) -> (u64, pb::request::Body) {
        let mut requests = sent(live);
        assert_eq!(requests.len(), 1, "{requests:?}");
        let request = requests.remove(0);
        (request.id, request.body.unwrap())
    }

    fn message(live: &mut Live, body: pb::message::Body) -> Result<(), String> {
        live.receive(&pb::Message { body: Some(body) }.encode_to_vec())
    }

    fn reply(live: &mut Live, id: u64, body: pb::reply::Body) -> Result<(), String> {
        let reply = pb::Reply {
            id,
            body: Some(body),
        };
        message(live, pb::message::Body::Reply(reply))
    }

    fn fail(code: &str, text: &str) -> pb::reply::Body {
        pb::reply::Body::Error(Failure {
            code: code.into(),
            message: text.into(),
        })
    }

    fn welcome(protocol: &str) -> Vec<u8> {
        pb::Welcome {
            protocol: protocol.into(),
            build: "verletd 9".into(),
            instance: Uuid::nil().to_string(),
        }
        .encode_to_vec()
    }

    fn opened(handle: u64) -> pb::reply::Body {
        pb::reply::Body::Opened(pb::Opened {
            handle,
            target: Some(pb::Target {
                id: "bench".into(),
                device: "probe".into(),
                interface: "debug".into(),
                transport: "swd".into(),
            }),
        })
    }

    // Pair, open and list a catalog of two pages.
    fn open(live: &mut Live) {
        live.connect();
        let hello = pb::Hello::decode(&live.next_outgoing().unwrap()[..]).unwrap();
        assert_eq!(hello.protocol, "verlet.session.v1");
        assert!(live.next_outgoing().is_none());
        live.receive(&welcome(PROTOCOL)).unwrap();
        let (id, body) = only(live);
        // The gateway pins the session. The page names none and has no token.
        assert_eq!(body, pb::request::Body::Open(pb::Open::default()));
        reply(live, id, opened(7)).unwrap();
        let (id, body) = only(live);
        let first = pb::GetCatalog {
            handle: 7,
            offset: Some(0),
            // The gateway clears this.
            include_can: true,
        };
        assert_eq!(body, pb::request::Body::Catalog(first));
        assert!(!live.ready());
        let mut write_only = row("gain", Descriptor::scalar(ScalarType::F32), 10);
        write_only.operations.retain(|s| s.operation == "read");
        let page = pb::Catalog {
            capabilities: vec![row("motor.state", state(), 500), write_only],
            next: Some(2),
            ..Default::default()
        };
        reply(live, id, pb::reply::Body::Catalog(page)).unwrap();
        let (id, body) = only(live);
        let second = pb::GetCatalog {
            handle: 7,
            offset: Some(2),
            include_can: false,
        };
        assert_eq!(body, pb::request::Body::Catalog(second));
        let page = pb::Catalog {
            capabilities: vec![row("level", Descriptor::scalar(ScalarType::I16), 1000)],
            next: None,
            ..Default::default()
        };
        reply(live, id, pb::reply::Body::Catalog(page)).unwrap();
        assert!(live.ready());
    }

    // Answer the pending watch request with a declaration of `output`.
    fn watching(live: &mut Live, number: u64, output: &Descriptor) -> pb::Watch {
        let (id, body) = only(live);
        let pb::request::Body::Watch(watch) = body else {
            panic!("{body:?}")
        };
        let declaration = verlet_wire::pb::Declaration {
            target: "bench".into(),
            capability: watch.capability.clone(),
            path: watch.capability.clone(),
            selection: watch.selection.clone(),
            binding: "poll".into(),
            acquisition: Acquisition::Poll.to_string(),
            clock: ClockSource::Host.to_string(),
            rate_hz: watch.rate_hz,
            output: Some(describe(output)),
            source: Source::Memory.to_string(),
            origin_json: None,
        };
        let started = pb::Watching {
            watch: number,
            declaration: Some(declaration),
        };
        reply(live, id, pb::reply::Body::Watching(started)).unwrap();
        watch
    }

    fn sample(time_us: u64, value: Value, output: &Descriptor) -> verlet_wire::Frame {
        verlet_wire::Frame {
            sequence: 0,
            source_time_us: time_us,
            body: Some(Body::Sample(encode(&value, output))),
        }
    }

    fn events(live: &mut Live, watch: u64, frames: Vec<verlet_wire::Frame>) {
        let events = pb::Events { watch, frames };
        message(live, pb::message::Body::Events(events)).unwrap();
    }

    #[test]
    fn a_paged_catalog_lists_typed_fields_of_streams() {
        let mut live = Live::new();
        open(&mut live);
        assert_eq!(
            live.labels(),
            [
                "motor.state.speed · f32 · rad/s",
                "motor.state.ticks · u64",
                "level · i16"
            ]
        );
        assert_eq!(live.target(), "bench");
        assert_eq!(live.max_rate_hz(1), 500);
        assert_eq!(live.max_rate_hz(2), 1000);
        assert_eq!(live.selected(), None);
        assert_eq!(live.notice(), "");
        assert!(live.watch(3, 10).is_err());
        assert!(live.watch(1, 501).is_err());
        assert!(live.watch(1, 0).is_err());
        assert!(sent(&mut live).is_empty());
    }

    #[test]
    fn a_watch_selects_one_field_and_reads_out_exact_values_and_gaps() {
        let mut live = Live::new();
        open(&mut live);
        live.watch(1, 200).unwrap();
        let ticks = Descriptor::scalar(ScalarType::U64);
        let watch = watching(&mut live, 3, &ticks);
        assert_eq!(watch.handle, 7);
        assert_eq!(watch.capability, "motor.state");
        assert_eq!(
            watch.selection,
            verlet_wire::select(&[Selector::Field("ticks".into())])
        );
        assert_eq!(
            (watch.rate_hz, watch.binding, watch.clock),
            (200, None, None)
        );
        assert!(live.watching());
        assert_eq!(live.readout(), "Awaiting sample");

        let base = (1 << 60) + 1;
        let gap = verlet_wire::Frame {
            sequence: 2,
            source_time_us: 3_000_000,
            body: Some(Body::Gap(verlet_wire::pb::Gap {
                count: 4,
                code: "late_poll".into(),
                reason: "late_poll".into(),
                ..Default::default()
            })),
        };
        events(
            &mut live,
            3,
            vec![
                sample(1_000_000, Value::U64(base), &ticks),
                sample(2_000_000, Value::U64(base + 2), &ticks),
                gap,
            ],
        );
        assert_eq!(live.readout(), "Gap · 4 missing (late_poll)");
        // Events of another watch on this socket are not this signal.
        events(&mut live, 9, vec![sample(3_500_000, Value::U64(0), &ticks)]);
        events(
            &mut live,
            3,
            vec![sample(4_000_000, Value::U64(base + 1), &ticks)],
        );
        assert_eq!(live.readout(), (base + 1).to_string());

        assert!(live.refresh());
        assert!(!live.refresh());
        // A 10 s window ends at the newest observation.
        let xy = live.trace_xy();
        let expected = [0.7, 0., 0.8, 1., f32::NAN, f32::NAN, 1., 0.5];
        assert_eq!(xy.len(), expected.len());
        for (got, want) in xy.iter().zip(expected) {
            assert!(
                got.is_nan() && want.is_nan() || (got - want).abs() < 1e-6,
                "{xy:?}"
            );
        }
        assert_eq!(live.gap_x(), [0.9]);
        // The chart workspace gets the same window as exact events.
        let feed = live.feed().unwrap();
        assert_eq!(feed.label, "motor.state.ticks");
        assert_eq!(feed.clock, ClockSource::Host);
        assert_eq!((feed.window.start, feed.window.span), (0, 10_000_000));
        let events = &feed.data.events;
        assert_eq!(events.len(), 4);
        assert!(matches!(&events[1], WatchEvent::Sample(s) if s.value == Value::U64(base + 2)));
        assert!(matches!(
            &events[2],
            WatchEvent::Gap {
                count: 4,
                time_us: 3_000_000,
                reason: GapReason::LatePoll,
                ..
            }
        ));
        assert_eq!(
            live.summary(),
            format!(
                "Min {base}   ·   Max {}   ·   200 Hz requested   ·   4 missing",
                base + 2
            )
        );
        assert_eq!(live.axis(), "Host time");

        live.set_window(1.5);
        assert!(live.refresh());
        assert_eq!(live.trace_xy().len(), 2);
        assert_eq!(
            live.summary(),
            format!(
                "Min {0}   ·   Max {0}   ·   200 Hz requested   ·   4 missing",
                base + 1
            )
        );
    }

    #[test]
    fn switching_or_stopping_a_watch_clears_the_plot_and_measurements() {
        let mut live = Live::new();
        let mut viewer = verlet_ui::viewer::Viewer::default();
        open(&mut live);
        let mut speed = Descriptor::scalar(ScalarType::F32);
        speed.unit = Some(Unit::RadiansPerSecond);
        live.watch(0, 100).unwrap();
        watching(&mut live, 1, &speed);
        events(&mut live, 1, vec![sample(100, Value::F32(1.5), &speed)]);
        viewer.follow(live.feed());
        viewer.toggle_measure();
        assert!(viewer.measure().is_some());
        live.disconnect();
        assert_eq!(
            live.feed().unwrap().descriptor.unit,
            Some(Unit::RadiansPerSecond)
        );

        live.watch(1, 100).unwrap();
        viewer.follow(live.feed());
        assert!(viewer.readings().is_empty());
        assert!(viewer.measure().is_none());
        assert!(live.axis().is_empty());

        open(&mut live);
        let ticks = Descriptor::scalar(ScalarType::U64);
        watching(&mut live, 2, &ticks);
        events(&mut live, 2, vec![sample(200, Value::U64(42), &ticks)]);
        viewer.follow(live.feed());
        assert_eq!(viewer.readings()[0].1.as_deref(), Some("42"));
        live.stop_watching();
        viewer.follow(live.feed());
        assert!(viewer.readings().is_empty());
        assert!(live.axis().is_empty());
    }

    #[test]
    fn a_reconnect_watches_the_same_field_again_and_marks_the_hole() {
        let mut live = Live::new();
        open(&mut live);
        live.watch(0, 100).unwrap();
        let speed = Descriptor::scalar(ScalarType::F32);
        watching(&mut live, 1, &speed);
        events(
            &mut live,
            1,
            vec![sample(1_000_000, Value::F32(1.5), &speed)],
        );

        live.disconnect();
        assert!(!live.ready() && !live.watching());
        assert_eq!(live.readout(), "1.5");
        assert_eq!(live.selected(), Some(0));
        // A request made while offline waits for the next connection.
        live.watch(0, 50).unwrap();
        assert!(live.next_outgoing().is_none());

        open(&mut live);
        let watch = watching(&mut live, 1, &speed);
        assert_eq!(watch.rate_hz, 50);
        events(
            &mut live,
            1,
            vec![
                sample(5_000_000, Value::F32(2.5), &speed),
                sample(6_000_000, Value::F32(2.), &speed),
            ],
        );
        live.refresh();
        let xy = live.trace_xy();
        assert_eq!(xy.len(), 8);
        assert!(xy[2].is_nan());
        assert_eq!(live.gap_x(), [0.9]);
        assert_eq!(live.readout(), "2");
        assert_eq!(
            live.summary(),
            "Min 1.5   ·   Max 2.5   ·   50 Hz requested"
        );

        // Another field starts a new history.
        live.watch(2, 100).unwrap();
        assert_eq!(live.readout(), "Awaiting sample");
        let requests = sent(&mut live);
        assert_eq!(
            requests[0].body,
            Some(pb::request::Body::Unwatch(pb::Unwatch { watch: 1 }))
        );
        assert!(matches!(
            requests[1].body,
            Some(pb::request::Body::Watch(_))
        ));
    }

    #[test]
    fn stopping_releases_active_and_pending_watches() {
        let mut live = Live::new();
        open(&mut live);
        live.watch(2, 100).unwrap();
        watching(&mut live, 1, &Descriptor::scalar(ScalarType::I16));
        live.stop_watching();
        assert_eq!(
            only(&mut live).1,
            pb::request::Body::Unwatch(pb::Unwatch { watch: 1 })
        );
        assert!(!live.watching());
        assert_eq!(live.selected(), None);
        assert!(live.summary().is_empty());

        live.watch(2, 100).unwrap();
        let (id, _) = only(&mut live);
        live.stop_watching();
        reply(
            &mut live,
            id,
            pb::reply::Body::Watching(pb::Watching {
                watch: 2,
                declaration: None,
            }),
        )
        .unwrap();
        assert_eq!(
            only(&mut live).1,
            pb::request::Body::Unwatch(pb::Unwatch { watch: 2 })
        );
        assert!(!live.watching());
    }

    #[test]
    fn a_selection_made_before_the_reply_stops_the_earlier_watch() {
        let mut live = Live::new();
        open(&mut live);
        live.watch(0, 100).unwrap();
        live.watch(2, 100).unwrap();
        let requests = sent(&mut live);
        assert_eq!(requests.len(), 2);
        let started = pb::Watching {
            watch: 4,
            declaration: None,
        };
        reply(
            &mut live,
            requests[0].id,
            pb::reply::Body::Watching(started),
        )
        .unwrap();
        let (_, body) = only(&mut live);
        assert_eq!(body, pb::request::Body::Unwatch(pb::Unwatch { watch: 4 }));
        assert!(!live.watching());
        // Its failure would not describe the current selection either.
        reply(
            &mut live,
            requests[1].id,
            fail("unavailable", "target halted"),
        )
        .unwrap();
        assert_eq!(live.error(), "target halted (unavailable)");
    }

    #[test]
    fn failures_and_the_end_of_a_watch_are_reported() {
        let mut live = Live::new();
        open(&mut live);
        live.watch(2, 100).unwrap();
        let level = Descriptor::scalar(ScalarType::I16);
        watching(&mut live, 1, &level);
        events(&mut live, 1, vec![sample(10, Value::I16(-3), &level)]);
        let end = pb::End {
            watch: 1,
            error: Some(Failure {
                code: "disconnected".into(),
                message: "probe lost".into(),
            }),
        };
        message(&mut live, pb::message::Body::End(end)).unwrap();
        assert!(!live.watching());
        assert_eq!(live.error(), "The watch ended: probe lost (disconnected)");
        assert_eq!(live.readout(), "-3");
        assert_eq!(
            only(&mut live).1,
            pb::request::Body::Unwatch(pb::Unwatch { watch: 1 })
        );

        live.poll_status();
        live.poll_status();
        let (id, body) = only(&mut live);
        assert_eq!(
            body,
            pb::request::Body::Status(pb::GetDiagnostics { handle: 7 })
        );
        reply(&mut live, id, fail("disconnected", "session closed")).unwrap();
        assert!(
            live.error()
                .ends_with("Session status: session closed (disconnected)")
        );

        // A sample of the wrong type ends the watch and keeps the connection.
        live.watch(2, 100).unwrap();
        watching(&mut live, 2, &level);
        let wrong = sample(20, Value::F32(1.), &Descriptor::scalar(ScalarType::F32));
        events(&mut live, 2, vec![wrong]);
        assert!(live.ready() && !live.watching());
        assert!(live.error().starts_with("The watch ended: "));
        assert_eq!(live.readout(), "-3");
        // Bytes that are no message stop the page.
        assert!(live.receive(&[0xff]).is_err());
    }

    #[test]
    fn status_reports_the_effective_rate_and_firmware_health() {
        let mut live = Live::new();
        open(&mut live);
        live.watch(2, 100).unwrap();
        watching(&mut live, 1, &Descriptor::scalar(ScalarType::I16));
        live.poll_status();
        let (id, _) = only(&mut live);
        let stats = |capability: &str, requested_hz, effective_hz| pb::SampleStats {
            capability: capability.into(),
            requested_hz,
            effective_hz,
            samples: 0,
            missed: 0,
        };
        let status = pb::SessionStatus {
            rtt_address: None,
            link: None,
            observations: None,
            probe: Some(pb::ProbeDiagnostics {
                sources: vec![
                    stats("motor.state", 100, Some(99)),
                    stats("level", 500, Some(480)),
                    stats("level", 100, Some(97)),
                ],
                mode: "mem-ap".into(),
                ..Default::default()
            }),
            firmware: Some(pb::FirmwareStatus {
                expected: Some(pb::SdkIdentity {
                    address: 0x0800_0400,
                    build_id: vec![7; 20],
                }),
                health: "wrong_firmware".into(),
                ..Default::default()
            }),
        };
        reply(&mut live, id, pb::reply::Body::Status(status)).unwrap();
        assert_eq!(
            live.summary(),
            "100 Hz requested   ·   97 Hz effective   ·   Firmware wrong firmware"
        );
    }

    #[test]
    fn another_protocol_or_a_refused_session_stops_the_exchange() {
        let mut live = Live::new();
        live.connect();
        live.next_outgoing().unwrap();
        let error = live.receive(&welcome("verlet.session.v2")).unwrap_err();
        assert!(
            error.contains("build verletd 9 and speaks verlet.session.v2"),
            "{error}"
        );
        assert!(live.next_outgoing().is_none());

        live.connect();
        live.next_outgoing().unwrap();
        live.receive(&welcome(PROTOCOL)).unwrap();
        let (id, _) = only(&mut live);
        let error = reply(&mut live, id, fail("unknown_session", "no such session")).unwrap_err();
        assert_eq!(
            error,
            "Could not open the session: no such session (unknown_session)"
        );
        assert!(live.receive(&vec![0; MAX_MESSAGE + 1]).is_err());
    }

    #[test]
    fn history_is_bounded_by_count_and_age() {
        let mut history = History::default();
        for i in 0..HISTORY as u64 + 10 {
            history.push(i, Mark::Sample(Value::U8(0)));
        }
        assert_eq!(history.entries.len(), HISTORY);
        assert_eq!(history.entries[0].time_us, 10);
        history.push(MAX_WINDOW_US + 60_000, Mark::Sample(Value::U8(0)));
        assert_eq!(history.entries.len(), HISTORY + 10 - 60_000 + 1);
        assert_eq!(history.entries[0].time_us, 60_000);
        // A clock that restarts cannot share the axis.
        history.push(5, Mark::Sample(Value::U8(0)));
        assert_eq!(history.entries.len(), 1);
    }

    #[test]
    fn a_large_catalog_is_cut_at_the_field_limit() {
        let mut live = Live::new();
        live.connect();
        live.next_outgoing().unwrap();
        live.receive(&welcome(PROTOCOL)).unwrap();
        let (id, _) = only(&mut live);
        reply(&mut live, id, opened(1)).unwrap();
        let (id, _) = only(&mut live);
        let wide = Descriptor {
            ty: Type::Array {
                element: Box::new(Descriptor::scalar(ScalarType::U8)),
                length: verlet_core::Length::Fixed(3000),
            },
            unit: None,
            limits: None,
            variants: None,
        };
        let mut unknown = row("c", wide.clone(), 10);
        unknown.bindings[0].status = "ready".into();
        let page = pb::Catalog {
            capabilities: vec![unknown, row("a", wide.clone(), 10), row("b", wide, 10)],
            ..Default::default()
        };
        reply(&mut live, id, pb::reply::Body::Catalog(page)).unwrap();
        assert!(live.next_outgoing().is_none());
        assert!(live.ready());
        assert_eq!(live.labels().len(), 4096);
        assert_eq!(live.labels()[3000], "b[0] · u8");
        assert_eq!(
            live.notice(),
            "Showing the first 4096 fields of a larger catalog. This page could not decode 1 catalog entries."
        );
    }
}
