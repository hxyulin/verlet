//! The listener in this process.
use super::*;
use crate::{MAX_REQUEST, TIMEOUT, local, read_line, unavailable};
use std::thread;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::Semaphore,
    time::timeout,
};

impl Server {
    /// The wake callback must schedule a UI turn.
    pub fn start(wake: impl Fn() + Send + Sync + 'static) -> io::Result<Self> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let listener = {
            let _enter = rt.enter();
            local::Listener::bind()?
        };
        let (server, carrier) = Self::carried(wake);
        let expiry = server.history();
        thread::Builder::new()
            .name("desktop-inspection".into())
            .spawn(move || {
                rt.block_on(listen(listener, carrier.lifetime, carrier.queue, expiry));
                rt.shutdown_background();
            })?;
        Ok(server)
    }
}

async fn listen(
    mut listener: local::Listener,
    mut lifetime: watch::Receiver<()>,
    queue: Queue,
    history: HistoryStore,
) {
    let slots = Arc::new(Semaphore::new(8));
    let mut expiry = tokio::time::interval(std::time::Duration::from_secs(1));
    loop {
        let accepted = tokio::select! {
            biased;
            _ = lifetime.changed() => break,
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
        let queue = queue.clone();
        let mut guard = lifetime.clone();
        tokio::spawn(async move {
            // Count a cancelled request until its blocking work also finishes.
            let permit = Arc::new(permit);
            let guard_at_write = guard.clone();
            let service = serve(&mut stream, &queue, guard_at_write, permit.clone());
            // Revocation invalidates in-flight lists as well as snapshots.
            tokio::select! {
                biased;
                _ = guard.changed() => (),
                _ = timeout(TIMEOUT, service) => (),
            }
        });
    }
}

async fn serve(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    queue: &Queue,
    guard: watch::Receiver<()>,
    permit: Arc<tokio::sync::OwnedSemaphorePermit>,
) {
    let result = match read_line(stream, MAX_REQUEST).await {
        Ok(message) => queue.ask(&message),
        Err(e) => Err(e),
    };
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
                    encode(verlet_core::wait(job))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Client, Kind, Listing, View, snapshot::Page};
    use std::time::Duration;

    fn view(share_id: ShareId) -> View {
        View {
            target: None,
            owner: None,
            session: None,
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
        let _alone = crate::LISTENING.blocking_lock();
        let (tx, rx) = mpsc::channel();
        let start = || {
            let tx = tx.clone();
            let mut server = Server::start(move || {
                let _ = tx.send(());
            })
            .unwrap();
            let view = ViewId::default();
            server.sync_views([view]);
            let id = server.share_id(view).unwrap();
            (server, id)
        };
        let (a, first_id) = start();
        let (b, second_id) = start();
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
            .respond(async move { Ok(listing(first_id)) });
        b.next_request()
            .unwrap()
            .respond(async move { Ok(listing(second_id)) });
        let both = task.join().unwrap();
        assert!(both.views.iter().any(|v| v.share_id == first_id));
        assert!(both.views.iter().any(|v| v.share_id == second_id));

        let task = list();
        for _ in 0..2 {
            rx.recv_timeout(Duration::from_secs(2)).unwrap();
        }
        let (started, wait) = mpsc::channel();
        let (resume, blocked) = mpsc::channel();
        a.next_request().unwrap().respond(async move {
            started.send(()).unwrap();
            blocked.recv_timeout(Duration::from_secs(2)).unwrap();
            Ok(listing(first_id))
        });
        wait.recv_timeout(Duration::from_secs(2)).unwrap();
        drop(a);
        resume.send(()).unwrap();
        b.next_request()
            .unwrap()
            .respond(async move { Ok(listing(second_id)) });
        let remaining = task.join().unwrap();
        assert!(!remaining.views.iter().any(|v| v.share_id == first_id));
        assert!(remaining.views.iter().any(|v| v.share_id == second_id));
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
            let queue = Queue {
                requests: tx,
                wake: Arc::new(|| panic!("unexpected wake")),
            };
            serve(&mut server, &queue, guard, Arc::new(permit)).await;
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
