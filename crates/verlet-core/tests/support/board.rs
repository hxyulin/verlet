//! A firmware runtime behind a pseudo terminal, in real time. The host
//! opens [`Board::path`] like any serial port. No hardware takes part.
//!
//! Host tests include this file by path. A test binary declares the
//! capabilities once, so one board runs at a time.

use std::io::{ErrorKind, Read as _, Write as _};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serialport::{SerialPort as _, TTYPort};
use verlet_firmware::runtime::{Catalog, Config, FramedPort, Runtime, Sampler};
use verlet_firmware::swd::{BootControl, BootMailbox, Identity};

verlet_firmware::capabilities! {
    "loop.hidden": u32 { roles: [signal], operations: [read],
        mirror: static HIDDEN [read], }
    "motor.speed": f32 { roles: [signal], unit: "rad/s", operations: [read, subscribe],
        mirror: static SPEED [read, subscribe], }
    "loop.ticks": u32 { roles: [signal], operations: [read, subscribe],
        mirror: static TICKS [read, subscribe], }
}

verlet_firmware::expose! {
    static CATALOG;
    "motor.speed": [read, subscribe];
    "loop.ticks": [read, subscribe];
}

/// The boot ID the board reports.
pub const BOOT_ID: u64 = 0xb007_0000_0000_0002;
/// Microseconds per control tick. `loop.ticks` counts them.
pub const TICK_US: u64 = 1_000;

fn firmware(catalog: &'static Catalog, config: Config) -> (Sampler<'static>, FramedPort<'static>) {
    // Leaked boxes stand in for the firmware's static storage.
    let identity: &'static Identity = Box::leak(Box::new(Identity::empty()));
    let mailbox = Box::leak(Box::new(BootMailbox::empty()));
    Box::leak(Box::new(BootControl::new(mailbox, identity, BOOT_ID, [])));
    let runtime = Box::leak(Box::new(Runtime::<4, 1024>::new(
        catalog,
        Config {
            tick_us: TICK_US as u32,
            identity: Some(identity),
            ..config
        },
    )));
    let (sampler, port) = runtime.split();
    (sampler, FramedPort::new(port))
}

/// A board on the far end of a pseudo terminal.
pub struct Board {
    /// The serial port the host opens.
    pub path: String,
    mute: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    _one: MutexGuard<'static, ()>,
}

impl Board {
    /// Starts the firmware. Its clock runs from now, one tick a millisecond.
    pub fn start() -> Self {
        Self::with_catalog(&CATALOG)
    }

    /// Samples the supplied firmware mirrors on the same 1 ms tick.
    pub fn with_catalog(catalog: &'static Catalog) -> Self {
        Self::launch(catalog, Config::DEFAULT)
    }

    /// Keep the board identity and sample clock, with optional link features.
    #[allow(dead_code)] // Only some test binaries need a profiler.
    pub fn with_config(config: Config) -> Self {
        Self::launch(&CATALOG, config)
    }

    fn launch(catalog: &'static Catalog, config: Config) -> Self {
        static ONE: Mutex<()> = Mutex::new(());
        let one = ONE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let (mut cable, host) = TTYPort::pair().unwrap();
        let path = host.name().unwrap();
        // The pair holds its far end exclusively. The host opens it by name.
        drop(host);
        cable.set_timeout(Duration::from_millis(1)).unwrap();
        let (mute, stop) = (Arc::<AtomicBool>::default(), Arc::<AtomicBool>::default());
        let flags = (Arc::clone(&mute), Arc::clone(&stop));
        let thread = thread::spawn(move || {
            let (mute, stop) = flags;
            let (mut sampler, mut port) = firmware(catalog, config);
            let started = Instant::now();
            let mut ticks = 0_u32;
            let mut buffer = [0; 256];
            while !stop.load(Ordering::Relaxed) {
                let now_us = started.elapsed().as_micros() as u64;
                while u64::from(ticks + 1) * TICK_US <= now_us {
                    ticks += 1;
                    TICKS.publish(ticks);
                    SPEED.publish(ticks as f32 * 0.25);
                    sampler.sample(u64::from(ticks) * TICK_US);
                }
                match cable.read(&mut buffer) {
                    Ok(count) if !mute.load(Ordering::Relaxed) => {
                        port.receive(&buffer[..count], now_us);
                    }
                    Ok(_) => {}
                    Err(error) if error.kind() == ErrorKind::TimedOut => {}
                    // No host has the port open.
                    Err(_) => thread::sleep(Duration::from_millis(1)),
                }
                port.poll(now_us);
                loop {
                    let pending = port.pending().to_vec();
                    if pending.is_empty() {
                        break;
                    }
                    // Without a host the bytes go nowhere, as on a real wire.
                    let _ = cable.write_all(&pending);
                    port.advance(pending.len());
                }
            }
        });
        Self {
            path,
            mute,
            stop,
            thread: Some(thread),
            _one: one,
        }
    }

    /// The board stops listening while `mute`. The port stays open.
    pub fn mute(&self, mute: bool) {
        self.mute.store(mute, Ordering::Relaxed);
    }

    /// Pulls the cable. The host's port reports the loss.
    pub fn unplug(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}

impl Drop for Board {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
