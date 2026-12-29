//! Hardware discovery, offline declarations and explicit SWD attachment.

use std::io::Write;
use std::num::NonZeroU32;

use clap::Args;
use serde_json::json;
use verlet_core::elf::ElfIndex;
use verlet_core::probe::board::Endpoint;
use verlet_core::probe::{AttachMode, MemorySignal, ProbeMemory, ProbeSelector, SwdSpeed};
use verlet_core::{CheckedWrite, MemoryRead, MemoryType, Runtime, ScalarType};

use super::symbols::{Origin, Origins};
use super::{Cli, CliError, Command, capabilities, output, path, run_managed};

pub(super) const INSPECT_OPTIONS: &str =
    "inspect takes --chip, --probe, --speed-khz and --elf only";

#[derive(Debug, Args)]
pub(super) struct Hardware {
    #[command(flatten)]
    pub(super) elf: super::symbols::ElfArgs,
    /// Exact probe selector from 'verlet probes'
    #[arg(long, global = true, value_name = "SELECTOR")]
    probe: Option<ProbeSelector>,
    /// Exact chip name for probe-rs or the offline peripheral catalog
    #[arg(long, global = true)]
    chip: Option<String>,
    /// SWD clock in kHz. Omit to try 4000, then 2000, 1000 and 400 on unsupported speed
    #[arg(long, global = true)]
    speed_khz: Option<NonZeroU32>,
    /// Defaults to mem-ap. Debug may halt cores and clear breakpoints on attach and exit
    #[arg(long, global = true, value_parser = mode, value_name = "mem-ap|debug")]
    attach: Option<AttachMode>,
    /// Declare an aligned RAM word. Repeat for more signals. Omit MAX_HZ for read only
    #[arg(long = "f32", global = true, value_parser = signal, value_name = "ID:ADDRESS:UNIT[:MAX_HZ]")]
    signals: Vec<MemorySignal>,
    /// Declare a typed RAM signal. Repeat for more signals. Empty UNIT omits the unit
    #[arg(long, global = true, value_parser = memory, value_name = "ID:TYPE:ADDRESS[:UNIT[:MAX_HZ]]")]
    memory: Vec<MemorySignal>,
    #[command(flatten)]
    view: View,
}

#[derive(Debug, Default, Args)]
pub(super) struct View {
    /// Interpret the selected storage as u8, u16, u32, i8, i16, i32, f32 or bool
    #[arg(long = "as", global = true, value_name = "TYPE")]
    pub as_type: Option<MemoryType>,
    /// Signed byte offset from the selected address, before following pointers
    #[arg(long, global = true, value_parser = displacement, allow_hyphen_values = true, value_name = "BYTES")]
    pub offset: Option<i32>,
    /// Read a 32-bit pointer and add this signed byte offset. Repeat for a chain
    #[arg(long, global = true, value_parser = displacement, allow_hyphen_values = true, value_name = "BYTES")]
    pub deref: Vec<i32>,
}

impl View {
    pub fn is_empty(&self) -> bool {
        self.offset.is_none() && self.deref.is_empty() && self.as_type.is_none()
    }

    pub fn apply(&self, mut read: MemoryRead) -> Result<MemoryRead, CliError> {
        if let Some(ty) = self.as_type {
            read.ty = ty;
        }
        read.deref_offsets.clone_from(&self.deref);
        Ok(read.offset(self.offset.unwrap_or_default())?)
    }
}

impl Hardware {
    fn swd<S>(
        &self,
        target: verlet_core::TargetId,
        chip: &str,
        signals: Vec<S>,
    ) -> Result<verlet_daemon::Swd<S>, CliError> {
        Ok(verlet_daemon::Swd {
            target,
            chip: chip.to_owned(),
            probe: self.probe.clone().ok_or(CliError::Arguments(
                "select an exact --probe from 'verlet probes'",
            ))?,
            speed: self.speed_khz.map(SwdSpeed::Khz).unwrap_or_default(),
            mode: self.attach.unwrap_or_default(),
            signals,
            can: Default::default(),
        })
    }

    /// Everything that an SDK image offers to a shared session.
    fn sdk_target(
        &self,
        target: verlet_core::TargetId,
        chip: &str,
        memory: ProbeMemory,
        signals: Vec<verlet_core::probe::SdkSignal>,
        index: &ElfIndex,
    ) -> Result<verlet_daemon::Attach, CliError> {
        let can = index.can().clone();
        memory
            .with_can(can.clone())
            .sdk_layout(target.clone(), signals.clone())?;
        let swd = verlet_daemon::Swd {
            can,
            ..self.swd(target, chip, signals)?
        };
        Ok(verlet_daemon::Attach::Sdk(swd, index.stm32().clone()))
    }

    pub(super) fn check_console_options(&self) -> Result<(), CliError> {
        if self.chip.is_some() || !self.no_probe_options() {
            return Err(CliError::Arguments(
                "a console session takes no probe or memory options",
            ));
        }
        Ok(())
    }

    pub(super) fn rtt_target(
        &self,
        target: Option<verlet_core::TargetId>,
        image: Option<&[u8]>,
        address: u64,
    ) -> Result<verlet_daemon::Attach, CliError> {
        if !self.view.is_empty() {
            return Err(CliError::Arguments("RTT takes no memory view options"));
        }
        let chip = self.chip.as_deref().ok_or(CliError::Arguments(
            "RTT requires --chip and --probe or --session",
        ))?;
        let target = target.unwrap_or("board".parse()?);
        let memory = ProbeMemory::new(chip)?.with_rtt(address)?;
        let mut signals = self.signals.clone();
        signals.extend_from_slice(&self.memory);
        if let Some(image) = image {
            let index = ElfIndex::from_bytes(image)?;
            let sdk: Vec<_> = index
                .firmware()?
                .iter()
                .filter_map(|item| item.sdk_signal())
                .collect();
            let observed = !index.can().observers().is_empty();
            if !sdk.is_empty() || (observed && signals.is_empty()) {
                if !signals.is_empty() {
                    return Err(CliError::Arguments(
                        "SDK signals cannot be mixed with manual layouts",
                    ));
                }
                return self.sdk_target(target, chip, memory, sdk, &index);
            }
        }
        memory.layout(target.clone(), signals.clone())?;
        Ok(verlet_daemon::Attach::Swd(self.swd(target, chip, signals)?))
    }

    /// The chip and image of an offline lookup, which takes no other option.
    pub(super) fn offline(&self) -> Result<(Option<&str>, Option<ElfIndex>), CliError> {
        if !self.no_probe_options() || !(self.elf.is_empty() || self.elf.sdk()) {
            return Err(CliError::Arguments(super::peripherals::OFFLINE));
        }
        let image = self.elf.sdk().then(|| self.elf.open()).transpose()?;
        Ok((self.chip.as_deref(), image))
    }

    /// Board commands choose their own attachment and take no signals.
    pub(super) fn board(&self) -> Result<super::board::Options<'_>, CliError> {
        if self.attach.is_some()
            || !self.signals.is_empty()
            || !self.memory.is_empty()
            || !self.view.is_empty()
            || !(self.elf.is_empty() || self.elf.sdk())
        {
            return Err(CliError::Arguments(
                "board commands take --chip, --probe, --speed-khz and --elf only",
            ));
        }
        Ok(super::board::Options {
            chip: self
                .chip
                .as_deref()
                .ok_or(CliError::Arguments("board commands need an exact --chip"))?,
            endpoint: self.probe.clone().map(|probe| {
                Endpoint::Swd(probe, self.speed_khz.map(SwdSpeed::Khz).unwrap_or_default())
            }),
            image: self.elf.console_image()?,
        })
    }

    /// The image for a session's board, which fixes the chip and the probe.
    pub(super) fn session_image(&self) -> Result<Option<Vec<u8>>, CliError> {
        if self.chip.is_some()
            || !self.no_probe_options()
            || !(self.elf.is_empty() || self.elf.sdk())
        {
            return Err(CliError::Arguments(super::board::SESSION_OPTIONS));
        }
        self.elf.console_image()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.chip.is_none() && self.empty_except_chip()
    }

    fn empty_except_chip(&self) -> bool {
        self.elf.is_empty() && self.no_probe_options()
    }

    fn no_probe_options(&self) -> bool {
        self.probe.is_none()
            && self.speed_khz.is_none()
            && self.attach.is_none()
            && self.signals.is_empty()
            && self.memory.is_empty()
            && self.view.is_empty()
    }
}

impl Cli {
    pub(super) fn board_options(&self) -> Result<super::board::Options<'_>, CliError> {
        let hw = &self.hardware;
        #[cfg(any(feature = "mock", test))]
        if self.mocked() {
            use verlet_core::probe::board::MockBoard;
            if !hw.no_probe_options() || hw.chip.is_some() {
                return Err(CliError::Arguments(
                    "a mock board cannot use --chip or probe options",
                ));
            }
            if self.mock_profile.is_some()
                && !super::mock::local(self)?
                    .open()?
                    .chip()
                    .is_some_and(|n| n.eq_ignore_ascii_case(MockBoard::CHIP))
            {
                return Err(CliError::Arguments(
                    "mock board tools require an STM32H723VG profile",
                ));
            }
            let needs_elf = match &self.command {
                Command::Board(args) => args.command.needs_image(),
                Command::Inspect(args) => args.command.needs_image(),
                _ => false,
            };
            return Ok(super::board::Options {
                chip: MockBoard::CHIP,
                endpoint: Some(Endpoint::Mock(MockBoard::new()?)),
                image: hw
                    .elf
                    .console_image()?
                    .or_else(|| needs_elf.then(|| MockBoard::ELF.to_vec())),
            });
        }
        if !matches!(self.command, Command::Inspect(_)) {
            return hw.board();
        }
        if hw.attach.is_some() {
            return Err(CliError::Arguments(
                "inspect always uses mem-ap, because a debug attach clears breakpoints and fault evidence",
            ));
        }
        hw.board().map_err(|error| match error {
            CliError::Arguments(_) if hw.chip.is_none() => {
                CliError::Arguments("inspect needs an exact --chip")
            }
            CliError::Arguments(_) => CliError::Arguments(INSPECT_OPTIONS),
            other => other,
        })
    }
}

fn mode(text: &str) -> Result<AttachMode, &'static str> {
    match text {
        "mem-ap" => Ok(AttachMode::MemAp),
        "debug" => Ok(AttachMode::Debug),
        _ => Err("expected mem-ap or debug"),
    }
}

pub(super) fn address(text: &str) -> Result<u64, &'static str> {
    match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16),
        None => text.parse(),
    }
    .map_err(|_| "expected a decimal or 0x-prefixed RAM address")
}

fn displacement(text: &str) -> Result<i32, &'static str> {
    let magnitude = address(text.strip_prefix(['-', '+']).unwrap_or(text))?;
    let value = i128::from(magnitude);
    i32::try_from(if text.starts_with('-') { -value } else { value })
        .map_err(|_| "offset must fit in a signed 32-bit integer")
}

fn signal(text: &str) -> Result<MemorySignal, &'static str> {
    let (id, rest) = text
        .split_once(':')
        .ok_or("expected ID:ADDRESS:UNIT[:MAX_HZ]")?;
    let signal = memory(&format!("{id}:f32:{rest}"))?;
    if signal.unit.is_none() {
        return Err("expected a unit for --f32");
    }
    Ok(signal)
}

fn memory(text: &str) -> Result<MemorySignal, &'static str> {
    let mut fields = text.split(':');
    let format = "expected ID:TYPE:ADDRESS[:UNIT[:MAX_HZ]]";
    let id = fields
        .next()
        .ok_or(format)?
        .parse()
        .map_err(|_| "invalid signal ID")?;
    let ty = fields
        .next()
        .ok_or(format)?
        .parse()
        .map_err(|_| "expected u8, u16, u32, i8, i16, i32, f32 or bool")?;
    let read = MemoryRead::at(address(fields.next().ok_or(format)?)?, ty);
    let unit = fields
        .next()
        .filter(|s| !s.is_empty())
        .map(str::parse)
        .transpose()
        .map_err(|_| "invalid unit")?;
    let max_rate_hz = fields
        .next()
        .map(str::parse)
        .transpose()
        .map_err(|_| "invalid maximum rate")?;
    if fields.next().is_some() {
        return Err(format);
    }
    Ok(MemorySignal {
        id,
        read,
        unit,
        max_rate_hz,
    })
}

fn sdk_capabilities(
    cli: &Cli,
    catalog: bool,
    check: bool,
    json: bool,
    out: &mut impl Write,
) -> Result<(), CliError> {
    let hw = &cli.hardware;
    if check && hw.chip.is_none() {
        // Without a memory map every binding stays `unknown`.
        return Err(CliError::Arguments(
            "capabilities --check on an ELF needs --chip to check each address",
        ));
    }
    let index = hw.elf.open()?;
    let firmware = index.firmware()?;
    let target = cli.target.clone().unwrap_or("board".parse()?);
    let chip = hw.chip.as_deref().map(ProbeMemory::new).transpose()?;
    let mut rows = Vec::new();
    for item in firmware {
        if !cli.command.matches_search(item.declaration()) {
            continue;
        }
        let bindings = if catalog {
            vec![]
        } else {
            item.probe_bindings(chip.as_ref())
        };
        rows.push((item.declaration(), bindings));
    }
    let entries = rows
        .iter()
        .map(|(cap, bindings)| (*cap, bindings.as_slice()))
        .collect::<Vec<_>>();
    capabilities(out, &target, &entries, cli.command.lists_all(), json)?;
    if !json {
        for problem in index.variant_problems() {
            writeln!(out, "Warning: {problem}")?;
        }
    }
    if check && !index.variant_problems().is_empty() {
        return Err(verlet_core::elf::Error::Invalid(index.variant_problems().join("; ")).into());
    }
    if !json && !catalog && entries.iter().any(|(_, b)| b.is_empty()) {
        writeln!(
            out,
            "Only operations marked ‘via swd’ have a probe binding."
        )?;
    }
    if check {
        let mut stm32 = index.stm32().clone();
        if let Some(chip) = &hw.chip {
            stm32 = stm32.check_chip(chip);
        }
        let (_, stm32) = super::peripherals::describe(stm32)?;
        super::check(&entries, &stm32)?;
    }
    Ok(())
}

pub(super) fn run(cli: &Cli, out: &mut impl Write) -> Result<(), CliError> {
    let hw = &cli.hardware;
    let mut signals = hw.signals.clone();
    signals.extend_from_slice(&hw.memory);
    if let Command::AddSignals { session, json } = cli.command {
        if signals.is_empty()
            || cli.target.is_some()
            || hw.chip.is_some()
            || hw.probe.is_some()
            || hw.speed_khz.is_some()
            || hw.attach.is_some()
            || !hw.elf.is_empty()
            || !hw.view.is_empty()
        {
            return Err(CliError::Arguments(
                "add-signals takes only --memory or --f32 declarations and a session",
            ));
        }
        return super::service::add_signals(session, &signals, json, out);
    }
    if let Command::Symbols {
        query,
        members,
        json,
    } = &cli.command
    {
        if hw.probe.is_some()
            || hw.speed_khz.is_some()
            || hw.attach.is_some()
            || cli.target.is_some()
            || !signals.is_empty()
        {
            return Err(CliError::Arguments(
                "symbols accepts only ELF options and an optional --chip",
            ));
        }
        return hw.elf.list(
            query.as_deref(),
            hw.chip.as_deref(),
            &hw.view,
            *members,
            *json,
            out,
        );
    }
    if matches!(cli.command, Command::Write { .. }) && !hw.elf.sdk() {
        return Err(CliError::Arguments(
            "write requires a firmware --elf without a symbol selection",
        ));
    }
    if hw.elf.sdk() {
        if !hw.view.is_empty()
            || !signals.is_empty()
            || matches!(cli.command, Command::WriteRam { .. })
        {
            return Err(CliError::Arguments(
                "SDK signals cannot be edited or mixed with manual layouts or views",
            ));
        }
        if let Command::Capabilities {
            catalog,
            check,
            json,
            ..
        } = cli.command
        {
            return sdk_capabilities(cli, catalog, check, json, out);
        }
    }
    if matches!(cli.command, Command::WriteRam { .. }) && !hw.view.is_empty() {
        return Err(CliError::Arguments(
            "RAM edits require a direct scalar without --as, --offset or --deref",
        ));
    }
    if (!hw.elf.is_empty() || !hw.view.is_empty())
        && !(hw.elf.sdk() && matches!(cli.command, Command::Attach { .. } | Command::Serve(_)))
        && !matches!(
            cli.command,
            Command::Read { .. }
                | Command::Watch { .. }
                | Command::Sample(_)
                | Command::Record(_)
                | Command::Write { .. }
                | Command::WriteRam { .. }
        )
    {
        return Err(CliError::Arguments(
            "use ELF options with symbols, capabilities, read, watch, sample, record, write or write-ram",
        ));
    }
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
        "provide --chip with --memory, --f32 or --elf",
    ))?;
    if signals.is_empty() && hw.elf.is_empty() {
        return Err(CliError::Arguments("provide --memory, --f32 or --elf"));
    }
    let target = cli.target.clone().unwrap_or("board".parse()?);
    let memory = ProbeMemory::new(chip)?;
    let mut origins = Origins::new();
    for signal in &mut signals {
        let declared = signal.read.ty;
        let mut offset = None;
        if hw.elf.is_empty()
            && let Command::Read { id, .. }
            | Command::Sample(super::sample::Sample { id, .. })
            | Command::Watch { id, .. }
            | Command::Record(super::capture::Record { id, .. }) = &cli.command
            && signal.id == *id
        {
            signal.read = hw.view.apply(signal.read.clone())?;
            offset = hw.view.offset;
        }
        origins.insert(
            signal.id.clone(),
            Origin::manual(signal.read.clone(), declared, offset),
        );
    }
    if !hw.elf.is_empty() && !hw.elf.sdk() {
        let (signal, origin) = hw.elf.bind(&cli.command, &memory, &hw.view)?;
        origins.insert(signal.id.clone(), origin);
        signals.push(signal);
    }
    if let Command::Attach { .. } | Command::Serve(_) = cli.command {
        let attach = if hw.elf.sdk() {
            let index = hw.elf.open()?;
            let sdk = index
                .firmware()?
                .iter()
                .filter_map(|item| item.sdk_signal())
                .collect::<Vec<_>>();
            if sdk.is_empty() && index.can().observers().is_empty() {
                return Err(CliError::Arguments("no live SDK declarations in this ELF"));
            }
            hw.sdk_target(target, chip, memory, sdk, &index)?
        } else {
            memory.layout(target.clone(), signals.clone())?;
            verlet_daemon::Attach::Swd(hw.swd(target, chip, signals)?)
        };
        return match &cli.command {
            Command::Serve(args) => args.run(Some(attach), out),
            Command::Attach { json, .. } => super::service::attach(attach, *json, out),
            _ => unreachable!("checked above"),
        };
    }
    let mut edit_type = ScalarType::F32;
    let entries = if hw.elf.sdk() {
        hw.elf.sdk_entries(&cli.command, &mut origins)?
    } else if let Command::WriteRam { id, .. } = &cli.command {
        if signals.len() != 1 || signals[0].id != *id {
            return Err(CliError::Arguments(
                "select exactly one RAM scalar with the requested ID",
            ));
        }
        let signal = signals.remove(0);
        edit_type = ScalarType::from(signal.read.ty);
        vec![
            signal
                .into_debug_parameter()
                .with_identity(origins[id].identity()),
        ]
    } else {
        signals
            .into_iter()
            .map(|s| {
                let identity = origins[&s.id].identity();
                verlet_core::probe::ProbeEntry::from(s).with_identity(identity)
            })
            .collect()
    };
    let replacement = match &cli.command {
        Command::Write {
            session: _,
            id,
            expect,
            value,
            json,
        }
        | Command::WriteRam {
            id,
            expect,
            value,
            json,
        } => {
            let parse = |s: &str| {
                edit_type.parse_input(s).ok_or(CliError::Arguments(
                    "expected finite values at the selected scalar type and width",
                ))
            };
            Some((id, *json, parse(expect)?, parse(value)?))
        }
        _ => None,
    };
    let layout = memory.layout_entries(target.clone(), entries)?;
    if let Some((id, _, _, value)) = &replacement {
        let input = layout
            .discovery()
            .find(|(c, _)| &c.id == *id)
            .and_then(|(c, _)| c.signature(verlet_core::Operation::Write))
            .and_then(verlet_core::Signature::input)
            .ok_or(CliError::Arguments("no write descriptor for selection"))?;
        if !input.accepts_input(value) {
            return Err(CliError::Arguments(
                "replacement violates the declared parameter limits",
            ));
        }
    }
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
        Command::Capabilities {
            catalog,
            check,
            json,
            ..
        } => {
            let entries = layout
                .discovery()
                .filter(|(cap, _)| cli.command.matches_search(cap))
                .map(|(cap, bindings)| (cap, if *catalog { &[][..] } else { bindings }))
                .collect::<Vec<_>>();
            let full = cli.command.lists_all();
            capabilities(out, &layout.target().id, &entries, full, *json)?;
            if *check {
                super::check(&entries, &Default::default())?;
            }
            return Ok(());
        }
        Command::Read {
            id,
            additional,
            select,
            ..
        } => {
            super::usage::validate(id, additional, layout.discovery().map(|(c, _)| &c.id))?;
            for key in std::iter::once(id).chain(additional) {
                layout.validate_request(key, path(select), None)?;
            }
        }
        Command::Watch {
            id,
            select,
            options,
            ..
        } => layout.validate_request(id, path(select), Some(options.options()))?,
        Command::Sample(args) => {
            for key in std::iter::once(&args.id).chain(&args.additional) {
                layout.validate_request(key, &[], Some(args.options.options()))?;
            }
        }
        Command::Record(args) => {
            for key in std::iter::once(&args.id).chain(&args.additional) {
                layout.validate_request(key, path(&args.select), Some(args.options.options()))?;
            }
        }
        Command::Write { .. } | Command::WriteRam { .. } => {}
        Command::Attach { .. }
        | Command::Serve(_)
        | Command::AddSignals { .. }
        | Command::Desktop(_)
        | Command::Mcp { .. }
        | Command::Recover { .. }
        | Command::Replay(_)
        | Command::Rtt(_)
        | Command::Can(_)
        | Command::Console(_)
        | Command::Trace(_)
        | Command::Probes { .. }
        | Command::Build(_)
        | Command::Board(_)
        | Command::Inspect(_)
        | Command::Peripherals(_)
        | Command::Symbols { .. }
        | Command::Detach { .. }
        | Command::Recordings(_)
        | Command::Status(_)
        | Command::Remote(_)
        | Command::RemoteHost(_)
        | Command::Invoke { .. }
        | Command::Journal { .. }
        | Command::Diagnostics { .. }
        | Command::Doctor { .. }
        | Command::Sessions { .. }
        | Command::Host { .. }
        | Command::Daemon { .. } => {
            unreachable!("handled before layout validation")
        }
    }
    let probe = hw.probe.clone().ok_or(CliError::Arguments(
        "select an exact --probe from 'verlet probes'",
    ))?;
    let speed = hw.speed_khz.map(SwdSpeed::Khz).unwrap_or_default();
    let mode = hw.attach.unwrap_or_default();
    if super::INTERRUPTED.load(std::sync::atomic::Ordering::Relaxed) {
        return Ok(());
    }
    let runtime = Runtime::new();
    let sid = runtime.attach_probe(layout, probe, speed, mode)?;
    if let Some(identity) = runtime.client().open(sid)?.firmware_identity() {
        for origin in origins.values_mut() {
            origin.verify(identity);
        }
    }
    if let Some((id, json, expected, value)) = replacement {
        let result = (|| {
            let session = runtime.client().open(sid)?;
            let outcome = session.write_checked_if(id, &expected, value.clone(), || {
                !super::INTERRUPTED.load(std::sync::atomic::Ordering::Relaxed)
            })?;
            report_edit(out, id, &value, outcome, json, &origins[id], hw.elf.sdk())
        })();
        return result.and(runtime.shutdown().map_err(CliError::from));
    }
    run_managed(cli, &runtime, out, &origins)
}

fn report_edit(
    out: &mut impl Write,
    id: &verlet_core::CapabilityId,
    value: &verlet_core::Value,
    outcome: CheckedWrite,
    json: bool,
    origin: &Origin,
    sdk: bool,
) -> Result<(), CliError> {
    let status = super::operations::write_status(id, value, outcome.into(), sdk)?;
    if json {
        writeln!(
            out,
            "{}",
            json!({"id":id.as_str(), "binding":if sdk {"swd-parameter"} else {"debug-ram"}, "status":status, "value":output::value_json(value), "origin": origin.json()})
        )?;
    } else {
        origin.write(out)?;
        let label = if sdk { "SDK" } else { "RAM" };
        writeln!(out, "{id} = {value} · {label} {status}")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use verlet_core::{SourceError, Value};

    #[test]
    fn ram_output_distinguishes_conflicts_mismatches_and_unknown_readback() {
        let origin = Origin::manual(
            MemoryRead::at(0x2400_0000, MemoryType::F32),
            MemoryType::F32,
            None,
        );
        let requested = Value::F32(1.5);
        let id = "gain".parse().unwrap();
        let report = |result| {
            let mut out = vec![];
            report_edit(&mut out, &id, &requested, result, true, &origin, false)?;
            Ok::<serde_json::Value, CliError>(serde_json::from_slice(&out).unwrap())
        };
        let applied = |readback| CheckedWrite::Applied { readback };
        assert_eq!(
            report(CheckedWrite::Unchanged).unwrap()["status"],
            "unchanged"
        );
        assert_eq!(
            report(applied(Ok(requested.clone()))).unwrap()["status"],
            "verified"
        );
        assert_eq!(
            report(CheckedWrite::Conflict(Value::F32(0.)))
                .unwrap_err()
                .code(),
            "ram_conflict"
        );
        assert_eq!(
            report(applied(Ok(Value::F32(0.)))).unwrap_err().code(),
            "ram_mismatch"
        );
        assert_eq!(
            report(applied(Err(verlet_core::Error::Source(
                SourceError::Disconnected
            ))))
            .unwrap_err()
            .code(),
            "ram_unverified"
        );
    }
}
