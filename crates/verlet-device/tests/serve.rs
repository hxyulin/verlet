//! The real client talks to the service, and the service to the firmware
//! runtime behind an in-memory pipe. No browser and no hardware take part.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::io;
use std::rc::Rc;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use verlet_client::{Access, Attach, Client, RecordingState, connect, hello};
use verlet_core::link::Pipe;
use verlet_core::link::serial::PortInfo;
use verlet_core::{CapabilityId, ClockSource, Receive, Value, WatchEvent, WatchOptions};
use verlet_device::Platform;
use verlet_firmware::runtime::{Config, FramedPort, Runtime, Sampler};
use verlet_firmware::swd::{BootControl, BootMailbox, Identity};
use verlet_recording::{Recording, Request};

verlet_firmware::capabilities! {
    "loop.ticks": u32 { roles: [signal], operations: [read, subscribe],
        mirror: static TICKS [read, subscribe], }
}

verlet_firmware::expose! {
    static CATALOG;
    "loop.ticks": [read, subscribe];
}

const PORT: &str = "USB 1209:4853";

/// The firmware, one control tick for each millisecond of host time.
struct Board {
    sampler: Sampler<'static>,
    port: FramedPort<'static>,
    line: VecDeque<u8>,
    started: Instant,
    ticks: u32,
}

impl Board {
    fn new() -> Self {
        // Leaked boxes stand in for the firmware's static storage.
        let identity: &'static Identity = Box::leak(Box::new(Identity::empty()));
        let mailbox = Box::leak(Box::new(BootMailbox::empty()));
        Box::leak(Box::new(BootControl::new(mailbox, identity, 7, [])));
        let runtime = Box::leak(Box::new(Runtime::<4, 1024>::new(
            &CATALOG,
            Config {
                tick_us: 1_000,
                identity: Some(identity),
                ..Config::DEFAULT
            },
        )));
        let (sampler, port) = runtime.split();
        Self {
            sampler,
            port: FramedPort::new(port),
            line: VecDeque::new(),
            started: Instant::now(),
            ticks: 0,
        }
    }

    fn time_us(&self) -> u64 {
        u64::from(self.ticks) * 1_000
    }

    fn run(&mut self) {
        while Duration::from_millis(self.ticks.into()) < self.started.elapsed() {
            self.ticks += 1;
            TICKS.publish(self.ticks);
            self.sampler.sample(self.time_us());
            self.port.poll(self.time_us());
            loop {
                let pending = self.port.pending().to_vec();
                if pending.is_empty() {
                    break;
                }
                self.port.advance(pending.len());
                self.line.extend(pending);
            }
        }
    }
}

#[derive(Default)]
struct Bench {
    board: RefCell<Option<Board>>,
    unplugged: Cell<bool>,
    /// Pipes that are open.
    open: Cell<usize>,
    saved: RefCell<Vec<(String, Vec<u8>)>>,
    random: Cell<u8>,
}

struct Cable(Rc<Bench>, Instant);

impl Drop for Cable {
    fn drop(&mut self) {
        self.0.open.set(self.0.open.get() - 1);
    }
}

impl Pipe for Cable {
    async fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        let mut board = self.0.board.borrow_mut();
        let board = board.as_mut().expect("plugged in");
        let now = board.time_us();
        board.port.receive(bytes, now);
        Ok(())
    }

    async fn read(&mut self, buffer: &mut [u8], wait: Duration) -> io::Result<usize> {
        let end = Instant::now() + wait;
        loop {
            if self.0.unplugged.get() {
                return Err(io::Error::other("unplugged"));
            }
            {
                let mut board = self.0.board.borrow_mut();
                let board = board.as_mut().expect("plugged in");
                board.run();
                let count = buffer.len().min(board.line.len());
                for (slot, byte) in buffer.iter_mut().zip(board.line.drain(..count)) {
                    *slot = byte;
                }
                if count != 0 || Instant::now() >= end {
                    return Ok(count);
                }
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    fn elapsed(&self) -> Duration {
        self.1.elapsed()
    }
}

struct Page {
    bench: Rc<Bench>,
    out: mpsc::UnboundedSender<Vec<u8>>,
}

impl Platform for Page {
    type Pipe = Cable;

    async fn ports(&self) -> Vec<PortInfo> {
        vec![PortInfo {
            path: PORT.into(),
            product: None,
            serial_number: None,
        }]
    }

    async fn open(&self, path: &str, _: u32) -> io::Result<Cable> {
        if path != PORT || self.bench.open.get() != 0 {
            return Err(io::Error::other("no such port"));
        }
        self.bench.open.set(1);
        Ok(Cable(Rc::clone(&self.bench), Instant::now()))
    }

    fn send(&self, message: Vec<u8>) {
        let _ = self.out.send(message);
    }

    fn save(&self, path: &str, file: Vec<u8>) {
        self.bench.saved.borrow_mut().push((path.into(), file));
    }

    fn random(&self) -> [u8; 16] {
        self.bench.random.set(self.bench.random.get() + 1);
        [self.bench.random.get(); 16]
    }
}

/// Runs a client against the service until both have finished.
fn bench(test: impl AsyncFnOnce(Client, Rc<Bench>)) -> Rc<Bench> {
    // The mirrors are statics, so one board runs at a time.
    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let bench = Rc::new(Bench::default());
    *bench.board.borrow_mut() = Some(Board::new());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let work = async {
        let (to_service, requests) = mpsc::unbounded_channel();
        let (out, mut replies) = mpsc::unbounded_channel();
        let page = Page {
            bench: Rc::clone(&bench),
            out,
        };
        let service = verlet_device::serve(page, "test", requests);
        let user = async {
            to_service.send(hello("test")).unwrap();
            let (client, mut link) = connect(&replies.recv().await.unwrap()).unwrap();
            let carry = async {
                loop {
                    tokio::select! {
                        request = link.outgoing.next() => match request {
                            Some(request) => to_service.send(request).unwrap(),
                            None => break,
                        },
                        reply = replies.recv() => {
                            link.incoming.receive(&reply.unwrap()).unwrap();
                        }
                    }
                }
                drop(to_service);
            };
            tokio::join!(carry, test(client, Rc::clone(&bench)));
        };
        tokio::join!(service, user);
    };
    runtime.block_on(async {
        let limit = Duration::from_secs(20);
        tokio::time::timeout(limit, work).await.expect("in time");
    });
    assert_eq!(bench.open.get(), 0, "the port stayed open");
    bench
}

fn ticks() -> CapabilityId {
    "loop.ticks".parse().unwrap()
}

fn serial(path: &str) -> Attach {
    Attach::Serial {
        target: "board".parse().unwrap(),
        path: path.into(),
        baud: 921_600,
    }
}

async fn attach(client: &Client) -> verlet_client::Session {
    let attached = client.attach_async(serial(PORT), Access::Private, false);
    let id = attached.await.unwrap().id;
    client.open_async(id, None).await.unwrap()
}

async fn watch(session: &verlet_client::Session) -> verlet_client::Watch {
    let options = WatchOptions::new(100);
    let watch = session.watch_with_async(&ticks(), &[], options).await;
    watch.unwrap()
}

fn recording(file: &str) -> (String, [Request; 1]) {
    let request = Request {
        id: ticks(),
        selection: vec![],
        options: WatchOptions::new(100),
        origin_json: None,
    };
    (file.into(), [request])
}

/// The name that a client on this system sends for a file. Windows adds the drive.
fn full(file: &str) -> String {
    let path = std::path::absolute(file).unwrap();
    path.into_os_string().into_string().unwrap()
}

/// Events of one watch until `count` samples or its end.
async fn samples(watch: &mut verlet_client::Watch, count: usize) -> (Vec<u32>, Option<String>) {
    let mut seen = Vec::new();
    while seen.len() < count {
        match watch.recv_timeout(Duration::ZERO) {
            Ok(Receive::Event(WatchEvent::Sample(sample))) => {
                let Value::U32(value) = sample.value else {
                    panic!("{:?}", sample.value)
                };
                assert_eq!(sample.time_us, u64::from(value) * 1_000);
                seen.push(value);
            }
            Ok(Receive::Event(gap)) => panic!("{gap:?}"),
            Ok(Receive::TimedOut) => tokio::time::sleep(Duration::from_millis(1)).await,
            Ok(Receive::Closed) => return (seen, None),
            Err(error) => return (seen, Some(error.code().into())),
        }
    }
    (seen, None)
}

#[test]
fn a_page_reads_watches_and_records_a_board() {
    let bench = bench(async |client, bench| {
        assert!(client.sessions_async().await.unwrap().is_empty());
        assert!(client.probes_async().await.unwrap().is_empty());
        assert_eq!(client.serial_ports_async().await.unwrap()[0].path, PORT);

        let session = attach(&client).await;
        assert_eq!(client.sessions_async().await.unwrap().len(), 1);
        assert_eq!(session.discovery().count(), 1);
        let reading = session.read_selected_async(&ticks(), &[]).await.unwrap();
        assert_eq!(reading.reading().clock, ClockSource::Target);
        let many = session.read_many_async(&[ticks(), ticks()]).await.unwrap();
        assert_eq!(many.len(), 2);
        let status = session.status_async().await.unwrap();
        assert_eq!(status.link.unwrap().info.boot_id, 7);

        let mut watch = watch(&session).await;
        let (seen, end) = samples(&mut watch, 10).await;
        assert_eq!(end, None);
        assert!(seen.windows(2).all(|pair| pair[1] == pair[0] + 10));

        let (file, requests) = recording("/run.mcap");
        let job = session.start_recording_async(&file, requests, None);
        let job = job.await.unwrap();
        assert_eq!(job.state, RecordingState::Running);
        let (_, requests) = recording("/other.mcap");
        let second = session.start_recording_async("/other.mcap", requests, None);
        assert_eq!(second.await.unwrap_err().code(), "busy");
        while session.recording_async(job.id).await.unwrap().stats.samples < 10 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let done = session.stop_recording_async(job.id).await.unwrap();
        assert_eq!(done.state, RecordingState::Complete);
        let again = session.stop_recording_async(job.id).await.unwrap();
        assert_eq!(again, done);
        {
            let saved = bench.saved.borrow();
            assert_eq!((saved.len(), &saved[0].0), (1, &full("/run.mcap")));
            let file = Recording::from_reader(saved[0].1.as_slice()).unwrap();
            assert_eq!(file.seek(0).len() as u64, done.stats.samples);
            assert_eq!(file.streams()[0].failure, None);
        }

        // A page that goes away still gets the file.
        let (file, requests) = recording("/left.mcap");
        let left = session.start_recording_async(&file, requests, None);
        left.await.unwrap();
    });
    assert_eq!(bench.saved.borrow()[1].0, full("/left.mcap"));
}

#[test]
fn an_unplugged_board_ends_its_views_and_can_come_back() {
    bench(async |client, bench| {
        let missing = client.attach_async(serial("COM3"), Access::Private, false);
        assert_eq!(missing.await.unwrap_err().code(), "port_failed");
        let session = attach(&client).await;
        let second = client.attach_async(serial(PORT), Access::Private, false);
        assert_eq!(second.await.unwrap_err().code(), "busy");
        let mut watch = watch(&session).await;
        samples(&mut watch, 3).await;
        let (file, requests) = recording("/cut.mcap");
        let job = session.start_recording_async(&file, requests, None);
        let job = job.await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;

        bench.unplugged.set(true);
        let (_, end) = samples(&mut watch, usize::MAX).await;
        assert!(end.is_some());
        let read = session.read_selected_async(&ticks(), &[]).await;
        assert_eq!(read.err().unwrap().code(), "disconnected");
        let status = session.status_async().await;
        assert_eq!(status.err().unwrap().code(), "disconnected");
        assert_eq!(bench.open.get(), 0);
        let cut = session.recording_async(job.id).await.unwrap();
        assert!(matches!(cut.state, RecordingState::Failed(_)), "{cut:?}");
        assert!(cut.stats.samples >= 3);
        assert_eq!(bench.saved.borrow()[0].0, full("/cut.mcap"));

        // The firmware starts again.
        *bench.board.borrow_mut() = Some(Board::new());
        bench.unplugged.set(false);
        let session = attach(&client).await;
        session.read_selected_async(&ticks(), &[]).await.unwrap();
        client.detach_async(session.id()).await.unwrap();
        assert_eq!(bench.open.get(), 0);
        assert!(client.sessions_async().await.unwrap().is_empty());
    });
}
