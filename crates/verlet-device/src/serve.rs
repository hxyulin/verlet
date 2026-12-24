//! One connection: its board, handles, watches and resources.

use std::collections::BTreeMap;

use prost::Message as _;
use tokio::sync::mpsc::{UnboundedReceiver, error::TryRecvError};
use verlet_client::{Error, MAX_HANDLES, MAX_RESOURCES, MAX_WATCHES, SessionId, Uuid, convert};
use verlet_core::link::{Driven, LinkError};
use verlet_core::{
    Connection, Device, Interface, Session, Target, Transport, Watch, WatchOptions, WriteJournal,
};
use verlet_wire as wire;
use verlet_wire::session::{
    MAX_REQUEST, PROTOCOL,
    pb::{self, attach, message, reply, request},
};
use web_time::Duration;

use crate::Platform;
use crate::recording::Jobs;

/// How long a request can wait for the port to be quiet.
const TURN: Duration = Duration::from_millis(10);

struct Board<P> {
    id: SessionId,
    token: [u8; 16],
    keep: bool,
    access: String,
    session: Session,
    /// `None` once the link has ended. The port is then free.
    link: Option<Driven<P>>,
}

enum Resource {
    Journal(WriteJournal),
    Trace,
}

pub(crate) struct Service<P: Platform> {
    platform: P,
    instance: Uuid,
    attached: u64,
    board: Option<Board<P::Pipe>>,
    next: u64,
    /// The board that each handle opened.
    handles: BTreeMap<u64, SessionId>,
    watches: BTreeMap<u64, Watch>,
    resources: BTreeMap<u64, Resource>,
    jobs: Jobs,
}

fn uuid(random: [u8; 16]) -> Uuid {
    Uuid::from_u128(
        // Version 4 and the RFC 9562 variant.
        u128::from_be_bytes(random) & !(0xf << 76 | 0x3 << 62) | 0x4 << 76 | 0x2 << 62,
    )
}

fn link_error(error: LinkError) -> Error {
    Error::new(error.code(), error.to_string())
}

impl<P: Platform> Service<P> {
    pub(crate) async fn run(platform: P, build: &str, mut messages: UnboundedReceiver<Vec<u8>>) {
        let Some(hello) = messages.recv().await else {
            return;
        };
        let instance = uuid(platform.random());
        let welcome = pb::Welcome {
            protocol: PROTOCOL.into(),
            build: build.into(),
            instance: instance.to_string(),
        };
        platform.send(welcome.encode_to_vec());
        if !pb::Hello::decode(hello.as_slice()).is_ok_and(|h| h.protocol == PROTOCOL) {
            return;
        }
        let mut service = Self {
            platform,
            instance,
            attached: 0,
            board: None,
            next: 0,
            handles: BTreeMap::new(),
            watches: BTreeMap::new(),
            resources: BTreeMap::new(),
            jobs: Jobs::default(),
        };
        loop {
            let message = match messages.try_recv() {
                Ok(message) => Some(message),
                Err(TryRecvError::Disconnected) => break,
                Err(TryRecvError::Empty) => None,
            };
            if let Some(message) = message {
                service.answer(&message).await;
                continue;
            }
            service.forward();
            service.record();
            let link = service.board.as_mut().and_then(|b| b.link.as_mut());
            if let Some(link) = link {
                let turn = link.service(TURN).await;
                if turn.is_err_and(|e| e.is_fatal()) {
                    service.lose();
                }
            } else {
                match messages.recv().await {
                    Some(message) => service.answer(&message).await,
                    None => break,
                }
            }
        }
        service.detach().await;
    }

    /// The link has ended. Its watches and recordings end with the reason.
    fn lose(&mut self) {
        if let Some(board) = &mut self.board {
            board.link = None;
        }
    }

    fn record(&mut self) {
        let platform = &self.platform;
        self.jobs.turn(|path, file| platform.save(path, file));
    }

    fn send(&self, body: message::Body) {
        let message = pb::Message { body: Some(body) };
        self.platform.send(message.encode_to_vec());
    }

    /// Sends every event that waits in a watch.
    fn forward(&mut self) {
        let mut ended = Vec::new();
        for (&id, watch) in &mut self.watches {
            loop {
                let (frames, end) = convert::batch(watch);
                let more = !frames.is_empty() && end.is_none();
                let send = |body| {
                    let message = pb::Message { body: Some(body) };
                    self.platform.send(message.encode_to_vec());
                };
                if !frames.is_empty() {
                    send(message::Body::Events(pb::Events { watch: id, frames }));
                }
                if let Some(error) = end {
                    send(message::Body::End(pb::End { watch: id, error }));
                    ended.push(id);
                }
                if !more {
                    break;
                }
            }
        }
        for id in ended {
            self.watches.remove(&id);
        }
    }

    async fn answer(&mut self, message: &[u8]) {
        if message.len() > MAX_REQUEST {
            return;
        }
        let Ok(request) = pb::Request::decode(message) else {
            return;
        };
        let result = match request.body {
            Some(body) => self.handle(body).await,
            None => Err(unsupported()),
        };
        let body = result.unwrap_or_else(|error| reply::Body::Error(error.into()));
        self.send(message::Body::Reply(pb::Reply {
            id: request.id,
            body: Some(body),
        }));
    }

    async fn handle(&mut self, body: request::Body) -> Result<reply::Body, Error> {
        use request::Body as B;
        let done = Ok(reply::Body::Done(pb::Done {}));
        match body {
            B::Sessions(_) => Ok(reply::Body::Sessions(self.sessions())),
            // A browser reaches no debug probe.
            B::ListProbes(_) => Ok(reply::Body::Probes(pb::ProbeList::default())),
            B::ListSerialPorts(_) => {
                let ports = self.platform.ports().await.into_iter();
                let ports = ports.map(|p| pb::SerialPort {
                    path: p.path,
                    product: p.product,
                    serial_number: p.serial_number,
                });
                Ok(reply::Body::SerialPorts(pb::SerialPortList {
                    ports: ports.collect(),
                }))
            }
            B::Attach(a) => self.attach(a).await.map(reply::Body::Attached),
            B::Detach(d) => {
                let id = convert::session_id(d.session)?;
                self.known(id)?;
                self.detach().await;
                done
            }
            B::Open(o) => self.open(o).map(reply::Body::Opened),
            B::Close(c) => {
                self.handles.remove(&c.handle);
                done
            }
            B::Catalog(c) => {
                let session = &self.board(c.handle)?.session;
                convert::catalog(session, c.offset, None).map(reply::Body::Catalog)
            }
            B::Status(s) => self.status(s.handle).map(reply::Body::Status),
            B::Read(r) => {
                let selection = wire::selection(r.selection)
                    .map_err(|_| Error::invalid("invalid selection"))?;
                let id = r.capability.parse()?;
                let reading = self.link(r.handle)?.read_selected(&id, &selection).await;
                readings(reading.map(|r| vec![convert::reading(&r)]))
            }
            B::ReadMany(r) => {
                let ids = r.capabilities.iter().map(|id| id.parse());
                let ids = ids.collect::<Result<Vec<_>, _>>()?;
                let items = self.link(r.handle)?.read(&ids).await;
                readings(items.map(|r| r.iter().map(convert::reading).collect()))
            }
            B::Watch(w) => self.watch(w).map(reply::Body::Watching),
            B::Unwatch(u) => {
                self.watches.remove(&u.watch);
                done
            }
            B::StartRecording(r) | B::LinkedRecording(r) => {
                let id = uuid(self.platform.random());
                let board = live(&self.board, &self.handles, r.handle)?;
                let job = self.jobs.start(id, &board.session, r)?;
                Ok(reply::Body::Recording(job))
            }
            B::Recordings(r) => {
                self.board(r.handle)?;
                let jobs = self.jobs.list(r.job.as_deref())?;
                Ok(reply::Body::Recordings(pb::RecordingList { jobs }))
            }
            B::StopRecording(r) => {
                self.board(r.handle)?;
                let platform = &self.platform;
                let save = |path: &str, file| platform.save(path, file);
                self.jobs.stop(Some(&r.job), save);
                let job = self.jobs.list(Some(&r.job))?.pop();
                Ok(reply::Body::Recording(job.expect("found by its ID")))
            }
            B::Journal(j) => {
                let journal = self.board(j.handle)?.session.write_journal();
                self.store(Resource::Journal(journal))
            }
            B::PollJournal(r) => match self.resources.get_mut(&r.id) {
                Some(Resource::Journal(journal)) => {
                    let closed = journal.is_closed();
                    let event = journal.poll();
                    if event.is_none() && closed {
                        return Err(closed_session());
                    }
                    let event = event.as_ref().map(wire::journal);
                    Ok(reply::Body::Journal(pb::JournalEntry { event }))
                }
                _ => Err(Error::invalid("unknown journal reader")),
            },
            B::OpenTrace(t) => {
                if self.tracing() {
                    let message = "this session already has a task trace reader";
                    return Err(Error::new("busy", message));
                }
                self.link(t.handle)?.rewind_trace();
                self.store(Resource::Trace)
            }
            B::ReadTrace(r) => {
                if !matches!(self.resources.get(&r.id), Some(Resource::Trace)) {
                    return Err(Error::invalid("unknown task trace reader"));
                }
                let board = self.board.as_mut();
                let link = board.and_then(|b| b.link.as_mut());
                let link = link.ok_or_else(closed_session)?;
                let records = link.drain_trace(convert::BATCH_EVENTS as u16).await?;
                let records = records.into_iter().map(convert::trace_record).collect();
                Ok(reply::Body::Trace(wire::pb::TraceRecords { records }))
            }
            B::Release(r) => {
                self.resources.remove(&r.id);
                done
            }
            _ => Err(unsupported()),
        }
    }

    fn tracing(&self) -> bool {
        let mut resources = self.resources.values();
        resources.any(|r| matches!(r, Resource::Trace))
    }

    fn store(&mut self, resource: Resource) -> Result<reply::Body, Error> {
        if self.resources.len() >= MAX_RESOURCES {
            return Err(Error::new("busy", "too many open readers"));
        }
        let id = self.number();
        self.resources.insert(id, resource);
        Ok(reply::Body::Resource(pb::Resource { id }))
    }

    fn number(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    fn board(&self, handle: u64) -> Result<&Board<P::Pipe>, Error> {
        board(&self.board, &self.handles, handle)
    }

    fn link(&mut self, handle: u64) -> Result<&mut Driven<P::Pipe>, Error> {
        self.board(handle)?;
        let link = self.board.as_mut().and_then(|b| b.link.as_mut());
        link.ok_or_else(closed_session)
    }

    fn known(&self, id: SessionId) -> Result<&Board<P::Pipe>, Error> {
        let board = self.board.as_ref();
        board
            .filter(|b| b.id == id && b.link.is_some())
            .ok_or_else(|| Error::new("unknown_session", format!("unknown session {id}")))
    }

    fn sessions(&self) -> pb::SessionList {
        let live = self.board.iter().filter(|b| b.link.is_some());
        let sessions = live.map(|b| pb::SessionInfo {
            session: Some(convert::session_ref(b.id)),
            target: Some(convert::target(b.session.target())),
            state: verlet_core::SessionState::Running.to_string(),
            access: b.access.clone(),
            keep: b.keep,
        });
        pb::SessionList {
            sessions: sessions.collect(),
        }
    }

    async fn attach(&mut self, request: pb::Attach) -> Result<pb::Attached, Error> {
        let access: verlet_client::Access = request.access.parse()?;
        let serial = match request.target {
            Some(attach::Target::Serial(serial)) => serial,
            Some(_) => {
                return Err(Error::new(
                    "unsupported_target",
                    "a browser reaches only boards with the Verlet runtime on a serial port",
                ));
            }
            None => return Err(Error::invalid("missing target")),
        };
        if self.board.as_ref().is_some_and(|b| b.link.is_some()) {
            return Err(Error::new("busy", "this connection already has a board"));
        }
        let target = Target {
            id: convert::serial(&serial)?,
            connection: Connection {
                device: Device::Serial,
                interface: Interface::Runtime,
                transport: Transport::Usart,
            },
        };
        let pipe = self.platform.open(&serial.path, serial.baud).await;
        let pipe = pipe.map_err(|e| Error::new("port_failed", e.to_string()))?;
        let random = self.platform.random();
        let lease = u32::from_le_bytes(random[..4].try_into().expect("four bytes")).max(1);
        let link = Driven::attach(pipe, lease, target)
            .await
            .map_err(link_error)?;
        self.attached += 1;
        let id = SessionId {
            instance: self.instance,
            number: self.attached,
        };
        let token = self.platform.random();
        let session = link.session().clone();
        let attached = pb::Attached {
            session: Some(convert::session_ref(id)),
            token: token.to_vec(),
            target: Some(convert::target(session.target())),
        };
        self.jobs = Jobs::default();
        self.resources.clear();
        self.board = Some(Board {
            id,
            token,
            keep: request.keep,
            access: access.to_string(),
            session,
            link: Some(link),
        });
        Ok(attached)
    }

    /// Ends the session and frees its port. Its recordings are saved first.
    async fn detach(&mut self) {
        let platform = &self.platform;
        self.jobs.stop(None, |path, file| platform.save(path, file));
        let link = self.board.as_mut().and_then(|b| b.link.take());
        if let Some(mut link) = link {
            // A board that no longer answers drops its lease by itself.
            let _ = link.release().await;
        }
        self.forward();
    }

    fn open(&mut self, open: pb::Open) -> Result<pb::Opened, Error> {
        let id = convert::session_id(open.session)?;
        let board = self.known(id)?;
        if !open.token.is_empty() && open.token != board.token {
            return Err(Error::new(
                "unknown_session",
                format!("unknown session {id}"),
            ));
        }
        let target = convert::target(board.session.target());
        if self.handles.len() >= MAX_HANDLES {
            let message = "too many open sessions on this connection";
            return Err(Error::new("busy", message));
        }
        let handle = self.number();
        self.handles.insert(handle, id);
        Ok(pb::Opened {
            handle,
            target: Some(target),
        })
    }

    fn status(&self, handle: u64) -> Result<pb::SessionStatus, Error> {
        let session = &live(&self.board, &self.handles, handle)?.session;
        let trace = session.facts().trace;
        Ok(pb::SessionStatus {
            link: session.link_status().map(convert::link_status),
            observations: Some(Box::new(pb::SessionObservations {
                trace: trace.map(|trace| pb::TraceObservations {
                    supported: trace.supported(),
                    busy: self.tracing(),
                }),
                ..Default::default()
            })),
            ..Default::default()
        })
    }

    fn watch(&mut self, request: pb::Watch) -> Result<pb::Watching, Error> {
        let selection =
            wire::selection(request.selection).map_err(|_| Error::invalid("invalid selection"))?;
        let options = WatchOptions {
            rate_hz: request.rate_hz,
            binding: request.binding.map(|b| b.parse()).transpose()?,
            clock: convert::clock(request.clock.as_deref())?,
        };
        if self.watches.len() >= MAX_WATCHES {
            return Err(Error::new("busy", "too many watches on this connection"));
        }
        let session = &self.board(request.handle)?.session;
        let watch = session.watch_with(&request.capability.parse()?, &selection, options)?;
        let wire::Body::Start(declaration) = wire::start(&session.target().id, &watch, None) else {
            unreachable!("a start frame holds a declaration")
        };
        let id = self.number();
        self.watches.insert(id, watch);
        Ok(pb::Watching {
            watch: id,
            declaration: Some(*declaration),
        })
    }
}

fn readings(items: Result<Vec<pb::Reading>, verlet_core::Error>) -> Result<reply::Body, Error> {
    Ok(reply::Body::Readings(pb::Readings { items: items? }))
}

// These borrow only the board, so that a caller can use the rest.
fn board<'a, P>(
    board: &'a Option<Board<P>>,
    handles: &BTreeMap<u64, SessionId>,
    handle: u64,
) -> Result<&'a Board<P>, Error> {
    let id = handles
        .get(&handle)
        .ok_or_else(|| Error::invalid("unknown session handle"))?;
    let board = board.as_ref().filter(|b| b.id == *id);
    board.ok_or_else(closed_session)
}

fn live<'a, P>(
    held: &'a Option<Board<P>>,
    handles: &BTreeMap<u64, SessionId>,
    handle: u64,
) -> Result<&'a Board<P>, Error> {
    let board = board(held, handles, handle)?;
    match board.link {
        Some(_) => Ok(board),
        None => Err(closed_session()),
    }
}

fn closed_session() -> Error {
    Error::new("disconnected", "session closed")
}

fn unsupported() -> Error {
    let message = "a board that the browser holds does not support this";
    Error::new("unsupported_request", message)
}
