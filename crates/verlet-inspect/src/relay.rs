//! The listener for a desktop in another process, such as a page in an editor.
use crate::{
    Error, MAX_REPLY, MAX_REQUEST, Reply, TIMEOUT, VERSION, local, read_line, server::busy,
};
use std::{collections::HashMap, io, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{Semaphore, mpsc, oneshot},
    task::JoinSet,
    time::timeout,
};

/// A message starts with its number, a little-endian `u32`.
const NUMBER: usize = 4;
/// The longest message in either direction.
pub const MAX_CARRIED: usize = NUMBER + MAX_REPLY;

/// Pass each request to the desktop, and its reply back to the client. A
/// reply carries the number of its request. Dropping this stops sharing.
///
/// # Errors
/// Reports a missing endpoint and a reply without a number. It ends without an
/// error once the desktop drops its side.
pub async fn relay(
    requests: mpsc::Sender<Vec<u8>>,
    mut replies: mpsc::Receiver<Vec<u8>>,
) -> io::Result<()> {
    let mut listener = local::Listener::bind()?;
    let slots = Arc::new(Semaphore::new(8));
    let mut waiting: HashMap<u32, oneshot::Sender<Vec<u8>>> = HashMap::new();
    let mut clients = JoinSet::new();
    let mut number = 0u32;
    loop {
        tokio::select! {
            reply = replies.recv() => {
                let Some(reply) = reply else { return Ok(()) };
                let (number, reply) = reply
                    .split_first_chunk::<NUMBER>()
                    .ok_or(io::ErrorKind::InvalidData)?;
                // A client that left no longer waits.
                if let Some(client) = waiting.remove(&u32::from_le_bytes(*number)) {
                    let _ = client.send(reply.to_vec());
                }
            }
            Some(_) = clients.join_next() => waiting.retain(|_, client| !client.is_closed()),
            stream = listener.accept() => {
                let Ok(mut stream) = stream else {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    continue;
                };
                let Ok(permit) = Arc::clone(&slots).try_acquire_owned() else {
                    let full = failure(busy());
                    let write = stream.write_all(&full);
                    let _ = timeout(Duration::from_millis(10), write).await;
                    continue;
                };
                number = number.wrapping_add(1);
                let (answer, reply) = oneshot::channel();
                waiting.insert(number, answer);
                let requests = requests.clone();
                clients.spawn(async move {
                    let _permit = permit;
                    let exchange = async {
                        let line = match read_line(&mut stream, MAX_REQUEST).await {
                            Ok(line) => line,
                            Err(e) => {
                                let _ = stream.write_all(&failure(e)).await;
                                return;
                            }
                        };
                        let message = [&number.to_le_bytes(), line.as_slice()].concat();
                        if requests.send(message).await.is_err() {
                            return;
                        }
                        let mut extra = [0; 1];
                        tokio::select! {
                            _ = stream.read(&mut extra) => {}
                            Ok(reply) = reply => {
                                let _ = stream.write_all(&reply).await;
                            }
                        }
                    };
                    let _ = timeout(TIMEOUT, exchange).await;
                });
            }
        }
    }
}

fn failure(error: Error) -> Vec<u8> {
    let reply = Reply {
        protocol: VERSION.into(),
        ok: false,
        result: None,
        error: Some(error),
    };
    let mut line = serde_json::to_vec(&reply).expect("an error is plain text");
    line.push(b'\n');
    line
}

#[cfg(test)]
mod tests {
    use crate::{Client, Code, Kind, Listing, Output, Server, View, snapshot};
    use std::sync::Arc;
    use tokio::sync::{Notify, mpsc};

    #[tokio::test]
    async fn a_desktop_elsewhere_answers_through_its_relay() {
        let _alone = crate::LISTENING.lock().await;
        let woken = Arc::new(Notify::new());
        let wake = Arc::clone(&woken);
        let (mut server, mut carrier) = Server::carried(move || wake.notify_one());
        let view = snapshot::ViewId::default();
        server.sync_views([view]);
        let share_id = server.share_id(view).unwrap();

        let (requests, mut inbox) = mpsc::channel::<Vec<u8>>(8);
        let (outbox, replies) = mpsc::channel(8);
        let relay = tokio::spawn(super::relay(requests, replies));
        let answers = carrier.clone();
        tokio::spawn(async move {
            while let Some(message) = inbox.recv().await {
                let (number, line) = message.split_at(4);
                let Some(reply) = answers.answer(line).await else {
                    continue;
                };
                let _ = outbox.send([number, &reply].concat()).await;
            }
        });

        // The relay listens from its first turn on.
        tokio::task::yield_now().await;
        let list = async { Client.list().await.unwrap() };
        let desk = async {
            loop {
                woken.notified().await;
                while let Some(request) = server.next_request() {
                    let views = vec![View {
                        target: None,
                        owner: None,
                        session: None,
                        share_id,
                        workspace: Some("x".repeat(100_000)),
                        source: Kind::Live,
                        page: snapshot::Page::Charts,
                        selected: true,
                    }];
                    let partial = false;
                    request.respond(async move { Ok(Output::List(Listing { views, partial })) });
                }
            }
        };
        let listing = tokio::select! {
            listing = list => listing,
            () = desk => unreachable!("the desk never stops"),
        };
        assert!(listing.views.iter().any(|v| v.share_id == share_id));

        // Nothing leaves once sharing is off, and the relay ends with its desktop.
        drop(server);
        carrier.ended().await;
        let request = br#"{"protocol":"verlet.inspect.v1","op":"list"}"#;
        assert_eq!(carrier.answer(request).await, None);
        relay.abort();
        assert!(relay.await.unwrap_err().is_cancelled());
        assert_eq!(
            Client.snapshot(share_id, None).await.unwrap_err().code,
            Code::ShareUnavailable
        );
    }
}
