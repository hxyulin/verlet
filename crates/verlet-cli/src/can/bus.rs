use std::{
    io::{self, Write},
    num::NonZeroU32,
    path::PathBuf,
    sync::atomic::Ordering,
    thread,
    time::Duration,
};

use serde_json::{Value, json};
use verlet_can::{
    Body, BusEvent, Filter, FrameKind, FrameReceive, Ring,
    damiao::{Adapter, BenchPattern, Device, Error},
};
use verlet_recording::{BusCapture, Recording};

use crate::{CliError, INTERRUPTED};

#[derive(Debug, clap::Subcommand)]
pub(super) enum Action {
    /// Inspect a single attached Damiao USB2FDCAN without enabling CAN
    Adapters {
        #[arg(long)]
        json: bool,
    },
    /// Print raw bus events from an MCAP without opening an adapter
    Replay {
        file: PathBuf,
        #[arg(long)]
        jsonl: bool,
    },
    /// Plan a fixed Classic CAN test on an isolated 1 Mbit/s bus. Pass --yes to send
    BenchSend {
        /// Exact Damiao selector from can adapters
        adapter: String,
        /// Number carried in the test pattern
        #[arg(long, value_parser=clap::value_parser!(u32).range(1..=0xff_ffff))]
        run_id: u32,
        /// Send the 18 length and ID-width vectors instead of a single challenge
        #[arg(long)]
        vectors: bool,
        /// Transmit once on ID 0x5A2. Keep motors and other nodes disconnected
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        json: bool,
    },
    /// Capture frames from a physical CAN adapter
    Dump {
        /// Exact selector from can adapters
        adapter: String,
        /// Required nominal bitrate in bits per second
        #[arg(long)]
        bitrate: NonZeroU32,
        /// Required for CAN FD. Omit for Classic CAN
        #[arg(long)]
        data_bitrate: Option<NonZeroU32>,
        /// Permit normal controller mode (ACK and error flags, no data transmission)
        #[arg(long)]
        read_only: bool,
        /// Capture duration in milliseconds (1 to 60000)
        #[arg(long,default_value_t=5000,value_parser=clap::value_parser!(u32).range(1..=60000))]
        duration_ms: u32,
        /// Record the raw bus to a new MCAP
        #[arg(long, short)]
        output: Option<PathBuf>,
        #[arg(long)]
        jsonl: bool,
    },
}

fn open() -> Result<Option<Adapter>, CliError> {
    let helper = match std::env::var_os("VERLET_DAMIAO_HELPER") {
        Some(path) => PathBuf::from(path),
        None => std::env::home_dir()
            .ok_or_else(|| io::Error::other("no home directory"))?
            .join(".local/lib/verlet/damiao")
            .join(format!("verlet-damiao{}", std::env::consts::EXE_SUFFIX)),
    };
    Adapter::open(&helper).map_err(CliError::Can)
}

fn description(d: &Device) -> Value {
    json!({"selector":d.selector,"sdk":"1.1.0","firmware":d.firmware,"channel":0,
           "bitrate":d.bitrate,"data_bitrate":d.data_bitrate,"modes":["read_only"],"bench_send":d.bench_send})
}

impl Action {
    pub(super) fn run(&self, out: &mut impl Write) -> Result<(), CliError> {
        if let Self::BenchSend {
            adapter,
            run_id,
            vectors,
            yes,
            json,
        } = self
        {
            let pattern = if *vectors {
                BenchPattern::Vectors
            } else {
                BenchPattern::Challenge
            };
            let status = if *yes {
                crate::install_interrupt_handler()?;
                open()?
                    .ok_or(CliError::Can(Error::Mismatch))?
                    .bench_send(adapter, *run_id, pattern, || {
                        INTERRUPTED.load(Ordering::Relaxed)
                    })
                    .map_err(CliError::Can)?;
                "sdk_completed"
            } else {
                "planned"
            };
            let note = if *yes {
                "Check the board observer for delivery."
            } else {
                "Isolated bus only. Pass --yes to send."
            };
            let frames = pattern.frames();
            if *json {
                let result = json!({
                    "status": status, "adapter": adapter, "run_id": run_id,
                    "pattern": pattern.name(), "id": 0x5a2, "format": "classic",
                    "bitrate": 1000000, "frames": frames,
                    "send_completions": if *yes { frames } else { 0 }
                });
                writeln!(out, "{result}")?;
            } else {
                let unit = if frames == 1 { "frame" } else { "frames" };
                writeln!(
                    out,
                    "{status}  {adapter}  Classic 1000000 bit/s  0x5A2  {}  run {run_id}  {frames} {unit}. {note}",
                    pattern.name()
                )?;
            }
            return Ok(());
        }
        if let Self::Replay { file, jsonl } = self {
            let recording = Recording::open_buses(file)?;
            for bus in recording.buses() {
                let info = bus.info();
                if *jsonl {
                    writeln!(
                        out,
                        "{}",
                        json!({"kind":"bus","name":info.name,"adapter":info.adapter,
                        "bitrate":info.bitrate,"data_bitrate":info.data_bitrate,"mode":info.mode.as_str(),
                        "clock":info.clock.as_str(),"events":bus.events().len(),"failure":bus.failure()})
                    )?;
                } else {
                    writeln!(
                        out,
                        "{}  {}  {} bit/s  {} events",
                        info.name,
                        info.adapter,
                        info.bitrate,
                        bus.events().len()
                    )?;
                    if let Some((code, text)) = bus.failure() {
                        writeln!(out, "{code}  {text}")?;
                    }
                }
                for &event in bus.events() {
                    print_event(out, event, *jsonl)?;
                }
            }
            return Ok(());
        }
        if let Self::Adapters { json } = self {
            let device = open()?;
            if *json {
                let rows: Vec<_> = device.iter().map(|d| description(d.device())).collect();
                writeln!(out, "{}", json!(rows))?;
            } else if let Some(device) = device {
                let d = device.device();
                let format = d
                    .data_bitrate
                    .map_or_else(|| "Classic".into(), |b| format!("FD {b} bit/s"));
                writeln!(
                    out,
                    "{}  {}  {} bit/s  {format}  read_only",
                    d.selector, d.firmware, d.bitrate
                )?;
            }
            return Ok(());
        };
        let Self::Dump {
            adapter,
            bitrate,
            data_bitrate,
            read_only,
            duration_ms,
            output,
            jsonl,
        } = self
        else {
            unreachable!()
        };
        if !read_only {
            return Err(CliError::Can(Error::ListenOnlyUnsupported));
        }
        if let Some(path) = output
            && path.try_exists()?
        {
            return Err(
                io::Error::new(io::ErrorKind::AlreadyExists, "recording already exists").into(),
            );
        }
        crate::install_interrupt_handler()?;
        let device = open()?.ok_or(CliError::Can(Error::Mismatch))?;
        if INTERRUPTED.load(Ordering::Relaxed) {
            return Ok(());
        }
        let descriptor = description(device.device());
        let bus = device
            .start_read_only(
                adapter,
                bitrate.get(),
                data_bitrate.map(NonZeroU32::get),
                *duration_ms,
            )
            .map_err(CliError::Can)?;
        let info = bus.info();
        let mut ring = Ring::new(8192.try_into().unwrap());
        let mut frames = ring.frames(Filter::all());
        let capture = output
            .as_ref()
            .map(|path| BusCapture::new(info, &[], ring.frames(Filter::all())).map(|c| (path, c)))
            .transpose()?;
        if *jsonl {
            writeln!(
                out,
                "{}",
                json!({"kind":"bus","device":descriptor,"mode":info.mode.as_str(),"clock":"host"})
            )?;
        } else {
            writeln!(out, "{adapter}  read_only  ACK and error flags enabled")?;
        }
        out.flush()?;
        let (stats, sent) = thread::scope(|scope| -> Result<_, CliError> {
            let recorder = capture.map(|(path, capture)| {
                scope.spawn(move || {
                    let result = capture.write(path, None, |_| false);
                    if result.is_err() {
                        INTERRUPTED.store(true, Ordering::Relaxed);
                    }
                    result
                })
            });
            let owner = scope.spawn(move || {
                let result = bus.run(&mut ring, || INTERRUPTED.load(Ordering::Relaxed));
                (ring.stats(), result)
            });
            let mut output_result = Ok(());
            loop {
                match frames.recv_timeout(Duration::from_millis(50)) {
                    FrameReceive::Closed => break,
                    FrameReceive::TimedOut => continue,
                    FrameReceive::Event(e) => {
                        output_result = print_event(out, e, *jsonl);
                        if output_result.is_err() {
                            INTERRUPTED.store(true, Ordering::Relaxed);
                            break;
                        }
                    }
                }
            }
            let (stats, result) = owner.join().expect("CAN owner panicked");
            if let Some(writer) = recorder {
                writer.join().expect("CAN writer panicked")?;
            }
            output_result?;
            Ok((stats, result.map_err(CliError::Can)?))
        })?;
        if *jsonl {
            writeln!(
                out,
                "{}",
                json!({"kind":"summary","rx":stats.rx,"tx_echoes":stats.tx_echoes,
             "send_completions":sent,"bus_errors":stats.bus_errors,"backend_drops":stats.backend.frames,"reader_drops":frames.skipped()})
            )?;
        } else {
            writeln!(
                out,
                "{} received, {} echoes, {sent} completions, {} errors, {} driver drops, {} skipped by reader",
                stats.rx,
                stats.tx_echoes,
                stats.bus_errors,
                stats.backend.frames,
                frames.skipped()
            )?;
        }
        Ok(())
    }
}

fn print_event(out: &mut impl Write, event: BusEvent, jsonl: bool) -> io::Result<()> {
    let us = event.host_us;
    let mut row = match event.body {
        Body::Rx(frame) | Body::TxEcho(frame) => {
            let kind = if matches!(event.body, Body::Rx(_)) {
                "rx"
            } else {
                "tx_echo"
            };
            let id = frame.id();
            let mut v = json!({"kind":kind,"id":id.raw(),"extended":id.is_extended(),"dlc":frame.dlc(),"data":frame.data()});
            let flags = match frame.kind() {
                FrameKind::Classic { remote } => {
                    v["format"] = json!("classic");
                    v["remote"] = json!(remote);
                    if remote { "RTR" } else { "CAN" }
                }
                FrameKind::Fd { brs, esi } => {
                    v["format"] = json!("fd");
                    v["brs"] = json!(brs);
                    v["esi"] = json!(esi);
                    if brs { "FD+BRS" } else { "FD" }
                }
            };
            if !jsonl {
                return writeln!(
                    out,
                    "{us:>9} us  {kind}  {id}  {flags}  {:02X?}",
                    frame.data()
                );
            }
            v
        }
        Body::BusError(error) if !jsonl => return writeln!(out, "{us:>9} us  bus error  {error}"),
        Body::Dropped { stage, count } if !jsonl => {
            return writeln!(
                out,
                "{us:>9} us  {stage} lost {}",
                count.map_or_else(|| "unknown".to_string(), |n| n.to_string())
            );
        }
        Body::State(state) if !jsonl => return writeln!(out, "{us:>9} us  {}", state.level),
        Body::BusError(error) => json!({"kind":"bus_error","error":error.as_str()}),
        Body::Dropped { stage, count } => {
            json!({"kind":"dropped","stage":stage.as_str(),"count":count})
        }
        Body::State(state) => {
            json!({"kind":"state","level":state.level.as_str(),"tx_errors":state.tx_errors,"rx_errors":state.rx_errors})
        }
    };
    row["time_us"] = json!(us.to_string());
    row["sequence"] = json!(event.sequence.to_string());
    writeln!(out, "{row}")
}
