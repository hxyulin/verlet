//! A server and its clients over in-memory pipes and the real local endpoint.
//! No test opens a physical probe.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use prost::Message;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::sync::mpsc;
use verlet_client::MAX_REQUESTS;
use verlet_core::probe::{AttachMode, MemorySignal, SwdSpeed};
use verlet_core::{
    CapabilityId, GapReason, MemoryRead, MemoryType, MockSignal, MockTarget, Receive, Unit, Value,
    WatchEvent, WatchOptions,
};
use verlet_daemon::pb;
use verlet_daemon::{
    Access, Attach, BUILD, CheckedWrite, Client, Endpoint, Limits, PROTOCOL, Server, SessionId,
    Stop, Swd, Token, serve,
};

#[path = "daemon/board.rs"]
mod board;

const WAIT: Duration = Duration::from_secs(5);

/// A server on its own thread, reached through in-memory pipes.
struct Host {
    server: Server,
    streams: Option<mpsc::UnboundedSender<DuplexStream>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Host {
    fn new(limits: Limits) -> Self {
        let server = Server::new(limits);
        let (streams, mut incoming) = mpsc::unbounded_channel::<DuplexStream>();
        let accepting = server.clone();
        let thread = thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                while let Some(stream) = incoming.recv().await {
                    accepting.accept(stream);
                }
            });
            accepting.shutdown();
        });
        Self {
            server,
            streams: Some(streams),
            thread: Some(thread),
        }
    }

    fn pipe(&self, buffer: usize) -> DuplexStream {
        let (near, far) = tokio::io::duplex(buffer);
        self.streams.as_ref().unwrap().send(far).unwrap();
        near
    }

    fn client(&self) -> Client {
        verlet_daemon::connect_over(self.pipe(64 * 1024)).unwrap()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        drop(self.streams.take());
        self.thread.take().unwrap().join().unwrap();
    }
}

fn id(text: &str) -> CapabilityId {
    text.parse().unwrap()
}

/// A mock whose only signal reports the sample time and counts its calls.
fn counting(calls: &Arc<AtomicUsize>) -> MockTarget {
    let calls = Arc::clone(calls);
    let mut target = MockTarget::new("bench".parse().unwrap());
    target
        .add_signal(MockSignal::u64(id("ticks"), Unit::Count, move |us| {
            calls.fetch_add(1, Ordering::Relaxed);
            us
        }))
        .unwrap();
    target
}

fn sample(watch: &mut verlet_daemon::Watch) -> (u64, u64) {
    match watch.recv_timeout(WAIT).unwrap() {
        Receive::Event(WatchEvent::Sample(s)) => (s.sequence, s.time_us),
        other => panic!("expected a sample, got {other:?}"),
    }
}

fn code<T>(result: Result<T, verlet_daemon::Error>) -> String {
    match result {
        Ok(_) => panic!("expected a failure"),
        Err(error) => error.code().to_owned(),
    }
}

#[test]
fn repeated_opens_and_immediate_drops_return_both_quotas() {
    let host = Host::new(Limits::default());
    let (id, _) = host
        .server
        .attach_mock(counting(&Arc::default()), Access::User)
        .unwrap();
    let client = host.client();
    let ticks = "ticks".parse().unwrap();
    // A failed start must also return its slot.
    {
        let session = client.open(id).unwrap();
        let missing = "missing".parse().unwrap();
        for _ in 0..65 {
            assert_eq!(
                code(session.watch_with(&missing, &[], WatchOptions::new(10))),
                "unknown_capability"
            );
        }
    }
    for _ in 0..130 {
        let session = client.open(id).unwrap();
        let watch = session
            .watch_with(&ticks, &[], WatchOptions::new(10))
            .unwrap();
        drop(session);
        drop(watch);
    }
    assert!(client.open(id).unwrap().read(&ticks).is_ok());
}

#[test]
fn unknown_request_names_the_build_and_keeps_the_connection_usable() {
    let host = Host::new(Limits::default());
    let mut stream = host.pipe(1024);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let welcome = greet(&mut stream, PROTOCOL).await;
        send(&mut stream, &pb::Request { id: 5, body: None }).await;
        let message: pb::Message = receive(&mut stream).await.unwrap();
        let Some(pb::message::Body::Reply(reply)) = message.body else {
            panic!("expected reply")
        };
        assert_eq!(reply.id, 5);
        let Some(pb::reply::Body::Error(error)) = reply.body else {
            panic!("expected failure")
        };
        assert_eq!(error.code, "unsupported_request");
        assert!(error.message.contains(&welcome.build));
        assert!(matches!(
            ask(&mut stream, 6, pb::request::Body::Sessions(pb::Sessions {})).await,
            pb::reply::Body::Sessions(_)
        ));
    });
}

#[test]
fn two_clients_at_one_rate_share_one_source_subscription() {
    let calls = Arc::new(AtomicUsize::new(0));
    let host = Host::new(Limits::default());
    let (session, _) = host
        .server
        .attach_mock(counting(&calls), Access::User)
        .unwrap();
    let (first, second) = (host.client(), host.client());
    assert_ne!(first.sessions().unwrap(), vec![]);
    let options = || WatchOptions::new(100);
    let mut a = first
        .open(session)
        .unwrap()
        .watch_with(&id("ticks"), &[], options())
        .unwrap();
    let mut b = second
        .open(session)
        .unwrap()
        .watch_with(&id("ticks"), &[], options())
        .unwrap();
    assert_eq!(a.rate_hz(), 100);
    assert_eq!(a.binding().id.as_str(), "mock");
    assert_eq!(a.capability().id, id("ticks"));

    let mut seen = [Vec::new(), Vec::new()];
    for _ in 0..40 {
        seen[0].push(sample(&mut a).1);
        seen[1].push(sample(&mut b).1);
    }
    // Both readers sit on one 100 Hz grid.
    for times in &seen {
        assert!(times.windows(2).all(|w| w[1] == w[0] + 10_000), "{times:?}");
    }
    assert!(seen[0].contains(&seen[1][0]));
    // One sample per slot serves both. Two subscriptions would call twice.
    let slots = (seen[0][39].max(seen[1][39]) / 10_000 + 1) as usize;
    let observed = calls.load(Ordering::Relaxed);
    assert!(
        observed >= 40 && observed <= slots + 16,
        "{observed} calls for {slots} slots"
    );
    assert!(observed < 2 * 40);
}

#[test]
fn dropping_one_client_leaves_the_other_running_without_a_gap() {
    let calls = Arc::new(AtomicUsize::new(0));
    let host = Host::new(Limits::default());
    let (session, _) = host
        .server
        .attach_mock(counting(&calls), Access::User)
        .unwrap();
    let (stays, leaves) = (host.client(), host.client());
    let open = |client: &Client| {
        client
            .open(session)
            .unwrap()
            .watch_with(&id("ticks"), &[], WatchOptions::new(200))
            .unwrap()
    };
    let mut kept = open(&stays);
    let mut lost = open(&leaves);
    for n in 0..10 {
        assert_eq!(sample(&mut kept).0, n);
        sample(&mut lost);
    }
    // The whole connection goes, as when its process is killed.
    drop(lost);
    drop(leaves);
    for n in 10..80 {
        assert_eq!(sample(&mut kept).0, n);
    }
}

async fn send(stream: &mut DuplexStream, message: &impl Message) {
    let bytes = message.encode_to_vec();
    stream
        .write_all(&(bytes.len() as u32).to_le_bytes())
        .await
        .unwrap();
    stream.write_all(&bytes).await.unwrap();
}

async fn receive<M: Message + Default>(stream: &mut DuplexStream) -> Option<M> {
    let mut length = [0; 4];
    stream.read_exact(&mut length).await.ok()?;
    let mut bytes = vec![0; u32::from_le_bytes(length) as usize];
    stream.read_exact(&mut bytes).await.ok()?;
    Some(M::decode(bytes.as_slice()).unwrap())
}

async fn greet(stream: &mut DuplexStream, protocol: &str) -> pb::Welcome {
    let hello = pb::Hello {
        protocol: protocol.into(),
        build: "test".into(),
    };
    send(stream, &hello).await;
    receive(stream).await.unwrap()
}

async fn ask(stream: &mut DuplexStream, id: u64, body: pb::request::Body) -> pb::reply::Body {
    send(
        stream,
        &pb::Request {
            id,
            body: Some(body),
        },
    )
    .await;
    loop {
        let message: pb::Message = receive(stream).await.unwrap();
        if let Some(pb::message::Body::Reply(reply)) = message.body {
            assert_eq!(reply.id, id);
            return reply.body.unwrap();
        }
    }
}

#[test]
fn a_reply_frees_its_request_slot_before_the_client_sees_it() {
    let host = Host::new(Limits::default());
    let mut stream = host.pipe(64 * 1024);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        greet(&mut stream, PROTOCOL).await;
        let request = |id| pb::Request {
            id,
            body: Some(pb::request::Body::Sessions(pb::Sessions {})),
        };
        for id in 0..MAX_REQUESTS as u64 {
            send(&mut stream, &request(id)).await;
        }
        // Every reply is followed at once by the request that takes its place.
        for id in 0..5_000 {
            let message: pb::Message = receive(&mut stream).await.unwrap();
            let Some(pb::message::Body::Reply(reply)) = message.body else {
                panic!("expected reply")
            };
            assert!(
                matches!(reply.body, Some(pb::reply::Body::Sessions(_))),
                "after {id} replies: {:?}",
                reply.body
            );
            send(&mut stream, &request(MAX_REQUESTS as u64 + id)).await;
        }
    });
}

#[test]
fn more_concurrent_calls_than_the_limit_wait_their_turn() {
    let host = Host::new(Limits::default());
    let (session, _) = host
        .server
        .attach_mock(counting(&Arc::default()), Access::User)
        .unwrap();
    let client = host.client();
    thread::scope(|scope| {
        for _ in 0..4 * MAX_REQUESTS {
            scope.spawn(|| {
                for _ in 0..50 {
                    let session = client.open(session).unwrap();
                    session.read(&id("ticks")).unwrap();
                }
            });
        }
    });
}

#[test]
fn a_stalled_client_gets_its_own_buffer_overrun_gap() {
    let calls = Arc::new(AtomicUsize::new(0));
    let host = Host::new(Limits {
        stream_queue: 2,
        ..Limits::default()
    });
    let (session, _) = host
        .server
        .attach_mock(counting(&calls), Access::User)
        .unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    // A client that speaks the protocol by hand, so it can stop reading.
    let mut stalled = host.pipe(256);
    let watch = runtime.block_on(async {
        assert_eq!(greet(&mut stalled, PROTOCOL).await.protocol, PROTOCOL);
        let open = pb::Open {
            session: Some(pb::SessionRef {
                instance: session.instance.to_string(),
                number: session.number,
            }),
            token: vec![],
        };
        let pb::reply::Body::Opened(opened) =
            ask(&mut stalled, 1, pb::request::Body::Open(open)).await
        else {
            panic!("open failed")
        };
        let watch = pb::Watch {
            handle: opened.handle,
            capability: "ticks".into(),
            selection: vec![],
            rate_hz: 1000,
            binding: None,
            clock: None,
        };
        let pb::reply::Body::Watching(watching) =
            ask(&mut stalled, 2, pb::request::Body::Watch(watch)).await
        else {
            panic!("watch failed")
        };
        watching.watch
    });

    // The healthy reader shares the subscription and never sees the stall.
    let healthy = host.client();
    let mut reader = healthy
        .open(session)
        .unwrap()
        .watch_with(&id("ticks"), &[], WatchOptions::new(1000))
        .unwrap();
    for n in 0..600 {
        assert_eq!(sample(&mut reader).0, n);
    }

    let gap = runtime.block_on(async {
        let search = async {
            let mut next = 0;
            loop {
                let message: pb::Message = receive(&mut stalled).await.unwrap();
                let Some(pb::message::Body::Events(events)) = message.body else {
                    continue;
                };
                assert_eq!(events.watch, watch);
                for frame in events.frames {
                    assert_eq!(frame.sequence, next, "sequences count every slot");
                    match frame.body.unwrap() {
                        verlet_recording::wire::Body::Gap(gap) => return gap,
                        _ => next += 1,
                    }
                }
            }
        };
        tokio::time::timeout(WAIT, search).await.unwrap()
    });
    assert_eq!(gap.code, "buffer_overrun");
    assert!(gap.count > 0);
    for n in 600..700 {
        assert_eq!(sample(&mut reader).0, n);
    }
}

#[test]
fn a_reader_that_stops_taking_events_cannot_delay_a_reply() {
    let calls = Arc::new(AtomicUsize::new(0));
    let host = Host::new(Limits::default());
    let (session, _) = host
        .server
        .attach_mock(counting(&calls), Access::User)
        .unwrap();
    let client = host.client();
    let opened = client.open(session).unwrap();
    let mut idle = opened
        .watch_with(&id("ticks"), &[], WatchOptions::new(1000))
        .unwrap();
    // Fill past the watch limit without draining it. Windows can take a full
    // timer tick per mock sample, so check progress in batches.
    for target in (100..=1500).step_by(100) {
        let deadline = Instant::now() + WAIT;
        while calls.load(Ordering::Relaxed) < target {
            assert!(
                Instant::now() < deadline,
                "mock stalled before sample {target}"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }
    assert_eq!(client.sessions().unwrap().len(), 1);
    assert_eq!(
        opened.read(&id("ticks")).unwrap().reading().capability.id,
        id("ticks")
    );

    let mut next = 0;
    let lost = loop {
        match idle.recv_timeout(WAIT).unwrap() {
            Receive::Event(WatchEvent::Sample(s)) => {
                assert_eq!(s.sequence, next);
                next += 1;
            }
            Receive::Event(WatchEvent::Gap {
                sequence,
                count,
                reason,
                ..
            }) => {
                assert_eq!(sequence, next);
                assert_eq!(reason, GapReason::BufferOverrun);
                break count;
            }
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(sample(&mut idle).0, next + lost);
}

#[test]
fn losing_the_administrator_detaches_the_session_unless_it_is_kept() {
    let host = Host::new(Limits::default());
    let reader = host.client();

    let admin = host.client();
    let private = admin.attach(Attach::Demo, Access::Private, false).unwrap();
    assert_eq!(private.target.id.as_str(), "sim-1");
    let session = reader.open_with(private.id, private.token).unwrap();
    let mut watch = session
        .watch_with(&id("sim.counter"), &[], WatchOptions::new(100))
        .unwrap();
    sample(&mut watch);
    drop(admin);
    let end = loop {
        match watch.recv_timeout(WAIT) {
            Ok(Receive::Event(_)) => {}
            other => break other,
        }
    };
    assert_eq!(code(end), "disconnected");
    assert_eq!(watch.recv_timeout(WAIT).unwrap(), Receive::Closed);
    assert_eq!(code(session.read(&id("sim.counter"))), "disconnected");
    let gone = Instant::now();
    while !reader.sessions().unwrap().is_empty() {
        assert!(gone.elapsed() < WAIT, "the session was not retired");
        thread::yield_now();
    }
    assert_eq!(
        code(reader.open_with(private.id, private.token)),
        "unknown_session"
    );

    let admin = host.client();
    let kept = admin.attach(Attach::Demo, Access::User, true).unwrap();
    drop(admin);
    thread::sleep(Duration::from_millis(100));
    let listed = reader.sessions().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(
        (listed[0].id, listed[0].access, listed[0].keep),
        (kept.id, Access::User, true)
    );
    let session = reader.open(kept.id).unwrap();
    assert!(matches!(
        session.read(&id("sim.counter")).unwrap().reading().value,
        Value::U64(_)
    ));
    // Any client may close a kept user session once its administrator has gone.
    reader.detach(kept.id).unwrap();
    assert_eq!(code(reader.open(kept.id)), "unknown_session");
    assert_eq!(code(reader.detach(kept.id)), "unknown_session");
}

#[test]
fn a_private_session_is_hidden_and_needs_its_token() {
    let host = Host::new(Limits::default());
    let (owner, other) = (host.client(), host.client());
    assert_eq!(
        code(owner.attach(Attach::Demo, Access::Private, true)),
        "invalid_request"
    );
    let private = owner.attach(Attach::Demo, Access::Private, false).unwrap();
    assert_eq!(owner.sessions().unwrap().len(), 1);
    owner.open(private.id).unwrap();

    assert_eq!(other.sessions().unwrap(), vec![]);
    assert_eq!(code(other.open(private.id)), "unknown_session");
    assert_eq!(code(other.detach(private.id)), "unknown_session");
    let mut wrong = private.token.to_bytes();
    wrong[0] ^= 1;
    assert_eq!(
        code(other.open_with(private.id, Token::from_bytes(wrong))),
        "unknown_session"
    );
    assert_eq!(other.sessions().unwrap(), vec![]);

    let session = other.open_with(private.id, private.token).unwrap();
    assert_eq!(session.id(), private.id);
    assert!(
        session
            .discovery()
            .any(|(cap, _)| cap.id == id("sim.speed"))
    );
    let listed = other.sessions().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].access, Access::Private);
    let shared = owner.attach(Attach::Demo, Access::User, false).unwrap();
    assert_eq!(other.sessions().unwrap().len(), 2);
    assert_eq!(code(other.detach(shared.id)), "permission_denied");
    owner.detach(shared.id).unwrap();
    // The token carries the right to close the session too.
    other.detach(private.id).unwrap();
    assert_eq!(code(owner.open(private.id)), "unknown_session");
    assert_eq!(
        code(other.open_with(private.id, private.token)),
        "unknown_session"
    );
}

#[test]
fn an_id_from_an_earlier_daemon_instance_is_unknown() {
    let earlier = Host::new(Limits::default());
    let stale = earlier
        .client()
        .attach(Attach::Demo, Access::User, true)
        .unwrap()
        .id;
    let later = Host::new(Limits::default());
    let client = later.client();
    // The later instance has an attachment with the same number.
    let current = client.attach(Attach::Demo, Access::User, true).unwrap().id;
    assert_eq!(current.number, stale.number);
    assert_ne!(current.instance, stale.instance);
    assert_eq!(client.instance(), later.server.instance());
    let error = client.open(stale).unwrap_err();
    assert_eq!(error.code(), "unknown_session");
    assert!(error.to_string().contains(&stale.to_string()));
    assert_eq!(code(client.detach(stale)), "unknown_session");
    client.open(current).unwrap();
    let text = stale.to_string();
    assert_eq!(text.parse::<SessionId>().unwrap(), stale);
}

#[test]
fn both_sides_refuse_another_protocol_version_and_name_the_daemon() {
    let host = Host::new(Limits::default());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut old = host.pipe(1024);
    runtime.block_on(async {
        let welcome = greet(&mut old, "verlet.session.v0").await;
        assert_eq!(welcome.protocol, PROTOCOL);
        assert_eq!(welcome.build, BUILD);
        // The daemon answers, then closes without serving a request.
        assert!(receive::<pb::Message>(&mut old).await.is_none());
    });

    let (near, mut far) = tokio::io::duplex(1024);
    let newer = thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(async {
                let hello: pb::Hello = receive(&mut far).await.unwrap();
                assert_eq!(hello.protocol, PROTOCOL);
                let welcome = pb::Welcome {
                    protocol: "verlet.session.v9".into(),
                    build: "9.9.9".into(),
                    instance: String::new(),
                };
                send(&mut far, &welcome).await;
            });
    });
    let error = verlet_daemon::connect_over(near).unwrap_err();
    newer.join().unwrap();
    assert_eq!(error.code(), "version_mismatch");
    for part in ["9.9.9", "verlet.session.v9", PROTOCOL] {
        assert!(error.to_string().contains(part), "{error}");
    }
}

fn swd(probe: &str, chip: &str) -> Attach {
    Attach::Swd(Swd {
        target: "bench".parse().unwrap(),
        chip: chip.into(),
        probe: probe.parse().unwrap(),
        speed: SwdSpeed::Auto,
        mode: AttachMode::MemAp,
        signals: vec![
            MemorySignal {
                id: id("drive.speed"),
                read: MemoryRead::at(0x2400_0000, MemoryType::F32),
                unit: Some(Unit::RadiansPerSecond),
                max_rate_hz: Some(100),
            },
            MemorySignal {
                id: id("drive.flags"),
                read: MemoryRead::at(0x2400_0004, MemoryType::U16),
                unit: None,
                max_rate_hz: None,
            },
        ],
        can: Default::default(),
    })
}

#[test]
fn a_client_lists_devices_and_attaches_a_listed_probe() {
    let host = Host::new(Limits::default());
    host.server.use_fake_probes();
    let client = host.client();
    let probes = client.probes().unwrap();
    assert_eq!(probes.len(), 1);
    let target = swd(&probes[0].to_string(), "STM32H723VG");
    let attached = client.attach(target, Access::User, false).unwrap();
    // A probe in use stays listed, and listing leaves its session alone.
    assert_eq!(host.client().probes().unwrap(), probes);
    assert!(client.open(attached.id).is_ok());

    // This asks the operating system and opens no port.
    assert_eq!(
        client.serial_ports().unwrap(),
        verlet_core::link::serial::list().unwrap()
    );
}

#[test]
fn an_swd_attachment_sends_declarations_and_shares_one_probe() {
    let host = Host::new(Limits::default());
    host.server.use_fake_probes();
    let client = host.client();
    // The daemon validates the layout itself, before it opens a device.
    assert_eq!(
        code(client.attach(
            swd("1209:4853:daemon-swd", "NoSuchChip"),
            Access::Private,
            false
        )),
        "source_failed"
    );
    let attached = client
        .attach(
            swd("1209:4853:daemon-swd", "STM32H723VG"),
            Access::User,
            false,
        )
        .unwrap();
    assert_eq!(attached.target.id.as_str(), "bench");
    assert_eq!(attached.target.connection.transport.to_string(), "swd");
    assert_eq!(
        code(client.attach(
            swd("1209:4853:daemon-swd", "STM32H723VG"),
            Access::User,
            false
        )),
        "probe_busy"
    );

    let other = host.client();
    let session = other.open(attached.id).unwrap();
    let catalog: Vec<_> = session
        .discovery()
        .map(|(cap, bindings)| (cap.id.to_string(), bindings.len()))
        .collect();
    assert_eq!(
        catalog,
        [("drive.speed".to_owned(), 2), ("drive.flags".to_owned(), 1)]
    );
    let speed = session.read(&id("drive.speed")).unwrap();
    let reading = speed.reading();
    assert_eq!(reading.value, Value::F32(0.0));
    assert_eq!(reading.binding.id.as_str(), "swd");
    assert_eq!(reading.descriptor.unit, Some(Unit::RadiansPerSecond));
    let batch = session
        .read_many(&[id("drive.flags"), id("drive.speed")])
        .unwrap();
    assert_eq!(batch[0].reading().value, Value::U16(0));
    assert_eq!(batch[0].reading().time_us, batch[1].reading().time_us);
    assert_eq!(
        code(session.watch_with(&id("drive.flags"), &[], WatchOptions::new(10))),
        "unsupported_operation"
    );
    let mut watch = session
        .watch_with(&id("drive.speed"), &[], WatchOptions::new(100))
        .unwrap();
    assert_eq!(watch.clock_source().to_string(), "host");
    assert!(matches!(
        watch.recv_timeout(WAIT).unwrap(),
        Receive::Event(WatchEvent::Sample(s)) if s.value == Value::F32(0.0)
    ));
    client.detach(attached.id).unwrap();
    assert_eq!(code(session.read(&id("drive.speed"))), "disconnected");
}

#[path = "../../verlet-cli/tests/fixtures/rtt/mod.rs"]
mod rtt_image;

fn rtt_action(session: &verlet_daemon::Session) -> verlet_core::RttAccess {
    let map = session.capability_map().unwrap();
    assert_eq!(map.target, session.target());
    assert!(map.capabilities.eq(session.discovery()));
    let names: Vec<_> = map.actions.iter().map(|action| action.name()).collect();
    assert_eq!(names, ["read_rtt_up", "inspect_probe"]);
    match &map.actions[0] {
        verlet_core::SessionAction::ReadRttUp(rtt) => rtt.clone(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_session_map_follows_rtt_reads_and_never_moves_a_cursor() {
    use verlet_core::ActionReason::*;

    let host = Host::new(Limits::default());
    host.server.use_fake_probes_with_ram(rtt_image::words());
    let (owner, other) = (host.client(), host.client());
    // An RTT-only attachment: no declared signal, and still a console.
    let Attach::Swd(mut console) = swd("1209:4853:map-rtt", "STM32H723VG") else {
        unreachable!()
    };
    console.signals.clear();
    let attached = owner
        .attach_rtt(Attach::Swd(console), Access::Private, false, 0x2000_0000)
        .unwrap();
    let session = owner.open(attached.id).unwrap();
    assert_eq!(session.discovery().count(), 0);
    let fresh = rtt_action(&session);
    assert_eq!(fresh, verlet_core::RttAccess::unchecked());

    // A private session shows its map to the token holder alone.
    assert_eq!(code(other.open(attached.id)), "unknown_session");
    let guest = other.open_with(attached.id, attached.token).unwrap();
    assert_eq!(rtt_action(&guest), fresh);

    // Two channels exist. Reading channel 0 validates that one only.
    let first = session.read_rtt(0, 0).unwrap();
    assert_eq!((first.offset, first.bytes.len()), (0, 4));
    for handle in [&session, &guest] {
        let seen = rtt_action(handle);
        assert_eq!(seen.up_count(), Some(2));
        assert_eq!(seen.channel_reason(0), None);
        assert_eq!(seen.channel_reason(1), Some(ChannelUnchecked));
        assert_eq!(seen.channel_reason(2), Some(ChannelOutOfRange));
        assert_eq!(seen.reason(), Some(ChannelUnchecked));
    }
    // The second reader starts at its own cursor, and so validates channel 1.
    assert_eq!(guest.read_rtt(0, 0).unwrap(), first);
    assert_eq!(guest.read_rtt(1, 0).unwrap().bytes, b"ok\n");
    assert_eq!(code(guest.read_rtt(2, 0)), "sample_gap");
    let seen = rtt_action(&session);
    assert_eq!(seen.availability(), verlet_core::Availability::Available);
    assert_eq!(seen.channels().collect::<Vec<_>>(), [0, 1]);
    // Every look above left both readers at their tails.
    assert!(session.read_rtt(0, 4).unwrap().bytes.is_empty());
    assert!(guest.read_rtt(1, 3).unwrap().bytes.is_empty());

    // A probe attached without RTT says so. Its signals keep both bindings.
    let plain = owner
        .attach(
            swd("1209:4853:map-plain", "STM32H723VG"),
            Access::User,
            false,
        )
        .unwrap();
    let plain = other.open(plain.id).unwrap();
    assert_eq!(rtt_action(&plain).reason(), Some(RttDisabled));
    assert_eq!(code(plain.read_rtt(0, 0)), "invalid_metadata");
    assert_eq!(rtt_action(&plain).reason(), Some(RttDisabled));
    let bindings: Vec<_> = plain
        .capability_map()
        .unwrap()
        .capabilities
        .map(|(_, bindings)| bindings.len())
        .collect();
    assert_eq!(bindings, [2, 1]);

    // A mock has a catalog and no session actions.
    let demo = owner.attach(Attach::Demo, Access::User, false).unwrap();
    let demo = owner.open(demo.id).unwrap();
    let map = demo.capability_map().unwrap();
    assert!(map.actions.is_empty() && map.capabilities.count() > 0);

    // A stale handle gets no map at all.
    owner.detach(attached.id).unwrap();
    assert_eq!(
        session.capability_map().map(|_| ()).unwrap_err().code(),
        "disconnected"
    );
}

static NEXT: AtomicU64 = AtomicU64::new(0);

/// A name no other test process uses, inside the real per-user directory.
fn endpoint() -> Endpoint {
    Endpoint::named(format!(
        "test-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

fn daemon(endpoint: &Endpoint, idle: Duration, stop: &Stop) -> thread::JoinHandle<io::Result<()>> {
    let (endpoint, stop) = (endpoint.clone(), stop.clone());
    thread::spawn(move || {
        let limits = Limits {
            idle,
            ..Limits::default()
        };
        serve(&endpoint, limits, &stop)
    })
}

fn connect(endpoint: &Endpoint) -> Client {
    let start = Instant::now();
    loop {
        if let Some(client) = verlet_daemon::connect(endpoint).unwrap() {
            return client;
        }
        assert!(start.elapsed() < WAIT, "the daemon did not listen");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn the_local_endpoint_admits_one_daemon_that_exits_when_idle() {
    let endpoint = endpoint();
    assert!(verlet_daemon::connect(&endpoint).unwrap().is_none());
    let stop = Stop::default();
    let idle = Duration::from_millis(300);
    let first = daemon(&endpoint, idle, &stop);
    let client = connect(&endpoint);
    assert_eq!(client.build(), BUILD);

    // A second starter loses and leaves the first one serving.
    let second = daemon(&endpoint, idle, &stop).join().unwrap();
    assert_eq!(second.unwrap_err().kind(), io::ErrorKind::AddrInUse);
    let again =
        verlet_daemon::connect_or_start(&endpoint, || panic!("a daemon is listening")).unwrap();
    assert_eq!(again.instance(), client.instance());

    // A kept session holds the daemon open with no connection.
    let kept = client.attach(Attach::Demo, Access::User, true).unwrap();
    drop((client, again));
    thread::sleep(idle * 3);
    assert!(!first.is_finished());
    let client = connect(&endpoint);
    let session = client.open(kept.id).unwrap();
    let mut watch = session
        .watch_with(&id("sim.counter"), &[], WatchOptions::new(100))
        .unwrap();
    assert_eq!(sample(&mut watch).0, 0);
    client.detach(kept.id).unwrap();
    drop((watch, session, client));

    first.join().unwrap().unwrap();
    assert!(verlet_daemon::connect(&endpoint).unwrap().is_none());
}

#[test]
fn a_client_starts_the_daemon_on_demand_and_a_stop_request_ends_it() {
    let endpoint = endpoint();
    let stop = Stop::default();
    let mut started = None;
    let client = verlet_daemon::connect_or_start(&endpoint, || {
        started = Some(daemon(&endpoint, Duration::from_secs(60), &stop));
        Ok(())
    })
    .unwrap();
    let attached = client.attach(Attach::Demo, Access::Private, false).unwrap();
    let session = client.open(attached.id).unwrap();
    let mut watch = session
        .watch_with(&id("sim.counter"), &[], WatchOptions::new(100))
        .unwrap();
    sample(&mut watch);

    stop.request();
    started.unwrap().join().unwrap().unwrap();
    // A daemon that goes away ends every watch and request.
    let end = loop {
        match watch.recv_timeout(WAIT) {
            Ok(Receive::Event(_)) => {}
            other => break other,
        }
    };
    assert_eq!(code(end), "disconnected");
    assert_eq!(code(client.sessions()), "disconnected");
    assert!(verlet_daemon::connect(&endpoint).unwrap().is_none());

    let failed = verlet_daemon::connect_or_start(&endpoint, || Err(io::ErrorKind::NotFound.into()));
    assert_eq!(code(failed), "daemon_unavailable");
}

#[test]
fn swd_attachments_preserve_guard_conditions_across_the_socket() {
    use verlet_core::{MemoryGuard, Tag};
    let host = Host::new(Limits::default());
    host.server.use_fake_probes();
    let client = host.client();
    let Attach::Swd(mut spec) = swd("1209:4853:guards", "STM32H723VG") else {
        unreachable!()
    };
    spec.signals[0].read = MemoryRead::at(0x2400_0000, MemoryType::F32)
        .guarded_by(MemoryGuard {
            address: 0x2400_0004,
            ty: MemoryType::I8,
            tag: Tag::Is(-1),
        })
        .unwrap();
    spec.signals[1].read = MemoryRead::at(0x2400_0004, MemoryType::U16)
        .guarded_by(MemoryGuard {
            address: 0x2400_0006,
            ty: MemoryType::U8,
            tag: Tag::Except(vec![0, 1]),
        })
        .unwrap();
    let attached = client
        .attach(Attach::Swd(spec), Access::User, false)
        .unwrap();
    let session = client.open(attached.id).unwrap();
    for name in ["drive.speed", "drive.flags"] {
        assert_eq!(code(session.read(&id(name))), "sample_gap");
    }
    let mut watch = session
        .watch_with(&id("drive.speed"), &[], WatchOptions::new(10))
        .unwrap();
    assert!(matches!(watch.recv_timeout(WAIT).unwrap(),
        Receive::Event(WatchEvent::Gap { reason: verlet_core::GapReason::Source(s), .. }) if s == "inactive_variant"));
}

fn record_stream(capability: &str) -> verlet_recording::Request {
    verlet_recording::Request {
        id: id(capability),
        selection: Vec::new(),
        options: WatchOptions::new(100),
        origin_json: None,
    }
}

fn recording_path() -> std::path::PathBuf {
    std::env::temp_dir().join(format!("verlet-{}.mcap", verlet_daemon::Uuid::new_v4()))
}

#[test]
fn recording_jobs_are_attachment_scoped_and_capture_other_clients_writes() {
    use verlet_core::{Capability, Descriptor, MockHandlers, Operation, ScalarType, Signature};
    use verlet_daemon::RecordingState;

    let host = Host::new(Limits::default());
    let mut target = counting(&Arc::new(AtomicUsize::default()));
    target
        .add_capability(
            Capability::new(
                id("gain"),
                vec![],
                vec![Signature::Write(Descriptor::scalar(ScalarType::U64))],
            ),
            &[Operation::Write],
            MockHandlers::default().write(|_| Ok(())),
        )
        .unwrap();
    let (session, token) = host.server.attach_mock(target, Access::Private).unwrap();
    let first = host.client();
    let second = host.client();
    let another = second.attach(Attach::Demo, Access::User, true).unwrap();
    let file = recording_path();
    let job = first
        .open_with(session, token)
        .unwrap()
        .start_recording(&file, [record_stream("ticks")], None)
        .unwrap();
    drop(first);
    assert_eq!(job.state, RecordingState::Running);
    assert_eq!(code(second.open(session)), "unknown_session");
    let unrelated = second.open(another.id).unwrap();
    assert!(unrelated.recordings().unwrap().is_empty());
    assert_eq!(code(unrelated.recording(job.id)), "unknown_recording");
    assert_eq!(code(unrelated.stop_recording(job.id)), "unknown_recording");

    let authorized = second.open_with(session, token).unwrap();
    assert_eq!(authorized.recordings().unwrap()[0].id, job.id);
    authorized.write(&id("gain"), Value::U64(u64::MAX)).unwrap();
    let done = authorized.stop_recording(job.id).unwrap();
    assert_eq!(done.state, RecordingState::Complete);
    assert_eq!(authorized.stop_recording(job.id).unwrap(), done);
    let recording = verlet_recording::Recording::open(&file).unwrap();
    assert_eq!(recording.changes().len(), 1);
    std::fs::remove_file(file).unwrap();
}

#[test]
fn recording_jobs_finalize_on_detach_and_shutdown_and_limit_concurrent_writers() {
    let host = Host::new(Limits::default());
    let client = host.client();
    let a = client.attach(Attach::Demo, Access::User, true).unwrap();
    let session = client.open(a.id).unwrap();
    let files: Vec<_> = (0..8).map(|_| recording_path()).collect();
    for path in &files {
        session
            .start_recording(path, [record_stream("sim.counter")], None)
            .unwrap();
    }
    let extra = recording_path();
    assert_eq!(
        code(session.start_recording(&extra, [record_stream("sim.counter")], None)),
        "busy"
    );
    assert!(!extra.exists());
    client.detach(a.id).unwrap();
    for path in files {
        assert_eq!(
            verlet_recording::Recording::open(&path)
                .unwrap()
                .streams()
                .len(),
            1
        );
        std::fs::remove_file(path).unwrap();
    }
    let b = client.attach(Attach::Demo, Access::User, true).unwrap();
    client
        .open(b.id)
        .unwrap()
        .start_recording(&extra, [record_stream("sim.speed")], None)
        .unwrap();
    host.server.shutdown();
    assert_eq!(
        verlet_recording::Recording::open(&extra)
            .unwrap()
            .streams()
            .len(),
        1
    );
    std::fs::remove_file(extra).unwrap();
}

#[test]
fn probe_catalog_additions_are_atomic_and_keep_old_cursors() {
    let host = Host::new(Limits::default());
    host.server.use_fake_probes();
    let client = host.client();
    let attached = client
        .attach(
            swd("1209:4853:daemon-add", "STM32H723VG"),
            Access::Private,
            false,
        )
        .unwrap();
    let old = client.open(attached.id).unwrap();
    let mut watch = old
        .watch_with(&id("drive.speed"), &[], WatchOptions::new(50))
        .unwrap();
    let other = host.client();
    assert_eq!(code(other.open(attached.id)), "unknown_session");
    let handle = other.open_with(attached.id, attached.token).unwrap();
    let extra = MemorySignal {
        id: id("drive.ticks"),
        read: MemoryRead::at(0x2400_0008, MemoryType::U32),
        unit: None,
        max_rate_hz: Some(100),
    };
    let mut conflict = extra.clone();
    conflict.id = id("drive.speed");
    assert!(
        handle
            .add_probe_signals(&[extra.clone(), conflict])
            .is_err()
    );
    assert_eq!(client.open(attached.id).unwrap().discovery().count(), 2);
    handle
        .add_probe_signals(std::slice::from_ref(&extra))
        .unwrap();
    handle
        .add_probe_signals(std::slice::from_ref(&extra))
        .unwrap();
    assert_eq!(old.discovery().count(), 2);
    assert!(old.read(&extra.id).is_err());
    let latest = client.open(attached.id).unwrap();
    assert_eq!(latest.discovery().count(), 3);
    assert_eq!(
        latest.read(&extra.id).unwrap().reading().value,
        Value::U32(0)
    );
    assert!(matches!(
        watch.recv_timeout(WAIT).unwrap(),
        Receive::Event(_)
    ));
}

#[test]
fn only_a_private_attachment_can_edit_declared_ram() {
    let host = Host::new(Limits::default());
    host.server.use_fake_probes();
    let client = host.client();
    let gain = MemorySignal {
        id: id("drive.gain"),
        read: MemoryRead::at(0x2400_0000, MemoryType::F32),
        unit: None,
        max_rate_hz: Some(100),
    };
    let edit = |signals: Vec<MemorySignal>| {
        let Attach::Swd(swd) = swd("1209:4853:daemon-edit", "STM32H723VG") else {
            unreachable!()
        };
        Attach::RamEdit(Swd { signals, ..swd }, None)
    };
    for keep in [false, true] {
        let shared = client.attach(edit(vec![gain.clone()]), Access::User, keep);
        assert_eq!(code(shared), "invalid_request");
    }
    let mut flash = gain.clone();
    flash.read = MemoryRead::at(0x0800_0000, MemoryType::F32);
    let mut pointer = gain.clone();
    pointer.read = pointer.read.dereference(0);
    for bad in [vec![], vec![flash], vec![pointer]] {
        assert!(client.attach(edit(bad), Access::Private, false).is_err());
    }
    assert!(client.sessions().unwrap().is_empty());

    let attached = client
        .attach(edit(vec![gain.clone()]), Access::Private, false)
        .unwrap();
    let session = client.open(attached.id).unwrap();
    let before = session.read_parameter(&gain.id).unwrap();
    assert_eq!(before.value(), &Value::F32(0.));
    let written = session.write_parameter_if(&before, Value::F32(1.5), None);
    let CheckedWrite::Applied { readback } = written.unwrap() else {
        panic!("expected a write")
    };
    assert_eq!(readback.unwrap(), Value::F32(1.5));
    let value = |s: &verlet_daemon::Session, id| s.read(id).unwrap().reading().value.clone();
    assert_eq!(value(&session, &gain.id), Value::F32(1.5));

    // Added signals stay read only.
    let trusted = host.client();
    let other = trusted.open_with(attached.id, attached.token).unwrap();
    let extra = MemorySignal {
        id: id("drive.limit"),
        read: MemoryRead::at(0x2400_0008, MemoryType::F32),
        ..gain
    };
    other
        .add_probe_signals(std::slice::from_ref(&extra))
        .unwrap();
    let latest = trusted.open(attached.id).unwrap();
    let write = latest.write_checked(&extra.id, &Value::F32(0.), Value::F32(2.));
    assert_eq!(code(write), "unsupported_operation");
    assert_eq!(value(&latest, &extra.id), Value::F32(0.));

    // A handle of the private session can add an edit, but no second route.
    let limit = MemorySignal {
        id: id("edit.limit"),
        ..extra.clone()
    };
    let mut again = limit.clone();
    again.id = id("edit.again");
    let mut flash = limit.clone();
    flash.read = MemoryRead::at(0x0800_0000, MemoryType::F32);
    for bad in [&extra, &flash] {
        assert!(
            latest
                .add_ram_edits(std::slice::from_ref(bad), None)
                .is_err()
        );
    }
    latest
        .add_ram_edits(std::slice::from_ref(&limit), None)
        .unwrap();
    assert!(latest.add_ram_edits(&[again], None).is_err());
    let latest = trusted.open(attached.id).unwrap();
    let written = latest.write_checked(&limit.id, &Value::F32(0.), Value::F32(2.));
    assert!(matches!(written.unwrap(), CheckedWrite::Applied { .. }));
    // Both names read the same storage.
    assert_eq!(value(&latest, &extra.id), Value::F32(2.));

    // Every process of the user reaches a user session, kept or not.
    for keep in [false, true] {
        let Attach::Swd(mut shared) = swd("1209:4853:daemon-shared", "STM32H723VG") else {
            unreachable!()
        };
        shared.signals = vec![extra.clone()];
        let shared = client
            .attach(Attach::Swd(shared), Access::User, keep)
            .unwrap();
        let session = client.open(shared.id).unwrap();
        let refused = session.add_ram_edits(std::slice::from_ref(&limit), None);
        assert_eq!(code(refused), "permission_denied");
        assert_eq!(client.open(shared.id).unwrap().discovery().count(), 1);
        client.detach(shared.id).unwrap();
    }
}

#[test]
fn sdk_layout_rejects_invalid_wire_routes_before_attach() {
    use verlet_core::{Capability, Descriptor, Role, ScalarType, Signature, probe::SdkSignal};
    let host = Host::new(Limits::default());
    host.server.use_fake_probes();
    let client = host.client();
    let f = Descriptor::scalar(ScalarType::F32);
    let gain = SdkSignal {
        capability: Capability::new(
            id("pid.kp"),
            vec![Role::Parameter],
            vec![Signature::Read(f.clone()), Signature::Write(f)],
        ),
        ty: MemoryType::F32,
        address: 0x2400_0000,
        direct: false,
        mailbox: Some(0x2400_1000),
        identity: None,
    };
    let attach = |signal| {
        client.attach(
            Attach::Sdk(
                Swd {
                    target: "test".parse().unwrap(),
                    chip: "STM32H723VG".into(),
                    probe: "1209:4853:daemon-sdk".parse().unwrap(),
                    speed: SwdSpeed::Auto,
                    mode: AttachMode::MemAp,
                    signals: vec![signal],
                    can: Default::default(),
                },
                Default::default(),
            ),
            Access::Private,
            false,
        )
    };
    for mailbox in [
        None,
        Some(0x2400_0008),
        Some(0x2400_1001),
        Some(u64::MAX - 3),
        Some(0x0800_0000),
    ] {
        assert_eq!(
            code(attach(SdkSignal {
                mailbox,
                ..gain.clone()
            })),
            "invalid_metadata"
        );
    }
    assert_eq!(
        code(attach(SdkSignal {
            direct: true,
            ..gain.clone()
        })),
        "invalid_metadata"
    );
    assert_eq!(
        code(attach(SdkSignal {
            ty: MemoryType::U32,
            ..gain.clone()
        })),
        "invalid_metadata"
    );
    let attached = attach(gain).unwrap();
    let session = client.open(attached.id).unwrap();
    assert!(
        session
            .discovery()
            .next()
            .unwrap()
            .1
            .iter()
            .any(|b| b.id.as_str() == "swd-parameter")
    );
    // FakeProbe has RAM, but no running firmware mailbox.
    assert!(
        session
            .write_checked(&id("pid.kp"), &Value::F32(0.), Value::F32(1.))
            .is_err()
    );
    assert_eq!(
        session.read(&id("pid.kp")).unwrap().reading().value,
        Value::F32(0.)
    );
}

#[test]
fn declared_peripherals_match_a_local_session_and_never_fail_an_attach() {
    use verlet_core::stm32::{Associations, ProblemKind};
    use verlet_core::{Capability, Descriptor, Role, ScalarType, Signature};
    use verlet_core::{probe::ProbeMemory, probe::SdkSignal};
    let host = Host::new(Limits::default());
    host.server.use_fake_probes();
    let client = host.client();
    let signals = vec![SdkSignal {
        capability: Capability::new(
            id("rx.overruns"),
            vec![Role::Signal],
            vec![Signature::Read(Descriptor::scalar(ScalarType::U32))],
        ),
        ty: MemoryType::U32,
        address: 0x2400_0000,
        direct: false,
        mailbox: None,
        identity: None,
    }];
    let declared = |part: &str| {
        let metrics = [("rx_overrun", "rx.overruns"), ("rx_noise", "rx.noise")];
        let metrics = metrics.map(|(k, v)| (k.to_owned(), v.to_owned())).to_vec();
        Associations::new(vec![part.into()], vec![("USART1".into(), metrics)], vec![])
    };
    let mut probe = 0;
    let mut check = |stm32: Associations| {
        probe += 1;
        let swd = Swd {
            target: "board".parse().unwrap(),
            chip: "STM32H723VG".into(),
            probe: format!("1209:4853:stm32-{probe}").parse().unwrap(),
            speed: SwdSpeed::Auto,
            mode: AttachMode::MemAp,
            signals: signals.clone(),
            can: Default::default(),
        };
        let layout = ProbeMemory::new(&swd.chip)
            .unwrap()
            .sdk_layout(swd.target.clone(), signals.clone())
            .unwrap()
            .with_stm32(stm32.clone());
        let runtime = verlet_core::Runtime::new();
        let sid = runtime
            .attach_mock_probe(
                layout,
                format!("1209:4853:local-{probe}").parse().unwrap(),
                SwdSpeed::Auto,
                AttachMode::MemAp,
            )
            .unwrap();
        let local = runtime.client().open(sid).unwrap();

        let attached = client
            .attach(Attach::Sdk(swd, stm32), Access::User, false)
            .unwrap();
        let shared = host.client().open(attached.id).unwrap();
        assert_eq!(shared.stm32(), local.stm32());
        assert_eq!(
            (shared.chip(), local.chip()),
            (Some("STM32H723VG"), Some("STM32H723VG"))
        );
        shared.read(&id("rx.overruns")).unwrap();
        // The associations survive a catalog that grew.
        let extra = MemorySignal {
            id: id("extra"),
            read: MemoryRead::at(0x2400_0100, MemoryType::U32),
            unit: None,
            max_rate_hz: None,
        };
        client
            .open(attached.id)
            .unwrap()
            .add_probe_signals(&[extra])
            .unwrap();
        let grown = client.open(attached.id).unwrap();
        assert_eq!(grown.stm32(), local.stm32());
        local.stm32().unwrap().clone()
    };

    let seen = check(declared("STM32H723VG"));
    assert_eq!(seen.instances()[0].metrics.len(), 1);
    assert_eq!(seen.problems()[0].kind, ProblemKind::UnknownCapability);

    let seen = check(declared("STM32F407VG"));
    assert_eq!(seen.instances(), []);
    assert_eq!(seen.problems()[0].kind, ProblemKind::PartMismatch);

    assert!(check(Associations::default()).is_empty());

    // Another kind of session has no chip, and that is different from a
    // probe session without declarations.
    let board = MockTarget::new("mock".parse().unwrap());
    let (sid, _) = host.server.attach_mock(board, Access::User).unwrap();
    let mock = host.client().open(sid).unwrap();
    assert!(mock.chip().is_none() && mock.stm32().is_none());
}

#[path = "daemon/can.rs"]
mod can;
#[path = "daemon/handoff.rs"]
mod handoff;
#[path = "daemon/mock_profiles.rs"]
mod mock_profiles;
#[path = "daemon/operations.rs"]
mod operations;

#[test]
fn recording_jobs_report_source_failures_and_save_the_diagnostic() {
    use verlet_daemon::RecordingState;
    let host = Host::new(Limits::default());
    let mut target = MockTarget::new("broken".parse().unwrap());
    target
        .add_signal(MockSignal::try_u64(id("ticks"), Unit::Count, |_| {
            Err(verlet_core::SourceError::Failed("sensor offline".into()))
        }))
        .unwrap();
    let (sid, _) = host.server.attach_mock(target, Access::User).unwrap();
    let session = host.client().open(sid).unwrap();
    let file = recording_path();
    let mut job = session
        .start_recording(&file, [record_stream("ticks")], None)
        .unwrap();
    let deadline = Instant::now() + WAIT;
    while job.state == RecordingState::Running {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
        job = session.recording(job.id).unwrap();
    }
    let RecordingState::Failed(error) = job.state else {
        panic!("expected failure")
    };
    assert_eq!(error.code(), "source_failed");
    let movie = verlet_recording::Recording::open(&file).unwrap();
    assert_eq!(
        movie.streams()[0].failure.as_ref().unwrap().0,
        "source_failed"
    );
    std::fs::remove_file(file).unwrap();
}

#[test]
fn additions_can_grow_a_catalog_beyond_one_reply() {
    let host = Host::new(Limits::default());
    host.server.use_fake_probes();
    let client = host.client();
    let attached = client
        .attach(
            swd("1209:4853:daemon-pages", "STM32H723VG"),
            Access::Private,
            false,
        )
        .unwrap();
    let original = client.open(attached.id).unwrap();
    // Each declaration fits a 1 MiB request. With both ID and display path,
    // these three declarations need more than one 4 MiB catalog frame.
    let suffix = "a".repeat(720_000);
    for i in 0..3 {
        original
            .add_probe_signals(&[MemorySignal {
                id: id(&format!("channel{i}.{suffix}")),
                read: MemoryRead::at(0x2400_0010 + i * 4, MemoryType::U32),
                unit: None,
                max_rate_hz: None,
            }])
            .unwrap();
    }
    let latest = client.open(attached.id).unwrap();
    assert_eq!(original.discovery().count(), 2);
    assert_eq!(latest.discovery().count(), 5);
    assert_eq!(
        latest.discovery().last().unwrap().0.id.as_str(),
        format!("channel2.{suffix}")
    );
}

#[test]
fn losing_the_desktop_finalizes_only_its_linked_recording() {
    use verlet_daemon::RecordingState;
    let host = Host::new(Limits::default());
    let cli = host.client();
    let id = cli.attach(Attach::Tuning, Access::User, true).unwrap().id;
    let observer = cli.open(id).unwrap();
    let linked = recording_path();
    let kept = recording_path();
    let (a, b) = {
        let desktop = host.client().open(id).unwrap();
        let a = desktop
            .record_connected(&linked, [record_stream("motor.state")])
            .unwrap();
        let b = desktop
            .start_recording(&kept, [record_stream("motor.state")], None)
            .unwrap();
        (a.id, b.id)
    };
    let deadline = Instant::now() + WAIT;
    while observer.recording(a).unwrap().state == RecordingState::Running {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        observer.recording(a).unwrap().state,
        RecordingState::Complete
    );
    assert_eq!(
        observer.recording(b).unwrap().state,
        RecordingState::Running
    );
    observer.stop_recording(b).unwrap();
    for file in [linked, kept] {
        verlet_recording::Recording::open(&file).unwrap();
        std::fs::remove_file(file).unwrap();
    }
}

#[test]
fn an_overview_keeps_the_recordings_of_ended_sessions_and_hides_private_ones() {
    let host = Host::new(Limits::default());
    let (owner, other) = (host.client(), host.client());
    let deadline = Instant::now() + Duration::from_secs(30);
    let count = std::num::NonZeroU64::new(3);
    let files = [recording_path(), recording_path()];
    let mut ids = Vec::new();
    for (file, access) in files.iter().zip([Access::User, Access::Private]) {
        let id = owner.attach(Attach::Demo, access, false).unwrap().id;
        let session = owner.open(id).unwrap();
        let limit = if access == Access::User { None } else { count };
        let job = session
            .start_recording(file, [record_stream("motor.state")], limit)
            .unwrap();
        ids.push((id, job.id));
    }
    let find = |client: &Client, job| {
        let all = client.overview().unwrap();
        all.recordings.into_iter().find(|r| r.job.id == job)
    };
    let wait = |client: &Client, job, done: fn(&verlet_daemon::RecordingStatus) -> bool| loop {
        let status = find(client, job).unwrap();
        if done(&status) {
            return status;
        }
        assert!(Instant::now() < deadline, "{status:?}");
        std::thread::sleep(Duration::from_millis(5));
    };
    let [(shared, watched), (_, hidden)] = ids[..] else {
        unreachable!()
    };
    let running = wait(&other, watched, |r| r.job.stats.samples > 0);
    assert_eq!(running.session, shared);
    assert!(
        running
            .last_sample_age
            .is_some_and(|age| age <= running.elapsed)
    );
    assert_eq!((running.ended_age, running.stop_reason), (None, None));
    assert_eq!(find(&other, hidden), None);
    let counted = wait(&owner, hidden, |r| r.ended_age.is_some());
    assert_eq!(counted.stop_reason.as_deref(), Some("count"));

    owner.detach(shared).unwrap();
    let ended = find(&other, watched).unwrap();
    assert_eq!(ended.job.state, verlet_daemon::RecordingState::Complete);
    assert_eq!(ended.stop_reason.as_deref(), Some("detached"));
    assert!(ended.ended_age.is_some());
    assert_eq!(other.overview().unwrap().sessions, []);
    for file in files {
        std::fs::remove_file(file).unwrap();
    }
}
