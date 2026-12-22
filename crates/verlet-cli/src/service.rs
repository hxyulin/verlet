//! Commands that use a session in the shared `verletd` service.

use std::io::{self, Write};
use std::process::Stdio;
use std::time::Duration;

use serde_json::json;
use verlet_core::{CapabilityId, Selector, SessionState, WatchOptions};
use verlet_daemon::{Access, Attach, Client, Endpoint, Limits, Server, SessionId, Stop};

use super::{CliError, output, symbols};

/// Start the service from this binary, so both sides have the same features.
/// It gets its own process group and outlives this command and its terminal job.
fn start() -> io::Result<()> {
    let mut service = std::process::Command::new(std::env::current_exe()?);
    service
        .arg("daemon")
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        service.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        exclude_stdio_pipes()?;
        // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
        service.creation_flags(0x0000_0008 | 0x0000_0200);
    }
    service.spawn().map(drop)
}

/// Redirecting the daemon to NUL still lets Windows copy inheritable handles.
/// A script capturing `attach` would wait for EOF until the daemon stopped.
#[cfg(windows)]
fn exclude_stdio_pipes() -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::{
        Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation},
        Storage::FileSystem::{FILE_TYPE_PIPE, GetFileType},
    };

    for handle in [
        io::stdin().as_raw_handle(),
        io::stdout().as_raw_handle(),
        io::stderr().as_raw_handle(),
    ] {
        // SAFETY: These are borrowed process handles. Only clear inheritance
        // on pipes. The CLI keeps using them and never closes them here.
        unsafe {
            if GetFileType(handle) == FILE_TYPE_PIPE
                && SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) == 0
            {
                return Err(io::Error::last_os_error());
            }
        }
    }
    Ok(())
}

/// Only an attach starts the service. Every other command needs a session
/// that a running service already holds.
fn running() -> Result<Option<Client>, CliError> {
    Ok(Client::connect(&Endpoint::from_env())?)
}

pub(super) fn open(id: SessionId) -> Result<verlet_daemon::Session, CliError> {
    match running()? {
        Some(client) => Ok(client.open(id)?),
        None => Err(running_without(id)),
    }
}

fn running_without(id: SessionId) -> CliError {
    CliError::Stopped(format!("unknown session {id}"))
}

/// Run the service in the foreground until it is idle or interrupted.
pub(super) fn daemon(idle_ms: u64, fake_probes: bool) -> Result<(), CliError> {
    let stop = Stop::default();
    let signal = stop.clone();
    ctrlc::set_handler(move || signal.request()).map_err(io::Error::other)?;
    let server = Server::new(Limits {
        idle: Duration::from_millis(idle_ms),
        ..Limits::default()
    });
    #[cfg(any(feature = "mock", test))]
    if fake_probes {
        server.use_fake_probes();
    }
    #[cfg(not(any(feature = "mock", test)))]
    let _ = fake_probes;
    match server.run(&Endpoint::from_env(), &stop) {
        // Another service won the start. Its clients need nothing from this one.
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => Ok(()),
        result => Ok(result?),
    }
}

/// Create a session that stays until `verlet detach`.
pub(super) fn attach(target: Attach, json: bool, out: &mut impl Write) -> Result<(), CliError> {
    let client = Client::connect_or_start(&Endpoint::from_env(), start)?;
    let attached = client.attach(target, Access::User, true)?;
    if json {
        let mut row = output::targets_json(std::iter::once(&attached.target))[0].take();
        row["session"] = json!(attached.id.to_string());
        row["target"] = row["id"].take();
        row.as_object_mut().expect("a target row").remove("id");
        row["access"] = json!("user");
        row["keep"] = json!(true);
        writeln!(out, "{row}")?;
    } else {
        writeln!(out, "{}", attached.id)?;
    }
    Ok(())
}

pub(super) fn detach(id: SessionId, json: bool, out: &mut impl Write) -> Result<(), CliError> {
    running()?.ok_or_else(|| running_without(id))?.detach(id)?;
    if json {
        writeln!(
            out,
            "{}",
            json!({"session": id.to_string(), "detached": true})
        )?;
    }
    Ok(())
}

pub(super) fn capabilities(
    id: SessionId,
    check: bool,
    json: bool,
    out: &mut impl Write,
) -> Result<(), CliError> {
    let session = open(id)?;
    let entries: Vec<_> = session.discovery().collect();
    super::capabilities(out, &session.target().id, &entries, json)?;
    if check {
        super::check(&entries)?;
    }
    Ok(())
}

pub(super) fn add_signals(
    id: SessionId,
    signals: &[verlet_core::probe::MemorySignal],
    json: bool,
    out: &mut impl Write,
) -> Result<(), CliError> {
    open(id)?.add_probe_signals(signals)?;
    if json {
        let ids = signals.iter().map(|s| s.id.as_str()).collect::<Vec<_>>();
        writeln!(
            out,
            "{}",
            json!({"session": id.to_string(), "signals": ids})
        )?;
    } else {
        for s in signals {
            writeln!(out, "{}", s.id)?;
        }
    }
    Ok(())
}

pub(super) fn diagnostics(
    id: Option<SessionId>,
    json: bool,
    out: &mut impl Write,
) -> Result<(), CliError> {
    use verlet_core::probe::{AttachMode, ProbeDriver, SwdSpeed};

    let live = id
        .map(|id| -> Result<_, CliError> { Ok((id, open(id)?.probe_diagnostics()?)) })
        .transpose()?;
    // A long-running daemon may have been started by a different binary.
    let driver = live
        .as_ref()
        .map_or_else(ProbeDriver::current, |(_, d)| d.driver.clone());
    let mut object = if json {
        json!({"driver": {
            "version": driver.version, "patched": driver.patched,
            "batch_enabled": driver.batch_enabled,
        }})
    } else {
        writeln!(
            out,
            "probe-rs {} ({})  ·  CMSIS-DAP batching {}",
            driver.version,
            if driver.patched {
                "Verlet patch"
            } else {
                "upstream"
            },
            if driver.batch_enabled {
                "available"
            } else {
                "unavailable"
            }
        )?;
        serde_json::Value::Null
    };
    if let Some((id, d)) = live {
        let mode = match d.mode {
            AttachMode::MemAp => "mem-ap",
            AttachMode::Debug => "debug",
        };
        let clock = match d.requested {
            SwdSpeed::Auto => None,
            SwdSpeed::Khz(khz) => Some(khz.get()),
        };
        if json {
            object["session"] = json!(id.to_string());
            object["backend"] = json!(d.backend);
            object["mode"] = json!(mode);
            object["requested_khz"] = json!(clock);
            object["speed_khz"] = json!(d.speed_khz);
            object["batch_active"] = json!(d.batch_active);
            object["payload_bytes_per_sec"] = json!(d.reads.map(|r| r.bytes.to_string()));
            object["read_busy_us_per_sec"] = json!(d.reads.map(|r| r.busy_us.to_string()));
            object["read_errors"] = json!(d.read_errors.to_string());
            object["sources"] = json!(
                d.sources
                    .iter()
                    .map(|s| json!({
                        "capability": s.capability.as_str(),
                        "requested_hz": s.requested_hz, "effective_hz": s.effective_hz,
                        "samples": s.samples.to_string(), "missed": s.missed.to_string()
                    }))
                    .collect::<Vec<_>>()
            );
        } else {
            let request = clock.map_or_else(|| "auto".to_string(), |n| format!("{n} kHz"));
            writeln!(
                out,
                "{}  ·  {mode}  ·  SWD {} kHz (requested {request})  ·  batching {}",
                d.backend,
                d.speed_khz,
                if d.batch_active { "active" } else { "inactive" }
            )?;
            match d.reads {
                Some(r) => write!(
                    out,
                    "{} B/s payload  ·  {:.1}% read busy",
                    r.bytes,
                    r.busy_us as f64 / 10_000.
                )?,
                None => write!(out, "Waiting for the first full second")?,
            }
            writeln!(out, "  ·  {} read errors", d.read_errors)?;
            for s in d.sources {
                let rate = s
                    .effective_hz
                    .map_or_else(|| "…".into(), |hz| hz.to_string());
                writeln!(
                    out,
                    "{}  {rate}/{} Hz  ·  {} samples  ·  {} missed",
                    s.capability, s.requested_hz, s.samples, s.missed
                )?;
            }
        }
    }
    if json {
        writeln!(out, "{object}")?;
    }
    Ok(())
}

pub(super) fn sessions(json: bool, out: &mut impl Write) -> Result<(), CliError> {
    let sessions = match running()? {
        Some(client) => client.sessions()?,
        None => Vec::new(),
    };
    if json {
        let rows: Vec<_> = sessions
            .iter()
            .map(|s| {
                json!({
                    "session": s.id.to_string(),
                    "target": s.target.id.as_str(),
                    "device": s.target.connection.device.to_string(),
                    "interface": s.target.connection.interface.to_string(),
                    "transport": s.target.connection.transport.to_string(),
                    "state": s.state.to_string(),
                    "access": s.access.to_string(),
                    "keep": s.keep,
                })
            })
            .collect();
        writeln!(out, "{}", json!(rows))?;
    } else {
        for s in &sessions {
            let connection = &s.target.connection;
            write!(
                out,
                "{}  {}  {} · {} · {}",
                s.id, s.target.id, connection.device, connection.interface, connection.transport
            )?;
            if s.state == SessionState::Closing {
                write!(out, "  closing")?;
            }
            writeln!(out)?;
        }
    }
    Ok(())
}

pub(super) fn read(
    id: SessionId,
    ids: &[&CapabilityId],
    batch: bool,
    select: &[Selector],
    json: bool,
    out: &mut impl Write,
) -> Result<(), CliError> {
    let session = open(id)?;
    // Finish all reads before writing any output.
    let observations = if batch {
        session.read_many(&ids.iter().copied().cloned().collect::<Vec<_>>())?
    } else {
        ids.iter()
            .map(|key| session.read_selected(key, select))
            .collect::<Result<Vec<_>, _>>()?
    };
    let readings: Vec<_> = observations.iter().map(|o| o.reading()).collect();
    super::write_readings(
        out,
        &session.target().id,
        &readings,
        ids.len() > 1,
        json,
        &symbols::Origins::new(),
    )
}

pub(super) fn watch(
    id: SessionId,
    capability: &CapabilityId,
    select: &[Selector],
    options: WatchOptions,
    count: Option<u64>,
    jsonl: bool,
    out: &mut impl Write,
) -> Result<(), CliError> {
    let session = open(id)?;
    let subscription = session.watch_with(capability, select, options)?;
    // During blocking RPCs leave Ctrl-C to the OS. Once subscribed the
    // timed receive loop can stop cleanly and release the watch.
    super::install_interrupt_handler()?;
    super::watch(out, &session.target().id, subscription, count, jsonl, None)
}
