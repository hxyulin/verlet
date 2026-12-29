//! Offline ELF inspection and one explicit, host-supplied SWD declaration.

use super::hardware::View;
use super::{CliError, Command, FieldPath, output, parse_path, path};
use clap::Args;
use serde_json::{Value as Json, json};
use std::{
    io::{self, Write},
    path::PathBuf,
};
use verlet_core::{
    MemoryRead, MemoryType, Selector, Unit,
    elf::{
        Alternative, Artifact, ElfIndex, Encoding, Guard, Member, Problem, Symbol, SymbolId,
        SymbolQuery, TAG, Tag, TypeInfo, escaped, hex,
    },
    probe::{MemorySignal, ProbeMemory},
};

#[derive(Debug, Args)]
pub(super) struct ElfArgs {
    /// Firmware image to inspect for static signals
    #[arg(long, global = true, value_name = "FILE")]
    elf: Option<PathBuf>,
    /// Exact qualified C, C++ or Rust name
    #[arg(long, global = true)]
    symbol: Option<String>,
    /// Exact linker spelling
    #[arg(long, global = true)]
    linkage: Option<String>,
    /// Definition ID from this ELF snapshot
    #[arg(long, global = true)]
    symbol_id: Option<SymbolId>,
    /// Physical member within a definition, e.g. `motors[1].current`
    #[arg(long, global = true, value_parser = parse_path, value_name = "PATH")]
    member: Option<FieldPath>,
    /// Annotate an ELF-derived read or watch
    #[arg(long, global = true)]
    unit: Option<Unit>,
}

fn artifact(a: &Artifact) -> Json {
    let loads: Vec<_> = a
        .loads
        .iter()
        .map(|r| json!({"start":format!("{:#x}",r.start),"end":format!("{:#x}",r.end)}))
        .collect();
    json!({
        "sha256": a.fingerprint(),
        "build_id": a.build_id.as_deref().map(hex),
        "machine": format!("{:?}", a.machine),
        "endian": if a.little_endian { "little" } else { "big" },
        "address_bits": a.address_bits,
        "executable": a.executable,
        "loads": loads,
        "match": "unverified",
    })
}

fn type_json(ty: &TypeInfo) -> Json {
    let mut row = json!({
        "name": ty.name,
        "encoding": format!("{:?}", ty.encoding).to_lowercase(),
        "size": ty.size,
        "count": ty.count,
        "stride": ty.stride,
    });
    if let Encoding::Enum { signed } = ty.encoding {
        row["encoding"] = json!("enum");
        row["signed"] = json!(signed);
    }
    row
}

/// Follow the value convention. Tags stored in 64 bits become decimal strings.
fn tag_json(value: i128, size: Option<u64>) -> Json {
    match i64::try_from(value) {
        Ok(value) if size.is_some_and(|s| s <= 4) => json!(value),
        _ => json!(value.to_string()),
    }
}

fn alternative_json(alternative: &Alternative, size: Option<u64>) -> Json {
    match &alternative.tag {
        Tag::Is(value) => json!({"name": alternative.name, "tag": tag_json(*value, size)}),
        Tag::Except(values) => {
            let values: Vec<_> = values.iter().map(|&v| tag_json(v, size)).collect();
            json!({"name": alternative.name, "except": values})
        }
    }
}

fn alternatives_json(alternatives: &[Alternative], size: Option<u64>) -> Json {
    alternatives
        .iter()
        .map(|a| alternative_json(a, size))
        .collect()
}

fn guard_json(guard: &Guard) -> Json {
    let mut row = alternative_json(&guard.variant, guard.ty.size);
    row["step"] = json!(guard.step);
    row["address"] = json!(guard.address.map(|a| format!("{a:#x}")));
    row["type"] = type_json(&guard.ty);
    row
}

/// Name a few tags inline. Exact inspection and JSON list every tag.
fn alternatives_text(alternatives: &[Alternative]) -> String {
    let mut text: Vec<_> = alternatives
        .iter()
        .take(6)
        .map(|a| match &a.tag {
            Tag::Is(value) => format!("{value} {}", a.name),
            Tag::Except(_) => format!("other {}", a.name),
        })
        .collect();
    if alternatives.len() > text.len() {
        text.push(format!("{} more", alternatives.len() - text.len()));
    }
    text.join(", ")
}

fn guard_text(root: &Symbol, path: &[Selector], guards: &[Guard]) -> String {
    let conditions: Vec<_> = guards
        .iter()
        .map(|guard| {
            let owner = root.full_path(&path[..guard.step]);
            let test = match &guard.variant.tag {
                Tag::Is(value) => format!("is {value}"),
                Tag::Except(values) => {
                    let values: Vec<_> = values.iter().map(i128::to_string).collect();
                    format!("is not {}", values.join(" or "))
                }
            };
            format!("{owner}.{TAG} {test}")
        })
        .collect();
    conditions.join(" and ")
}

pub(super) type Origins = std::collections::HashMap<verlet_core::CapabilityId, Origin>;

pub(super) struct Origin {
    read: MemoryRead,
    offset: Option<i32>,
    explicit: bool,
    declared: Option<String>,
    elf: Option<ElfOrigin>,
}

struct ElfOrigin {
    sdk: Option<verlet_core::elf::SignalSource>,
    identity: Option<verlet_core::Identity>,
    artifact: Json,
    id: SymbolId,
    name: String,
    full_path: String,
    display_path: String,
    path: Vec<Selector>,
    union_steps: Vec<usize>,
    alternatives: Vec<Alternative>,
    tag_size: Option<u64>,
    guards: Vec<Guard>,
}

impl Origin {
    pub fn manual(read: MemoryRead, declared: MemoryType, offset: Option<i32>) -> Self {
        Self {
            explicit: true,
            declared: (declared != read.ty).then(|| declared.to_string()),
            read,
            offset,
            elf: None,
        }
    }

    pub fn identity(&self) -> Option<verlet_core::Identity> {
        self.elf.as_ref()?.identity
    }

    pub fn verify(&mut self, live: verlet_core::probe::FirmwareIdentity) {
        if let Some(elf) = &mut self.elf
            && elf.identity.is_some_and(|id| id.build_id == live.build_id)
        {
            elf.artifact["match"] = json!("verified");
            elf.artifact["boot_id"] = if live.boot_id == 0 {
                Json::Null
            } else {
                json!(live.boot_id.to_string())
            };
        }
    }

    pub fn json(&self) -> Json {
        let mut origin = json!({
            "source": if self.elf.is_some() { "elf" } else { "manual" },
            "type": self.read.ty.to_string(),
            "declared_type": self.declared,
            "explicit_type": self.explicit,
        });
        if self.read.deref_offsets.is_empty() {
            origin["address"] = json!(format!("{:#x}", self.read.address));
        } else {
            origin["pointer_address"] = json!(format!("{:#x}", self.read.address));
            origin["deref_offsets"] = json!(self.read.deref_offsets);
        }
        if let Some(offset) = self.offset {
            origin["offset"] = json!(offset);
        }
        if let Some(elf) = &self.elf {
            if let Some(source) = elf.sdk {
                origin["sdk_source"] = json!(source);
            }
            origin["artifact"] = elf.artifact.clone();
            origin["match"] = elf.artifact["match"].clone();
            origin["symbol_id"] = json!(elf.id.to_string());
            origin["name"] = json!(elf.name);
            origin["full_path"] = json!(elf.full_path);
            origin["display_path"] = json!(elf.display_path);
            origin["member"] = output::selection_json(&elf.path);
            if let Some(mode) = self.read.guard_mode() {
                origin["guard_mode"] = json!(mode.as_str());
                origin["guards"] = elf.guards.iter().map(guard_json).collect();
            }
            if !elf.union_steps.is_empty() {
                origin["union_steps"] = json!(elf.union_steps);
            }
            if !elf.alternatives.is_empty() {
                origin["alternatives"] = alternatives_json(&elf.alternatives, elf.tag_size);
            }
        }
        origin
    }

    pub fn write(&self, out: &mut impl Write) -> io::Result<()> {
        if let Some(elf) = &self.elf {
            write!(out, "ELF {}", elf.full_path)?;
        } else {
            write!(out, "Manual")?;
        }
        if let Some(offset) = self.offset {
            write!(out, " {offset:+} bytes")?;
        }
        write!(out, " @ {:#x}", self.read.address)?;
        for offset in &self.read.deref_offsets {
            write!(out, " -> {offset:+} bytes")?;
        }
        if self.explicit {
            write!(out, " as {}", self.read.ty)?;
            if let Some(declared) = &self.declared {
                write!(out, " (declared {declared})")?;
            }
        }
        if let Some(elf) = &self.elf {
            if elf.artifact["match"] == "verified" {
                write!(
                    out,
                    " (build matched, boot {})",
                    elf.artifact["boot_id"].as_str().unwrap_or("unknown")
                )?;
            } else {
                write!(out, " (firmware unverified)")?;
            }
            if let Some(mode) = self.read.guard_mode() {
                write!(out, " (guarded, {mode})")?;
            }
            if !elf.union_steps.is_empty() {
                write!(out, "\n  Explicit union member, active member unknown")?;
            }
            if !elf.alternatives.is_empty() {
                write!(out, "\n  {{{}}}", alternatives_text(&elf.alternatives))?;
            }
        }
        writeln!(out)
    }
}

impl ElfArgs {
    pub fn is_empty(&self) -> bool {
        self.elf.is_none()
            && self.symbol.is_none()
            && self.linkage.is_none()
            && self.symbol_id.is_none()
            && self.member.is_none()
            && self.unit.is_none()
    }

    pub fn console_image(&self) -> Result<Option<Vec<u8>>, CliError> {
        if !self.is_empty() && !self.sdk() {
            return Err(CliError::Arguments(
                "a console takes --elf without a symbol selection",
            ));
        }
        Ok(self
            .elf
            .as_ref()
            .map(verlet_core::elf::read_image)
            .transpose()?)
    }

    pub fn open(&self) -> Result<ElfIndex, CliError> {
        Ok(ElfIndex::open(
            self.elf
                .as_ref()
                .ok_or(CliError::Arguments("provide --elf FILE"))?,
        )?)
    }

    fn query(&self) -> Result<Option<SymbolQuery<'_>>, CliError> {
        match (&self.symbol, &self.linkage, self.symbol_id) {
            (Some(name), None, None) => Ok(Some(SymbolQuery::Qualified(name))),
            (None, Some(raw), None) => Ok(Some(SymbolQuery::Linkage(raw.as_bytes()))),
            (None, None, Some(id)) => Ok(Some(SymbolQuery::Id(id))),
            (None, None, None) => Ok(None),
            _ => Err(CliError::Arguments(
                "choose only one of --symbol, --linkage or --symbol-id",
            )),
        }
    }

    pub fn sdk(&self) -> bool {
        self.elf.is_some()
            && self.symbol.is_none()
            && self.linkage.is_none()
            && self.symbol_id.is_none()
            && self.member.is_none()
            && self.unit.is_none()
    }

    pub fn sdk_entries(
        &self,
        command: &Command,
        origins: &mut Origins,
    ) -> Result<Vec<verlet_core::probe::ProbeEntry>, CliError> {
        use verlet_core::{Availability, Error, Operation};
        let (first, rest, op) = match command {
            Command::Read { id, additional, .. } => (id, additional.as_slice(), Operation::Read),
            Command::Write { id, .. } => (id, &[][..], Operation::Write),
            Command::Watch { id, .. } => (id, &[][..], Operation::Subscribe),
            Command::Sample(args) => (&args.id, args.additional.as_slice(), Operation::Subscribe),
            Command::Record(args) => (&args.id, args.additional.as_slice(), Operation::Subscribe),
            _ => unreachable!("validated hardware command"),
        };
        let index = self.open()?;
        let catalog = index.firmware()?;
        if catalog.is_empty() {
            return Err(CliError::Arguments(
                "no SDK metadata in this ELF, select --symbol, --linkage or --symbol-id",
            ));
        }
        let mut entries = Vec::new();
        super::usage::validate(
            first,
            rest,
            catalog
                .iter()
                .map(|item| &item.declaration().id)
                .chain(origins.keys()),
        )?;
        for id in std::iter::once(first).chain(rest) {
            if origins.contains_key(id) {
                continue;
            }
            let item = catalog
                .binary_search_by_key(&id.as_str(), |c| c.declaration().id.as_str())
                .map(|i| &catalog[i])
                .map_err(|_| Error::UnknownCapability(id.clone()))?;
            if item.declaration().signature(op).is_none() {
                return Err(Error::UnsupportedOperation(id.clone(), op).into());
            }
            let binding = item
                .read_binding()
                .filter(|m| {
                    m.operations.contains(&op)
                        || (op == Operation::Write && item.swd_mailbox().is_some())
                })
                .ok_or_else(|| {
                    Error::Unavailable(
                        id.clone(),
                        op,
                        Availability::Unsupported(
                            item.unavailable()
                                .map_or("no SDK binding exposes this operation", |(_, reason)| {
                                    reason
                                })
                                .into(),
                        ),
                    )
                })?;
            let root = index.resolve(SymbolQuery::Id(binding.symbol))?;
            let mut origin = Self::resolve(&index, root, &binding.path, &View::default())?;
            if let Some(elf) = &mut origin.elf {
                elf.sdk = Some(binding.source);
            }
            origins.insert(id.clone(), origin);
            entries.push(item.probe_entry().expect("validated SDK binding"));
        }
        Ok(entries)
    }

    pub fn bind(
        &self,
        command: &Command,
        memory: &ProbeMemory,
        view: &View,
    ) -> Result<(MemorySignal, Origin), CliError> {
        let (id, rate) = match command {
            Command::Read { id, .. } | Command::WriteRam { id, .. } => (id, None),
            Command::Watch { id, options, .. }
            | Command::Sample(super::sample::Sample { id, options, .. })
            | Command::Record(super::capture::Record { id, options, .. }) => {
                (id, Some(options.rate))
            }
            _ => unreachable!("validated hardware command"),
        };
        let query = self.query()?.ok_or(CliError::Arguments(
            "select --symbol, --linkage or --symbol-id",
        ))?;
        let index = self.open()?;
        let root = index.resolve(query)?;
        let member = path(&self.member);
        if matches!(command, Command::WriteRam { .. }) {
            index.resolve_edit(root.id, member)?;
        }
        let origin = Self::resolve(&index, root, member, view)?;
        if !memory.accepts(&origin.read) {
            return Err(verlet_core::elf::Error::from(Problem::OutsideRam).into());
        }
        if let Some(rate) = rate
            && !(1..=verlet_core::MAX_RATE_HZ).contains(&rate)
        {
            return Err(verlet_core::Error::InvalidRate(rate).into());
        }
        let signal = MemorySignal {
            id: id.clone(),
            read: origin.read.clone(),
            unit: self.unit.clone(),
            max_rate_hz: rate,
        };
        Ok((signal, origin))
    }

    fn resolve(
        index: &ElfIndex,
        root: &Symbol,
        member: &[Selector],
        view: &View,
    ) -> Result<Origin, CliError> {
        if !view.is_empty() && view.as_type.is_none() {
            return Err(CliError::Arguments(
                "provide --as TYPE with ELF offsets or pointer steps",
            ));
        }
        let read = view.apply(index.resolve_read(root.id, member, None, view.as_type)?)?;
        if !read.address.is_multiple_of(read.base_alignment()) {
            return Err(verlet_core::elf::Error::from(Problem::Unaligned).into());
        }
        let info = index.inspect(root.id, member)?;
        // Tag names describe the declared storage, not an explicit view of it.
        let alternatives = if view.is_empty() {
            info.alternatives
        } else {
            Vec::new()
        };
        let tag_size = info.ty.as_ref().and_then(|ty| ty.size);
        Ok(Origin {
            read,
            offset: view.offset,
            explicit: view.as_type.is_some(),
            declared: info.ty.map(|ty| ty.name),
            elf: Some(ElfOrigin {
                sdk: None,
                artifact: artifact(index.artifact()),
                identity: index.artifact().identity(),
                id: root.id,
                name: root.names.display(),
                full_path: root.full_path(member),
                display_path: info.display_path,
                path: member.to_vec(),
                union_steps: info.union_steps,
                alternatives,
                tag_size,
                guards: info.guards,
            }),
        })
    }

    pub fn list(
        &self,
        substring: Option<&str>,
        chip: Option<&str>,
        view: &View,
        members: bool,
        json: bool,
        out: &mut impl Write,
    ) -> Result<(), CliError> {
        let query = self.query()?;
        if members && (self.member.is_some() || !view.is_empty()) {
            return Err(CliError::Arguments(
                "--members cannot be combined with --member or memory reinterpretation",
            ));
        }
        if self.unit.is_some()
            || (!members && query.is_some() && substring.is_some())
            || ((self.member.is_some() || !view.is_empty()) && query.is_none())
        {
            return Err(CliError::Arguments(
                "use a search term or an exact selection with optional --member. --unit is for reads and watches",
            ));
        }
        let index = self.open()?;
        let memory = chip.map(ProbeMemory::new).transpose()?;
        let root = query.map(|q| index.resolve(q)).transpose()?;
        let term = substring.unwrap_or_default();
        let results = if members {
            index.search_members(root.map(|r| r.id), term)?
        } else if let Some(root) = root {
            let path = path(&self.member);
            vec![Member {
                root,
                path: path.to_vec(),
                info: index.inspect(root.id, path)?,
            }]
        } else {
            let mut results = Vec::new();
            for root in index.search(term) {
                if results.len() == 10_000 {
                    return Err(verlet_core::elf::Error::Limit.into());
                }
                results.push(Member {
                    root,
                    path: vec![],
                    info: index.summary(root.id)?,
                });
            }
            results
        };
        let labels = Member::labels(&results);
        let compact = members && results.len() > 1;
        let mut rows = Vec::new();
        let mut diagnostics = Vec::new();
        if !json {
            writeln!(
                out,
                "ELF {} (firmware unverified)",
                index.artifact().fingerprint()
            )?;
        }
        for (result, label) in results.into_iter().zip(labels) {
            let Member {
                root,
                path: steps,
                info,
            } = result;
            let member = steps.as_slice();
            let full_path = root.full_path(member);
            let origin = (!view.is_empty())
                .then(|| Self::resolve(&index, root, member, view))
                .transpose()?;
            let transfer_address = origin.as_ref().map(|o| o.read.address).or(info.address);
            let inferred = info.memory_read().ok();
            let mode = inferred.as_ref().and_then(MemoryRead::guard_mode);
            let ram = match (&memory, transfer_address) {
                (Some(m), _)
                    if origin.is_none() && inferred.as_ref().is_some_and(|r| !m.accepts(r)) =>
                {
                    "outside_ram"
                }
                (Some(m), Some(addr)) if m.contains_byte(addr) => "readable",
                (Some(_), Some(_)) => "outside_ram",
                _ => "unchecked",
            };
            let problem = info
                .problem
                .filter(|_| origin.is_none())
                .or_else(|| (ram == "outside_ram").then_some(Problem::OutsideRam));
            let status = problem.map_or("resolved", Problem::code);
            let names = &root.names;
            // A variant record can be wider than the tag that selects its payload.
            let tag_size = if info
                .ty
                .as_ref()
                .is_some_and(|t| t.encoding == Encoding::Variants)
            {
                info.fields
                    .iter()
                    .find(|f| f.name == TAG)
                    .and_then(|f| f.ty.as_ref()?.size)
            } else {
                info.ty.as_ref().and_then(|ty| ty.size)
            };
            let address = info.address.map(|v| format!("{v:#x}"));
            if json {
                let scopes: Vec<_> = names.scopes.iter().map(|s| escaped(s)).collect();
                let mut row = json!({
                    "id": root.id.to_string(),
                    "name": names.display(),
                    "full_path": full_path,
                    "display_path": info.display_path,
                    "label": label,
                    "source": names.source.as_deref().map(escaped),
                    "source_hex": names.source.as_deref().map(hex),
                    "linkage": names.linkage.as_deref().map(escaped),
                    "debug_linkage": names.debug_linkage.as_deref().map(escaped),
                    "linkage_hex": names.linkage.as_deref().map(hex),
                    "scopes": scopes,
                    "language": names.language.map(|l| format!("{l:?}")),
                    "demangled": names.demangled,
                    "alternative": names.alternative,
                    "file": root.file,
                    "line": root.line,
                    "address": address,
                    "section": root.section,
                    "type": info.ty.as_ref().map(type_json),
                    "size": info.ty.as_ref().and_then(|ty| ty.size).or(root.size),
                    "status": status,
                    "ram": ram,
                });
                if let Some(origin) = &origin {
                    row["origin"] = origin.json();
                }
                if members || query.is_some() {
                    row["member"] = output::selection_json(member);
                }
                if !members && query.is_some() {
                    row["fields"] = info
                        .fields
                        .iter()
                        .map(|field| {
                            json!({
                                "name": field.name,
                                "offset": field.offset,
                                "type": field.ty.as_ref().map(type_json),
                            })
                        })
                        .collect();
                }
                if !info.union_steps.is_empty() {
                    row["union_steps"] = json!(info.union_steps);
                }
                if !info.alternatives.is_empty() {
                    row["alternatives"] = alternatives_json(&info.alternatives, tag_size);
                }
                if let Some(mode) = mode {
                    row["guard_mode"] = json!(mode.as_str());
                }
                if !info.guards.is_empty() {
                    row["guards"] = info.guards.iter().map(guard_json).collect();
                }
                if problem.is_some_and(|p| {
                    !matches!(p, Problem::MemberRequired | Problem::GuardedPayload)
                }) {
                    let mut diagnostic = json!({"id":root.id.to_string(),"code":status});
                    if members {
                        diagnostic["member"] = output::selection_json(member);
                    }
                    diagnostics.push(diagnostic);
                }
                rows.push(row);
            } else {
                let ty = info.ty.as_ref().map_or("?", |ty| ty.name.as_str());
                if compact {
                    // Keep enough context to browse mixed roots. Include the
                    // location or scope if the display path alone is ambiguous.
                    let path = if info.display_path.ends_with(&label) {
                        &info.display_path
                    } else {
                        &label
                    };
                    let mut note = String::new();
                    if !info.union_steps.is_empty() {
                        note.push_str("  (union arm, active member unknown)");
                    }
                    if let Some(mode) = mode {
                        note.push_str(&format!("  ({mode})"));
                    }
                    if !info.guards.is_empty() {
                        let guards = guard_text(root, member, &info.guards);
                        note.push_str(&format!("  (active if {guards})"));
                    }
                    if !info.alternatives.is_empty() {
                        let tags = alternatives_text(&info.alternatives);
                        note.push_str(&format!("  {{{tags}}}"));
                    }
                    writeln!(
                        out,
                        "{path}  {ty}  {}  {status}  (RAM {ram}){note}",
                        address.as_deref().unwrap_or("?")
                    )?;
                    continue;
                }
                writeln!(
                    out,
                    "{}  {}  {}  {}  (RAM {ram})",
                    info.display_path,
                    ty,
                    address.as_deref().unwrap_or("?"),
                    if problem == Some(Problem::MemberRequired) {
                        "select a member"
                    } else {
                        status
                    }
                )?;
                if info.display_path != full_path && origin.is_none() {
                    writeln!(out, "  {full_path}")?;
                }
                if label != info.display_path {
                    writeln!(out, "  label {label}")?;
                }
                if let Some(origin) = &origin {
                    origin.write(out)?;
                } else if !info.union_steps.is_empty() {
                    writeln!(out, "  Union arm, active member unknown")?;
                }
                if let Some(mode) = mode {
                    writeln!(out, "  Guarded, {mode}")?;
                }
                if !info.guards.is_empty() {
                    let guards = guard_text(root, member, &info.guards);
                    writeln!(out, "  Active if {guards}")?;
                }
                if members && !info.alternatives.is_empty() {
                    writeln!(out, "  {{{}}}", alternatives_text(&info.alternatives))?;
                }
                write!(out, "  {}", root.id)?;
                if let Some(file) = &root.file {
                    write!(out, "  {file}")?;
                    if let Some(line) = root.line {
                        write!(out, ":{line}")?;
                    }
                }
                writeln!(out)?;
                if !members && query.is_some() {
                    if let Some(raw) = &names.linkage {
                        writeln!(out, "  linkage {}", escaped(raw))?;
                    }
                    for field in &info.fields {
                        let offset = field.offset.map_or_else(|| "?".into(), |v| format!("+{v}"));
                        writeln!(
                            out,
                            "  {offset}  {}  {}",
                            field.name,
                            field.ty.as_ref().map_or("?", |ty| &ty.name)
                        )?;
                    }
                    for alternative in &info.alternatives {
                        match &alternative.tag {
                            Tag::Is(value) => write!(out, "  tag {value}")?,
                            Tag::Except(values) if values.is_empty() => write!(out, "  always")?,
                            Tag::Except(_) => write!(out, "  any other tag")?,
                        }
                        writeln!(out, "  {}", alternative.name)?;
                    }
                }
            }
        }
        if json {
            writeln!(
                out,
                "{}",
                json!({"artifact":artifact(index.artifact()),"symbols":rows,"diagnostics":diagnostics})
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cli, demo, run_live};
    use clap::Parser;
    use verlet_core::Runtime;

    #[test]
    fn an_offline_elf_origin_requires_matching_live_evidence() {
        let index = ElfIndex::from_bytes(include_bytes!(
            "../../verlet-firmware/tests/fixtures/identity.elf"
        ))
        .unwrap();
        let mirror = index.firmware().unwrap()[0].mirror().unwrap();
        let root = index.resolve(SymbolQuery::Id(mirror.symbol)).unwrap();
        let mut origin = ElfArgs::resolve(&index, root, &mirror.path, &View::default()).unwrap();
        let mut live = verlet_core::probe::FirmwareIdentity {
            build_id: [0; 20],
            boot_id: u64::MAX,
            generation: 0,
        };
        origin.verify(live);
        assert_eq!(origin.json()["match"], "unverified");
        live.build_id = origin.identity().unwrap().build_id;
        origin.verify(live);
        assert_eq!(origin.json()["match"], "verified");
        assert_eq!(origin.json()["artifact"]["boot_id"], u64::MAX.to_string());
        let mut out = Vec::new();
        origin.write(&mut out).unwrap();
        assert!(String::from_utf8(out).unwrap().contains("build matched"));
    }

    #[test]
    fn origin_is_confined_to_the_read_object_and_stream_header() {
        let runtime = Runtime::new();
        runtime.attach_mock(demo::target().unwrap()).unwrap();
        let client = runtime.client();
        let file = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../verlet-core/tests/fixtures/elf/app.elf"
        );
        for args in [
            &["read", "sim.speed", "--json"][..],
            &["watch", "sim.speed", "--count", "1", "--jsonl"],
            &["read", "sim.speed"],
            &["watch", "sim.speed", "--count", "1"],
        ] {
            let union = args[0] == "watch";
            let cli = Cli::try_parse_from(
                [
                    "verlet",
                    "--elf",
                    file,
                    "--symbol",
                    if union {
                        "app::CELL"
                    } else {
                        "app::control::GIMBAL"
                    },
                    "--member",
                    if union {
                        "value.value"
                    } else {
                        "motors[1].current"
                    },
                ]
                .into_iter()
                .chain(args.iter().copied()),
            )
            .unwrap();
            let (_, origin) = cli
                .hardware
                .elf
                .bind(
                    &cli.command,
                    &ProbeMemory::new("STM32H723VG").unwrap(),
                    &View::default(),
                )
                .unwrap();
            let mut out = Vec::new();
            let symbol_id = origin.elf.as_ref().unwrap().id;
            let origins = Origins::from([("sim.speed".parse().unwrap(), origin)]);
            run_live(&cli, &client, &mut out, &origins).unwrap();
            let text = String::from_utf8(out).unwrap();
            if args.len() == 2 {
                assert!(
                    text.contains("GIMBAL.motors[1].current @ 0x2400000c (firmware unverified)")
                );
                continue;
            }
            if args.len() == 4 {
                assert!(text.contains("app::CELL.value.value"));
                assert!(text.contains("active member unknown"));
                continue;
            }
            let rows: Vec<Json> = text
                .lines()
                .map(|s| serde_json::from_str(s).unwrap())
                .collect();
            let observation = if args[0] == "watch" {
                assert_eq!(
                    rows.iter().map(|r| &r["kind"]).collect::<Vec<_>>(),
                    ["schema", "stream", "clock", "sample"]
                );
                assert!(
                    rows.iter()
                        .enumerate()
                        .all(|(i, r)| i == 1 || r.get("origin").is_none())
                );
                &rows[1]
            } else {
                &rows[0]
            };
            assert_eq!(observation["origin"]["match"], "unverified");
            if union {
                assert_eq!(observation["origin"]["union_steps"], json!([0]));
                assert_eq!(
                    observation["origin"]["member"],
                    json!([{"field":"value"},{"field":"value"}])
                );
            } else {
                assert!(observation["origin"].get("union_steps").is_none());
                assert_eq!(observation["origin"]["address"], "0x2400000c");
            }
            assert_eq!(observation["origin"]["symbol_id"], symbol_id.to_string());
        }
        runtime.shutdown().unwrap();
    }

    #[test]
    fn enum_origins_preserve_alternatives_and_guarded_reads_refuse_explicit_views() {
        let bind = |symbol: &str, member: &[&str], view: View| {
            let cli = Cli::try_parse_from(
                [
                    "verlet",
                    "--elf",
                    concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/../verlet-core/tests/fixtures/elf/enums/enums.elf"
                    ),
                    "--symbol",
                    symbol,
                    "read",
                    "x",
                ]
                .into_iter()
                .chain(member.iter().copied()),
            )
            .unwrap();
            cli.hardware
                .elf
                .bind(
                    &cli.command,
                    &ProbeMemory::new("STM32H723VG").unwrap(),
                    &view,
                )
                .map(|(signal, origin)| {
                    let mut text = Vec::new();
                    origin.write(&mut text).unwrap();
                    (signal, origin.json(), String::from_utf8(text).unwrap())
                })
        };
        let (signal, origin, text) =
            bind("commands::PENDING", &["--member", "@tag"], View::default()).unwrap();
        assert_eq!(signal.read.ty, MemoryType::U8);
        assert_eq!(
            origin["alternatives"],
            json!([{"name":"None","tag":255},{"name":"Some","except":[255]}])
        );
        assert!(text.contains("{255 None, other Some}"));
        let (signal, origin, _) = bind("commands::DIRECTION", &[], View::default()).unwrap();
        assert_eq!(signal.read.ty, MemoryType::I8);
        assert_eq!(
            origin["alternatives"][0],
            json!({"name":"Reverse","tag":-1})
        );
        // An explicit type is a view of the bytes, so tag names no longer apply.
        let (_, origin, _) = bind(
            "commands::MODE",
            &[],
            View {
                as_type: Some(MemoryType::I8),
                ..View::default()
            },
        )
        .unwrap();
        assert!(origin.get("alternatives").is_none());
        let (_, origin, text) = bind(
            "commands::SETPOINT",
            &["--member", "Some.__0"],
            View::default(),
        )
        .unwrap();
        assert_eq!(origin["guard_mode"], "best_effort");
        assert_eq!(origin["guards"][0]["tag"], 1);
        assert!(text.contains("guarded, best effort"));
        for (member, as_type, offset) in [
            ("Some.__0", Some(MemoryType::U32), None),
            ("Some", Some(MemoryType::F32), Some(4)),
        ] {
            let view = View {
                as_type,
                offset,
                ..View::default()
            };
            let error = bind("commands::SETPOINT", &["--member", member], view)
                .err()
                .unwrap();
            assert_eq!(error.code(), "guarded_payload");
        }
    }
}
