use crate::{
    Code, Error, MAX_REPLY, MAX_REQUEST, Message, Output, Query, Reply, ShareId, TIMEOUT, VERSION,
    invalid, local, read_line, unavailable, version,
};
use std::{
    io::{self, Write},
    sync::{Arc, Weak, mpsc},
    thread,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::{Semaphore, oneshot, watch},
    time::timeout,
};
use uuid::Uuid;

type Job = Box<dyn FnOnce() -> Result<Output, Error> + Send>;

/// Owned by one desktop tab. Dropping it invalidates in-flight replies.
pub struct Grant {
    id: ShareId,
    history: crate::HistoryStore,
    changes: Arc<watch::Sender<()>>,
}
impl Grant {
    pub fn id(&self) -> ShareId {
        self.id
    }
}
impl Drop for Grant {
    fn drop(&mut self) {
        self.changes.send_replace(());
        self.history.revoke(self.id);
    }
}

/// A request awaiting the UI thread. The response job runs off that thread.
pub struct Request {
    pub query: Query,
    reply: oneshot::Sender<Job>,
}
impl Request {
    pub fn respond(self, job: impl FnOnce() -> Result<Output, Error> + Send + 'static) {
        let _ = self.reply.send(Box::new(job));
    }
}

/// A single endpoint stays alive while any grant exists.
#[derive(Default)]
pub struct Server {
    history: crate::HistoryStore,
    changes: Weak<watch::Sender<()>>,
    requests: Option<mpsc::Receiver<Request>>,
}
impl Server {
    /// The bounded history shared by this desktop's grants.
    pub fn history(&self) -> crate::HistoryStore {
        self.history.clone()
    }

    /// Start listening on the first grant. The wake callback must schedule a UI turn.
    pub fn share(&mut self, wake: impl Fn() + Send + Sync + 'static) -> io::Result<Grant> {
        let changes = if let Some(changes) = self.changes.upgrade() {
            changes
        } else {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            let listener = {
                let _enter = rt.enter();
                local::Listener::bind()?
            };
            let (tx, rx) = mpsc::sync_channel(8);
            let (changes, lifetime) = watch::channel(());
            let changes = Arc::new(changes);
            let history = self.history();
            thread::Builder::new()
                .name("desktop-inspection".into())
                .spawn(move || {
                    rt.block_on(listen(listener, lifetime, tx, Arc::new(wake), history));
                    rt.shutdown_background();
                })?;
            self.requests = Some(rx);
            self.changes = Arc::downgrade(&changes);
            changes
        };
        let id = ShareId(Uuid::new_v4());
        self.history.activate(id);
        Ok(Grant {
            id,
            history: self.history(),
            changes,
        })
    }

    pub fn next_request(&self) -> Option<Request> {
        let rx = self.requests.as_ref()?;
        loop {
            let request = rx.try_recv().ok()?;
            if !request.reply.is_closed() {
                return Some(request);
            }
        }
    }
}

async fn listen(
    mut listener: local::Listener,
    mut lifetime: watch::Receiver<()>,
    tx: mpsc::SyncSender<Request>,
    wake: Arc<impl Fn() + Send + Sync + 'static>,
    history: crate::HistoryStore,
) {
    let slots = Arc::new(Semaphore::new(8));
    let mut expiry = tokio::time::interval(std::time::Duration::from_secs(1));
    loop {
        let accepted = tokio::select! {
            biased;
            changed = lifetime.changed() => {
                if changed.is_err() { break }
                continue;
            },
            _ = expiry.tick() => {
                history.expire();
                continue;
            },
            stream = listener.accept() => stream,
        };
        let Ok(mut stream) = accepted else {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            continue;
        };
        let Ok(permit) = slots.clone().try_acquire_owned() else {
            let _ = timeout(
                std::time::Duration::from_millis(10),
                stream.write_all(&encode(Err(busy()))),
            )
            .await;
            continue;
        };
        let tx = tx.clone();
        let wake = wake.clone();
        let mut guard = lifetime.clone();
        tokio::spawn(async move {
            // Count a cancelled request until its blocking work also finishes.
            let permit = Arc::new(permit);
            let guard_at_write = guard.clone();
            let service = serve(&mut stream, tx, &*wake, guard_at_write, permit.clone());
            // Revocation invalidates in-flight lists as well as snapshots.
            tokio::select! {
                biased;
                _ = guard.changed() => (),
                _ = timeout(TIMEOUT, service) => (),
            }
        });
    }
}

fn busy() -> Error {
    Error::new(Code::Busy, "Desktop inspection queue is full")
}

async fn serve(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    tx: mpsc::SyncSender<Request>,
    wake: &impl Fn(),
    guard: watch::Receiver<()>,
    permit: Arc<tokio::sync::OwnedSemaphorePermit>,
) {
    let result = async {
        let request = read_line(stream, MAX_REQUEST).await?;
        let msg: Message = serde_json::from_slice(&request).map_err(|_| invalid())?;
        if msg.protocol != VERSION {
            return Err(version());
        }
        let (reply, rx) = oneshot::channel();
        tx.try_send(Request {
            query: msg.query,
            reply,
        })
        .map_err(|_| busy())?;
        wake();
        Ok(rx)
    }
    .await;
    let bytes = match result {
        Err(e) => encode(Err(e)),
        Ok(rx) => {
            let mut extra = [0u8; 1];
            let response = async {
                let Ok(job) = rx.await else {
                    return encode(Err(unavailable()));
                };
                tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    encode(job())
                })
                .await
                .unwrap_or_else(|_| encode(Err(unavailable())))
            };
            tokio::select! {
                _ = stream.read(&mut extra) => return,
                result = response => result,
            }
        }
    };
    if matches!(guard.has_changed(), Ok(false)) {
        let _ = stream.write_all(&bytes).await;
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Client, Kind, Listing, View, snapshot::Page};
    use std::time::Duration;

    fn view(share_id: ShareId) -> View {
        View {
            share_id,
            workspace: None,
            source: Kind::Live,
            page: Page::Charts,
            selected: true,
        }
    }
    fn listing(id: ShareId) -> Output {
        Output::List(Listing {
            views: vec![view(id)],
            partial: false,
        })
    }

    #[test]
    fn discovery_joins_instances_and_revocation_cancels_pending_replies() {
        let mut a = Server::default();
        let mut b = Server::default();
        let (tx, rx) = mpsc::channel();
        let first = a
            .share({
                let tx = tx.clone();
                move || {
                    let _ = tx.send(());
                }
            })
            .unwrap();
        let second = b
            .share(move || {
                let _ = tx.send(());
            })
            .unwrap();
        let retained = a.share(|| {}).unwrap();
        let first_id = first.id();
        let second_id = second.id();
        let list = || {
            thread::spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(Client.list())
                    .unwrap()
            })
        };
        let task = list();
        for _ in 0..2 {
            rx.recv_timeout(Duration::from_secs(2)).unwrap();
        }
        a.next_request()
            .unwrap()
            .respond(move || Ok(listing(first_id)));
        b.next_request()
            .unwrap()
            .respond(move || Ok(listing(second_id)));
        let both = task.join().unwrap();
        assert!(both.views.iter().any(|v| v.share_id == first_id));
        assert!(both.views.iter().any(|v| v.share_id == second_id));

        let task = list();
        for _ in 0..2 {
            rx.recv_timeout(Duration::from_secs(2)).unwrap();
        }
        let (started, wait) = mpsc::channel();
        let (resume, blocked) = mpsc::channel();
        a.next_request().unwrap().respond(move || {
            started.send(()).unwrap();
            blocked.recv_timeout(Duration::from_secs(2)).unwrap();
            Ok(listing(first_id))
        });
        wait.recv_timeout(Duration::from_secs(2)).unwrap();
        drop(first);
        resume.send(()).unwrap();
        b.next_request()
            .unwrap()
            .respond(move || Ok(listing(second_id)));
        let remaining = task.join().unwrap();
        assert!(!remaining.views.iter().any(|v| v.share_id == first_id));
        assert!(remaining.views.iter().any(|v| v.share_id == second_id));
        drop(retained);
    }

    #[tokio::test]
    async fn invalid_requests_never_reach_the_desktop() {
        for (text, code) in [
            (
                r#"{"protocol":"invalid","op":"list"}"#.to_owned(),
                Code::UnsupportedVersion,
            ),
            (
                r#"{"protocol":"verlet.inspect.v1","op":"list","path":"anything"}"#.into(),
                Code::InvalidRequest,
            ),
            (
                r#"{"protocol":"verlet.inspect.v1","op":"write"}"#.into(),
                Code::InvalidRequest,
            ),
            ("x".repeat(MAX_REQUEST), Code::TooLarge),
        ] {
            let (mut client, mut server) = tokio::io::duplex(MAX_REQUEST + 1);
            let (tx, _rx) = mpsc::sync_channel(1);
            let (_changes, guard) = watch::channel(());
            let permit = Arc::new(Semaphore::new(1)).acquire_owned().await.unwrap();
            client
                .write_all(format!("{text}\n").as_bytes())
                .await
                .unwrap();
            serve(
                &mut server,
                tx,
                &|| panic!("unexpected wake"),
                guard,
                Arc::new(permit),
            )
            .await;
            let reply: Reply =
                serde_json::from_slice(&read_line(&mut client, MAX_REPLY).await.unwrap()).unwrap();
            assert_eq!(reply.error.unwrap().code, code);
        }
    }

    #[test]
    fn oversize_replies_are_whole_errors() {
        let mut row = view(ShareId(Uuid::new_v4()));
        row.workspace = Some("x".repeat(MAX_REPLY));
        let buf = encode(Ok(Output::List(Listing {
            views: vec![row],
            partial: false,
        })));
        let reply: Reply = serde_json::from_slice(&buf).unwrap();
        assert!(!reply.ok);
        assert_eq!(reply.error.unwrap().code, Code::TooLarge);
    }
}
