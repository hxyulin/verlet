//! `verlet serve`: a loopback HTTP and WebSocket gateway to one daemon session.
//!
//! The gateway listens on `127.0.0.1` only. Each paired browser gets its own
//! daemon connection, limited to reads of the served session. The gateway
//! keeps connection state and bounded queues. The daemon schedules the watches.

mod filter;
mod http;
mod socket;

use std::io::{self, Write};
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use serde_json::json;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc, watch};
use tokio::time::timeout;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::Role;
use verlet_core::probe::Health;
use verlet_daemon::{Access, Attach, Client, Endpoint, Session, SessionId, relay};

use super::{CliError, service};
use crate::serve_assets::Assets;
use http::{Origin, Route};

/// Connections served at once, page loads included. Further ones wait in
/// the listen queue.
const MAX_CONNECTIONS: u32 = 32;
/// How long a client has to send its request head.
const HEAD_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a client has to take one response.
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);
/// How often the gateway asks whether the session still runs.
const STATUS_INTERVAL: Duration = Duration::from_secs(1);

/// Serve a read-only live view of one session to browsers on this machine.
#[derive(Debug, clap::Args)]
pub(super) struct Serve {
    /// Serve this session of the shared service instead of attaching a target
    #[arg(long, value_name = "ID")]
    pub(super) session: Option<SessionId>,
    /// Port on 127.0.0.1. Use 0 for one the OS picks
    #[arg(long, value_name = "N", default_value_t = 8740)]
    port: u16,
    /// Also accept this exact browser origin, for a proxy or tunnel you trust. Repeat for more
    #[arg(long, value_name = "URL", value_parser = Origin::parse)]
    origin: Vec<Origin>,
    /// Load the viewer from this bundle directory instead of the built-in one
    #[arg(long, value_name = "DIR")]
    assets: Option<PathBuf>,
    /// Print one JSON object with the session, port and paired link. Treat it as a secret
    #[arg(long)]
    json: bool,
}

impl Serve {
    /// Serve `--session`, or attach `target` and serve it until this command exits.
    pub(super) fn run(&self, target: Option<Attach>, out: &mut impl Write) -> Result<(), CliError> {
        // A missing viewer or a taken port fails before any target is touched.
        let assets = Assets::load(self.assets.as_deref())?;
        let listener =
            std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, self.port)).map_err(|e| {
                let port = self.port;
                let reason =
                    format!("cannot listen on 127.0.0.1:{port}: {e}. Choose another --port");
                io::Error::new(e.kind(), reason)
            })?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;

        let endpoint = Endpoint::from_env();
        let session = match (self.session, target) {
            (Some(id), None) => service::open(id)?,
            (None, Some(target)) => {
                let client = Client::connect_or_start(&endpoint, || {
                    verlet_daemon::launch_current("daemon")
                })?;
                // Browsers open the session from their own connections, so it
                // has user access. Without keep it ends with this connection,
                // which the session handle holds open.
                let attached = client.attach(target, Access::User, false)?;
                client.open(attached.id)?
            }
            _ => {
                return Err(CliError::Arguments(
                    "serve needs --session <id>, or the target options of verlet attach",
                ));
            }
        };
        let id = session.id();

        // During the blocking calls above, Ctrl-C is left to the OS.
        let stop = Arc::new(Notify::new());
        let signal = Arc::clone(&stop);
        ctrlc::set_handler(move || signal.notify_one()).map_err(io::Error::other)?;

        let code = socket::Code::new()?;
        // One link for 127.0.0.1 and one for each explicit origin.
        let mut origins = vec![Origin::loopback("127.0.0.1", port)];
        let localhost = Origin::loopback("localhost", port);
        for origin in &self.origin {
            if !origins.contains(origin) && *origin != localhost {
                origins.push(origin.clone());
            }
        }
        let links: Vec<_> = origins
            .iter()
            .map(|origin| format!("{}/#{}", origin.as_str(), code.as_str()))
            .collect();
        origins.push(localhost);
        if self.json {
            let row = json!({
                "session": id.to_string(), "target": session.target().id.as_str(),
                "port": port, "url": links[0], "urls": links,
            });
            writeln!(out, "{row}")?;
        } else {
            let target = &session.target().id;
            writeln!(out, "Serving {target} read-only (session {id})")?;
            for link in &links {
                writeln!(out, "  {link}")?;
            }
            writeln!(
                out,
                "The link works until this command exits. Press Ctrl-C to stop."
            )?;
        }
        out.flush()?;

        let gateway = Arc::new(Gateway {
            assets,
            origins,
            endpoint,
            rules: socket::Rules {
                code,
                session: id,
                viewers: Arc::new(Semaphore::new(socket::MAX_VIEWERS)),
                stall: socket::STALL,
            },
        });
        runtime.block_on(gateway.run(listener, session, &stop))
    }
}

struct Gateway {
    assets: Assets,
    /// Every origin a page may have, with the host of its requests.
    origins: Vec<Origin>,
    endpoint: Endpoint,
    rules: socket::Rules,
}

impl Gateway {
    /// Accept connections until an interrupt or the end of the session.
    async fn run(
        self: Arc<Self>,
        listener: std::net::TcpListener,
        session: Session,
        stop: &Notify,
    ) -> Result<(), CliError> {
        let listener = TcpListener::from_std(listener)?;
        let connections = Arc::new(Semaphore::new(MAX_CONNECTIONS as usize));
        let (shutdown, _) = watch::channel(false);
        let (ended, mut end) = mpsc::channel(1);
        // The session handle stays open on this thread until the process exits.
        thread::Builder::new()
            .name("verlet-serve-status".into())
            .spawn(move || follow(&session, &ended))?;

        let result = loop {
            tokio::select! {
                () = stop.notified() => break Ok(()),
                Some(reason) = end.recv() => break Err(reason),
                accepted = accept(&listener, &connections) => match accepted {
                    Ok((stream, permit)) => {
                        let gateway = Arc::clone(&self);
                        let shutdown = shutdown.subscribe();
                        tokio::spawn(gateway.connection(stream, permit, shutdown));
                    }
                    // Out of descriptors, or a peer that reset before the accept.
                    Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                },
            }
        };
        drop(listener);
        shutdown.send_replace(true);
        // Let each socket send its close frame.
        let _ = timeout(socket::CLOSING, connections.acquire_many(MAX_CONNECTIONS)).await;
        result
    }

    async fn connection(
        self: Arc<Self>,
        mut stream: TcpStream,
        _permit: OwnedSemaphorePermit,
        shutdown: watch::Receiver<bool>,
    ) {
        let route = match timeout(HEAD_TIMEOUT, http::Head::read(&mut stream)).await {
            Ok(Ok(head)) => http::route(&head, &self.origins).map(|route| (route, head.rest)),
            Ok(Err(refusal)) => Err(refusal),
            Err(_) => return,
        };
        let accept = match route {
            Ok((Route::Socket(accept), rest)) => Some((accept, rest)),
            Ok((Route::Page(page), _)) => {
                let _ = timeout(RESPONSE_TIMEOUT, page.send(&mut stream, &self.assets)).await;
                None
            }
            Err(refusal) => {
                let _ = timeout(RESPONSE_TIMEOUT, http::refuse(&mut stream, refusal)).await;
                None
            }
        };
        let Some((accept, rest)) = accept else {
            let _ = stream.shutdown().await;
            return;
        };
        if http::switch(&mut stream, &accept).await.is_err() {
            return;
        }
        let _ = stream.set_nodelay(true);
        let config = Some(socket::config());
        let socket = WebSocketStream::from_partially_read(stream, rest, Role::Server, config).await;
        let connect = || relay::connect(&self.endpoint);
        socket::run(socket, &self.rules, connect, shutdown).await;
    }
}

/// Take a connection slot first, so a flood waits in the kernel.
async fn accept(
    listener: &TcpListener,
    connections: &Arc<Semaphore>,
) -> io::Result<(TcpStream, OwnedSemaphorePermit)> {
    let permit = Arc::clone(connections)
        .acquire_owned()
        .await
        .map_err(io::Error::other)?;
    let (stream, _) = listener.accept().await?;
    Ok((stream, permit))
}

/// Ask for the cached status once a second. Report why the session ended.
fn follow(session: &Session, ended: &mpsc::Sender<CliError>) {
    loop {
        thread::sleep(STATUS_INTERVAL);
        let reason = match session.status() {
            // A lost device keeps its last firmware evidence and reports this health.
            // Any other health is a failed identity check that may recover.
            Ok(status) => status
                .firmware
                .is_some_and(|firmware| firmware.health == Health::Disconnected)
                .then(|| {
                    let lost = verlet_core::SourceError::Disconnected;
                    CliError::from(verlet_core::Error::Source(lost))
                }),
            Err(error) if error.code() == "busy" => None,
            Err(error) => Some(error.into()),
        };
        if let Some(reason) = reason {
            let _ = ended.blocking_send(reason);
            return;
        }
        if ended.is_closed() {
            return;
        }
    }
}
