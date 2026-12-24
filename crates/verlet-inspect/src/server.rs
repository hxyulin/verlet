use crate::{
    Code, Error, HistoryStore, MAX_REPLY, Message, Output, Query, Reply, ShareId, VERSION, invalid,
    snapshot::ViewId, version,
};
use std::{
    collections::HashMap,
    fmt,
    future::Future,
    io::{self, Write},
    pin::Pin,
    sync::{Arc, Mutex, mpsc},
};
use tokio::sync::{oneshot, watch};
use uuid::Uuid;

#[cfg(feature = "ipc")]
mod local;

type Job = Pin<Box<dyn Future<Output = Result<Output, Error>> + Send>>;
type Wake = Arc<dyn Fn() + Send + Sync>;

/// A request awaiting the UI thread. The response job runs off that thread,
/// where there is another one.
pub struct Request {
    pub query: Query,
    reply: oneshot::Sender<Job>,
}
impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Request")
            .field("query", &self.query)
            .finish_non_exhaustive()
    }
}

impl Request {
    pub fn respond(self, job: impl Future<Output = Result<Output, Error>> + Send + 'static) {
        let _ = self.reply.send(Box::pin(job));
    }
}

/// Passes requests to the UI thread.
#[derive(Clone)]
struct Queue {
    requests: mpsc::SyncSender<Request>,
    wake: Wake,
}

impl Queue {
    /// Hand over one message. The answer is the job that makes its reply.
    fn ask(&self, message: &[u8]) -> Result<oneshot::Receiver<Job>, Error> {
        let msg: Message = serde_json::from_slice(message).map_err(|_| invalid())?;
        if msg.protocol != VERSION {
            return Err(version());
        }
        let (reply, job) = oneshot::channel();
        let query = msg.query;
        self.requests
            .try_send(Request { query, reply })
            .map_err(|_| busy())?;
        (self.wake)();
        Ok(job)
    }
}

/// One desktop-wide sharing interval. Dropping the server cancels pending
/// replies, stops the listener and invalidates all captured history.
pub struct Server {
    lifetime: watch::Sender<()>,
    requests: mpsc::Receiver<Request>,
    history: HistoryStore,
    views: HashMap<ViewId, ShareId>,
    failure: Arc<Mutex<Option<String>>>,
}
impl fmt::Debug for Server {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Server")
            .field("shared_views", &self.views.len())
            .finish_non_exhaustive()
    }
}

/// The way from a listener in another process to a [`Server`].
#[derive(Clone)]
pub struct Carrier {
    queue: Queue,
    lifetime: watch::Receiver<()>,
    failure: Arc<Mutex<Option<String>>>,
}

impl Carrier {
    /// Answer one message that `relay` passed on. `None` once sharing is off.
    pub async fn answer(&self, message: &[u8]) -> Option<Vec<u8>> {
        let reply = match self.queue.ask(message) {
            // The server drops a request that it will not answer.
            Ok(job) => job.await.ok()?.await,
            Err(e) => Err(e),
        };
        let shared = matches!(self.lifetime.has_changed(), Ok(false));
        shared.then(|| encode(reply))
    }

    /// Waits until sharing is off.
    pub async fn ended(&mut self) {
        let _ = self.lifetime.changed().await;
    }

    /// Report that the listener is gone.
    pub fn fail(&self, reason: String) {
        *self.failure.lock().expect("failure lock poisoned") = Some(reason);
        (self.queue.wake)();
    }
}

impl Server {
    /// Share through a listener in another process. The wake callback must
    /// schedule a UI turn.
    pub fn carried(wake: impl Fn() + Send + Sync + 'static) -> (Self, Carrier) {
        let (requests, received) = mpsc::sync_channel(8);
        let (lifetime, ended) = watch::channel(());
        let failure = Arc::default();
        let carrier = Carrier {
            queue: Queue {
                requests,
                wake: Arc::new(wake),
            },
            lifetime: ended,
            failure: Arc::clone(&failure),
        };
        let server = Self {
            lifetime,
            requests: received,
            history: HistoryStore::default(),
            views: HashMap::new(),
            failure,
        };
        (server, carrier)
    }

    /// Why nobody can reach this server any more.
    pub fn failure(&self) -> Option<String> {
        self.failure.lock().expect("failure lock poisoned").clone()
    }

    /// Refresh the routing table before serving a batch of requests.
    /// IDs survive focus changes, but never cross sharing intervals.
    pub fn sync_views(&mut self, open: impl IntoIterator<Item = ViewId>) {
        let mut previous = std::mem::take(&mut self.views);
        for view in open {
            let id = previous.remove(&view).unwrap_or_else(|| {
                let id = ShareId(Uuid::new_v4());
                self.history.activate(id);
                id
            });
            self.views.insert(view, id);
        }
        for id in previous.into_values() {
            self.history.revoke(id);
        }
    }

    pub fn share_id(&self, view: ViewId) -> Option<ShareId> {
        self.views.get(&view).copied()
    }

    pub fn view_id(&self, share: ShareId) -> Option<ViewId> {
        self.views
            .iter()
            .find_map(|(id, &address)| (address == share).then_some(*id))
    }

    pub fn history(&self) -> HistoryStore {
        self.history.clone()
    }

    pub fn next_request(&self) -> Option<Request> {
        self.history.expire();
        loop {
            let request = self.requests.try_recv().ok()?;
            if !request.reply.is_closed() {
                return Some(request);
            }
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.lifetime.send_replace(());
        for id in self.views.values() {
            self.history.revoke(*id);
        }
    }
}

pub(crate) fn busy() -> Error {
    Error::new(Code::Busy, "Desktop inspection queue is full")
}

struct Limited(Vec<u8>);
impl Write for Limited {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.0.len() + buf.len() >= MAX_REPLY {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn encode(result: Result<Output, Error>) -> Vec<u8> {
    let mut reply = Reply {
        protocol: VERSION.into(),
        ok: result.is_ok(),
        result: None,
        error: None,
    };
    match result {
        Ok(o) => reply.result = Some(o),
        Err(e) => reply.error = Some(e),
    }
    let mut buf = Limited(vec![]);
    if serde_json::to_writer(&mut buf, &reply).is_err() {
        let Some(output) = reply.result.take() else {
            return vec![];
        };
        return encode(Err(Error::too_large(&output)));
    }
    buf.0.push(b'\n');
    buf.0
}
