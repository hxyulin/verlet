//! One watched signal of a daemon session, for a browser paired with
//! `verlet serve`.
//!
//! The page owns the WebSocket. It passes each binary message to
//! [`Live::receive`] and sends what [`Live::next_outgoing`] returns. This
//! module holds the `verlet.session.v1` exchange and the display history, so
//! it runs without a browser.

use crate::{Limit, MAX_NODES, Signal, Trace, expand};
use prost::Message as _;
use std::{collections::VecDeque, rc::Rc};
use verlet_core::{
    Availability, ClockSource, Descriptor, MAX_RATE_HZ, Operation, Selector, Signature, Value,
};
#[cfg(any(target_arch = "wasm32", test))]
use verlet_core::{GapReason, Sample, ScalarType, Type, WatchEvent};
#[cfg(any(target_arch = "wasm32", test))]
use verlet_ui::{Snapshot, plot::Window, viewer::Feed};
use verlet_wire::{
    Body,
    pb::Failure,
    session::{MAX_MESSAGE, PROTOCOL, parse_capability, pb},
};
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;

// Display history is bounded by both count and age.
const HISTORY: usize = 65_536;
const MAX_WINDOW_US: u64 = 60_000_000;

enum Pending {
    Open,
    // The offset of the requested page.
    Catalog(u32),
    // The selection that asked for this watch.
    Watch(u32),
    Unwatch,
    Status,
}

struct Row {
    id: String,
    max_rate_hz: u32,
}

struct Catalog {
    rows: Vec<Row>,
    signals: Vec<Signal>,
    remaining: usize,
    truncated: bool,
    undecoded: usize,
}

impl Catalog {
    fn new() -> Self {
        Self {
            rows: Vec::new(),
            signals: Vec::new(),
            remaining: MAX_NODES,
            truncated: false,
            undecoded: 0,
        }
    }

    fn add(&mut self, row: pb::Capability) -> Result<(), Limit> {
        let Ok((capability, bindings)) = parse_capability(row) else {
            self.undecoded += 1;
            return Ok(());
        };
        let Some(output) = capability.operations.iter().find_map(|s| match s {
            Signature::Subscribe(output) => Some(output),
            _ => None,
        }) else {
            return Ok(());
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
        let id = capability.id.to_string();
        self.rows.push(Row {
            id: id.clone(),
            max_rate_hz: ceiling(true)
                .or_else(|| ceiling(false))
                .unwrap_or(MAX_RATE_HZ),
        });
        expand(
            self.rows.len() - 1,
            output,
            &id,
            &mut Vec::new(),
            &mut self.signals,
            &mut self.remaining,
        )
    }

    fn find(&self, wanted: &Wanted) -> Option<usize> {
        self.signals
            .iter()
            .position(|s| self.rows[s.source].id == wanted.capability && s.path == wanted.path)
    }
}

struct Wanted {
    capability: String,
    path: Vec<Selector>,
    rate_hz: u32,
    label: String,
}

enum Mark {
    Sample(Value),
    Missing { count: u64, reason: String },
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

fn failure(f: &Failure) -> String {
    if f.message.is_empty() {
        f.code.clone()
    } else {
        format!("{} ({})", f.message, f.code)
    }
}

/// A read-only client for one session and one watched field. It keeps the
/// selection and the display history across connections.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub struct Live {
    // Reset for each connection.
    outbox: VecDeque<Vec<u8>>,
    welcomed: bool,
    pending: Vec<(u64, Pending)>,
    handle: Option<u64>,
    loading: Option<Catalog>,
    ready: bool,
    active: Option<u64>,
    sources: Vec<pb::SampleStats>,
    health: Option<String>,
    status_error: Option<String>,

    next_id: u64,
    target: String,
    catalog: Catalog,
    revision: u32,
    wanted: Option<Wanted>,
    selection: u32,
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
            outbox: VecDeque::new(),
            welcomed: false,
            pending: Vec::new(),
            handle: None,
            loading: None,
            ready: false,
            active: None,
            sources: Vec::new(),
            health: None,
            status_error: None,
            next_id: 1,
            target: String::new(),
            catalog: Catalog::new(),
            revision: 0,
            wanted: None,
            selection: 0,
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
                    reason: GapReason::Source(reason.clone()),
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
            unit: descriptor.unit.as_ref().map(ToString::to_string),
            clock: *clock,
            data: Snapshot::new(events),
            window: Window::new(end, self.window_us, 0),
            step: matches!(descriptor.ty, Type::Scalar(ScalarType::Bool)),
        })
    }

    fn reset(&mut self) {
        self.outbox.clear();
        self.welcomed = false;
        self.pending.clear();
        self.handle = None;
        self.loading = None;
        self.ready = false;
        self.active = None;
        self.sources.clear();
        self.health = None;
        self.status_error = None;
        self.dirty = true;
    }

    fn request(&mut self, body: pb::request::Body, pending: Pending) {
        let id = self.next_id;
        self.next_id += 1;
        self.pending.push((id, pending));
        let request = pb::Request {
            id,
            body: Some(body),
        };
        self.outbox.push_back(request.encode_to_vec());
    }

    fn unwatch(&mut self, watch: u64) {
        self.request(
            pb::request::Body::Unwatch(pb::Unwatch { watch }),
            Pending::Unwatch,
        );
    }

    // Replace the current watch with the wanted one.
    fn start(&mut self) {
        let (Some(handle), true, Some(wanted)) = (self.handle, self.ready, &self.wanted) else {
            return;
        };
        let watch = pb::Watch {
            handle,
            capability: wanted.capability.clone(),
            selection: verlet_wire::select(&wanted.path),
            rate_hz: wanted.rate_hz,
            binding: None,
            clock: None,
        };
        if let Some(active) = self.active.take() {
            self.unwatch(active);
        }
        self.selection += 1;
        self.watch_error = None;
        self.request(
            pb::request::Body::Watch(watch),
            Pending::Watch(self.selection),
        );
    }

    fn loaded(&mut self, catalog: Catalog) {
        self.catalog = catalog;
        self.revision += 1;
        self.ready = true;
        if let Some(wanted) = &self.wanted {
            if self.catalog.find(wanted).is_some() {
                self.start();
            } else {
                self.watch_error = Some(format!("{} is no longer in the catalog", wanted.label));
                self.wanted = None;
            }
        }
    }

    fn reply(&mut self, reply: pb::Reply) -> Result<(), String> {
        use pb::{reply::Body as B, request::Body as R};
        let at = self
            .pending
            .iter()
            .position(|(id, _)| *id == reply.id)
            .ok_or("The daemon answered a request this page did not send")?;
        let (_, pending) = self.pending.swap_remove(at);
        let body = match reply.body {
            Some(B::Error(f)) => Err(f),
            Some(body) => Ok(body),
            None => return Err("The daemon sent an empty reply".into()),
        };
        match (pending, body) {
            (Pending::Open, Ok(B::Opened(opened))) => {
                let target = opened.target.map(|t| t.id).unwrap_or_default();
                if target != self.target {
                    self.history.clear();
                    self.target = target;
                }
                self.handle = Some(opened.handle);
                self.loading = Some(Catalog::new());
                let page = pb::GetCatalog {
                    handle: opened.handle,
                    offset: Some(0),
                    include_can: false,
                };
                self.request(R::Catalog(page), Pending::Catalog(0));
            }
            (Pending::Open, Err(f)) => {
                return Err(format!("Could not open the session: {}", failure(&f)));
            }
            (Pending::Catalog(offset), Ok(B::Catalog(page))) => {
                let (Some(handle), Some(mut catalog)) = (self.handle, self.loading.take()) else {
                    return Err("The daemon sent a catalog before the session opened".into());
                };
                catalog.truncated = page
                    .capabilities
                    .into_iter()
                    .try_for_each(|row| catalog.add(row))
                    .is_err();
                match page.next {
                    Some(next) if !catalog.truncated => {
                        if next <= offset {
                            return Err("The daemon repeated a catalog page".into());
                        }
                        self.loading = Some(catalog);
                        let page = pb::GetCatalog {
                            handle,
                            offset: Some(next),
                            include_can: false,
                        };
                        self.request(R::Catalog(page), Pending::Catalog(next));
                    }
                    _ => self.loaded(catalog),
                }
            }
            (Pending::Catalog(_), Err(f)) => {
                return Err(format!("Could not list signals: {}", failure(&f)));
            }
            (Pending::Watch(selection), Ok(B::Watching(watching))) => {
                if selection != self.selection {
                    // The selection changed before this watch started.
                    self.unwatch(watching.watch);
                    return Ok(());
                }
                let stream = watching
                    .declaration
                    .and_then(|d| verlet_wire::stream(d).ok())
                    .ok_or("The daemon sent an invalid declaration")?;
                let source = (stream.clock, stream.descriptor);
                if self.history.source.as_ref() != Some(&source) {
                    // Earlier samples can have a different time base, type or unit.
                    self.history.clear();
                    self.history.source = Some(source);
                }
                self.history.resumed = true;
                self.active = Some(watching.watch);
            }
            (Pending::Watch(selection), Err(f)) => {
                if selection == self.selection {
                    self.watch_error = Some(failure(&f));
                }
            }
            (Pending::Unwatch, _) => {}
            (Pending::Status, Ok(B::Status(status))) => {
                self.status_error = None;
                self.health = status.firmware.map(|f| f.health);
                self.sources = status.probe.map(|p| p.sources).unwrap_or_default();
            }
            (Pending::Status, Err(f)) => {
                self.status_error = Some(format!("Session status: {}", failure(&f)));
                self.health = None;
                self.sources.clear();
            }
            _ => return Err("The daemon sent a reply of the wrong kind".into()),
        }
        Ok(())
    }

    fn events(&mut self, events: pb::Events) -> Result<(), String> {
        if self.active != Some(events.watch) {
            return Ok(());
        }
        for frame in events.frames {
            let (_, descriptor) = self
                .history
                .source
                .as_ref()
                .ok_or("Missing watch declaration")?;
            // Keep the reason of a gap code this build does not know.
            let mark = match frame.body {
                Some(Body::Sample(v)) => verlet_wire::decode(v, descriptor)
                    .map(Mark::Sample)
                    .map_err(|_| "The daemon sent a sample that does not match its declaration")?,
                Some(Body::Gap(gap)) => Mark::Missing {
                    count: gap.count,
                    reason: if gap.reason.is_empty() {
                        gap.code
                    } else {
                        gap.reason
                    },
                },
                _ => return Err("The daemon sent a frame without a sample or gap".into()),
            };
            self.history.push(frame.source_time_us, mark);
        }
        Ok(())
    }

    fn end(&mut self, end: pb::End) {
        if self.active == Some(end.watch) {
            self.active = None;
            self.watch_error = Some(match end.error {
                Some(f) => format!("The watch ended: {}", failure(&f)),
                None => "The watch ended".into(),
            });
        }
    }

    fn effective_hz(&self) -> Option<u64> {
        self.active.as_ref()?;
        let wanted = self.wanted.as_ref()?;
        let source = |exact: bool| {
            self.sources.iter().find(|s| {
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
        self.reset();
        let hello = pb::Hello {
            protocol: PROTOCOL.into(),
            build: concat!("verlet-web ", env!("CARGO_PKG_VERSION")).into(),
        };
        self.outbox.push_back(hello.encode_to_vec());
    }

    /// Forget the socket. The selection and history stay for the next one.
    pub fn disconnect(&mut self) {
        self.reset();
    }

    /// The next binary message to send, in order.
    pub fn next_outgoing(&mut self) -> Option<Vec<u8>> {
        self.outbox.pop_front()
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
        if !self.welcomed {
            let welcome = pb::Welcome::decode(bytes)
                .map_err(|_| "The gateway did not answer with a daemon welcome")?;
            if welcome.protocol != PROTOCOL {
                return Err(format!(
                    "This page speaks {PROTOCOL}. Daemon {} speaks {}.",
                    welcome.build, welcome.protocol
                ));
            }
            self.welcomed = true;
            // The gateway fills in the session it serves.
            self.request(pb::request::Body::Open(pb::Open::default()), Pending::Open);
            return Ok(());
        }
        let message =
            pb::Message::decode(bytes).map_err(|_| "The daemon sent an unreadable message")?;
        match message.body {
            Some(pb::message::Body::Reply(reply)) => self.reply(reply),
            Some(pb::message::Body::Events(events)) => self.events(events),
            Some(pb::message::Body::End(end)) => {
                self.end(end);
                Ok(())
            }
            None => Ok(()),
        }
    }

    /// Ask for the session status unless a request is already waiting.
    pub fn poll_status(&mut self) {
        let waiting = self
            .pending
            .iter()
            .any(|(_, p)| matches!(p, Pending::Status));
        if let Some(handle) = self.handle
            && self.ready
            && !waiting
        {
            self.request(
                pb::request::Body::Status(pb::GetDiagnostics { handle }),
                Pending::Status,
            );
        }
    }

    /// True once this connection has opened the session and listed its signals.
    pub fn ready(&self) -> bool {
        self.ready
    }

    /// True while the daemon is sending the selected signal.
    pub fn watching(&self) -> bool {
        self.active.is_some()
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
        Ok(())
    }

    /// Release this tab's watch, including one awaiting a reply.
    pub fn stop_watching(&mut self) {
        if let Some(active) = self.active.take() {
            self.unwatch(active);
        }
        self.selection += 1;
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
        if let Some(health) = &self.health {
            parts.push(format!("Firmware {}", health.replace('_', " ")));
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
        [&self.watch_error, &self.status_error]
            .into_iter()
            .flatten()
            .cloned()
            .collect::<Vec<_>>()
            .join(" · ")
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
    use verlet_core::{
        Acquisition, Binding, Capability, ClockSource, Field, ScalarType, Source, SubscriptionSpec,
        Type, Unit,
    };
    use verlet_wire::{describe, encode, session::capability};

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

    // Pair, open and list a catalog of two pages.
    fn open(live: &mut Live) {
        live.connect();
        let hello = pb::Hello::decode(&live.next_outgoing().unwrap()[..]).unwrap();
        assert_eq!(hello.protocol, "verlet.session.v1");
        assert!(live.next_outgoing().is_none());
        let welcome = pb::Welcome {
            protocol: PROTOCOL.into(),
            build: "verletd test".into(),
            instance: "a".into(),
        };
        live.receive(&welcome.encode_to_vec()).unwrap();
        let (id, body) = only(live);
        // The gateway pins the session. The page names none and has no token.
        assert_eq!(body, pb::request::Body::Open(pb::Open::default()));
        let opened = pb::Opened {
            handle: 7,
            target: Some(pb::Target {
                id: "bench".into(),
                device: "probe".into(),
                interface: "debug".into(),
                transport: "swd".into(),
            }),
        };
        reply(live, id, pb::reply::Body::Opened(opened)).unwrap();
        let (id, body) = only(live);
        let first = pb::GetCatalog {
            handle: 7,
            offset: Some(0),
            include_can: false,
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
            WatchEvent::Gap { count: 4, time_us: 3_000_000, reason: GapReason::Source(r), .. }
                if r == "late_poll"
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
        assert_eq!(live.feed().unwrap().unit.as_deref(), Some("rad/s"));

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

        // A reply to nothing, and a sample of the wrong type, stop the page.
        assert!(reply(&mut live, 99, pb::reply::Body::Done(pb::Done {})).is_err());
        live.watch(2, 100).unwrap();
        watching(&mut live, 2, &level);
        let wrong = pb::Events {
            watch: 2,
            frames: vec![sample(
                20,
                Value::F32(1.),
                &Descriptor::scalar(ScalarType::F32),
            )],
        };
        assert!(message(&mut live, pb::message::Body::Events(wrong)).is_err());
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
                ..Default::default()
            }),
            firmware: Some(pb::FirmwareStatus {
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
        let welcome = pb::Welcome {
            protocol: "verlet.session.v2".into(),
            build: "verletd 9".into(),
            instance: "a".into(),
        };
        let error = live.receive(&welcome.encode_to_vec()).unwrap_err();
        assert!(
            error.contains("verletd 9 speaks verlet.session.v2"),
            "{error}"
        );
        assert!(live.next_outgoing().is_none());

        live.connect();
        live.next_outgoing().unwrap();
        let welcome = pb::Welcome {
            protocol: PROTOCOL.into(),
            ..Default::default()
        };
        live.receive(&welcome.encode_to_vec()).unwrap();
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
        let welcome = pb::Welcome {
            protocol: PROTOCOL.into(),
            ..Default::default()
        };
        live.receive(&welcome.encode_to_vec()).unwrap();
        let (id, _) = only(&mut live);
        let opened = pb::Opened {
            handle: 1,
            target: None,
        };
        reply(&mut live, id, pb::reply::Body::Opened(opened)).unwrap();
        let (id, _) = only(&mut live);
        let wide = Descriptor {
            ty: Type::Array {
                element: Box::new(Descriptor::scalar(ScalarType::U8)),
                length: verlet_core::Length::Fixed(3000),
            },
            unit: None,
            limits: None,
        };
        let mut unknown = row("c", wide.clone(), 10);
        unknown.bindings[0].status = "ready".into();
        let page = pb::Catalog {
            capabilities: vec![unknown, row("a", wide.clone(), 10), row("b", wide, 10)],
            next: Some(3),
            ..Default::default()
        };
        reply(&mut live, id, pb::reply::Body::Catalog(page)).unwrap();
        // The page stops asking once its list is full.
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
