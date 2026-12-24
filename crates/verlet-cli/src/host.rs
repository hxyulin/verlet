//! The helper process of an editor extension. It joins any number of views to
//! the shared service over one pair of pipes.
//!
//! Each frame is a little-endian `u32` length, a `u32` view number, one byte
//! for the kind and the payload. The length covers what follows it.
//!
//! Every view has its own service connection, so a view that stops reading
//! delays no other. The helper keeps one more connection for itself. That one
//! attaches and detaches for all views, so a session outlives the view that
//! attached it and ends with the helper.

use std::collections::HashMap;
use std::io::{self, BufRead, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use prost::Message as _;
use tokio::sync::{mpsc, watch};
use tokio::task::AbortHandle;
use verlet_core::build::{Job, Recipe};
use verlet_daemon::pb::{self, reply, request};
use verlet_daemon::{Client, Endpoint, Error, relay};

use crate::window::Window;

/// Starts a view. No payload. The extension never reuses a number.
const OPEN: u8 = 0;
/// One `verlet.session.v1` message, in either direction.
const MESSAGE: u8 = 1;
/// How many messages the view has processed, as a little-endian `u64`.
const ACK: u8 = 2;
/// As [`OPEN`], but the view answers local programs that ask for its state.
/// Its messages are those of [`verlet_inspect::relay`], without ACK.
const SHARE: u8 = 4;
/// Ends a view. From the helper, with the reason as JSON.
const CLOSE: u8 = 3;

/// View number and kind.
const HEADER: usize = 5;
const MAX_PAYLOAD: usize = if relay::MAX_REQUEST > verlet_inspect::MAX_CARRIED {
    relay::MAX_REQUEST
} else {
    verlet_inspect::MAX_CARRIED
};
/// Messages of one view that wait for the service. A client sends at most
/// eight requests at once, and one release for each resource it holds.
const INBOX: usize = 1024;

struct Frame {
    view: u32,
    kind: u8,
    payload: Vec<u8>,
}

impl Frame {
    fn closed(view: u32, reason: &Error) -> Self {
        let reason = serde_json::json!({"code": reason.code(), "message": reason.message()});
        Self {
            view,
            kind: CLOSE,
            payload: reason.to_string().into_bytes(),
        }
    }

    /// `None` at the end of the input, between two frames.
    fn read(input: &mut impl Read) -> io::Result<Option<Self>> {
        let mut length = [0; 4];
        let first = loop {
            match input.read(&mut length) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                read => break read?,
            }
        };
        if first == 0 {
            return Ok(None);
        }
        input.read_exact(&mut length[first..])?;
        let length = u32::from_le_bytes(length) as usize;
        if !(HEADER..=HEADER + MAX_PAYLOAD).contains(&length) {
            return Err(invalid("frame length"));
        }
        let mut header = [0; HEADER];
        input.read_exact(&mut header)?;
        let [view @ .., kind] = header;
        let mut payload = vec![0; length - HEADER];
        input.read_exact(&mut payload)?;
        Ok(Some(Self {
            view: u32::from_le_bytes(view),
            kind,
            payload,
        }))
    }

    fn write(&self, output: &mut impl Write) -> io::Result<()> {
        let length = (HEADER + self.payload.len()) as u32;
        output.write_all(&length.to_le_bytes())?;
        output.write_all(&self.view.to_le_bytes())?;
        output.write_all(&[self.kind])?;
        output.write_all(&self.payload)?;
        output.flush()
    }
}

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("invalid {what}"))
}

/// Serve the extension until it closes stdin.
///
/// # Errors
/// Reports a frame that does not follow the format above.
pub(super) fn run() -> io::Result<()> {
    let (input, frames) = mpsc::channel(16);
    thread::Builder::new()
        .name("host-stdin".into())
        .spawn(move || {
            let mut stdin = io::stdin().lock();
            while let Some(frame) = Frame::read(&mut stdin).transpose() {
                let failed = frame.is_err();
                if input.blocking_send(frame).is_err() || failed {
                    return;
                }
            }
        })?;
    let (out, mut output) = mpsc::channel::<Frame>(16);
    thread::Builder::new()
        .name("host-stdout".into())
        .spawn(move || {
            let mut stdout = io::BufWriter::new(io::stdout().lock());
            while let Some(frame) = output.blocking_recv() {
                if frame.write(&mut stdout).is_err() {
                    return;
                }
            }
        })?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(serve(frames, out));
    // A service that is still starting must not delay the exit.
    runtime.shutdown_background();
    result
}

/// Run one [`Job`] for a page. It is one line of JSON, and so is the answer.
///
/// # Errors
/// Reports a job that is not valid JSON.
pub(super) fn build() -> io::Result<()> {
    let mut input = io::BufReader::new(io::stdin());
    let mut job = String::new();
    input.read_line(&mut job)?;
    let job: Job = serde_json::from_str(&job)?;
    let cancel = Arc::new(AtomicBool::new(false));
    let cancelled = Arc::clone(&cancel);
    thread::Builder::new()
        .name("host-stdin".into())
        .spawn(move || {
            let _ = io::copy(&mut input, &mut io::sink());
            cancelled.store(true, Ordering::Relaxed);
        })?;
    let done = job.run(Recipe::history_file().as_deref(), &cancel);
    let mut output = io::stdout().lock();
    serde_json::to_writer(&mut output, &done)?;
    writeln!(output)
}

struct View {
    inbox: mpsc::Sender<Vec<u8>>,
    acknowledged: watch::Sender<u64>,
    task: AbortHandle,
}

impl Drop for View {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn serve(
    mut frames: mpsc::Receiver<io::Result<Frame>>,
    out: mpsc::Sender<Frame>,
) -> io::Result<()> {
    let window = Arc::new(Shared {
        endpoint: Endpoint::from_env(),
        owner: tokio::sync::Mutex::default(),
    });
    let mut views: HashMap<u32, View> = HashMap::new();
    while let Some(frame) = frames.recv().await {
        let Frame {
            view: number,
            kind,
            payload,
        } = frame?;
        match kind {
            OPEN | SHARE => {
                views.retain(|_, view| !view.task.is_finished());
                if views.contains_key(&number) {
                    return Err(invalid("view number"));
                }
                let (inbox, requests) = mpsc::channel(INBOX);
                let (acknowledged, counts) = watch::channel(0);
                let (window, out) = (Arc::clone(&window), out.clone());
                let task = tokio::spawn(async move {
                    let reason = if kind == SHARE {
                        share(number, requests, &out).await
                    } else {
                        follow(number, &window, requests, counts, &out).await
                    };
                    let _ = out.send(Frame::closed(number, &reason)).await;
                });
                let view = View {
                    inbox,
                    acknowledged,
                    task: task.abort_handle(),
                };
                views.insert(number, view);
            }
            // A view can end while its last frames are on the way here.
            MESSAGE => {
                let Some(view) = views.get(&number) else {
                    continue;
                };
                if let Err(mpsc::error::TrySendError::Full(_)) = view.inbox.try_send(payload) {
                    views.remove(&number);
                    let out = out.clone();
                    tokio::spawn(async move {
                        let reason = Error::new("busy", "too many requests are waiting");
                        let _ = out.send(Frame::closed(number, &reason)).await;
                    });
                }
            }
            ACK => {
                let count = payload.try_into().map_err(|_| invalid("count"))?;
                if let Some(view) = views.get(&number) {
                    let _ = view.acknowledged.send(u64::from_le_bytes(count));
                }
            }
            CLOSE => drop(views.remove(&number)),
            _ => return Err(invalid("frame kind")),
        }
    }
    Ok(())
}

/// What the views of one editor window share.
struct Shared {
    endpoint: Endpoint,
    owner: tokio::sync::Mutex<Option<Arc<Owner>>>,
}

impl Shared {
    /// The helper's own connection. Starts the service if none runs.
    async fn owner(&self) -> Result<Arc<Owner>, Error> {
        let mut owner = self.owner.lock().await;
        if let Some(owner) = owner.as_ref().filter(|o| o.client.is_connected()) {
            return Ok(Arc::clone(owner));
        }
        let endpoint = self.endpoint.clone();
        let connect = move || {
            verlet_daemon::connect_or_start(&endpoint, || verlet_daemon::launch_current("daemon"))
        };
        let client = tokio::task::spawn_blocking(connect)
            .await
            .map_err(|_| Error::new("internal_error", "the helper could not connect"))??;
        // The sessions of a lost connection are gone, and so are their tokens.
        let new = Arc::new(Owner {
            client,
            tokens: Mutex::default(),
        });
        Ok(Arc::clone(owner.insert(new)))
    }
}

/// The connection that administers the sessions of this window.
struct Owner {
    client: Client,
    tokens: Mutex<HashMap<pb::SessionRef, Vec<u8>>>,
}

impl Owner {
    async fn answer(&self, id: u64, body: request::Body) -> Vec<u8> {
        let detached = match &body {
            request::Body::Detach(detach) => detach.session.clone(),
            _ => None,
        };
        let answer = self.client.forward(body).await;
        let mut tokens = self.tokens.lock().expect("tokens poisoned");
        match (&answer, detached) {
            (Ok(reply::Body::Attached(attached)), _) => {
                if let Some(session) = attached.session.clone() {
                    tokens.insert(session, attached.token.clone());
                }
            }
            (Ok(reply::Body::Done(_)), Some(session)) => drop(tokens.remove(&session)),
            _ => {}
        }
        let reply = pb::Reply {
            id,
            body: Some(answer.unwrap_or_else(|e| reply::Body::Error(e.into()))),
        };
        pb::Message {
            body: Some(pb::message::Body::Reply(reply)),
        }
        .encode_to_vec()
    }

    /// The token of a private session that this window attached.
    fn token(&self, session: &pb::SessionRef) -> Option<Vec<u8>> {
        let tokens = self.tokens.lock().expect("tokens poisoned");
        tokens.get(session).cloned()
    }
}

/// Let local programs ask one view for its state. Returns why that ended.
async fn share(view: u32, replies: mpsc::Receiver<Vec<u8>>, out: &mpsc::Sender<Frame>) -> Error {
    let (ask, mut requests) = mpsc::channel(8);
    let forward = async {
        while let Some(payload) = requests.recv().await {
            let kind = MESSAGE;
            let frame = Frame {
                view,
                kind,
                payload,
            };
            if out.send(frame).await.is_err() {
                break;
            }
        }
        Error::lost()
    };
    tokio::select! {
        ended = verlet_inspect::relay(ask, replies) => match ended {
            Ok(()) => Error::lost(),
            Err(e) => Error::new("internal_error", format!("Cannot listen for local programs: {e}")),
        },
        reason = forward => reason,
    }
}

/// Serve one view until its connection ends. Returns the reason.
async fn follow(
    number: u32,
    window: &Shared,
    mut requests: mpsc::Receiver<Vec<u8>>,
    counts: watch::Receiver<u64>,
    out: &mpsc::Sender<Frame>,
) -> Error {
    // The service waits only briefly for a hello, so connect once it is here.
    let Some(hello) = requests.recv().await else {
        return Error::lost();
    };
    if hello.len() > relay::MAX_HELLO {
        return Error::malformed();
    }
    let owner = match window.owner().await {
        Ok(owner) => owner,
        Err(error) => return error,
    };
    let Ok((mut service, messages)) = relay::connect(&window.endpoint).await else {
        return Error::lost();
    };
    if service.send_encoded(&hello).await.is_err() {
        return Error::lost();
    }
    let (answers, answered) = mpsc::unbounded_channel();
    let asks = async {
        while let Some(bytes) = requests.recv().await {
            let Ok(pb::Request { id, body }) = pb::Request::decode(bytes.as_slice()) else {
                return Error::malformed();
            };
            let sent = match body {
                Some(
                    body @ (request::Body::Attach(_)
                    | request::Body::Detach(_)
                    | request::Body::Sessions(_)),
                ) => {
                    let (owner, answers) = (Arc::clone(&owner), answers.clone());
                    // An attachment goes on without its view, as the session does.
                    tokio::spawn(async move {
                        let _ = answers.send(owner.answer(id, body).await);
                    });
                    Ok(())
                }
                Some(request::Body::Open(mut open))
                    if open.token.is_empty()
                        && let Some(token) = open.session.as_ref().and_then(|s| owner.token(s)) =>
                {
                    open.token = token;
                    let body = Some(request::Body::Open(open));
                    service.send(&pb::Request { id, body }).await
                }
                // Also a request that only a newer service knows.
                _ => service.send_encoded(&bytes).await,
            };
            if sent.is_err() {
                return Error::lost();
            }
        }
        Error::lost()
    };
    tokio::select! {
        reason = asks => reason,
        reason = deliver(number, messages, answered, counts, out) => reason,
    }
}

/// Pass messages to a view as fast as it acknowledges them. The service sees a
/// slow view as a slow reader and reports the samples it misses.
async fn deliver(
    view: u32,
    mut messages: relay::Messages,
    mut answers: mpsc::UnboundedReceiver<Vec<u8>>,
    mut counts: watch::Receiver<u64>,
    out: &mpsc::Sender<Frame>,
) -> Error {
    let mut window = Window::default();
    let mut held: Option<Vec<u8>> = None;
    loop {
        if let Some(payload) = held.take_if(|next| window.has_room(next.len())) {
            window.record(payload.len());
            let frame = Frame {
                view,
                kind: MESSAGE,
                payload,
            };
            if out.send(frame).await.is_err() {
                return Error::lost();
            }
        }
        tokio::select! {
            biased;
            changed = counts.changed() => {
                let count = *counts.borrow_and_update();
                if changed.is_err() {
                    return Error::lost();
                }
                if window.acknowledge(count).is_none() {
                    return Error::invalid("invalid acknowledgement");
                }
            }
            Some(answer) = answers.recv(), if held.is_none() => held = Some(answer),
            message = messages.next(), if held.is_none() => match message {
                Ok(Some(message)) => held = Some(message),
                Ok(None) | Err(_) => return Error::lost(),
            },
        }
    }
}
