//! Commands that use a session in the shared `verletd` service.

use std::io::{self, Write};
use std::time::Duration;

use serde_json::json;
use verlet_core::{CapabilityId, Selector, SessionState, WatchOptions};
use verlet_daemon::{Access, Attach, Client, Endpoint, Limits, Server, SessionId, Stop};

use super::{CliError, output, symbols};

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
    let client = Client::connect_or_start(&Endpoint::from_env(), || {
        verlet_daemon::launch_current("daemon")
    })?;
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

fn driver_json(driver: &verlet_core::probe::ProbeDriver) -> serde_json::Value {
    json!({
        "version": driver.version, "patched": driver.patched,
        "batch_enabled": driver.batch_enabled,
    })
}

fn mode_name(mode: verlet_core::probe::AttachMode) -> &'static str {
    match mode {
        verlet_core::probe::AttachMode::MemAp => "mem-ap",
        verlet_core::probe::AttachMode::Debug => "debug",
    }
}

fn requested_khz(speed: verlet_core::probe::SwdSpeed) -> Option<u32> {
    match speed {
        verlet_core::probe::SwdSpeed::Auto => None,
        verlet_core::probe::SwdSpeed::Khz(khz) => Some(khz.get()),
    }
}

/// The driver and transfer statistics of a live probe session.
pub(super) fn probe_json(d: &verlet_core::probe::ProbeDiagnostics) -> serde_json::Value {
    json!({
        "driver": driver_json(&d.driver),
        "backend": d.backend,
        "mode": mode_name(d.mode),
        "requested_khz": requested_khz(d.requested),
        "speed_khz": d.speed_khz,
        "batch_active": d.batch_active,
        "payload_bytes_per_sec": d.reads.map(|r| r.bytes.to_string()),
        "read_busy_us_per_sec": d.reads.map(|r| r.busy_us.to_string()),
        "read_errors": d.read_errors.to_string(),
        "sources": d.sources.iter().map(|s| json!({
            "capability": s.capability.as_str(),
            "requested_hz": s.requested_hz, "effective_hz": s.effective_hz,
            "samples": s.samples.to_string(), "missed": s.missed.to_string()
        })).collect::<Vec<_>>(),
    })
}

pub(super) fn diagnostics(
    id: Option<SessionId>,
    json: bool,
    out: &mut impl Write,
) -> Result<(), CliError> {
    use verlet_core::probe::ProbeDriver;

    let live = id
        .map(|id| -> Result<_, CliError> { Ok((id, open(id)?.probe_diagnostics()?)) })
        .transpose()?;
    if json {
        let object = match &live {
            Some((id, d)) => {
                let mut object = probe_json(d);
                object["session"] = json!(id.to_string());
                object
            }
            None => json!({"driver": driver_json(&ProbeDriver::current())}),
        };
        writeln!(out, "{object}")?;
        return Ok(());
    }
    // A long-running daemon may have been started by a different binary.
    let driver = live
        .as_ref()
        .map_or_else(ProbeDriver::current, |(_, d)| d.driver.clone());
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
    if let Some((_, d)) = live {
        let request =
            requested_khz(d.requested).map_or_else(|| "auto".to_string(), |n| format!("{n} kHz"));
        writeln!(
            out,
            "{}  ·  {}  ·  SWD {} kHz (requested {request})  ·  batching {}",
            d.backend,
            mode_name(d.mode),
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
