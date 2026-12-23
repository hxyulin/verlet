//! Offline lookup in a chip description, with the declarations of a firmware
//! image or of the image behind a session. Nothing here reaches a device.

use std::io::Write;

use clap::Args;
use serde_json::{Value as Json, json};
use verlet_chip::{Array, Description, Field, Hit, Peripheral, Register};
use verlet_core::stm32::{Associations, Instance, Problem};
use verlet_daemon::SessionId;

use super::{CliError, hardware::Hardware};

pub(super) const OFFLINE: &str = "peripherals accepts only --chip, --elf or --session";

#[derive(Debug, Args)]
pub(super) struct Peripherals {
    /// Instance to expand, such as USART1. Omit to list every instance
    instance: Option<String>,
    /// Show the fields and named values of one register, such as CR1 or ST.CR
    #[arg(
        long,
        value_name = "NAME",
        requires = "instance",
        conflicts_with = "search"
    )]
    register: Option<String>,
    /// Find instances, pins, DMA requests, interrupts, registers and fields by name
    #[arg(long, value_name = "TEXT")]
    search: Option<String>,
    /// Search results to skip. Each page holds 64
    #[arg(long, value_name = "N", requires = "search", default_value_t = 0)]
    skip: usize,
    /// Use the chip and the declarations of a session
    #[arg(long, value_name = "SESSION")]
    pub(super) session: Option<SessionId>,
    /// Print a JSON object
    #[arg(long)]
    json: bool,
}

fn hex(address: u64) -> String {
    format!("{address:#010x}")
}

fn array(array: &Array) -> Json {
    match array {
        Array::Regular { len, stride } => json!({"len": len, "stride": stride}),
        Array::Offsets { offsets } => json!({"offsets": offsets}),
    }
}

/// The built-in description of the part, and the declarations checked against
/// it. Without a description the instances stay unchecked.
pub(super) fn describe(
    stm32: Associations,
) -> Result<(Option<Description>, Associations), CliError> {
    let Some(part) = stm32.part() else {
        return Ok((None, stm32));
    };
    match Description::builtin(part) {
        Ok(d) => {
            let stm32 = stm32.check_instances(|name| d.peripheral(name).is_ok());
            Ok((Some(d), stm32))
        }
        Err(verlet_chip::Error::UnknownChip(_)) => Ok((None, stm32)),
        Err(e) => Err(e.into()),
    }
}

pub(super) fn problems(problems: &[Problem]) -> Json {
    problems
        .iter()
        .map(|p| json!({"kind": p.kind.to_string(), "resource": p.resource, "message": p.message}))
        .collect()
}

/// What the firmware says about one peripheral, beside what the chip offers.
fn annotate(row: &mut Json, instance: Option<&Instance>, described: bool) {
    row["declared"] = json!(instance.is_some());
    if let Some(i) = instance {
        row["validation"] = json!(if described { "valid" } else { "unchecked" });
        row["metrics"] = i
            .metrics
            .iter()
            .map(|m| json!({"key": m.key.as_str(), "capability": m.signal.as_str()}))
            .collect();
    }
}

fn metrics(instance: &Instance) -> Vec<Vec<String>> {
    instance
        .metrics
        .iter()
        .map(|m| vec![m.key.label().to_owned(), m.signal.to_string()])
        .collect()
}

fn write_problems(out: &mut impl Write, stm32: &Associations) -> std::io::Result<()> {
    if stm32.problems().is_empty() {
        return Ok(());
    }
    writeln!(out, "Problems")?;
    for problem in stm32.problems() {
        writeln!(out, "  {problem}")?;
    }
    Ok(())
}

/// Leave absent values out of an object.
fn set(row: &mut Json, key: &str, value: Option<Json>) {
    if let Some(value) = value {
        row[key] = value;
    }
}

fn pin(pin: &verlet_chip::Pin) -> Json {
    let mut row = json!({"signal": pin.signal, "pin": pin.pin});
    set(&mut row, "af", pin.af.map(Json::from));
    row
}

fn dma(request: &verlet_chip::DmaRequest) -> Json {
    let mut row = json!({"signal": request.signal});
    set(&mut row, "request", request.request.map(Json::from));
    set(
        &mut row,
        "dmamux",
        request.dmamux.as_deref().map(Json::from),
    );
    set(&mut row, "dma", request.dma.as_deref().map(Json::from));
    set(
        &mut row,
        "channel",
        request.channel.as_deref().map(Json::from),
    );
    row
}

fn interrupt(route: &verlet_chip::InterruptRoute, number: Option<u32>) -> Json {
    let mut row = json!({"signal": route.signal, "interrupt": route.interrupt});
    set(&mut row, "number", number.map(Json::from));
    row
}

fn register(base: u64, r: &Register) -> Json {
    let mut row = json!({
        "name": r.name,
        "offset": r.offset,
        "address": hex(base + u64::from(r.offset)),
        "access": r.access.as_str(),
        "bit_size": r.bits,
    });
    set(
        &mut row,
        "description",
        r.description.as_deref().map(Json::from),
    );
    set(&mut row, "fieldset", r.fieldset.as_deref().map(Json::from));
    if !r.arrays.is_empty() {
        let arrays: Vec<_> = r
            .arrays
            .iter()
            .map(|(of, a)| {
                let mut entry = array(a);
                entry["of"] = json!(of);
                entry
            })
            .collect();
        row["arrays"] = json!(arrays);
    }
    row
}

fn field(f: &Field, values: bool) -> Json {
    let mut row = json!({"name": f.name, "bit_size": f.bits, "ranges": f.ranges});
    set(
        &mut row,
        "description",
        f.description.as_deref().map(Json::from),
    );
    set(&mut row, "array", f.array.as_ref().map(array));
    if let Some(e) = &f.enumeration {
        row["enum"] = if values {
            let variants: Vec<_> = e
                .variants
                .iter()
                .map(|v| {
                    let mut row = json!({"name": v.name, "value": v.value});
                    set(
                        &mut row,
                        "description",
                        v.description.as_deref().map(Json::from),
                    );
                    row
                })
                .collect();
            json!({"name": e.name, "variants": variants})
        } else {
            json!({"name": e.name})
        };
    }
    row
}

fn block(p: &Peripheral) -> Json {
    p.registers.as_ref().map_or(
        Json::Null,
        |r| json!({"kind": r.kind, "version": r.version, "block": r.block}),
    )
}

fn hit(hit: &Hit) -> Json {
    match hit {
        Hit::Peripheral { instance, address } => {
            json!({"kind": "peripheral", "instance": instance, "address": hex(*address)})
        }
        Hit::Pin { instance, pin: p } => {
            let mut row = pin(p);
            row["kind"] = json!("pin");
            row["instance"] = json!(instance);
            row
        }
        Hit::Dma { instance, request } => {
            let mut row = dma(request);
            row["kind"] = json!("dma_request");
            row["instance"] = json!(instance);
            row
        }
        Hit::Interrupt {
            instance,
            route,
            number,
        } => {
            let mut row = interrupt(route, *number);
            row["kind"] = json!("interrupt");
            row["instance"] = json!(instance);
            row
        }
        Hit::Register {
            instance,
            address,
            register: r,
        } => {
            let mut row = register(*address, r);
            row["kind"] = json!("register");
            row["instance"] = json!(instance);
            row
        }
        Hit::Field {
            instance,
            register,
            field: f,
        } => {
            let mut row = field(f, false);
            row["kind"] = json!("field");
            row["instance"] = json!(instance);
            row["register"] = json!(register);
            row
        }
    }
}

/// Bit positions, highest first, such as `[5]`, `[13:12]` or `[9:8],[1:0]`.
fn bits(f: &Field) -> String {
    let pieces: Vec<_> = f
        .ranges
        .iter()
        .rev()
        .map(|&(low, high)| {
            if low == high {
                format!("[{low}]")
            } else {
                format!("[{high}:{low}]")
            }
        })
        .collect();
    pieces.join(",")
}

fn field_label(f: &Field) -> String {
    match &f.array {
        Some(a) => format!("{}[{}]", f.name, a.len()),
        None => f.name.clone(),
    }
}

fn hit_row(hit: &Hit) -> Vec<String> {
    match hit {
        Hit::Peripheral { instance, address } => {
            vec!["peripheral".into(), instance.clone(), hex(*address)]
        }
        Hit::Pin { instance, pin } => {
            let mut row = vec![
                "pin".into(),
                format!("{instance}.{}", pin.signal),
                pin.pin.clone(),
            ];
            row.extend(pin.af.map(|af| format!("AF{af}")));
            row
        }
        Hit::Dma { instance, request } => {
            let mut row = vec!["dma".into(), format!("{instance}.{}", request.signal)];
            row.extend(dma_cells(request));
            row
        }
        Hit::Interrupt {
            instance,
            route,
            number,
        } => {
            let mut row = vec![
                "interrupt".into(),
                format!("{instance}.{}", route.signal),
                route.interrupt.clone(),
            ];
            row.extend(number.map(|n| n.to_string()));
            row
        }
        Hit::Register {
            instance,
            address,
            register,
        } => vec![
            "register".into(),
            format!("{instance}.{}", register.label()),
            hex(address + u64::from(register.offset)),
            register.access.as_str().into(),
        ],
        Hit::Field {
            instance,
            register,
            field,
        } => vec![
            "field".into(),
            format!("{instance}.{register}.{}", field_label(field)),
            bits(field),
        ],
    }
}

fn dma_cells(request: &verlet_chip::DmaRequest) -> Vec<String> {
    let mut cells = Vec::new();
    cells.extend(request.dmamux.clone());
    cells.extend(request.dma.clone());
    cells.extend(request.channel.clone());
    cells.extend(request.request.map(|n| format!("request {n}")));
    cells
}

/// Left-align every column but the last to its widest cell.
fn table(indent: &str, rows: &[Vec<String>]) -> Vec<String> {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<_> = (0..columns)
        .map(|c| {
            rows.iter()
                .filter_map(|row| row.get(c))
                .map(|cell| cell.chars().count())
                .max()
                .unwrap_or(0)
        })
        .collect();
    rows.iter()
        .map(|row| {
            let mut line = String::from(indent);
            for (c, cell) in row.iter().enumerate() {
                line.push_str(cell);
                if c + 1 < row.len() {
                    let pad = widths[c] - cell.chars().count() + 2;
                    line.extend(std::iter::repeat_n(' ', pad));
                }
            }
            line.trim_end().to_owned()
        })
        .collect()
}

fn print(out: &mut impl Write, indent: &str, rows: &[Vec<String>]) -> std::io::Result<()> {
    for line in table(indent, rows) {
        writeln!(out, "{line}")?;
    }
    Ok(())
}

impl Peripherals {
    pub(super) fn run(&self, hardware: &Hardware, out: &mut impl Write) -> Result<(), CliError> {
        let (chip, stm32) = self.source(hardware)?;
        self.show(&chip, stm32, out)
    }

    /// Prints what the arguments select for one chip and its declarations.
    pub(super) fn show(
        &self,
        chip: &str,
        stm32: Option<Associations>,
        out: &mut impl Write,
    ) -> Result<(), CliError> {
        let d = match (Description::builtin(chip), &stm32) {
            (Ok(d), _) => d,
            // The declarations stand without a description. Everything else
            // this command prints comes from one.
            (Err(verlet_chip::Error::UnknownChip(_)), Some(stm32))
                if self.search.is_none()
                    && self.register.is_none()
                    && self
                        .instance
                        .as_deref()
                        .is_none_or(|name| stm32.instance(name).is_some()) =>
            {
                return self.undescribed(chip, stm32, out);
            }
            (Err(e), _) => return Err(e.into()),
        };
        let stm32 = stm32.map(|s| s.check_instances(|name| d.peripheral(name).is_ok()));
        self.described(&d, stm32.as_ref(), out)
    }

    /// The chip to look up, and what a build declares about it.
    fn source(&self, hardware: &Hardware) -> Result<(String, Option<Associations>), CliError> {
        if let Some(id) = self.session {
            if !hardware.is_empty() {
                return Err(CliError::Arguments(OFFLINE));
            }
            let session = super::service::open(id)?;
            let chip = session.chip().ok_or(CliError::Arguments(
                "this session has no chip. Attach one with --chip and --probe",
            ))?;
            return Ok((chip.to_owned(), session.stm32().cloned()));
        }
        let (chip, image) = hardware.offline()?;
        let stm32 = image.map(|index| index.stm32().clone());
        let part = stm32.as_ref().and_then(Associations::part);
        let chip = chip.or(part).map(str::to_owned).ok_or({
            CliError::Arguments(if stm32.is_some() {
                "this ELF names no STM32 part. Add an exact --chip, such as STM32H723VG"
            } else {
                "peripherals needs an exact --chip, such as STM32H723VG"
            })
        })?;
        let stm32 = stm32.map(|s| s.check_chip(&chip));
        Ok((chip, stm32))
    }

    /// Declarations for a part that has no built-in description. They imply
    /// no routes.
    fn undescribed(
        &self,
        chip: &str,
        stm32: &Associations,
        out: &mut impl Write,
    ) -> Result<(), CliError> {
        let shown = |i: &&Instance| self.instance.as_deref().is_none_or(|name| i.name == name);
        let instances = stm32.instances().iter().filter(shown);
        if self.json {
            let rows = instances.map(|i| {
                let mut row = json!({"name": i.name});
                annotate(&mut row, Some(i), false);
                row
            });
            let mut top = json!({
                "chip": chip,
                "firmware": {"part": stm32.part(), "problems": problems(stm32.problems())},
            });
            if self.instance.is_some() {
                top["instance"] = rows.collect::<Vec<_>>().remove(0);
            } else {
                top["peripherals"] = rows.collect();
            }
            writeln!(out, "{top}")?;
            return Ok(());
        }
        writeln!(out, "{chip}  no chip description")?;
        let mut instances = instances.peekable();
        if instances.peek().is_some() {
            writeln!(out, "Declared, unchecked")?;
        }
        for i in instances {
            writeln!(out, "  {}", i.name)?;
            print(out, "    ", &metrics(i))?;
        }
        Ok(write_problems(out, stm32)?)
    }

    fn described(
        &self,
        d: &Description,
        stm32: Option<&Associations>,
        out: &mut impl Write,
    ) -> Result<(), CliError> {
        let declared = |name: &str| stm32.and_then(|s| s.instance(name));
        let instance = self
            .instance
            .as_deref()
            .map(|name| d.peripheral(name))
            .transpose()?;
        let source = d.source();
        let mut top = json!({
            "chip": d.chip(),
            "family": d.family(),
            "line": d.line(),
            "source": {
                "crate": source.package, "version": source.version,
                "checksum": source.checksum, "license": source.license,
                "repository": source.repository,
                "description_sha256": d.digest(),
            },
        });
        if let Some(s) = stm32 {
            top["firmware"] = json!({"part": s.part(), "problems": problems(s.problems())});
        }
        if let Some(query) = &self.search {
            let page = d.search(instance, query, self.skip)?;
            if self.json {
                set(&mut top, "instance", instance.map(|p| json!(p.name)));
                top["search"] = json!(query);
                top["total"] = json!(page.total);
                top["offset"] = json!(page.offset);
                set(&mut top, "next_offset", page.next_offset.map(Json::from));
                top["matches"] = page.hits.iter().map(hit).collect();
                writeln!(out, "{top}")?;
            } else {
                let rows: Vec<_> = page.hits.iter().map(hit_row).collect();
                print(out, "", &rows)?;
                match page.next_offset {
                    Some(next) => writeln!(
                        out,
                        "{} to {} of {} matches. Continue with --skip {next}",
                        page.offset + 1,
                        next,
                        page.total
                    )?,
                    None => writeln!(out, "{} matches", page.total)?,
                }
            }
            return Ok(());
        }
        let Some(p) = instance else {
            // What the build uses comes first.
            let (used, offered): (Vec<_>, Vec<_>) = d
                .peripherals()
                .iter()
                .partition(|p| declared(&p.name).is_some());
            let all = used.iter().chain(&offered);
            if self.json {
                top["peripherals"] = all
                    .map(|p| {
                        let mut row = json!({
                            "name": p.name, "address": hex(p.address), "registers": block(p),
                            "pins": p.pins.len(), "dma_requests": p.dma.len(),
                            "interrupts": p.interrupts.len(),
                        });
                        if stm32.is_some() {
                            annotate(&mut row, declared(&p.name), true);
                        }
                        row
                    })
                    .collect();
                writeln!(out, "{top}")?;
                return Ok(());
            }
            writeln!(out, "{}  {}  {}", d.chip(), d.family(), d.line())?;
            writeln!(
                out,
                "{} {}  {}",
                source.package, source.version, source.checksum
            )?;
            if !used.is_empty() {
                writeln!(out, "Declared")?;
            }
            for p in &used {
                writeln!(out, "  {}", p.name)?;
                print(
                    out,
                    "    ",
                    &metrics(declared(&p.name).expect("a used one")),
                )?;
            }
            if let Some(s) = stm32 {
                write_problems(out, s)?;
            }
            let mut rows = vec![
                ["NAME", "ADDRESS", "LAYOUT", "PINS", "DMA", "IRQ"]
                    .map(String::from)
                    .to_vec(),
            ];
            for p in all {
                let layout = p.registers.as_ref().map_or("-".into(), |r| {
                    format!("{}/{} {}", r.kind, r.version, r.block)
                });
                rows.push(vec![
                    p.name.clone(),
                    hex(p.address),
                    layout,
                    p.pins.len().to_string(),
                    p.dma.len().to_string(),
                    p.interrupts.len().to_string(),
                ]);
            }
            return Ok(print(out, "", &rows)?);
        };
        if let Some(name) = &self.register {
            let r = d.register(p, name)?;
            let fields = d.fields(p, &r)?;
            if self.json {
                top["instance"] = json!(p.name);
                let mut row = register(p.address, &r);
                row["fields"] = fields.iter().map(|f| field(f, true)).collect();
                top["register"] = row;
                writeln!(out, "{top}")?;
                return Ok(());
            }
            writeln!(
                out,
                "{}.{}  {}  {}  {} bits",
                p.name,
                r.label(),
                hex(p.address + u64::from(r.offset)),
                r.access.as_str(),
                r.bits
            )?;
            if let Some(text) = &r.description {
                writeln!(out, "{text}")?;
            }
            let rows: Vec<_> = fields
                .iter()
                .map(|f| {
                    let mut row = vec![bits(f), field_label(f)];
                    row.extend(f.description.clone());
                    row
                })
                .collect();
            for (f, line) in fields.iter().zip(table("  ", &rows)) {
                writeln!(out, "{line}")?;
                let Some(e) = &f.enumeration else { continue };
                let values: Vec<_> = e
                    .variants
                    .iter()
                    .map(|v| {
                        let mut row = vec![v.value.to_string(), v.name.clone()];
                        row.extend(v.description.clone());
                        row
                    })
                    .collect();
                print(out, "      ", &values)?;
            }
            return Ok(());
        }
        let registers = d.registers(p)?;
        if self.json {
            let mut row = json!({
                "name": p.name, "address": hex(p.address), "registers": block(p),
            });
            row["pins"] = p.pins.iter().map(pin).collect();
            row["dma_requests"] = p.dma.iter().map(dma).collect();
            row["interrupts"] = p
                .interrupts
                .iter()
                .map(|i| interrupt(i, d.interrupt_number(&i.interrupt)))
                .collect();
            row["layout"] = registers.iter().map(|r| register(p.address, r)).collect();
            if stm32.is_some() {
                annotate(&mut row, declared(&p.name), true);
            }
            top["instance"] = row;
            writeln!(out, "{top}")?;
            return Ok(());
        }
        let layout = p.registers.as_ref().map_or(String::new(), |r| {
            format!("  {}/{} {}", r.kind, r.version, r.block)
        });
        writeln!(out, "{}  {}{layout}", p.name, hex(p.address))?;
        let mut section = |title: &str, rows: Vec<Vec<String>>| {
            if rows.is_empty() {
                return Ok(());
            }
            writeln!(out, "{title}")?;
            print(out, "  ", &rows)
        };
        if let Some(i) = declared(&p.name) {
            section("Declared metrics", metrics(i))?;
        }
        section(
            "Possible pins",
            p.pins
                .iter()
                .map(|pin| {
                    let mut row = vec![pin.signal.clone(), pin.pin.clone()];
                    row.extend(pin.af.map(|af| format!("AF{af}")));
                    row
                })
                .collect(),
        )?;
        section(
            "DMA requests",
            p.dma
                .iter()
                .map(|r| {
                    let mut row = vec![r.signal.clone()];
                    row.extend(dma_cells(r));
                    row
                })
                .collect(),
        )?;
        section(
            "Interrupts",
            p.interrupts
                .iter()
                .map(|i| {
                    let mut row = vec![i.signal.clone(), i.interrupt.clone()];
                    row.extend(d.interrupt_number(&i.interrupt).map(|n| n.to_string()));
                    row
                })
                .collect(),
        )?;
        section(
            "Registers",
            registers
                .iter()
                .map(|r| {
                    let mut row = vec![
                        format!("{:#05x}", r.offset),
                        r.label(),
                        r.access.as_str().to_owned(),
                    ];
                    row.extend(r.description.clone());
                    row
                })
                .collect(),
        )?;
        Ok(())
    }
}
