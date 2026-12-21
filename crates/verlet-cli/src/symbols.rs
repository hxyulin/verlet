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
    elf::{Artifact, ElfIndex, Problem, Symbol, SymbolId, SymbolQuery, TypeInfo, escaped, hex},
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
    json!({
        "name": ty.name,
        "encoding": format!("{:?}", ty.encoding).to_lowercase(),
        "size": ty.size,
        "count": ty.count,
        "stride": ty.stride,
    })
}

fn selected_name(name: &str, path: &[Selector]) -> String {
    let mut label = name.to_owned();
    for step in path {
        if matches!(step, Selector::Field(_)) {
            label.push('.');
        }
        label.push_str(&escaped(step.to_string().as_bytes()));
    }
    label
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
    artifact: Json,
    id: SymbolId,
    name: String,
    path: Vec<Selector>,
    union_steps: Vec<usize>,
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
            origin["artifact"] = elf.artifact.clone();
            origin["match"] = json!("unverified");
            origin["symbol_id"] = json!(elf.id.to_string());
            origin["name"] = json!(elf.name);
            origin["member"] = output::selection_json(&elf.path);
            if !elf.union_steps.is_empty() {
                origin["union_steps"] = json!(elf.union_steps);
            }
        }
        origin
    }

    pub fn write(&self, out: &mut impl Write) -> io::Result<()> {
        if let Some(elf) = &self.elf {
            write!(out, "ELF {}", selected_name(&elf.name, &elf.path))?;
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
            write!(out, " (firmware unverified)")?;
            if !elf.union_steps.is_empty() {
                write!(out, "\n  Explicit union member, active member unknown")?;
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

    fn open(&self) -> Result<ElfIndex, CliError> {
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

    pub fn bind(
        &self,
        command: &Command,
        memory: &ProbeMemory,
        view: &View,
    ) -> Result<(MemorySignal, Origin), CliError> {
        let (id, rate) = match command {
            Command::Read { id, .. } => (id, None),
            Command::Watch { id, options, .. }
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
        let origin = Self::resolve(&index, root, member, view)?;
        if !memory.contains_byte(origin.read.address) {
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
        Ok(Origin {
            read,
            offset: view.offset,
            explicit: view.as_type.is_some(),
            declared: info.ty.map(|ty| ty.name),
            elf: Some(ElfOrigin {
                artifact: artifact(index.artifact()),
                id: root.id,
                name: root.names.display(),
                path: member.to_vec(),
                union_steps: info.union_steps,
            }),
        })
    }

    pub fn list(
        &self,
        substring: Option<&str>,
        chip: Option<&str>,
        view: &View,
        json: bool,
        out: &mut impl Write,
    ) -> Result<(), CliError> {
        let query = self.query()?;
        if self.unit.is_some()
            || (query.is_some() && substring.is_some())
            || ((self.member.is_some() || !view.is_empty()) && query.is_none())
        {
            return Err(CliError::Arguments(
                "use a search term or an exact selection with optional --member. --unit is for reads and watches",
            ));
        }
        let index = self.open()?;
        let memory = chip.map(ProbeMemory::new).transpose()?;
        let symbols: Vec<&Symbol> = match query {
            Some(q) => vec![index.resolve(q)?],
            None => index.search(substring.unwrap_or("")).take(10001).collect(),
        };
        if symbols.len() > 10000 {
            return Err(verlet_core::elf::Error::Limit.into());
        }
        let member = path(&self.member);
        let mut rows = Vec::new();
        let mut diagnostics = Vec::new();
        if !json {
            writeln!(
                out,
                "ELF {} (firmware unverified)",
                index.artifact().fingerprint()
            )?;
        }
        for root in symbols {
            let info = if query.is_some() {
                index.inspect(root.id, member)?
            } else {
                index.summary(root.id)?
            };
            let origin = (!view.is_empty())
                .then(|| Self::resolve(&index, root, member, view))
                .transpose()?;
            let transfer_address = origin.as_ref().map(|o| o.read.address).or(info.address);
            let ram = match (&memory, transfer_address) {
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
            let address = info.address.map(|v| format!("{v:#x}"));
            if json {
                let scopes: Vec<_> = names.scopes.iter().map(|s| escaped(s)).collect();
                let mut row = json!({
                    "id": root.id.to_string(),
                    "name": names.display(),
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
                if query.is_some() {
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
                    row["member"] = output::selection_json(member);
                }
                if !info.union_steps.is_empty() {
                    row["union_steps"] = json!(info.union_steps);
                }
                if problem.is_some() && problem != Some(Problem::MemberRequired) {
                    diagnostics.push(json!({"id":root.id.to_string(),"code":status}));
                }
                rows.push(row);
            } else {
                let ty = info.ty.as_ref().map_or("?", |ty| ty.name.as_str());
                writeln!(
                    out,
                    "{}  {}  {}  {}  (RAM {ram})",
                    selected_name(&names.display(), member),
                    ty,
                    address.as_deref().unwrap_or("?"),
                    if problem == Some(Problem::MemberRequired) {
                        "select a member"
                    } else {
                        status
                    }
                )?;
                if let Some(origin) = &origin {
                    origin.write(out)?;
                } else if !info.union_steps.is_empty() {
                    writeln!(out, "  Explicit union member, active member unknown")?;
                }
                write!(out, "  {}", root.id)?;
                if let Some(file) = &root.file {
                    write!(out, "  {file}")?;
                    if let Some(line) = root.line {
                        write!(out, ":{line}")?;
                    }
                }
                writeln!(out)?;
                if query.is_some() {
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
}
