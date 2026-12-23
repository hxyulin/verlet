//! Single-channel Damiao USB2FDCAN over the optional `verlet-damiao` helper.
//! The helper reports timing before it accepts a request to enable channel 0.
//! No SDK code is linked into Rust.

use crate::{
    Body, BusErrorKind, BusInfo, CanId, Clock, Frame, FrameKind, Mode, Report, Ring, Stage,
};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};

/// Failure to identify the adapter or run a capture or bench request.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// No process could be started, or a pipe failed.
    #[error("Damiao helper: {0}")]
    Io(#[from] io::Error),
    /// Another process owns the single-channel SDK.
    #[error("another Verlet process is using the Damiao adapter")]
    Busy,
    /// No valid message arrived before the deadline.
    #[error("Damiao helper timed out")]
    Timeout,
    /// A report failed validation.
    #[error("invalid Damiao helper report")]
    Invalid,
    /// The helper exited early, or exited unsuccessfully.
    #[error("Damiao helper disconnected. Check the SDK installation and USB connection")]
    Disconnected,
    /// The vendor driver refused an operation.
    #[error("Damiao driver failed at {0}")]
    Driver(String),
    /// A capture was requested for a different bus or device.
    #[error(
        "adapter or timing mismatch. Check 'verlet can adapters' and specify the reported rates"
    )]
    Mismatch,
    /// The helper predates the fixed bench protocol.
    #[error("install the updated verlet-damiao helper for bench transmission")]
    BenchUnsupported,
    /// The helper may have submitted part or all of the pattern.
    #[error("bench transmission incomplete ({0}). Check the receiver before another run")]
    Transmission(Box<Error>),
    /// A channel must only be opened with explicit permission to acknowledge.
    #[error(
        "Damiao cannot confirm silent monitoring. Use --read-only to allow ACK and error flags"
    )]
    ListenOnlyUnsupported,
}

/// Adapter identity and channel settings read back before enabling CAN.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    /// Full selector, including the backend prefix.
    pub selector: String,
    /// Firmware version returned by the SDK.
    pub firmware: String,
    /// Nominal rate in bits per second.
    pub bitrate: u32,
    /// Data rate in bits per second, absent in Classic mode.
    pub data_bitrate: Option<u32>,
    /// The helper understands the bench command and timing is Classic 1 Mbit/s.
    pub bench_send: bool,
}

/// Fixed Classic CAN patterns for an isolated DM-MC02 bench on ID 0x5a2.
#[derive(Debug, Clone, Copy)]
pub enum BenchPattern {
    /// One standard frame with the VLT1 prefix and little-endian run ID.
    Challenge,
    /// Standard then extended frames of lengths 0 through 8, 20 ms apart.
    Vectors,
}

impl BenchPattern {
    /// Number of frames requested, excluding any controller-level retransmissions.
    pub fn frames(self) -> usize {
        match self {
            Self::Challenge => 1,
            Self::Vectors => 18,
        }
    }

    /// Pattern name on the helper protocol.
    pub fn name(self) -> &'static str {
        match self {
            Self::Challenge => "challenge",
            Self::Vectors => "vectors",
        }
    }
}

const POLL: Duration = Duration::from_millis(25);

struct Helper {
    child: Child,
    lines: Receiver<String>,
}

impl Helper {
    fn start(path: &Path) -> Result<Self, Error> {
        let mut child = Command::new(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // The SDK prints cancellation messages on every successful close.
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| {
                io::Error::new(
                    e.kind(),
                    format!("{} ({e}). Install the DM Device SDK helper", path.display()),
                )
            })?;
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let (tx, lines) = mpsc::sync_channel(256);
        // A bounded pipe reader lets the owner enforce deadlines even if
        // the vendor library blocks before the next line or during close.
        thread::spawn(move || {
            loop {
                let mut line = String::new();
                if stdout.by_ref().take(512).read_line(&mut line).is_err()
                    || !line.ends_with('\n')
                    || tx.send(line).is_err()
                {
                    break;
                }
            }
        });
        Ok(Self { child, lines })
    }

    fn next(&mut self, deadline: Instant, stop: &impl Fn() -> bool) -> Result<String, Error> {
        loop {
            if stop() {
                self.child.stdin.take();
            }
            if Instant::now() >= deadline {
                return Err(Error::Timeout);
            }
            match self.lines.recv_timeout(POLL) {
                Ok(line) => {
                    if let Some(reason) = line.strip_prefix("fail ") {
                        return Err(Error::Driver(reason.trim().to_string()));
                    }
                    return Ok(line);
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Err(Error::Disconnected),
            }
        }
    }

    fn close(&mut self) -> Result<(), Error> {
        self.child.stdin.take();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) {
            // On early return, let the helper flush its last queued callbacks
            // instead of filling its stdout pipe during shutdown.
            for _ in self.lines.try_iter().take(512) {}
            if let Some(status) = self.child.try_wait()? {
                return if status.success() {
                    Ok(())
                } else {
                    Err(Error::Disconnected)
                };
            }
            thread::sleep(POLL);
        }
        self.child.kill()?;
        self.child.wait()?;
        Err(Error::Timeout)
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

/// One open SDK context. Dropping it releases the adapter.
pub struct Adapter {
    helper: Helper,
    device: Device,
    _lock: File,
}

impl Adapter {
    /// Open a trusted helper by path. Returns `None` if no single-channel
    /// adapter is connected. Discovery leaves the CAN channel disabled.
    ///
    /// # Errors
    /// Refuses ambiguous devices, failed timing readback or a busy driver.
    pub fn open(path: &Path) -> Result<Option<Self>, Error> {
        let dir = std::env::home_dir()
            .ok_or_else(|| io::Error::other("no home directory"))?
            .join(".local/state/verlet");
        std::fs::create_dir_all(&dir)?;
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("damiao.lock"))?;
        lock.try_lock().map_err(|e| match e {
            std::fs::TryLockError::WouldBlock => Error::Busy,
            std::fs::TryLockError::Error(e) => Error::Io(e),
        })?;
        for attempt in 0..3 {
            let mut helper = Helper::start(path)?;
            let hello = match helper.next(Instant::now() + Duration::from_secs(15), &|| false) {
                Err(Error::Driver(reason)) if reason == "timing_unconfirmed" && attempt < 2 => {
                    // Some firmware returns zeroes until the next open.
                    // Never retry after an enable request.
                    drop(helper);
                    thread::sleep(Duration::from_millis(250));
                    continue;
                }
                result => result?,
            };
            if hello.trim_end() == "none" {
                helper.close()?;
                return Ok(None);
            }
            let mut words = hello.trim_end().splitn(5, ' ');
            let supports_bench = match words.next() {
                Some("dm1") => false,
                Some("dm2") => true,
                _ => return Err(Error::Invalid),
            };
            let serial = words.next().ok_or(Error::Invalid)?;
            let bitrate = number(words.next())?;
            let data: u32 = number(words.next())?;
            let firmware = words.next().ok_or(Error::Invalid)?;
            if serial.len() != 32
                || !serial.bytes().all(|c| c.is_ascii_hexdigit())
                || bitrate == 0
                || firmware.is_empty()
                || firmware.chars().any(char::is_control)
            {
                return Err(Error::Invalid);
            }
            let device = Device {
                selector: format!("damiao:{serial}"),
                bench_send: supports_bench && bitrate == 1_000_000 && data == 0,
                firmware: firmware.into(),
                bitrate,
                data_bitrate: (data != 0).then_some(data),
            };
            return Ok(Some(Self {
                helper,
                device,
                _lock: lock,
            }));
        }
        unreachable!()
    }

    /// Identity and current timing.
    pub fn device(&self) -> &Device {
        &self.device
    }

    /// Send a fixed pattern once on an isolated Classic 1 Mbit/s bus.
    /// Success requires one SDK completion per frame and a clean shutdown.
    /// Only the receiving board can confirm delivery.
    ///
    /// # Errors
    /// Rejects an unknown adapter, wrong timing or a run outside 1..=0xffffff.
    /// A transmission failure may have sent frames. Never retry automatically.
    pub fn bench_send(
        mut self,
        selector: &str,
        run: u32,
        pattern: BenchPattern,
        stop: impl Fn() -> bool,
    ) -> Result<(), Error> {
        let d = &self.device;
        if d.selector != selector || d.bitrate != 1_000_000 || d.data_bitrate.is_some() {
            return Err(Error::Mismatch);
        }
        if !d.bench_send {
            return Err(Error::BenchUnsupported);
        }
        if !(1..=0xff_ffff).contains(&run) || stop() {
            return Err(Error::Invalid);
        }
        let serial = selector.strip_prefix("damiao:").ok_or(Error::Invalid)?;
        let helper = &mut self.helper;
        let mut send = || -> Result<(), Error> {
            writeln!(
                helper.child.stdin.as_mut().unwrap(),
                "bench {serial} {run:06x} {}",
                pattern.name()
            )?;
            let deadline = Instant::now() + Duration::from_secs(8);
            if helper.next(deadline, &stop)?.trim_end() != "started" {
                return Err(Error::Invalid);
            }
            for _ in 0..pattern.frames() {
                if decode(&helper.next(deadline, &stop)?)?.is_some() {
                    return Err(Error::Invalid);
                }
            }
            if helper.next(deadline, &stop)?.trim_end() != "done" {
                return Err(Error::Invalid);
            }
            helper.close()
        };
        send().map_err(|e| Error::Transmission(Box::new(e)))
    }

    /// Enable normal receive mode for 1 to 60000 ms. The controller can ACK
    /// and send error flags. The helper never changes the saved timing.
    ///
    /// # Errors
    /// Refuses a mismatched selector, bitrate or format, or a failed enable.
    pub fn start_read_only(
        mut self,
        selector: &str,
        bitrate: u32,
        data: Option<u32>,
        ms: u32,
    ) -> Result<Capture, Error> {
        let d = &self.device;
        if d.selector != selector || d.bitrate != bitrate || d.data_bitrate != data {
            return Err(Error::Mismatch);
        }
        if !(1..=60000).contains(&ms) {
            return Err(Error::Invalid);
        }
        writeln!(
            self.helper.child.stdin.as_mut().unwrap(),
            "read_only {ms} {bitrate} {}",
            data.unwrap_or(0)
        )?;
        let deadline = Instant::now() + Duration::from_secs(8);
        if self.helper.next(deadline, &|| false)?.trim_end() != "started" {
            return Err(Error::Invalid);
        }
        let info = BusInfo {
            name: "can0".into(),
            adapter: "damiao".into(),
            bitrate,
            data_bitrate: data,
            mode: Mode::ReadOnly,
            clock: Clock::Host,
            source_filters: vec![],
        };
        Ok(Capture {
            adapter: self,
            info,
            deadline: deadline + Duration::from_millis(u64::from(ms)),
        })
    }
}

/// A running, time-limited capture. Drop to request early shutdown.
pub struct Capture {
    adapter: Adapter,
    info: BusInfo,
    deadline: Instant,
}

impl Capture {
    /// Confirmed recording metadata.
    pub fn info(&self) -> &BusInfo {
        &self.info
    }

    /// Feed reports into the ring and wait for channel shutdown. Returns the
    /// number of SDK send completions, separate from echoed frames.
    ///
    /// # Errors
    /// Fails on timing changes, invalid reports, timeout or incomplete shutdown.
    pub fn run(mut self, ring: &mut Ring, stop: impl Fn() -> bool) -> Result<u64, Error> {
        let mut sent = 0;
        loop {
            let line = self.adapter.helper.next(self.deadline, &stop)?;
            if line.trim_end() == "done" {
                break;
            }
            if let Some(report) = decode(&line)? {
                if let Body::Rx(f) | Body::TxEcho(f) = report.body
                    && f.is_fd()
                    && self.info.data_bitrate.is_none()
                {
                    return Err(Error::Invalid);
                }
                ring.ingest(report);
            } else {
                sent += 1;
            }
        }
        self.adapter.helper.close()?;
        Ok(sent)
    }
}

fn number<T: std::str::FromStr>(word: Option<&str>) -> Result<T, Error> {
    word.and_then(|s| s.parse().ok()).ok_or(Error::Invalid)
}

// The SDK has distinct receive, send-completion and error callbacks. A
// completion contains no independently observed traffic.
fn decode(line: &str) -> Result<Option<Report>, Error> {
    let mut words = line.split_ascii_whitespace();
    let kind = words.next().ok_or(Error::Invalid)?;
    let host_us = number(words.next())?;
    let body = match kind {
        "sent" if words.next().is_none() => return Ok(None),
        "error" => Body::BusError(BusErrorKind::Other),
        "lost" => {
            let n = number(words.next())?;
            if n == 0 {
                return Err(Error::Invalid);
            }
            Body::Dropped {
                stage: Stage::Backend,
                count: Some(n),
            }
        }
        "rx" | "echo" => {
            let raw = number(words.next())?;
            let flags: u8 = number(words.next())?;
            let dlc = number(words.next())?;
            let hex = words.next().ok_or(Error::Invalid)?;
            let id = CanId::new(raw, flags & 1 != 0).ok_or(Error::Invalid)?;
            let format = match flags & !1 {
                0 | 2 => FrameKind::Classic {
                    remote: flags & 2 != 0,
                },
                4 | 12 | 20 | 28 => FrameKind::Fd {
                    brs: flags & 8 != 0,
                    esi: flags & 16 != 0,
                },
                _ => return Err(Error::Invalid),
            };
            let mut bytes = [0; 64];
            let len = if hex == "-" {
                0
            } else {
                if !hex.bytes().all(|b| b.is_ascii_hexdigit())
                    || hex.len() > 128
                    || !hex.len().is_multiple_of(2)
                {
                    return Err(Error::Invalid);
                }
                for (b, pair) in bytes.iter_mut().zip(hex.as_bytes().as_chunks::<2>().0) {
                    *b = u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16)
                        .map_err(|_| Error::Invalid)?;
                }
                hex.len() / 2
            };
            let frame =
                Frame::new(id, format, Some(dlc), &bytes[..len]).map_err(|_| Error::Invalid)?;
            if kind == "rx" {
                Body::Rx(frame)
            } else {
                Body::TxEcho(frame)
            }
        }
        _ => return Err(Error::Invalid),
    };
    if words.next().is_some() {
        return Err(Error::Invalid);
    }
    Ok(Some(Report {
        host_us,
        adapter: None,
        body,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Filter, FrameReceive, dlc_len};

    #[test]
    fn callback_vectors_preserve_width_dlc_and_flags() {
        for ext in [0, 1] {
            for flags in [0, 4, 12, 20, 28] {
                for dlc in 0..=15 {
                    let n = dlc_len(dlc, flags != 0).unwrap();
                    let payload = if n == 0 {
                        "-".to_owned()
                    } else {
                        "a5".repeat(n)
                    };
                    let report = decode(&format!("rx 99 42 {} {dlc} {payload}", ext | flags))
                        .unwrap()
                        .unwrap();
                    assert_eq!(report.host_us, 99);
                    assert_eq!(report.adapter, None);
                    let Body::Rx(f) = report.body else { panic!() };
                    assert_eq!(f.data(), &[0xa5; 64][..n]);
                    assert_eq!(f.dlc(), Some(dlc));
                    assert_eq!(f.id(), CanId::new(42, ext != 0).unwrap());
                    if flags != 0 {
                        assert_eq!(
                            f.kind(),
                            FrameKind::Fd {
                                brs: flags & 8 != 0,
                                esi: flags & 16 != 0
                            }
                        );
                    } else {
                        assert_eq!(f.kind(), FrameKind::Classic { remote: false })
                    }
                }
            }
        }
    }

    #[test]
    fn invalid_frames_are_not_shortened_or_reclassified() {
        for line in [
            "rx 1 2048 0 0 -",
            "rx 1 536870912 1 0 -",
            "rx 1 1 6 0 -",
            "rx 1 1 4 16 -",
            "rx 1 1 4 9 00",
            "rx 1 1 2 1 00",
            "rx 1 1 8 0 -",
            "rx 1 1 0 1 +a",
            "rx 1 1 0 1 00 extra",
            "lost 1 0",
            "error x",
            "sent 3 junk",
        ] {
            assert!(decode(line).is_err(), "{line}");
        }
    }

    #[test]
    fn callback_overflow_and_reader_loss_are_independent() {
        let mut ring = Ring::new(2.try_into().unwrap());
        let mut fast = ring.frames(Filter::all());
        let mut slow = ring.frames(Filter::all());
        for line in ["rx 1 1 0 0 -", "lost 2 3", "error 2", "echo 3 1 2 5 -"] {
            ring.ingest(decode(line).unwrap().unwrap());
            assert!(matches!(fast.try_recv(), FrameReceive::Event(_)));
        }
        assert_eq!(ring.stats().backend.frames, 3);
        assert_eq!(ring.stats().adapter.frames, 0);
        assert_eq!(fast.skipped(), 0);
        let FrameReceive::Event(event) = slow.try_recv() else {
            panic!()
        };
        assert_eq!(
            event.body,
            Body::Dropped {
                stage: Stage::Reader,
                count: Some(2)
            }
        );
    }
}
