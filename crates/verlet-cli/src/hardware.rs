//! Hardware discovery, offline declarations and explicit SWD attachment.

use std::io::Write;
use std::num::NonZeroU32;

use clap::Args;
use serde_json::json;
use verlet_core::Runtime;
use verlet_core::probe::{AttachMode, F32Signal, ProbeLayout, ProbeSelector};

use super::{Cli, CliError, Command, capabilities, output, path, run_managed};

#[derive(Debug, Args)]
pub(super) struct Hardware {
    /// Exact probe selector from 'verlet probes'
    #[arg(long, global = true, value_name = "SELECTOR")]
    probe: Option<ProbeSelector>,
    /// Exact chip name from the probe-rs target registry
    #[arg(long, global = true)]
    chip: Option<String>,
    /// Requested SWD clock in kHz
    #[arg(long, global = true)]
    speed_khz: Option<NonZeroU32>,
    /// Explicit mode. Debug may halt cores and clear breakpoints on attach and exit
    #[arg(long, global = true, value_parser = mode, value_name = "mem-ap|debug")]
    attach: Option<AttachMode>,
    /// Declare an aligned RAM word. Repeat for more signals. Omit MAX_HZ for read only
    #[arg(long = "f32", global = true, value_parser = signal, value_name = "ID:ADDRESS:UNIT[:MAX_HZ]")]
    signals: Vec<F32Signal>,
}

impl Hardware {
    pub(super) fn is_empty(&self) -> bool {
        self.probe.is_none()
            && self.chip.is_none()
            && self.speed_khz.is_none()
            && self.attach.is_none()
            && self.signals.is_empty()
    }
}

fn mode(text: &str) -> Result<AttachMode, &'static str> {
    match text {
        "mem-ap" => Ok(AttachMode::MemAp),
        "debug" => Ok(AttachMode::Debug),
        _ => Err("expected mem-ap or debug"),
    }
}

fn signal(text: &str) -> Result<F32Signal, &'static str> {
    let mut fields = text.split(':');
    let format = "expected ID:ADDRESS:UNIT[:MAX_HZ]";
    let id = fields
        .next()
        .ok_or(format)?
        .parse()
        .map_err(|_| "invalid signal ID")?;
    let address = fields.next().ok_or(format)?;
    let address = match address
        .strip_prefix("0x")
        .or_else(|| address.strip_prefix("0X"))
    {
        Some(hex) => u64::from_str_radix(hex, 16),
        None => address.parse(),
    }
    .map_err(|_| "expected a decimal or 0x-prefixed RAM address")?;
    let unit = fields
        .next()
        .ok_or(format)?
        .parse()
        .map_err(|_| "invalid unit")?;
    let max_rate_hz = fields
        .next()
        .map(str::parse)
        .transpose()
        .map_err(|_| "invalid maximum rate")?;
    if fields.next().is_some() {
        return Err(format);
    }
    Ok(F32Signal {
        id,
        address,
        unit,
        max_rate_hz,
    })
}

pub(super) fn run(cli: &Cli, out: &mut impl Write) -> Result<(), CliError> {
    let hw = &cli.hardware;
    if let Command::Probes { json } = cli.command {
        if !hw.is_empty() || cli.target.is_some() {
            return Err(CliError::Arguments(
                "probes takes no layout or attachment options",
            ));
        }
        let selectors = ProbeSelector::list();
        if json {
            let rows: Vec<_> = selectors
                .iter()
                .map(|s| json!({"selector": s.to_string()}))
                .collect();
            writeln!(out, "{}", json!(rows))?;
        } else {
            for selector in selectors {
                writeln!(out, "{selector}")?;
            }
        }
        return Ok(());
    }
    if let Command::Targets { json } = cli.command
        && hw.is_empty()
        && cli.target.is_none()
    {
        if json {
            writeln!(out, "[]")?;
        }
        return Ok(());
    }
    let chip = hw.chip.as_deref().ok_or(CliError::Arguments(
        "provide --chip and at least one --f32 declaration",
    ))?;
    if hw.signals.is_empty() {
        return Err(CliError::Arguments(
            "provide at least one --f32 declaration",
        ));
    }
    let target = cli.target.clone().unwrap_or("board".parse()?);
    let layout = ProbeLayout::new(target, chip, hw.signals.clone())?;
    match &cli.command {
        Command::Targets { json } => {
            let target = layout.target();
            if *json {
                writeln!(out, "{}", output::targets_json(std::iter::once(target)))?;
            } else {
                output::write_targets(out, &[target])?;
            }
            return Ok(());
        }
        Command::Capabilities { catalog, json } => {
            let entries = layout
                .discovery()
                .map(|(cap, bindings)| (cap, if *catalog { &[][..] } else { bindings }))
                .collect::<Vec<_>>();
            capabilities(out, &layout.target().id, &entries, *json)?;
            return Ok(());
        }
        Command::Read { id, select, .. } => layout.validate_request(id, path(select), None)?,
        Command::Watch {
            id,
            select,
            options,
            ..
        } => layout.validate_request(id, path(select), Some(options.options()))?,
        Command::Probes { .. } => unreachable!("handled before layout validation"),
    }
    let probe = hw.probe.clone().ok_or(CliError::Arguments(
        "select an exact --probe from 'verlet probes'",
    ))?;
    let speed = hw
        .speed_khz
        .ok_or(CliError::Arguments("provide a nonzero --speed-khz"))?;
    let mode = hw.attach.ok_or(CliError::Arguments(
        "choose --attach mem-ap or --attach debug explicitly",
    ))?;
    if super::INTERRUPTED.load(std::sync::atomic::Ordering::Relaxed) {
        return Ok(());
    }
    let runtime = Runtime::new();
    runtime.attach_probe(layout, probe, speed, mode)?;
    run_managed(cli, &runtime, out)
}
