//! Sessions, calls and watches over any connection. [`Link`] is the end that
//! the owner of the byte stream drives.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use prost::Message as _;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot};
use verlet_core::link::serial::PortInfo;
use verlet_core::probe::{MemorySignal, ProbeSelector};
use verlet_core::{
    Acquisition, Binding, Capability, CapabilityId, ClockSource, Descriptor, GapReason, Operation,
    Reading, Receive, Selector, Source, Value, WatchEvent, WatchOptions,
};
use verlet_wire as wire;
use verlet_wire::session::{
    MAX_REQUEST, PROTOCOL,
    pb::{self, reply, request},
};
use web_time::{Duration, Instant};

use crate::{
    Access, Attach, Attached, Error, Overview, SessionId, SessionStatus, SessionSummary, Token,
    Uuid, convert,
};
#[cfg(not(target_family = "wasm"))]
use verlet_core::wait;

#[cfg(feature = "board")]
pub(crate) mod board;
pub(crate) mod operations;
pub(crate) mod recording;

/// Requests one connection may have in progress. The client holds further calls
/// back until a reply arrives.
pub const MAX_REQUESTS: usize = 8;
/// Catalog snapshots one connection may hold.
pub const MAX_HANDLES: usize = 64;
/// Watches one connection may hold.
pub const MAX_WATCHES: usize = 64;
/// Snapshots, permits and readers one connection may hold.
pub const MAX_RESOURCES: usize = 256;
/// Requests waiting for the connection.
// Reserve room for each live handle's eventual Close or Unwatch as well.
const REQUEST_QUEUE: usize = 64 + MAX_HANDLES + MAX_WATCHES + MAX_RESOURCES;
/// Events one watch holds for a reader that has not taken them. Past this
/// the watch drops events and reports them as one `buffer_overrun` gap, so a
/// slow reader never delays a reply or another watch.
const WATCH_QUEUE: usize = 1024;

/// What a call receives. An abandoned call drops it unread, and the guard then
/// gives back what the service had just opened.
struct Answer {
    body: reply::Body,
    release: Option<Release>,
}

struct Waiter {
    answer: oneshot::Sender<Answer>,
    /// Room in the queue and an ID for the request that releases the result.
    release: Option<(mpsc::OwnedPermit<pb::Request>, u64)>,
    /// Closes with the reply.
    progress: Option<mpsc::Sender<pb::FlashProgress>>,
    /// The service works on the request until it replies, also after the
    /// caller has gone.
    _slot: OwnedSemaphorePermit,
}

struct Route {
    descriptor: Descriptor,
    queue: Arc<Queue>,
}

/// State that the connection thread and the handles both reach.
#[derive(Default)]
struct Shared {
    disconnect: tokio::sync::Notify,
    /// `None` once the connection has closed.
    pending: Mutex<Option<HashMap<u64, Waiter>>>,
    watches: Mutex<HashMap<u64, Route>>,
}

impl Shared {
    fn deliver(self: &Arc<Self>, message: pb::Message) {
        match message.body {
            Some(pb::message::Body::Reply(reply)) => {
                // An older client can decode a reply ID but miss a newer
                // oneof variant. Complete its call instead of losing the waiter.
                let body = reply
                    .body
                    .unwrap_or_else(|| reply::Body::Error(Error::malformed().into()));
                // Route the watch before its first events can arrive.
                if let reply::Body::Watching(w) = &body
                    && let Some(declaration) = w.declaration.clone()
                    && let Ok(stream) = wire::stream(declaration)
                {
                    let route = Route {
                        descriptor: stream.descriptor,
                        queue: Arc::default(),
                    };
                    self.watches
                        .lock()
                        .expect("poisoned")
                        .insert(w.watch, route);
                }
                let waiter = self
                    .pending
                    .lock()
                    .expect("poisoned")
                    .as_mut()
                    .and_then(|pending| pending.remove(&reply.id));
                if let Some(waiter) = waiter {
                    let release = waiter
                        .release
                        .and_then(|(permit, id)| Release::of(self, permit, id, &body));
                    let _ = waiter.answer.send(Answer { body, release });
                }
            }
            Some(pb::message::Body::Events(events)) => {
                let mut watches = self.watches.lock().expect("poisoned");
                let Some(route) = watches.get(&events.watch) else {
                    return;
                };
                for frame in events.frames {
                    let event = frame.body.ok_or(()).and_then(|body| {
                        wire::event(
                            body,
                            &route.descriptor,
                            frame.sequence,
                            frame.source_time_us,
                        )
                        .map_err(drop)
                    });
                    match event {
                        Ok(event) => route.queue.push(event),
                        Err(()) => {
                            route.queue.end(Some(Error::malformed()));
                            watches.remove(&events.watch);
                            return;
                        }
                    }
                }
            }
            Some(pb::message::Body::End(end)) => {
                if let Some(route) = self.watches.lock().expect("poisoned").remove(&end.watch) {
                    route.queue.end(end.error.map(Error::from));
                }
            }
            Some(pb::message::Body::Progress(p)) => {
                let pending = self.pending.lock().expect("poisoned");
                let waiter = pending.as_ref().and_then(|pending| pending.get(&p.id));
                if let Some(progress) = waiter.and_then(|w| w.progress.as_ref()) {
                    let _ = progress.try_send(p);
                }
            }
            None => {}
        }
    }

    /// Fail every waiting request and end every watch.
    fn close(&self) {
        drop(self.pending.lock().expect("poisoned").take());
        for (_, route) in self.watches.lock().expect("poisoned").drain() {
            route.queue.end(Some(Error::lost()));
        }
    }
}

struct Inner {
    out: mpsc::Sender<pb::Request>,
    shared: Arc<Shared>,
    /// One permit for each request that the service accepts at once.
    slots: Arc<Semaphore>,
    next: AtomicU64,
    instance: Uuid,
    build: String,
}

impl Inner {
    fn request(&self, body: request::Body) -> pb::Request {
        pb::Request {
            id: self.next.fetch_add(1, Ordering::Relaxed),
            body: Some(body),
        }
    }

    async fn call_async(&self, body: request::Body) -> Result<reply::Body, Error> {
        Ok(self.send(body, false, None).await?.body)
    }

    /// Ask for something that the service holds until the guard drops.
    async fn hold(&self, body: request::Body) -> Result<(reply::Body, Release), Error> {
        let answer = self.send(body, true, None).await?;
        let release = answer.release.ok_or_else(Error::malformed)?;
        Ok((answer.body, release))
    }

    /// Send one request once the service has room for it, and never again.
    /// Calls take their turn in the order of their first poll. Dropping the
    /// future before its turn sends nothing. Dropping it later does not recall
    /// the request, so the outcome of a mutation stays unknown.
    async fn send(
        &self,
        body: request::Body,
        holds: bool,
        progress: Option<mpsc::Sender<pb::FlashProgress>>,
    ) -> Result<Answer, Error> {
        let mutating = matches!(
            body,
            request::Body::Invoke(_)
                | request::Body::Write(_)
                | request::Body::Replace(_)
                | request::Body::StartRecording(_)
                | request::Body::StartCanRecording(_)
                | request::Body::LinkedRecording(_)
                | request::Body::StopRecording(_)
                | request::Body::ControlBoard(_)
                | request::Body::FlashBoard(_)
                | request::Body::FlashIdentified(_)
        );
        let request = self.request(body);
        if request.encoded_len() > MAX_REQUEST {
            return Err(Error::invalid("request too large"));
        }
        // Closing the connection frees every slot, so no call waits forever.
        let slot = Arc::clone(&self.slots)
            .acquire_owned()
            .await
            .map_err(|_| Error::lost())?;
        // Claim capacity before asking the daemon for a resource. Drop cannot
        // wait for capacity, even if the application drops a handle on Tokio.
        let release = holds.then(|| self.reserve_release()).transpose()?;
        let (answer, reply) = oneshot::channel();
        let waiter = Waiter {
            answer,
            release: release.map(|permit| (permit, self.next.fetch_add(1, Ordering::Relaxed))),
            progress,
            _slot: slot,
        };
        self.shared
            .pending
            .lock()
            .expect("poisoned")
            .as_mut()
            .ok_or_else(Error::lost)?
            .insert(request.id, waiter);
        let id = request.id;
        if let Err(error) = self.out.try_send(request) {
            if let Some(pending) = self.shared.pending.lock().expect("poisoned").as_mut() {
                pending.remove(&id);
            }
            return Err(match error {
                mpsc::error::TrySendError::Closed(_) => Error::lost(),
                mpsc::error::TrySendError::Full(_) => busy(),
            });
        }
        let answer = reply.await;
        match answer.map(|a| (a.body, a.release)) {
            Ok((reply::Body::Error(failure), _))
                if mutating
                    && matches!(failure.code.as_str(), "internal_error" | "invalid_message") =>
            {
                Err(Error::uncertain())
            }
            Ok((reply::Body::Error(failure), _)) => Err(failure.into()),
            Err(_) if mutating => Err(Error::uncertain()),
            Ok((body, release)) => Ok(Answer { body, release }),
            // The connection thread dropped the waiter when the stream closed.
            Err(_) => Err(Error::lost()),
        }
    }

    fn reserve_release(&self) -> Result<mpsc::OwnedPermit<pb::Request>, Error> {
        self.out
            .clone()
            .try_reserve_owned()
            .map_err(|error| match error {
                mpsc::error::TrySendError::Closed(_) => Error::lost(),
                mpsc::error::TrySendError::Full(_) => busy(),
            })
    }
}

fn busy() -> Error {
    Error::new("busy", "daemon request queue is full")
}

struct Release {
    permit: Option<mpsc::OwnedPermit<pb::Request>>,
    request: pb::Request,
    /// The watch whose events this client stops routing.
    route: Option<(Arc<Shared>, u64)>,
}

impl Release {
    fn new(permit: mpsc::OwnedPermit<pb::Request>, request: pb::Request) -> Self {
        Self {
            permit: Some(permit),
            request,
            route: None,
        }
    }

    /// The request that undoes this reply, if it opened something.
    fn of(
        shared: &Arc<Shared>,
        permit: mpsc::OwnedPermit<pb::Request>,
        id: u64,
        reply: &reply::Body,
    ) -> Option<Self> {
        let mut route = None;
        let body = match reply {
            reply::Body::Opened(o) => request::Body::Close(pb::Close { handle: o.handle }),
            reply::Body::Resource(r) => request::Body::Release(pb::Resource { id: r.id }),
            reply::Body::CoreCapture(pb::CoreCapture {
                resource: Some(id), ..
            }) => request::Body::Release(pb::Resource { id: *id }),
            reply::Body::Parameter(p) => request::Body::Release(pb::Resource { id: p.snapshot }),
            reply::Body::Watching(w) => {
                route = Some((Arc::clone(shared), w.watch));
                request::Body::Unwatch(pb::Unwatch { watch: w.watch })
            }
            _ => return None,
        };
        let request = pb::Request {
            id,
            body: Some(body),
        };
        let mut release = Self::new(permit, request);
        release.route = route;
        Some(release)
    }
}

impl Drop for Release {
    fn drop(&mut self) {
        // Events already on the wire have no route and are discarded.
        if let Some((shared, watch)) = &self.route {
            shared.watches.lock().expect("poisoned").remove(watch);
        }
        if let Some(permit) = self.permit.take() {
            permit.send(std::mem::take(&mut self.request));
        }
    }
}

/// The first message of a connection, encoded. The service answers with one
/// `Welcome` for [`connect`].
pub fn hello(build: &str) -> Vec<u8> {
    pb::Hello {
        protocol: PROTOCOL.into(),
        build: build.into(),
    }
    .encode_to_vec()
}

/// Finish the handshake with the encoded `Welcome`. Drive the link until the
/// client closes. Calls wait for replies, so the link needs its own task.
///
/// # Errors
/// Reports a service that speaks another protocol version, by its build.
pub fn connect(welcome: &[u8]) -> Result<(Client, Link), Error> {
    let welcome = pb::Welcome::decode(welcome).map_err(|_| Error::malformed())?;
    if welcome.protocol != PROTOCOL {
        return Err(Error::new(
            "version_mismatch",
            format!(
                "the running daemon is build {} and speaks {}, this client speaks {PROTOCOL}",
                welcome.build, welcome.protocol
            ),
        ));
    }
    let instance = welcome.instance.parse().map_err(|_| Error::malformed())?;
    let (out, requests) = mpsc::channel(REQUEST_QUEUE);
    let shared = Arc::new(Shared {
        pending: Mutex::new(Some(HashMap::new())),
        ..Default::default()
    });
    let link = Link {
        incoming: Incoming(Arc::clone(&shared)),
        outgoing: Outgoing(requests),
    };
    let inner = Inner {
        out,
        shared,
        slots: Arc::new(Semaphore::new(MAX_REQUESTS)),
        next: AtomicU64::new(1),
        instance,
        build: welcome.build,
    };
    Ok((
        Client {
            inner: Arc::new(inner),
        },
        link,
    ))
}

/// The transport end of one connection. Both halves carry encoded messages
/// without a length prefix.
pub struct Link {
    /// Takes what the service sends.
    pub incoming: Incoming,
    /// Yields what the client asks.
    pub outgoing: Outgoing,
}

/// Delivers messages to the waiting calls and watches. Dropping it closes the
/// connection: calls fail and watches end with `disconnected`.
pub struct Incoming(Arc<Shared>);

impl Incoming {
    /// Route one message. This never waits for a reader.
    ///
    /// # Errors
    /// Reports bytes that are no message. Drop the link then.
    pub fn receive(&self, message: &[u8]) -> Result<(), Error> {
        self.0
            .deliver(pb::Message::decode(message).map_err(|_| Error::malformed())?);
        Ok(())
    }

    /// Waits until [`Client::disconnect`]. Drop the link then, even during a send.
    pub async fn disconnected(&self) {
        self.0.disconnect.notified().await;
    }
}

impl Drop for Incoming {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// Requests in the order to send them.
pub struct Outgoing(mpsc::Receiver<pb::Request>);

impl Outgoing {
    /// The next encoded request. `None` once the client, its sessions and its
    /// watches have dropped.
    pub async fn next(&mut self) -> Option<Vec<u8>> {
        Some(self.0.recv().await?.encode_to_vec())
    }
}

/// A connection to a daemon. Clones share it. The connection closes when the
/// last clone, session and watch have dropped.
///
/// A call blocks the calling thread unless its name ends in `_async`. Do not
/// block a Tokio worker.
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("instance", &self.inner.instance)
            .finish_non_exhaustive()
    }
}

fn summaries(rows: Vec<pb::SessionInfo>) -> Result<Vec<SessionSummary>, Error> {
    rows.into_iter()
        .map(|s| {
            Ok(SessionSummary {
                id: convert::session_id(s.session).map_err(|_| Error::malformed())?,
                target: convert::parse_target(s.target)?,
                state: s.state.parse().map_err(|_| Error::malformed())?,
                access: s.access.parse().map_err(|_| Error::malformed())?,
                keep: s.keep,
            })
        })
        .collect()
}

impl Client {
    /// Close this connection even if views retain handles or parameter snapshots.
    /// This interrupts all clones and releases non-kept attachments on the server.
    /// An in-flight write may already have reached its target.
    pub fn disconnect(&self) {
        self.inner.shared.disconnect.notify_one();
        self.inner.shared.close();
    }

    /// Whether the connection is still open.
    pub fn is_connected(&self) -> bool {
        self.inner
            .shared
            .pending
            .lock()
            .expect("poisoned")
            .is_some()
    }

    /// Send a request that another client encoded, for a relay. It must open
    /// no handle, watch or other resource, because nothing here releases it.
    ///
    /// # Errors
    /// Reports the service's refusal or a closed connection.
    pub async fn forward(&self, request: request::Body) -> Result<reply::Body, Error> {
        self.inner.call_async(request).await
    }

    /// Identity of the daemon start this connection reached.
    pub fn instance(&self) -> Uuid {
        self.inner.instance
    }

    /// Build version the daemon reported.
    pub fn build(&self) -> &str {
        &self.inner.build
    }

    /// List the sessions this connection may open, in attachment order.
    ///
    /// # Errors
    /// Reports a closed connection.
    #[cfg(not(target_family = "wasm"))]
    pub fn sessions(&self) -> Result<Vec<SessionSummary>, Error> {
        wait(self.sessions_async())
    }

    /// As [`Self::sessions`].
    ///
    /// # Errors
    /// As the blocking call.
    pub async fn sessions_async(&self) -> Result<Vec<SessionSummary>, Error> {
        let reply::Body::Sessions(list) = self
            .inner
            .call_async(request::Body::Sessions(pb::Sessions {}))
            .await?
        else {
            return Err(Error::malformed());
        };
        summaries(list.sessions)
    }

    /// The sessions of [`Self::sessions`] and their recordings, including the
    /// retained recordings of sessions that have ended.
    ///
    /// # Errors
    /// Reports a closed connection. An older service answers `unsupported_request`.
    #[cfg(not(target_family = "wasm"))]
    pub fn overview(&self) -> Result<Overview, Error> {
        wait(self.overview_async())
    }

    /// As [`Self::overview`].
    ///
    /// # Errors
    /// As the blocking call.
    pub async fn overview_async(&self) -> Result<Overview, Error> {
        let request = request::Body::Overview(pb::GetOverview {});
        let reply::Body::Overview(all) = self.inner.call_async(request).await? else {
            return Err(Error::malformed());
        };
        Ok(Overview {
            sessions: summaries(all.sessions)?,
            recordings: all
                .recordings
                .into_iter()
                .map(TryInto::try_into)
                .collect::<Result<_, _>>()?,
        })
    }

    /// The debug probes connected to the service's host. Opens none of them, so
    /// a listed probe can be in use.
    ///
    /// # Errors
    /// Reports a closed connection. An older service answers `unsupported_request`.
    #[cfg(not(target_family = "wasm"))]
    pub fn probes(&self) -> Result<Vec<ProbeSelector>, Error> {
        wait(self.probes_async())
    }

    /// As [`Self::probes`].
    ///
    /// # Errors
    /// As the blocking call.
    pub async fn probes_async(&self) -> Result<Vec<ProbeSelector>, Error> {
        let body = request::Body::ListProbes(pb::ListProbes {});
        let reply::Body::Probes(list) = self.inner.call_async(body).await? else {
            return Err(Error::malformed());
        };
        list.probes
            .into_iter()
            .map(|p| p.selector.parse().map_err(|_| Error::malformed()))
            .collect()
    }

    /// The serial ports of the service's host. Opens none of them, so a listed
    /// port can be in use.
    ///
    /// # Errors
    /// Reports a closed connection or a failed query. An older service answers
    /// `unsupported_request`.
    #[cfg(not(target_family = "wasm"))]
    pub fn serial_ports(&self) -> Result<Vec<PortInfo>, Error> {
        wait(self.serial_ports_async())
    }

    /// As [`Self::serial_ports`].
    ///
    /// # Errors
    /// As the blocking call.
    pub async fn serial_ports_async(&self) -> Result<Vec<PortInfo>, Error> {
        let body = request::Body::ListSerialPorts(pb::ListSerialPorts {});
        let reply::Body::SerialPorts(list) = self.inner.call_async(body).await? else {
            return Err(Error::malformed());
        };
        Ok(list
            .ports
            .into_iter()
            .map(|p| PortInfo {
                path: p.path,
                product: p.product,
                serial_number: p.serial_number,
            })
            .collect())
    }

    /// Open a device and publish its session. This connection becomes the
    /// administrator. Without `keep`, the session ends with this connection.
    ///
    /// # Errors
    /// Reports invalid declarations, a busy probe and device failures with
    /// the codes of the in-process runtime. `keep` requires user access.
    #[cfg(not(target_family = "wasm"))]
    pub fn attach(&self, target: Attach, access: Access, keep: bool) -> Result<Attached, Error> {
        wait(self.attach_async(target, access, keep))
    }

    /// As [`Self::attach`].
    ///
    /// # Errors
    /// As the blocking call.
    pub async fn attach_async(
        &self,
        target: Attach,
        access: Access,
        keep: bool,
    ) -> Result<Attached, Error> {
        self.attach_inner(target, access, keep, None).await
    }

    /// Attach an SWD target with an RTT console. Reading it may advance
    /// target read offsets. No bytes are drained until a client polls.
    ///
    /// # Errors
    /// Rejects non-probe targets, invalid addresses and failed attachments.
    #[cfg(not(target_family = "wasm"))]
    pub fn attach_rtt(
        &self,
        target: Attach,
        access: Access,
        keep: bool,
        address: u64,
    ) -> Result<Attached, Error> {
        wait(self.attach_rtt_async(target, access, keep, address))
    }

    /// As [`Self::attach_rtt`].
    ///
    /// # Errors
    /// As the blocking call.
    pub async fn attach_rtt_async(
        &self,
        target: Attach,
        access: Access,
        keep: bool,
        address: u64,
    ) -> Result<Attached, Error> {
        self.attach_inner(target, access, keep, Some(address)).await
    }

    async fn attach_inner(
        &self,
        target: Attach,
        access: Access,
        keep: bool,
        rtt: Option<u64>,
    ) -> Result<Attached, Error> {
        let serial = match target {
            Attach::Serial { .. } => Some(verlet_core::Interface::Runtime),
            Attach::SerialConsole { .. } => Some(verlet_core::Interface::Console),
            _ => None,
        };
        let profile = matches!(target, Attach::MockProfile(_));
        let edit = matches!(target, Attach::RamEdit(..));
        let target = match target {
            Attach::MockProfile(toml) => pb::attach::Target::MockProfile(pb::MockProfile { toml }),
            Attach::Tuning => pb::attach::Target::Mock(pb::Mock {
                name: "pi-demo".into(),
            }),
            Attach::Demo => pb::attach::Target::Mock(pb::Mock {
                name: "demo".into(),
            }),
            Attach::Swd(s) => {
                pb::attach::Target::Swd(convert::swd(&s, convert::signals(&s.signals), vec![]))
            }
            Attach::Identified(s, id) => {
                let mut wire = convert::swd(&s, vec![], vec![]);
                wire.identified = Some(convert::identified(&s.signals, id));
                pb::attach::Target::Swd(wire)
            }
            Attach::RamEdit(s, id) => {
                let mut wire = convert::swd(&s, vec![], vec![]);
                match id {
                    Some(id) => wire.identified = Some(convert::identified(&s.signals, id)),
                    None => wire.signals = convert::signals(&s.signals),
                }
                pb::attach::Target::RamEdit(pb::RamEdit {
                    swd: Some(wire),
                    rtt,
                })
            }
            Attach::Sdk(s, stm32) => {
                let mut wire = convert::swd(&s, vec![], convert::sdk_signals(&s.signals));
                wire.stm32 = convert::stm32(&stm32);
                pb::attach::Target::Swd(wire)
            }
            Attach::Serial { target, path, baud }
            | Attach::SerialConsole { target, path, baud } => {
                let port = pb::Serial {
                    target: target.to_string(),
                    path,
                    baud,
                };
                // Refuse here what the daemon would refuse, before it starts.
                convert::serial(&port)?;
                if serial == Some(verlet_core::Interface::Console) {
                    pb::attach::Target::SerialConsole(port)
                } else {
                    pb::attach::Target::Serial(port)
                }
            }
        };
        let target = if let Some(address) = rtt.filter(|_| !edit) {
            let pb::attach::Target::Swd(swd) = target else {
                return Err(Error::invalid("RTT requires an SWD probe"));
            };
            pb::attach::Target::Rtt(pb::RttProbe {
                swd: Some(swd),
                address,
            })
        } else {
            target
        };
        let attach = pb::Attach {
            access: access.to_string(),
            keep,
            target: Some(target),
        };
        let reply = match self.inner.call_async(request::Body::Attach(attach)).await {
            Err(e) if edit && e.code() == "invalid_request" && e.message() == "missing target" => {
                return Err(Error::new(
                    "unsupported_target",
                    "the running daemon lacks RAM edits. Stop it and retry",
                ));
            }
            Err(e)
                if rtt.is_some()
                    && e.code() == "invalid_request"
                    && e.message() == "missing target" =>
            {
                return Err(Error::new(
                    "unsupported_target",
                    "the running daemon lacks RTT support. Stop it and retry",
                ));
            }
            Err(e)
                if profile && e.code() == "invalid_request" && e.message() == "missing target" =>
            {
                return Err(Error::new(
                    "unsupported_target",
                    "the running daemon lacks mock profiles. Stop it and retry",
                ));
            }
            // A daemon from before serial attachments decodes no target.
            Err(e)
                if serial.is_some()
                    && e.code() == "invalid_request"
                    && e.message() == "missing target" =>
            {
                return Err(self.no_serial());
            }
            other => other?,
        };
        let reply::Body::Attached(attached) = reply else {
            return Err(Error::malformed());
        };
        let attached = Attached {
            id: convert::session_id(attached.session).map_err(|_| Error::malformed())?,
            token: Token::from_bytes(attached.token.try_into().map_err(|_| Error::malformed())?),
            target: convert::parse_target(attached.target)?,
        };
        // Never hand out a session that reached the board another way.
        if let Some(interface) = serial
            && (attached.target.connection.device != verlet_core::Device::Serial
                || attached.target.connection.interface != interface)
        {
            let _ = self.detach_async(attached.id).await;
            return Err(self.no_serial());
        }
        Ok(attached)
    }

    fn no_serial(&self) -> Error {
        Error::new(
            "unsupported_target",
            format!(
                "the running daemon is build {} and cannot attach the requested serial interface. Stop it and retry",
                self.inner.build
            ),
        )
    }

    /// Close an attachment for every client. Only a connection that attached
    /// it or presented its token can, or any connection for a kept user
    /// session.
    ///
    /// # Errors
    /// Returns `unknown_session`, `permission_denied` or `busy` during a board
    /// change. A recording error or `session_closing` means the session ended,
    /// but a file failed to finish or the worker still holds the device.
    #[cfg(not(target_family = "wasm"))]
    pub fn detach(&self, id: SessionId) -> Result<(), Error> {
        wait(self.detach_async(id))
    }

    /// As [`Self::detach`].
    ///
    /// # Errors
    /// As the blocking call.
    pub async fn detach_async(&self, id: SessionId) -> Result<(), Error> {
        let detach = pb::Detach {
            session: Some(convert::session_ref(id)),
            token: Vec::new(),
        };
        match self.inner.call_async(request::Body::Detach(detach)).await? {
            reply::Body::Done(_) => Ok(()),
            _ => Err(Error::malformed()),
        }
    }

    /// Join a session that this connection attached or that has user access.
    ///
    /// # Errors
    /// Returns `unknown_session` for a private, retired or foreign ID.
    #[cfg(not(target_family = "wasm"))]
    pub fn open(&self, id: SessionId) -> Result<Session, Error> {
        wait(self.open_async(id, None))
    }

    /// As [`Self::open`], or as [`Self::open_with`] with a token. Dropping the
    /// future closes the handle.
    ///
    /// # Errors
    /// As the blocking calls.
    pub async fn open_async(&self, id: SessionId, token: Option<Token>) -> Result<Session, Error> {
        let token = token.map_or_else(Vec::new, |t| t.to_bytes().to_vec());
        let open = pb::Open {
            session: Some(convert::session_ref(id)),
            token,
        };
        self.open_inner(id, open, false).await
    }

    /// Join the one session that a `verlet serve` gateway serves. The gateway
    /// does not name it, so its ID has number 0, which no attachment has.
    /// Catalog entries that this build cannot decode are left out and counted
    /// by [`Session::skipped`].
    ///
    /// # Errors
    /// Reports a refused or closed connection.
    pub async fn open_served_async(&self) -> Result<Session, Error> {
        let id = SessionId {
            instance: self.instance(),
            number: 0,
        };
        self.open_inner(id, pb::Open::default(), true).await
    }

    /// Join a private session that another connection attached.
    ///
    /// # Errors
    /// Returns `unknown_session` if the token does not match.
    #[cfg(not(target_family = "wasm"))]
    pub fn open_with(&self, id: SessionId, token: Token) -> Result<Session, Error> {
        wait(self.open_async(id, Some(token)))
    }

    async fn open_inner(
        &self,
        id: SessionId,
        open: pb::Open,
        skip_unknown: bool,
    ) -> Result<Session, Error> {
        // From here the handle closes on drop, including on a failed catalog.
        let (reply, release) = self.inner.hold(request::Body::Open(open)).await?;
        let reply::Body::Opened(opened) = reply else {
            return Err(Error::malformed());
        };
        let mut session = Session {
            _release: Arc::new(release),
            inner: Arc::clone(&self.inner),
            id,
            handle: opened.handle,
            target: convert::parse_target(opened.target)?,
            entries: Arc::from([]),
            skipped: 0,
            probe: None,
            can: None,
        };
        let mut entries = Vec::new();
        let mut offset = 0;
        loop {
            let request = pb::GetCatalog {
                handle: session.handle,
                offset: Some(offset),
                include_can: offset == 0,
            };
            let request = request::Body::Catalog(request);
            let reply::Body::Catalog(page) = self.inner.call_async(request).await? else {
                return Err(Error::malformed());
            };
            let next = catalog_next(offset, &page)?;
            if let Some(chip) = page.chip.filter(|_| offset == 0) {
                session.probe = Some((chip, convert::parse_stm32(page.stm32)));
            }
            if let Some(can) = page.can.filter(|_| offset == 0) {
                session.can = Some(convert::parse_can(can)?);
            }
            for row in page.capabilities {
                match convert::parse_capability(row) {
                    Ok((capability, bindings)) => entries.push(Entry {
                        capability,
                        bindings,
                    }),
                    Err(_) if skip_unknown => session.skipped += 1,
                    Err(error) => return Err(error.into()),
                }
            }
            let Some(next) = next else {
                break;
            };
            offset = next;
        }
        session.entries = entries.into();
        Ok(session)
    }
}

fn catalog_next(offset: u32, page: &pb::Catalog) -> Result<Option<u32>, Error> {
    // Only probe catalogs can grow across requests. Reject a non-progressing,
    // inconsistent or unbounded sequence of continuation offsets.
    if let Some(next) = page.next
        && (next <= offset
            || (next - offset) as usize != page.capabilities.len()
            || next as usize >= verlet_core::probe::MAX_PROBE_SIGNALS)
    {
        return Err(Error::malformed());
    }
    Ok(page.next)
}

#[test]
fn catalog_pages_require_a_bounded_forward_step() {
    let mut page = pb::Catalog {
        next: Some(0),
        ..pb::Catalog::default()
    };
    assert!(catalog_next(0, &page).is_err());
    page.capabilities.push(pb::Capability::default());
    assert!(catalog_next(1, &page).is_err());
    page.next = Some(2);
    assert!(catalog_next(0, &page).is_err());
    assert_eq!(catalog_next(1, &page).unwrap(), Some(2));
    let max = verlet_core::probe::MAX_PROBE_SIGNALS as u32;
    page.next = Some(max);
    assert!(catalog_next(max - 1, &page).is_err());
}

struct Entry {
    capability: Capability,
    bindings: Vec<Binding>,
}

fn locate(
    entries: &[Entry],
    capability: &str,
    binding: &str,
    operation: Operation,
) -> Result<(usize, usize), Error> {
    let entry = entries
        .iter()
        .position(|e| e.capability.id.as_str() == capability)
        .ok_or_else(Error::malformed)?;
    let binding = entries[entry]
        .bindings
        .iter()
        .position(|b| b.operation == operation && b.id.as_str() == binding)
        .ok_or_else(Error::malformed)?;
    Ok((entry, binding))
}

/// One catalog snapshot of a daemon session. Dropping it leaves its watches
/// and the attachment running.
pub struct Session {
    _release: Arc<Release>,
    inner: Arc<Inner>,
    id: SessionId,
    handle: u64,
    target: verlet_core::Target,
    entries: Arc<[Entry]>,
    skipped: usize,
    probe: Option<(String, verlet_core::stm32::Associations)>,
    can: Option<verlet_core::can::Observers>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl Session {
    /// The attachment this handle opened.
    pub fn id(&self) -> SessionId {
        self.id
    }

    /// Target and route.
    pub fn target(&self) -> &verlet_core::Target {
        &self.target
    }

    /// Capabilities with their live bindings, as at open.
    pub fn discovery(&self) -> impl Iterator<Item = (&Capability, &[Binding])> {
        self.entries
            .iter()
            .map(|e| (&e.capability, e.bindings.as_slice()))
    }

    /// Catalog entries that [`Client::open_served_async`] could not decode.
    pub fn skipped(&self) -> usize {
        self.skipped
    }

    /// The exact chip of a probe session, or the chip that a mock stands for.
    /// `None` for other sessions and from a daemon that does not report it.
    pub fn chip(&self) -> Option<&str> {
        Some(&self.probe.as_ref()?.0)
    }

    /// STM32 peripherals declared by the attached image or mock, as the daemon
    /// checked them. `None` whenever [`chip`](Self::chip) is.
    pub fn stm32(&self) -> Option<&verlet_core::stm32::Associations> {
        Some(&self.probe.as_ref()?.1)
    }

    /// The CAN observers of the attached image, as the daemon checked them.
    /// `None` for a session without a probe and from a daemon that does not
    /// report them.
    pub fn can(&self) -> Option<&verlet_core::can::Observers> {
        self.can.as_ref()
    }

    /// Combine cached status and the histories declared by this handle.
    pub fn actions(&self, status: &SessionStatus) -> Vec<verlet_core::SessionAction> {
        status.catalog_actions(self.target(), self.can().map_or(0, |o| o.observers().len()))
    }

    /// The catalog of this handle with the actions of its attachment.
    /// One status request reaches the daemon. Nothing reaches the target,
    /// no reader starts and no cursor moves.
    ///
    /// # Errors
    /// Reports a closed session or transport failure.
    #[cfg(not(target_family = "wasm"))]
    pub fn capability_map(
        &self,
    ) -> Result<verlet_core::SessionMap<'_, impl Iterator<Item = (&Capability, &[Binding])>>, Error>
    {
        wait(self.capability_map_async())
    }

    /// As [`Self::capability_map`].
    ///
    /// # Errors
    /// As the blocking call.
    pub async fn capability_map_async(
        &self,
    ) -> Result<verlet_core::SessionMap<'_, impl Iterator<Item = (&Capability, &[Binding])>>, Error>
    {
        let actions = self.actions(&self.status_async().await?);
        Ok(verlet_core::SessionMap {
            target: &self.target,
            capabilities: self.discovery(),
            actions,
        })
    }

    /// Atomically append read-only RAM declarations. Existing handles retain
    /// their catalog. Reopen this session to discover the new signals.
    ///
    /// # Errors
    /// Rejects non-probe sessions, conflicting IDs and invalid memory layouts.
    #[cfg(not(target_family = "wasm"))]
    pub fn add_probe_signals(&self, signals: &[MemorySignal]) -> Result<(), Error> {
        wait(self.add_probe_signals_async(signals))
    }

    /// As [`Self::add_probe_signals`].
    ///
    /// # Errors
    /// As the blocking call.
    pub async fn add_probe_signals_async(&self, signals: &[MemorySignal]) -> Result<(), Error> {
        self.add_memory_async(signals, None).await
    }

    /// Add read-only signals, requiring the specified firmware if present.
    ///
    /// # Errors
    /// Rejects a mismatched identity or invalid memory layout.
    #[cfg(not(target_family = "wasm"))]
    pub fn add_memory(
        &self,
        signals: &[MemorySignal],
        identity: Option<verlet_core::Identity>,
    ) -> Result<(), Error> {
        wait(self.add_memory_async(signals, identity))
    }

    /// As [`Self::add_memory`].
    ///
    /// # Errors
    /// As the blocking call.
    pub async fn add_memory_async(
        &self,
        signals: &[MemorySignal],
        identity: Option<verlet_core::Identity>,
    ) -> Result<(), Error> {
        self.declare(signals, identity, request::Body::AddProbeSignals)
            .await
    }

    /// Add scalars that clients write straight to RAM, as [`Attach::RamEdit`]
    /// does. The firmware does not check these writes.
    ///
    /// # Errors
    /// Requires a private session. Rejects storage that already has a write
    /// route, a mismatched identity and an invalid memory layout.
    #[cfg(not(target_family = "wasm"))]
    pub fn add_ram_edits(
        &self,
        signals: &[MemorySignal],
        identity: Option<verlet_core::Identity>,
    ) -> Result<(), Error> {
        wait(self.add_ram_edits_async(signals, identity))
    }

    /// As [`Self::add_ram_edits`].
    ///
    /// # Errors
    /// As the blocking call.
    pub async fn add_ram_edits_async(
        &self,
        signals: &[MemorySignal],
        identity: Option<verlet_core::Identity>,
    ) -> Result<(), Error> {
        self.declare(signals, identity, request::Body::AddRamEdits)
            .await
    }

    async fn declare(
        &self,
        signals: &[MemorySignal],
        identity: Option<verlet_core::Identity>,
        wrap: fn(pb::AddProbeSignals) -> request::Body,
    ) -> Result<(), Error> {
        let req = pb::AddProbeSignals {
            handle: self.handle,
            signals: if identity.is_some() {
                vec![]
            } else {
                convert::signals(signals)
            },
            identified: identity.map(|id| convert::identified(signals, id)),
        };
        let reply::Body::Done(_) = self.inner.call_async(wrap(req)).await? else {
            return Err(Error::malformed());
        };
        Ok(())
    }

    /// Read an RTT up channel. Start at cursor zero, then request the
    /// returned offset plus byte count. A jump in offset indicates lost history.
    ///
    /// # Errors
    /// Requires an RTT-enabled SWD session, a valid channel and a live device.
    #[cfg(not(target_family = "wasm"))]
    pub fn read_rtt(
        &self,
        channel: u32,
        cursor: u64,
    ) -> Result<verlet_core::probe::RttChunk, Error> {
        wait(self.read_rtt_async(channel, cursor))
    }

    /// As [`Self::read_rtt`].
    ///
    /// # Errors
    /// As the blocking call.
    pub async fn read_rtt_async(
        &self,
        channel: u32,
        cursor: u64,
    ) -> Result<verlet_core::probe::RttChunk, Error> {
        let req = pb::ReadRtt {
            handle: self.handle,
            channel,
            cursor,
        };
        let reply::Body::Rtt(chunk) = self.inner.call_async(request::Body::ReadRtt(req)).await?
        else {
            return Err(Error::malformed());
        };
        Self::console_chunk(chunk, cursor, verlet_core::RTT_MAX_DRAIN_BYTES)
    }

    /// Read the serial console history from an absolute byte cursor.
    ///
    /// # Errors
    /// Reports an incorrect session type, future cursor or closed connection.
    #[cfg(not(target_family = "wasm"))]
    pub fn read_serial(&self, cursor: u64) -> Result<verlet_core::ConsoleChunk, Error> {
        wait(self.read_serial_async(cursor))
    }

    /// As [`Self::read_serial`].
    ///
    /// # Errors
    /// As the blocking call.
    pub async fn read_serial_async(&self, cursor: u64) -> Result<verlet_core::ConsoleChunk, Error> {
        let req = pb::ReadSerial {
            handle: self.handle,
            cursor,
        };
        let reply::Body::Serial(chunk) = self
            .inner
            .call_async(request::Body::ReadSerial(req))
            .await?
        else {
            return Err(Error::malformed());
        };
        Self::console_chunk(chunk, cursor, verlet_core::SERIAL_CHUNK_BYTES)
    }

    fn console_chunk(
        chunk: pb::ConsoleChunk,
        cursor: u64,
        limit: usize,
    ) -> Result<verlet_core::ConsoleChunk, Error> {
        if chunk.offset < cursor
            || chunk.data.len() > limit
            || chunk.offset.checked_add(chunk.data.len() as u64).is_none()
        {
            return Err(Error::malformed());
        }
        Ok(verlet_core::ConsoleChunk {
            offset: chunk.offset,
            bytes: chunk.data,
        })
    }

    /// Read the counters of one CAN observer. This copies no frame and moves
    /// no reader.
    ///
    /// # Errors
    /// Requires an observer from [`can`](Self::can). Reports firmware that
    /// has not initialized it and transfer failures.
    #[cfg(not(target_family = "wasm"))]
    pub fn read_can_stats(&self, id: &CapabilityId) -> Result<verlet_core::can::Stats, Error> {
        wait(self.read_can_stats_async(id))
    }

    /// As [`Self::read_can_stats`].
    ///
    /// # Errors
    /// As the blocking call.
    pub async fn read_can_stats_async(
        &self,
        id: &CapabilityId,
    ) -> Result<verlet_core::can::Stats, Error> {
        self.can_observer(id)?;
        let req = pb::ReadCanStats {
            handle: self.handle,
            observer: id.to_string(),
        };
        let reply::Body::CanStats(stats) = self
            .inner
            .call_async(request::Body::ReadCanStats(req))
            .await?
        else {
            return Err(Error::malformed());
        };
        convert::parse_can_stats(stats)
    }

    /// Read up to `limit` events of one CAN observer. Start without a cursor
    /// to get everything retained, then pass
    /// [`Batch::next`](verlet_core::can::Batch::next). All connections share
    /// the frames that the daemon copied, and each keeps its own cursor.
    ///
    /// # Errors
    /// Requires an observer from [`can`](Self::can), a limit from 1 to 256
    /// and a cursor from this attachment. The cursor stays valid after a
    /// failed read.
    #[cfg(not(target_family = "wasm"))]
    pub fn read_can(
        &self,
        id: &CapabilityId,
        cursor: Option<u64>,
        limit: usize,
    ) -> Result<verlet_core::can::Batch, Error> {
        wait(self.read_can_async(id, cursor, limit))
    }

    /// As [`Self::read_can`].
    ///
    /// # Errors
    /// As the blocking call.
    pub async fn read_can_async(
        &self,
        id: &CapabilityId,
        cursor: Option<u64>,
        limit: usize,
    ) -> Result<verlet_core::can::Batch, Error> {
        let observer = self.can_observer(id)?;
        let req = pb::ReadCan {
            handle: self.handle,
            observer: id.to_string(),
            cursor,
            // The daemon refuses anything above the limit alike.
            limit: limit.try_into().unwrap_or(u32::MAX),
        };
        let reply::Body::Can(batch) = self.inner.call_async(request::Body::ReadCan(req)).await?
        else {
            return Err(Error::malformed());
        };
        convert::parse_can_batch(batch, observer, cursor, limit)
    }

    fn can_observer(&self, id: &CapabilityId) -> Result<&verlet_core::can::Observer, Error> {
        self.can()
            .and_then(|can| can.get(id))
            .ok_or_else(|| verlet_core::Error::UnknownCapability(id.clone()).into())
    }

    /// Fetch cached health and diagnostics without touching the target.
    ///
    /// # Errors
    /// Reports a closed session or transport failure.
    #[cfg(not(target_family = "wasm"))]
    pub fn status(&self) -> Result<SessionStatus, Error> {
        wait(self.status_async())
    }

    /// As [`Self::status`].
    ///
    /// # Errors
    /// As [`Self::status`].
    pub async fn status_async(&self) -> Result<SessionStatus, Error> {
        let request = request::Body::Status(pb::GetDiagnostics {
            handle: self.handle,
        });
        let reply::Body::Status(s) = self.inner.call_async(request).await? else {
            return Err(Error::malformed());
        };
        convert::parse_session_status(s)
    }

    /// Read passive probe diagnostics from the process holding the session.
    ///
    /// # Errors
    /// Returns an error for non-SWD sessions or a failed service request.
    #[cfg(not(target_family = "wasm"))]
    pub fn probe_diagnostics(&self) -> Result<verlet_core::probe::ProbeDiagnostics, Error> {
        wait(self.probe_diagnostics_async())
    }

    /// As [`Self::probe_diagnostics`].
    ///
    /// # Errors
    /// As the blocking call.
    pub async fn probe_diagnostics_async(
        &self,
    ) -> Result<verlet_core::probe::ProbeDiagnostics, Error> {
        let request = pb::GetDiagnostics {
            handle: self.handle,
        };
        let reply::Body::Diagnostics(stats) = self
            .inner
            .call_async(request::Body::Diagnostics(request))
            .await?
        else {
            return Err(Error::malformed());
        };
        convert::parse_diagnostics(stats)
    }

    /// Read one observation.
    ///
    /// # Errors
    /// Reports the lookup, binding and source failures of a core read.
    #[cfg(not(target_family = "wasm"))]
    pub fn read(&self, id: &CapabilityId) -> Result<Observation, Error> {
        wait(self.read_async(id))
    }

    /// As [`Self::read`].
    ///
    /// # Errors
    /// As the blocking call.
    pub async fn read_async(&self, id: &CapabilityId) -> Result<Observation, Error> {
        self.read_selected_async(id, &[]).await
    }

    /// Read one field or element of an observation.
    ///
    /// # Errors
    /// As [`Self::read`], and `invalid_selection` or `element_absent`.
    #[cfg(not(target_family = "wasm"))]
    pub fn read_selected(
        &self,
        id: &CapabilityId,
        selection: &[Selector],
    ) -> Result<Observation, Error> {
        wait(self.read_selected_async(id, selection))
    }

    /// As [`Self::read_selected`].
    ///
    /// # Errors
    /// As the blocking call.
    pub async fn read_selected_async(
        &self,
        id: &CapabilityId,
        selection: &[Selector],
    ) -> Result<Observation, Error> {
        let read = pb::Read {
            handle: self.handle,
            capability: id.to_string(),
            selection: wire::select(selection),
        };
        let mut readings = self.readings(request::Body::Read(read)).await?;
        match (readings.pop(), readings.is_empty()) {
            (Some(reading), true) => Ok(reading),
            _ => Err(Error::malformed()),
        }
    }

    /// Read independent values in caller order. A probe may fetch them in
    /// one transfer with one timestamp.
    ///
    /// # Errors
    /// An error discards the whole group.
    #[cfg(not(target_family = "wasm"))]
    pub fn read_many(&self, ids: &[CapabilityId]) -> Result<Vec<Observation>, Error> {
        wait(self.read_many_async(ids))
    }

    /// As [`Self::read_many`].
    ///
    /// # Errors
    /// As the blocking call.
    pub async fn read_many_async(&self, ids: &[CapabilityId]) -> Result<Vec<Observation>, Error> {
        let read = pb::ReadMany {
            handle: self.handle,
            capabilities: ids.iter().map(ToString::to_string).collect(),
        };
        let readings = self.readings(request::Body::ReadMany(read)).await?;
        if readings.len() != ids.len() {
            return Err(Error::malformed());
        }
        Ok(readings)
    }

    async fn readings(&self, body: request::Body) -> Result<Vec<Observation>, Error> {
        let reply::Body::Readings(readings) = self.inner.call_async(body).await? else {
            return Err(Error::malformed());
        };
        readings
            .items
            .into_iter()
            .map(|r| {
                let (entry, binding) =
                    locate(&self.entries, &r.capability, &r.binding, Operation::Read)?;
                let descriptor = wire::descriptor(r.output.ok_or_else(Error::malformed)?)?;
                Ok(Observation {
                    entries: Arc::clone(&self.entries),
                    entry,
                    binding,
                    selection: wire::selection(r.selection)?,
                    source: r.source.parse().map_err(|_| Error::malformed())?,
                    clock: wire::clock(&r.clock)?,
                    time_us: r.time_us,
                    value: wire::decode(r.value.ok_or_else(Error::malformed)?, &descriptor)?,
                    descriptor,
                })
            })
            .collect()
    }

    /// Start a watch. Compatible watches from any client share one source
    /// subscription in the daemon.
    ///
    /// # Errors
    /// Reports the route, rate, clock and selection failures of a core watch.
    #[cfg(not(target_family = "wasm"))]
    pub fn watch_with(
        &self,
        id: &CapabilityId,
        selection: &[Selector],
        options: WatchOptions,
    ) -> Result<Watch, Error> {
        wait(self.watch_with_async(id, selection, options))
    }

    /// As [`Self::watch_with`]. Dropping the future ends the watch.
    ///
    /// # Errors
    /// As [`Self::watch_with`].
    pub async fn watch_with_async(
        &self,
        id: &CapabilityId,
        selection: &[Selector],
        options: WatchOptions,
    ) -> Result<Watch, Error> {
        let watch = pb::Watch {
            handle: self.handle,
            capability: id.to_string(),
            selection: wire::select(selection),
            rate_hz: options.rate_hz,
            binding: options.binding.map(|b| b.to_string()),
            clock: options.clock.map(|c| c.to_string()),
        };
        let (reply, release) = self.inner.hold(request::Body::Watch(watch)).await?;
        let reply::Body::Watching(watching) = reply else {
            return Err(Error::malformed());
        };
        let number = watching.watch;
        let stream = watching
            .declaration
            .and_then(|d| wire::stream(d).ok())
            .ok_or_else(Error::malformed)?;
        let located = locate(
            &self.entries,
            stream.id.as_str(),
            stream.binding.as_str(),
            Operation::Subscribe,
        );
        let queue = self
            .inner
            .shared
            .watches
            .lock()
            .expect("poisoned")
            .get(&number)
            .map(|route| Arc::clone(&route.queue));
        let (Ok((entry, binding)), Some(queue)) = (located, queue) else {
            return Err(Error::malformed());
        };
        Ok(Watch {
            _release: release,
            _inner: Arc::clone(&self.inner),
            number,
            entries: Arc::clone(&self.entries),
            entry,
            binding,
            stream,
            queue,
        })
    }
}

/// One read, with the catalog entries it refers to.
pub struct Observation {
    entries: Arc<[Entry]>,
    entry: usize,
    binding: usize,
    descriptor: Descriptor,
    selection: Vec<Selector>,
    source: Source,
    clock: ClockSource,
    time_us: u64,
    value: Value,
}

impl std::fmt::Debug for Observation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Observation")
            .field("capability", &self.entries[self.entry].capability.id)
            .field("selection", &self.selection)
            .field("clock", &self.clock)
            .field("time_us", &self.time_us)
            .field("value", &self.value)
            .finish_non_exhaustive()
    }
}

impl Observation {
    /// The same view that a core read returns.
    pub fn reading(&self) -> Reading<'_> {
        let entry = &self.entries[self.entry];
        Reading {
            capability: &entry.capability,
            descriptor: &self.descriptor,
            selection: self.selection.clone(),
            binding: &entry.bindings[self.binding],
            source: self.source,
            clock: self.clock,
            time_us: self.time_us,
            value: self.value.clone(),
        }
    }
}

/// How many observation slots an event covers. Sequence numbers count slots.
fn span(event: &WatchEvent) -> (u64, u64, u64) {
    match event {
        WatchEvent::Sample(s) => (s.sequence, s.time_us, 1),
        WatchEvent::Gap {
            sequence,
            time_us,
            count,
            ..
        } => (*sequence, *time_us, *count),
    }
}

#[derive(Default)]
struct Pending {
    events: VecDeque<WatchEvent>,
    /// First sequence, its time and the slot count of events dropped since
    /// the queue filled.
    lost: Option<(u64, u64, u64)>,
    /// Set once. The error is taken by the first reader to reach it.
    end: Option<Option<Error>>,
}

impl Pending {
    fn report_loss(&mut self) {
        if let Some((sequence, time_us, count)) = self.lost.take() {
            self.events.push_back(WatchEvent::Gap {
                sequence,
                time_us,
                count,
                reason: GapReason::BufferOverrun,
            });
        }
    }
}

#[derive(Default)]
struct Queue {
    state: Mutex<Pending>,
    ready: Condvar,
}

impl Queue {
    /// Never blocks. A full queue turns further events into one pending gap.
    fn push(&self, event: WatchEvent) {
        let mut state = self.state.lock().expect("poisoned");
        // Keep room for the gap that reports a loss, and the event after it.
        if state.events.len() + 2 > WATCH_QUEUE {
            let (sequence, time_us, count) = span(&event);
            let lost = state.lost.get_or_insert((sequence, time_us, 0));
            lost.2 += count;
            return;
        }
        state.report_loss();
        state.events.push_back(event);
        self.ready.notify_all();
    }

    fn end(&self, error: Option<Error>) {
        let mut state = self.state.lock().expect("poisoned");
        if state.end.is_none() {
            state.report_loss();
            state.end = Some(error);
        }
        self.ready.notify_all();
    }

    fn recv(&self, timeout: Duration) -> Result<Receive, Error> {
        let deadline = Instant::now().checked_add(timeout);
        let mut state = self.state.lock().expect("poisoned");
        loop {
            if let Some(event) = state.events.pop_front() {
                return Ok(Receive::Event(event));
            }
            if let Some(end) = &mut state.end {
                return end.take().map_or(Ok(Receive::Closed), Err);
            }
            let left = deadline.map_or(Duration::MAX, |d| {
                d.saturating_duration_since(Instant::now())
            });
            if left.is_zero() {
                return Ok(Receive::TimedOut);
            }
            state = self
                .ready
                .wait_timeout(state, left.min(Duration::from_secs(3600)))
                .expect("poisoned")
                .0;
        }
    }
}

/// One reader of a daemon subscription, with the cursor semantics of a core watch.
pub struct Watch {
    _release: Release,
    _inner: Arc<Inner>,
    number: u64,
    entries: Arc<[Entry]>,
    entry: usize,
    binding: usize,
    stream: verlet_wire::Stream,
    queue: Arc<Queue>,
}

impl std::fmt::Debug for Watch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Watch")
            .field("number", &self.number)
            .field("capability", &self.capability().id)
            .field("rate_hz", &self.rate_hz())
            .finish_non_exhaustive()
    }
}

impl Watch {
    /// The watched capability.
    pub fn capability(&self) -> &Capability {
        &self.entries[self.entry].capability
    }

    /// Type and metadata of each delivered value.
    pub fn descriptor(&self) -> &Descriptor {
        &self.stream.descriptor
    }

    /// Path within the capability value.
    pub fn selection(&self) -> &[Selector] {
        &self.stream.selection
    }

    /// Provider of the observations.
    pub fn source(&self) -> Source {
        self.stream.source
    }

    /// The route the daemon resolved.
    pub fn binding(&self) -> &Binding {
        &self.entries[self.entry].bindings[self.binding]
    }

    /// Requested rate in hertz.
    pub fn rate_hz(&self) -> u32 {
        self.stream.rate_hz
    }

    /// Clock of the sample and gap timestamps.
    pub fn clock_source(&self) -> ClockSource {
        self.stream.clock
    }

    /// Whether the session polls or the provider streams.
    pub fn acquisition(&self) -> Acquisition {
        self.stream.acquisition
    }

    /// Take the next buffered event without waiting.
    ///
    /// # Errors
    /// As [`Self::recv_timeout`].
    pub fn poll(&mut self) -> Result<Option<WatchEvent>, Error> {
        match self.recv_timeout(Duration::ZERO)? {
            Receive::Event(event) => Ok(Some(event)),
            Receive::TimedOut | Receive::Closed => Ok(None),
        }
    }

    /// Wait for the next event.
    ///
    /// # Errors
    /// A terminal failure arrives once, after the buffered events. A lost
    /// daemon ends the watch with `disconnected`. Later calls return
    /// [`Receive::Closed`].
    pub fn recv_timeout(&mut self, timeout: Duration) -> Result<Receive, Error> {
        self.queue.recv(timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use verlet_core::Sample;

    fn welcome(protocol: &str) -> Vec<u8> {
        pb::Welcome {
            protocol: protocol.into(),
            build: "test".into(),
            instance: Uuid::nil().to_string(),
        }
        .encode_to_vec()
    }

    #[test]
    fn a_link_carries_calls_without_a_socket_and_ends_them_when_dropped() {
        use std::task::{Context, Poll, Waker};

        let error = connect(&welcome("verlet.session.v0")).err().unwrap();
        assert_eq!(error.code(), "version_mismatch");
        let (client, link) = connect(&welcome(PROTOCOL)).unwrap();
        let Link {
            incoming,
            mut outgoing,
        } = link;
        let mut request = || loop {
            let next = std::pin::pin!(outgoing.next());
            if let Poll::Ready(bytes) = next.poll(&mut Context::from_waker(Waker::noop())) {
                break pb::Request::decode(bytes.unwrap().as_slice()).unwrap();
            }
            std::thread::yield_now();
        };
        std::thread::scope(|scope| {
            let call = scope.spawn(|| client.sessions());
            let reply = pb::Message {
                body: Some(pb::message::Body::Reply(pb::Reply {
                    id: request().id,
                    body: Some(reply::Body::Sessions(pb::SessionList::default())),
                })),
            };
            incoming.receive(&reply.encode_to_vec()).unwrap();
            assert_eq!(call.join().unwrap().unwrap(), []);

            let call = scope.spawn(|| client.sessions());
            request();
            assert!(incoming.receive(&[0xff]).is_err());
            drop(incoming);
            assert_eq!(call.join().unwrap().unwrap_err().code(), "disconnected");
        });
    }

    #[test]
    fn an_unrecognized_reply_completes_its_waiter() {
        let (answer, mut response) = oneshot::channel();
        let waiter = Waiter {
            answer,
            release: None,
            progress: None,
            _slot: Arc::new(Semaphore::new(1)).try_acquire_owned().unwrap(),
        };
        let shared = Arc::new(Shared {
            pending: Mutex::new(Some(HashMap::from([(41, waiter)]))),
            ..Default::default()
        });
        shared.deliver(pb::Message {
            body: Some(pb::message::Body::Reply(pb::Reply { id: 41, body: None })),
        });
        assert!(
            matches!(response.try_recv().map(|a| a.body), Ok(reply::Body::Error(e)) if e.code == Error::malformed().code())
        );
    }

    #[test]
    fn an_abandoned_call_returns_what_the_service_opened() {
        use std::task::{Context, Waker};

        let declaration = wire::pb::Declaration {
            target: "t".into(),
            capability: "x".into(),
            path: "x".into(),
            binding: "b".into(),
            acquisition: Acquisition::Poll.to_string(),
            clock: ClockSource::Host.to_string(),
            source: Source::Memory.to_string(),
            rate_hz: 10,
            output: Some(wire::describe(&Descriptor::scalar(
                verlet_core::ScalarType::U8,
            ))),
            ..Default::default()
        };
        assert!(wire::stream(declaration.clone()).is_ok());
        let cases = [
            (
                reply::Body::Opened(pb::Opened {
                    handle: 7,
                    ..Default::default()
                }),
                request::Body::Close(pb::Close { handle: 7 }),
            ),
            (
                reply::Body::Watching(pb::Watching {
                    watch: 7,
                    declaration: Some(declaration),
                }),
                request::Body::Unwatch(pb::Unwatch { watch: 7 }),
            ),
            (
                reply::Body::Resource(pb::Resource { id: 7 }),
                request::Body::Release(pb::Resource { id: 7 }),
            ),
            (
                reply::Body::Parameter(pb::Parameter {
                    snapshot: 7,
                    ..Default::default()
                }),
                request::Body::Release(pb::Resource { id: 7 }),
            ),
        ];
        for (reply, release) in cases {
            // The caller goes away before the reply arrives, or before it
            // looks at the reply.
            for early in [true, false] {
                let (client, link) = connect(&welcome(PROTOCOL)).unwrap();
                let Link {
                    incoming,
                    outgoing: Outgoing(mut requests),
                } = link;
                let mut call = Box::pin(
                    client
                        .inner
                        .hold(request::Body::Sessions(pb::Sessions::default())),
                );
                assert!(requests.try_recv().is_err(), "sent before the first poll");
                assert!(
                    call.as_mut()
                        .poll(&mut Context::from_waker(Waker::noop()))
                        .is_pending()
                );
                let mut call = Some(call);
                if early {
                    call = None;
                }
                let id = requests.try_recv().unwrap().id;
                let message = pb::Message {
                    body: Some(pb::message::Body::Reply(pb::Reply {
                        id,
                        body: Some(reply.clone()),
                    })),
                };
                incoming.receive(&message.encode_to_vec()).unwrap();
                drop(call);
                assert_eq!(requests.try_recv().unwrap().body, Some(release.clone()));
                assert!(requests.try_recv().is_err());
                assert!(client.inner.shared.watches.lock().unwrap().is_empty());
            }
        }
    }

    #[test]
    fn calls_past_the_limit_wait_and_an_abandoned_one_is_never_sent() {
        use std::task::{Context, Poll, Waker};

        let (client, link) = connect(&welcome(PROTOCOL)).unwrap();
        let Link {
            incoming,
            outgoing: Outgoing(mut requests),
        } = link;
        let mut cx = Context::from_waker(Waker::noop());
        let mut calls: VecDeque<_> = (0..MAX_REQUESTS as u64 + 3)
            .map(|handle| {
                let body = request::Body::Write(pb::Call {
                    handle,
                    ..Default::default()
                });
                let mut call = Box::pin(client.inner.call_async(body));
                assert!(call.as_mut().poll(&mut cx).is_pending());
                call
            })
            .collect();
        let mut sent = || {
            let request = requests.try_recv().ok()?;
            let Some(request::Body::Write(call)) = request.body else {
                panic!("expected a write")
            };
            Some((request.id, call.handle))
        };
        let first: Vec<_> = std::iter::from_fn(&mut sent).collect();
        assert_eq!(first.len(), MAX_REQUESTS);

        // One caller goes away while its request waits, one after it was sent.
        drop(calls.remove(MAX_REQUESTS));
        drop(calls.pop_front());
        assert!(calls[MAX_REQUESTS - 1].as_mut().poll(&mut cx).is_pending());
        assert_eq!(sent(), None, "the service still works on the first call");

        // The reply to that first call makes room for one more.
        let done = pb::Message {
            body: Some(pb::message::Body::Reply(pb::Reply {
                id: first[0].0,
                body: Some(reply::Body::Done(pb::Done {})),
            })),
        };
        incoming.receive(&done.encode_to_vec()).unwrap();
        for call in &mut calls {
            assert!(call.as_mut().poll(&mut cx).is_pending());
        }
        assert_eq!(sent().unwrap().1, MAX_REQUESTS as u64 + 1);
        assert_eq!(sent(), None);

        // Only a write that was sent can have reached the target.
        drop(incoming);
        let codes: Vec<_> = calls
            .iter_mut()
            .map(|call| match call.as_mut().poll(&mut cx) {
                Poll::Ready(Err(error)) => error.code().to_owned(),
                other => panic!("expected a failure, got {other:?}"),
            })
            .collect();
        let (last, dispatched) = codes.split_last().unwrap();
        assert!(dispatched.iter().all(|code| code == "outcome_unknown"));
        assert_eq!(last, "disconnected");
    }

    #[test]
    fn losing_a_reply_after_dispatch_reports_unknown_and_never_retries() {
        let (out, mut rx) = mpsc::channel(2);
        let inner = Inner {
            out,
            shared: Arc::new(Shared {
                pending: Mutex::new(Some(HashMap::new())),
                ..Default::default()
            }),
            slots: Arc::new(Semaphore::new(MAX_REQUESTS)),
            next: AtomicU64::new(1),
            instance: Uuid::nil(),
            build: String::new(),
        };
        std::thread::scope(|scope| {
            let call = scope
                .spawn(|| wait(inner.call_async(request::Body::Replace(pb::Replace::default()))));
            assert!(matches!(
                rx.blocking_recv().unwrap().body,
                Some(request::Body::Replace(_))
            ));
            inner.shared.close();
            assert_eq!(call.join().unwrap().unwrap_err().code(), "outcome_unknown");
            assert!(rx.try_recv().is_err());
        });
        assert_eq!(
            wait(inner.call_async(request::Body::Write(pb::Call::default())))
                .unwrap_err()
                .code(),
            "disconnected"
        );
    }

    #[test]
    fn a_full_request_queue_still_accepts_a_handle_release() {
        let (out, mut rx) = mpsc::channel(2);
        let inner = Inner {
            out,
            shared: Arc::new(Shared {
                pending: Mutex::new(Some(HashMap::new())),
                ..Default::default()
            }),
            slots: Arc::new(Semaphore::new(MAX_REQUESTS)),
            next: AtomicU64::new(1),
            instance: Uuid::nil(),
            build: String::new(),
        };
        let release = Release::new(
            inner.reserve_release().unwrap(),
            inner.request(request::Body::Close(pb::Close { handle: 17 })),
        );
        inner.out.try_send(pb::Request::default()).unwrap();
        assert_eq!(
            wait(inner.call_async(request::Body::Sessions(pb::Sessions {})))
                .unwrap_err()
                .code(),
            "busy"
        );
        assert!(
            inner
                .shared
                .pending
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .is_empty()
        );
        drop(release);
        rx.try_recv().unwrap();
        assert!(
            matches!(rx.try_recv().unwrap().body, Some(request::Body::Close(c)) if c.handle == 17)
        );
    }

    fn sample(sequence: u64) -> WatchEvent {
        WatchEvent::Sample(Sample {
            sequence,
            time_us: sequence * 10,
            value: Value::U8(0),
        })
    }

    #[test]
    fn a_reader_that_falls_behind_gets_one_gap_with_the_exact_slots() {
        let queue = Queue::default();
        let held = WATCH_QUEUE as u64 - 1;
        for n in 0..held + 5 {
            queue.push(sample(n));
        }
        // A dropped gap counts every slot it covered.
        queue.push(WatchEvent::Gap {
            sequence: held + 5,
            time_us: 0,
            count: 7,
            reason: GapReason::LatePoll,
        });
        for n in 0..held {
            assert_eq!(
                queue.recv(Duration::ZERO).unwrap(),
                Receive::Event(sample(n))
            );
        }
        assert_eq!(queue.recv(Duration::ZERO).unwrap(), Receive::TimedOut);
        queue.push(sample(held + 12));
        assert_eq!(
            queue.recv(Duration::ZERO).unwrap(),
            Receive::Event(WatchEvent::Gap {
                sequence: held,
                time_us: held * 10,
                count: 12,
                reason: GapReason::BufferOverrun,
            })
        );
        assert_eq!(
            queue.recv(Duration::ZERO).unwrap(),
            Receive::Event(sample(held + 12))
        );
    }

    #[test]
    fn the_end_follows_a_pending_gap_and_its_error_arrives_once() {
        let queue = Queue::default();
        for n in 0..WATCH_QUEUE as u64 + 1 {
            queue.push(sample(n));
        }
        queue.end(Some(Error::lost()));
        queue.end(None);
        let mut last = None;
        let error = loop {
            match queue.recv(Duration::ZERO) {
                Ok(Receive::Event(event)) => last = Some(event),
                Ok(other) => panic!("{other:?} before the terminal error"),
                Err(error) => break error,
            }
        };
        assert_eq!(error.code(), "disconnected");
        assert!(matches!(
            last,
            Some(WatchEvent::Gap {
                count: 2,
                reason: GapReason::BufferOverrun,
                ..
            })
        ));
        assert_eq!(queue.recv(Duration::ZERO).unwrap(), Receive::Closed);
    }
}
