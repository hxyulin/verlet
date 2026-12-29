//! Commands that use a session in the shared `verletd` service.

use std::io::{self, Write};
use std::time::Duration;

use serde_json::json;
use verlet_core::{CapabilityId, Selector, SessionState, WatchOptions};
use verlet_daemon::{Access, Attach, Client, Endpoint, Limits, Server, SessionId, Stop};

use super::{Cli, CliError, Command, output, symbols};

pub(super) fn serial_target(cli: &Cli, port: &str, console: bool) -> Result<Attach, CliError> {
    use verlet_core::link::serial::{CONSOLE_BAUD, DEFAULT_BAUD};
    if port.trim().is_empty() {
        return Err(CliError::Arguments("--serial requires a port name"));
    }
    #[cfg(unix)]
    let path = std::path::absolute(port)?
        .into_os_string()
        .into_string()
        .map_err(|_| CliError::Arguments("the serial path must be UTF-8"))?;
    #[cfg(not(unix))]
    let path = port.to_owned();
    let target = cli.target.clone().unwrap_or("board".parse()?);
    Ok(if console {
        Attach::SerialConsole {
            target,
            path,
            baud: cli.baud.unwrap_or(CONSOLE_BAUD),
        }
    } else {
        Attach::Serial {
            target,
            path,
            baud: cli.baud.unwrap_or(DEFAULT_BAUD),
        }
    })
}

/// A short-lived command owns a private connection. Only explicit attach
/// keeps the port open for other clients after the command exits.
pub(super) fn serial(cli: &Cli, port: &str, out: &mut impl Write) -> Result<(), CliError> {
    #[cfg(any(feature = "mock", test))]
    if cli.mocked() {
        return Err(CliError::Arguments(
            "--serial cannot be combined with --mock",
        ));
    }
    if !cli.hardware.is_empty() {
        return Err(CliError::Arguments(
            "--serial accepts no probe, memory or ELF options",
        ));
    }
    let target = serial_target(
        cli,
        port,
        matches!(cli.command, Command::Attach { console: true, .. }),
    )?;
    match &cli.command {
        Command::Attach { json, .. } => return attach(target, *json, out),
        Command::Serve(args) if args.session.is_none() => return args.run(Some(target), out),
        Command::Capabilities {
            session: None,
            catalog: false,
            ..
        }
        | Command::Trace(_)
        | Command::Read { session: None, .. }
        | Command::Sample(super::sample::Sample { session: None, .. })
        | Command::Watch { session: None, .. } => {}
        Command::Record(args) if args.session.is_none() => {
            if args.output.try_exists()? {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "recording already exists",
                )
                .into());
            }
        }
        _ => {
            return Err(CliError::Arguments(
                "use --serial with console, attach, capabilities, read, watch, sample, record, trace or serve, without --session or --catalog",
            ));
        }
    }
    // A triggered foreground capture needs local watches and their receipt clock.
    if let Command::Record(args) = &cli.command
        && args.trigger.is_some()
        && let Attach::Serial { target, path, baud } = &target
    {
        super::install_interrupt_handler()?;
        let runtime = verlet_core::Runtime::new();
        runtime.attach_serial(target.clone(), path, *baud)?;
        return super::run_managed(cli, &runtime, out, &symbols::Origins::new());
    }
    let client = connect_or_start()?;
    let attached = client.attach(target, Access::Private, false)?;
    let session = client.open(attached.id)?;
    match &cli.command {
        Command::Trace(args) => args.run(&session, out),
        Command::Record(args) => args.foreground(&session, out),
        command => super::run_remote(command, &session, out),
    }
}

pub(super) fn connect_or_start() -> Result<Client, CliError> {
    Ok(verlet_daemon::connect_or_start(
        &Endpoint::from_env(),
        || verlet_daemon::launch_current("daemon"),
    )?)
}

pub(super) fn running() -> Result<Option<Client>, CliError> {
    Ok(verlet_daemon::connect(&Endpoint::from_env())?)
}

pub(super) fn open(id: SessionId) -> Result<verlet_daemon::Session, CliError> {
    match running()? {
        Some(client) => Ok(client.open(id)?),
        None => Err(running_without(id)),
    }
}

pub(super) fn running_without(id: SessionId) -> CliError {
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
    let client = connect_or_start()?;
    let attached = client.attach(target, Access::User, true)?;
    report_attach(attached, json, out)
}

pub(super) fn report_attach(
    attached: verlet_daemon::Attached,
    json: bool,
    out: &mut impl Write,
) -> Result<(), CliError> {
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
    command: &Command,
    session: &verlet_daemon::Session,
    check: bool,
    json: bool,
    out: &mut impl Write,
) -> Result<(), CliError> {
    let entries: Vec<_> = session
        .discovery()
        .filter(|(c, _)| command.matches_search(c))
        .collect();
    let full = command.lists_all();
    super::capabilities(out, &session.target().id, &entries, full, json)?;
    if check {
        let (_, stm32) =
            super::peripherals::describe(session.stm32().cloned().unwrap_or_default())?;
        super::check(&entries, &stm32)?;
    }
    Ok(())
}

/// The catalog with the session's actions. One status request reaches the
/// service. Nothing reaches the target and no reader starts.
pub(super) fn map(
    command: &Command,
    session: &verlet_daemon::Session,
    json: bool,
    out: &mut impl Write,
) -> Result<(), CliError> {
    let status = session.status()?;
    let target = session.target();
    let actions = session.actions(&status);
    let entries: Vec<_> = session
        .discovery()
        .filter(|(c, _)| command.matches_search(c))
        .collect();
    if json {
        let map = output::map_json(&session.id().to_string(), target, &entries, &actions);
        writeln!(out, "{map}")?;
        return Ok(());
    }
    output::write_map(out, target, &entries, command.lists_all(), &actions)?;
    // An older service omits the facts that tell a disabled RTT route
    // from an unreported one. Say so instead of leaving a silent gap.
    if status.observations.is_none()
        && status.rtt_address.is_none()
        && target.connection.transport == verlet_core::Transport::Swd
    {
        writeln!(
            out,
            "  read_rtt_up  not reported. This service predates the session map"
        )?;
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

pub(super) fn link_json(status: &verlet_core::link::Status) -> serde_json::Value {
    let info = &status.info;
    let d = &status.diagnostics;
    json!({
        "entries": info.entries,
        "catalog_hash": format!("{:08x}", info.catalog_hash),
        "tick_us": info.tick_us,
        "boot_id": (info.boot_id != 0).then(|| info.boot_id.to_string()),
        "build_id": (info.build_id != [0; 20]).then(|| verlet_core::elf::hex(&info.build_id)),
        "sets": info.sets,
        "set_handles": info.set_handles,
        "queue_bytes": info.queue,
        "max_message": info.max_message,
        "bad_frames": d.bad_frames.to_string(),
        "stale_messages": d.stale_messages.to_string(),
        "device_time_us": d.device_time_us.map(|t| t.to_string()),
        "device_rx_errors": d.device_rx_errors,
        "device_dropped": d.device_dropped.iter().map(|(stream, count)| json!({
            "stream": stream, "count": count
        })).collect::<Vec<_>>(),
    })
}

pub(super) fn diagnostics(
    id: Option<SessionId>,
    json: bool,
    out: &mut impl Write,
) -> Result<(), CliError> {
    use verlet_core::probe::ProbeDriver;

    let live = if let Some(id) = id {
        let session = open(id)?;
        if session.target().connection.interface == verlet_core::Interface::Console {
            let baud = session
                .status()?
                .observations
                .and_then(|o| o.serial_baud)
                .ok_or_else(|| io::Error::other("serial console status unavailable"))?;
            if json {
                writeln!(
                    out,
                    "{}",
                    json!({"session":id.to_string(),"console":{"baud":baud,"receive_only":true}})
                )?;
            } else {
                writeln!(
                    out,
                    "Serial console  ·  {baud} baud  ·  8N1  ·  receive only"
                )?;
            }
            return Ok(());
        }
        if session.target().connection.transport == verlet_core::Transport::Usart {
            let status = session
                .status()?
                .link
                .ok_or_else(|| io::Error::other("serial status unavailable"))?;
            if json {
                let object = json!({"session": id.to_string(), "link": link_json(&status)});
                writeln!(out, "{object}")?;
            } else {
                let info = status.info;
                let d = status.diagnostics;
                writeln!(
                    out,
                    "USART  ·  {} entries  ·  {} µs tick  ·  {} sets of {} handles",
                    info.entries, info.tick_us, info.sets, info.set_handles
                )?;
                writeln!(
                    out,
                    "Host: {} bad frames, {} stale messages",
                    d.bad_frames, d.stale_messages
                )?;
                if let Some(time) = d.device_time_us {
                    writeln!(
                        out,
                        "Device at {time} µs: {} receive errors",
                        d.device_rx_errors
                    )?;
                    for (stream, count) in d.device_dropped {
                        writeln!(out, "Stream {stream}: {count} dropped")?;
                    }
                }
            }
            return Ok(());
        }
        Some((id, session.probe_diagnostics()?))
    } else {
        None
    };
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

pub(super) fn rows(sessions: &[verlet_daemon::SessionSummary]) -> Vec<serde_json::Value> {
    sessions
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
        .collect()
}

pub(super) fn discovery() -> Result<serde_json::Value, CliError> {
    let client = running()?;
    let sessions = match &client {
        Some(client) => client.sessions()?,
        None => Vec::new(),
    };
    let mut report = json!({"daemon_running":client.is_some(),"sessions":rows(&sessions)});
    if sessions.is_empty() {
        report["hint"] = json!({"code":"no_user_sessions","message":"No shared sessions. Start one with verlet attach, or ask the desktop user to turn on Share."});
    }
    Ok(report)
}

/// Inspect the local installation without starting a daemon or claiming a probe.
/// Keep the other source useful when one endpoint is broken.
pub(super) fn doctor(json: bool, out: &mut impl Write) -> Result<(), CliError> {
    let driver = verlet_core::probe::ProbeDriver::current();
    let viewer = crate::serve_assets::Assets::load(None).is_ok();
    let mut report =
        discovery().unwrap_or_else(|e| json!({"sessions":[],"daemon_error":e.to_string()}));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let desktop = match runtime.block_on(verlet_inspect::Client.list()) {
        Ok(list) => list,
        Err(e) => {
            report["desktop_error"] = json!(e.to_string());
            verlet_inspect::Listing {
                partial: true,
                ..Default::default()
            }
        }
    };
    let previous = Endpoint::from_env().previous_daemon();
    if let Some(old) = &previous {
        report["previous_daemon"] = json!({
            "instance": old.instance.to_string(),
            "version": old.version,
            "last_operation": old.last_operation,
            "exit_reason": old.exit_reason,
        });
    }
    report["version"] = json!(env!("CARGO_PKG_VERSION"));
    report["driver"] = driver_json(&driver);
    report["embedded_viewer"] = json!(viewer);
    report["demo"] = json!(cfg!(feature = "mock"));
    report["desktop"] = json!(desktop);
    if desktop.views.is_empty() && !desktop.partial {
        report["desktop"]["hint"] = json!({"code":"no_shared_desktop","message":"No shared tabs. In Verlet, open a tab and turn on Share to allow local apps to inspect and control it."});
    }
    if json {
        writeln!(out, "{report}")?;
        return Ok(());
    }
    writeln!(
        out,
        "Verlet {} · probe-rs {} ({}) · web viewer {}",
        env!("CARGO_PKG_VERSION"),
        driver.version,
        if driver.patched { "patched" } else { "stock" },
        if viewer {
            "included"
        } else {
            "requires --assets"
        }
    )?;
    if let Some(old) = previous {
        writeln!(
            out,
            "Previous daemon {} · version {} · last operation {} · exit {}",
            old.instance, old.version, old.last_operation, old.exit_reason
        )?;
    }
    for key in ["daemon_error", "desktop_error"] {
        if let Some(e) = report[key].as_str() {
            writeln!(out, "{key}  {e}")?;
        }
    }
    if let Some(rows) = report["sessions"].as_array() {
        writeln!(out, "{} shared sessions", rows.len())?;
        for row in rows {
            writeln!(
                out,
                "  {}  {}  {}  {}",
                row["session"].as_str().unwrap(),
                row["target"].as_str().unwrap(),
                row["transport"].as_str().unwrap(),
                row["state"].as_str().unwrap()
            )?;
        }
        if !rows.is_empty() {
            writeln!(out, "Use verlet mcp --sessions for read-only access.")?;
        }
    }
    writeln!(out, "{} shared desktop tabs", desktop.views.len())?;
    for view in &desktop.views {
        writeln!(
            out,
            "  {}  {}  {}",
            view.share_id,
            view.target
                .as_deref()
                .or(view.workspace.as_deref())
                .unwrap_or("Untitled"),
            view.session.as_deref().unwrap_or("")
        )?;
    }
    if desktop.partial {
        writeln!(out, "Some desktop instances did not respond.")?;
    }
    if !desktop.views.is_empty() {
        writeln!(out, "Use verlet mcp for desktop tools, including edits.")?;
    }
    for hint in [&report["hint"], &report["desktop"]["hint"]] {
        if let Some(message) = hint["message"].as_str() {
            writeln!(out, "{message}")?;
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
        let rows = rows(&sessions);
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
    session: &verlet_daemon::Session,
    ids: &[&CapabilityId],
    batch: bool,
    select: &[Selector],
    json: bool,
    array: bool,
    out: &mut impl Write,
) -> Result<(), CliError> {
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
        array || ids.len() > 1,
        json,
        &symbols::Origins::new(),
    )
}

pub(super) fn watch(
    session: &verlet_daemon::Session,
    capability: &CapabilityId,
    select: &[Selector],
    options: WatchOptions,
    count: Option<u64>,
    jsonl: bool,
    out: &mut impl Write,
) -> Result<(), CliError> {
    let subscription = session.watch_with(capability, select, options)?;
    // During blocking RPCs leave Ctrl-C to the OS. Once subscribed the
    // timed receive loop can stop cleanly and release the watch.
    super::install_interrupt_handler()?;
    super::watch(out, &session.target().id, subscription, count, jsonl, None)
}
