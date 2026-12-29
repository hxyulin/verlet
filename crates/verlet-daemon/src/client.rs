//! The local socket of a [`Client`]. One background thread owns it.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::thread;
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncWrite};
use verlet_client::Link;
use verlet_inspect::endpoint;

use crate::{BUILD, Client, Endpoint, Error, frame};

const HELLO_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a new daemon gets to start listening.
const START_TIMEOUT: Duration = Duration::from_secs(5);

fn unavailable(reason: impl ToString) -> Error {
    Error::new("daemon_unavailable", reason.to_string())
}

/// Connect to a running daemon. Returns `None` if nothing listens.
///
/// # Errors
/// Reports a daemon that speaks another protocol version, by its build,
/// and any failure of the local endpoint checks.
pub fn connect(endpoint: &Endpoint) -> Result<Option<Client>, Error> {
    let name = endpoint.name().to_owned();
    start(move || async move { endpoint::connect(&name).await })
}

/// Connect, calling `launch` once to start a daemon if none listens.
///
/// # Errors
/// As [`connect`], and `daemon_unavailable` if the launch fails or the new
/// daemon does not listen in time.
pub fn connect_or_start(
    endpoint: &Endpoint,
    launch: impl FnOnce() -> io::Result<()>,
) -> Result<Client, Error> {
    if let Some(client) = connect(endpoint)? {
        return Ok(client);
    }
    launch().map_err(|e| unavailable(format!("could not start the daemon: {e}")))?;
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        if let Some(client) = connect(endpoint)? {
            return Ok(client);
        }
        if Instant::now() >= deadline {
            return Err(unavailable("the daemon did not start listening"));
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// Speak the protocol over an established stream, such as an in-memory pipe.
///
/// # Errors
/// Reports a closed stream and a daemon that speaks another protocol version.
pub fn connect_over<S>(stream: S) -> Result<Client, Error>
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    start(move || async move { Ok(stream) })?.ok_or_else(Error::lost)
}

fn start<S, F, Fut>(connect: F) -> Result<Option<Client>, Error>
where
    S: AsyncRead + AsyncWrite + Send + 'static,
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = io::Result<S>>,
{
    let (ready, started) = std::sync::mpsc::sync_channel(1);
    thread::Builder::new()
        .name("verlet-daemon-client".into())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(e) => {
                    let _ = ready.send(Err(e));
                    return;
                }
            };
            runtime.block_on(async move {
                let (stream, welcome) = match shake(connect).await {
                    Ok(connected) => connected,
                    Err(e) => {
                        let _ = ready.send(Err(e));
                        return;
                    }
                };
                match verlet_client::connect(&welcome) {
                    Ok((client, link)) => {
                        let _ = ready.send(Ok(Ok(client)));
                        drive(stream, link).await;
                    }
                    Err(e) => {
                        let _ = ready.send(Ok(Err(e)));
                    }
                }
            });
        })
        .map_err(unavailable)?;
    match started.recv() {
        Ok(Ok(client)) => client.map(Some),
        Ok(Err(e)) => {
            use io::ErrorKind as K;
            match e.kind() {
                K::NotFound
                | K::ConnectionRefused
                | K::ConnectionReset
                | K::BrokenPipe
                | K::UnexpectedEof => Ok(None),
                _ => Err(unavailable(e)),
            }
        }
        Err(_) => Err(Error::lost()),
    }
}

async fn shake<S, Fut>(connect: impl FnOnce() -> Fut) -> io::Result<(Pin<Box<S>>, Vec<u8>)>
where
    S: AsyncRead + AsyncWrite,
    Fut: Future<Output = io::Result<S>>,
{
    let mut stream = Box::pin(connect().await?);
    let welcome = tokio::time::timeout(HELLO_TIMEOUT, async {
        let hello = verlet_client::hello(BUILD);
        frame::write_bytes(&mut stream, &hello, frame::MAX_REQUEST).await?;
        frame::read_bytes(&mut stream, 1024).await
    })
    .await
    .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
    // A daemon that is exiting closes without an answer.
    let welcome = welcome.ok_or(io::ErrorKind::UnexpectedEof)?;
    Ok((stream, welcome))
}

/// Moves messages until either side closes. Dropping the link then fails the
/// waiting calls and ends the watches.
async fn drive(stream: impl AsyncRead + AsyncWrite, link: Link) {
    let Link {
        incoming,
        mut outgoing,
    } = link;
    let (mut reader, mut writer) = tokio::io::split(stream);
    let reads = async {
        while let Ok(Some(message)) = frame::read_bytes(&mut reader, frame::MAX_MESSAGE).await {
            if incoming.receive(&message).is_err() {
                break;
            }
        }
    };
    let writes = async {
        while let Some(request) = outgoing.next().await {
            let sent = frame::write_bytes(&mut writer, &request, frame::MAX_REQUEST).await;
            if sent.is_err() {
                break;
            }
        }
    };
    tokio::select! {
        () = incoming.disconnected() => {}
        () = reads => {}
        () = writes => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Limits, Server, Stop, Uuid};

    #[tokio::test]
    async fn a_close_during_hello_starts_a_new_instance() {
        let endpoint = Endpoint::named(format!("test-{}", Uuid::new_v4()));
        let mut old = endpoint::Endpoint::bind(endpoint.name()).unwrap();
        let server = Server::new(Limits::default());
        let instance = server.instance();
        let stop = Stop::default();
        let shutdown = stop.clone();
        let starter = tokio::task::spawn_blocking(move || {
            let mut worker = None;
            let client = connect_or_start(&endpoint, || {
                let address = endpoint.clone();
                worker = Some(thread::spawn(move || server.run(&address, &shutdown)));
                Ok(())
            })
            .unwrap();
            (client, worker.unwrap())
        });
        let mut peer = old.accept().await.unwrap();
        drop(old);
        assert!(frame::read_bytes(&mut peer, 1024).await.unwrap().is_some());
        drop(peer);
        let (client, worker) = starter.await.unwrap();
        assert_eq!(client.instance(), instance);
        stop.request();
        worker.join().unwrap().unwrap();
    }
}
