//! Offline lookup in a chip description. Nothing here reaches a device.

use std::io::Write;

use clap::Args;
use serde_json::{Value as Json, json};
use verlet_chip::{Array, Description, Field, Hit, Peripheral, Register};

use super::CliError;

pub(super) const ONLY_CHIP: &str =
    "peripherals reads a built-in chip description and accepts only --chip";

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
    pub(super) fn run(&self, chip: &str, out: &mut impl Write) -> Result<(), CliError> {
        let description = Description::builtin(chip)?;
        let d = &description;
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
            if self.json {
                top["peripherals"] = d
                    .peripherals()
                    .iter()
                    .map(|p| {
                        json!({
                            "name": p.name, "address": hex(p.address), "registers": block(p),
                            "pins": p.pins.len(), "dma_requests": p.dma.len(),
                            "interrupts": p.interrupts.len(),
                        })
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
            let mut rows = vec![
                ["NAME", "ADDRESS", "LAYOUT", "PINS", "DMA", "IRQ"]
                    .map(String::from)
                    .to_vec(),
            ];
            for p in d.peripherals() {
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
