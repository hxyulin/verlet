//! Print the chip description of the part selected by a Cargo feature.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};
use stm32_metapac::metadata::{
    METADATA,
    ir::{Access, Array, BitOffset, BlockItemInner, IR},
};

const FORMAT: u32 = 1;
const SOURCE: &str = "stm32-metapac";

/// The registry checksum that this build's lockfile pins for the source crate.
fn pinned() -> (&'static str, &'static str) {
    let lock = include_str!("../Cargo.lock");
    let entry = lock
        .split("[[package]]")
        .find(|entry| entry.contains(&format!("name = \"{SOURCE}\"")))
        .expect("the lockfile pins the source crate");
    let value = |key: &str| {
        let line = entry
            .lines()
            .find_map(|line| line.strip_prefix(&format!("{key} = \"")))
            .expect("a registry package has a version and checksum");
        line.strip_suffix('"').expect("a quoted value")
    };
    (value("version"), value("checksum"))
}

/// Leave out absent values so that the description stays small.
fn object<const N: usize>(entries: [(&str, Value); N]) -> Value {
    let present = entries.into_iter().filter(|(_, value)| match value {
        Value::Null => false,
        Value::Array(items) => !items.is_empty(),
        _ => true,
    });
    Value::Object(
        present
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

/// The PAC spells registers and fields as Rust identifiers, with a trailing
/// underscore on keywords. Restore the upper case of the reference manual.
fn hardware_name(name: &str) -> String {
    name.strip_suffix('_').unwrap_or(name).to_uppercase()
}

/// The PAC renames definitions to Rust type names but keeps the original
/// spelling in references, so `TIM_1CH_CMP` refers to `Tim1chCmp`.
fn resolve<'a>(definitions: impl Iterator<Item = &'a str>, reference: &str) -> &'a str {
    let plain = |name: &str| name.replace('_', "").to_lowercase();
    let wanted = plain(reference);
    let mut found = definitions.filter(|name| plain(name) == wanted);
    let name = found
        .next()
        .unwrap_or_else(|| panic!("no definition for {reference}"));
    assert!(found.next().is_none(), "{reference} is ambiguous");
    name
}

fn array(array: &Option<Array>) -> Value {
    match array {
        None => Value::Null,
        Some(Array::Regular(a)) => json!({"len": a.len, "stride": a.stride}),
        Some(Array::Cursed(a)) => json!({"offsets": a.offsets}),
    }
}

fn layout(kind: &str, version: &str, ir: &IR) -> Value {
    let block_name = |name: &str| resolve(ir.blocks.iter().map(|b| b.name), name);
    let fieldset_name = |name: &str| resolve(ir.fieldsets.iter().map(|f| f.name), name);
    let enum_name = |name: &str| resolve(ir.enums.iter().map(|e| e.name), name);
    let blocks: Vec<_> = ir
        .blocks
        .iter()
        .map(|block| {
            let items: Vec<_> = block
                .items
                .iter()
                .map(|item| {
                    let (access, bits, fieldset, inner) = match &item.inner {
                        BlockItemInner::Block(inner) => (
                            Value::Null,
                            Value::Null,
                            Value::Null,
                            json!(block_name(inner.block)),
                        ),
                        BlockItemInner::Register(register) => (
                            json!(match register.access {
                                Access::ReadWrite => "read-write",
                                Access::Read => "read",
                                Access::Write => "write",
                            }),
                            json!(register.bit_size),
                            json!(register.fieldset.map(fieldset_name)),
                            Value::Null,
                        ),
                    };
                    object([
                        ("name", json!(hardware_name(item.name))),
                        ("description", json!(item.description)),
                        ("offset", json!(item.byte_offset)),
                        ("array", array(&item.array)),
                        ("access", access),
                        ("bits", bits),
                        ("fieldset", fieldset),
                        ("block", inner),
                    ])
                })
                .collect();
            object([
                ("name", json!(block.name)),
                ("extends", json!(block.extends.map(block_name))),
                ("description", json!(block.description)),
                ("items", json!(items)),
            ])
        })
        .collect();
    let fieldsets: Vec<_> = ir
        .fieldsets
        .iter()
        .map(|set| {
            let fields: Vec<_> = set
                .fields
                .iter()
                .map(|field| {
                    let (offset, ranges) = match &field.bit_offset {
                        BitOffset::Regular(at) => (json!(at.offset), Value::Null),
                        BitOffset::Cursed(at) => {
                            let ranges: Vec<_> = at
                                .ranges
                                .iter()
                                .map(|r| json!([r.start(), r.end()]))
                                .collect();
                            (Value::Null, json!(ranges))
                        }
                    };
                    object([
                        ("name", json!(hardware_name(field.name))),
                        ("description", json!(field.description)),
                        ("offset", offset),
                        ("ranges", ranges),
                        ("bits", json!(field.bit_size)),
                        ("array", array(&field.array)),
                        ("enum", json!(field.enumm.map(enum_name))),
                    ])
                })
                .collect();
            object([
                ("name", json!(set.name)),
                ("extends", json!(set.extends.map(fieldset_name))),
                ("description", json!(set.description)),
                ("bits", json!(set.bit_size)),
                ("fields", json!(fields)),
            ])
        })
        .collect();
    let enums: Vec<_> = ir
        .enums
        .iter()
        .map(|e| {
            let variants: Vec<_> = e
                .variants
                .iter()
                .map(|v| {
                    object([
                        ("name", json!(v.name)),
                        ("description", json!(v.description)),
                        ("value", json!(v.value)),
                    ])
                })
                .collect();
            object([
                ("name", json!(e.name)),
                ("description", json!(e.description)),
                ("bits", json!(e.bit_size)),
                ("variants", json!(variants)),
            ])
        })
        .collect();
    object([
        ("kind", json!(kind)),
        ("version", json!(version)),
        ("blocks", json!(blocks)),
        ("fieldsets", json!(fieldsets)),
        ("enums", json!(enums)),
    ])
}

fn main() {
    let (version, checksum) = pinned();
    let mut layouts = BTreeMap::new();
    let peripherals: Vec<_> = METADATA
        .peripherals
        .iter()
        .map(|p| {
            let registers = p.registers.as_ref().map(|r| {
                layouts
                    .entry((r.kind, r.version))
                    .or_insert_with(|| layout(r.kind, r.version, r.ir));
                let block = resolve(r.ir.blocks.iter().map(|b| b.name), r.block);
                json!({"kind": r.kind, "version": r.version, "block": block})
            });
            // Group the choices for one signal, with PA9 before PA10.
            let mut pins: Vec<_> = p.pins.iter().collect();
            pins.sort_by_key(|pin| {
                let digits = pin.pin.trim_start_matches(|c: char| !c.is_ascii_digit());
                let port = &pin.pin[..pin.pin.len() - digits.len()];
                (pin.signal, port, digits.parse::<u32>().unwrap_or(u32::MAX))
            });
            let pins: Vec<_> = pins
                .into_iter()
                .map(|pin| {
                    object([
                        ("signal", json!(pin.signal)),
                        ("pin", json!(pin.pin)),
                        ("af", json!(pin.af)),
                    ])
                })
                .collect();
            let dma: Vec<_> = p
                .dma_channels
                .iter()
                .map(|d| {
                    object([
                        ("signal", json!(d.signal)),
                        ("request", json!(d.request)),
                        ("dmamux", json!(d.dmamux)),
                        ("dma", json!(d.dma)),
                        ("channel", json!(d.channel)),
                    ])
                })
                .collect();
            let interrupts: Vec<_> = p
                .interrupts
                .iter()
                .map(|i| json!({"signal": i.signal, "interrupt": i.interrupt}))
                .collect();
            object([
                ("name", json!(p.name)),
                ("address", json!(p.address)),
                ("registers", json!(registers)),
                ("pins", json!(pins)),
                ("dma", json!(dma)),
                ("interrupts", json!(interrupts)),
            ])
        })
        .collect();
    let interrupts: Map<_, _> = METADATA
        .interrupts
        .iter()
        .map(|i| (i.name.to_owned(), json!(i.number)))
        .collect();
    let keys: Vec<_> = layouts
        .keys()
        .map(|(kind, version)| format!("{kind}/{version}"))
        .collect();
    let header = json!({
        "format": FORMAT,
        "chip": METADATA.name,
        "family": METADATA.family,
        "line": METADATA.line,
        "source": {
            "crate": SOURCE,
            "version": version,
            "checksum": format!("sha256:{checksum}"),
            "license": "MIT OR Apache-2.0",
            "repository": "https://github.com/embassy-rs/stm32-data",
        },
        "interrupts": interrupts,
        "peripherals": peripherals,
        "layouts": keys,
    });
    // One line each: the index first, then the layouts in the order it lists.
    println!("{header}");
    for layout in layouts.values() {
        println!("{layout}");
    }
}
