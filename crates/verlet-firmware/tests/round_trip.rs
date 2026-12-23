//! Reads the compiled motor example back through the host's ELF discovery.

use object::{Object, ObjectSection, ObjectSegment, SectionFlags, elf::SHF_ALLOC};
use serde_json::{Value, json};
use verlet_core::{
    CapabilityId, MemoryType, Role, Unit,
    elf::{ElfIndex, Error, SymbolQuery},
};

const BASELINE: &[u8] = include_bytes!("fixtures/baseline.elf");
const DECLARATIONS: &[u8] = include_bytes!("fixtures/declarations.elf");
const MOTOR: &[u8] = include_bytes!("fixtures/motor.elf");
const PARAMETERS: &[u8] = include_bytes!("fixtures/parameters.elf");
/// `motor` with a chip and two peripherals declared.
const STM32: &[u8] = include_bytes!("fixtures/stm32.elf");

fn parse(image: &[u8]) -> object::File<'_> {
    object::File::parse(image).unwrap()
}

fn declarations(image: &[u8]) -> Vec<Value> {
    let file = parse(image);
    let section = file.section_by_name(".verlet").unwrap();
    let mut rows: Vec<Value> = std::str::from_utf8(section.data().unwrap())
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    rows.sort_by_key(|row| row["id"].to_string());
    rows
}

/// Load address and file contents of each segment, and the RAM they reserve.
fn footprint(image: &[u8]) -> (Vec<(u64, Vec<u8>)>, u64) {
    let file = parse(image);
    let loads = file
        .segments()
        .map(|s| (s.address(), s.data().unwrap().to_vec()))
        .filter(|(_, data)| !data.is_empty())
        .collect();
    let ram = file
        .segments()
        .filter(|s| s.address() >= 0x2000_0000)
        .map(|s| s.size())
        .sum();
    (loads, ram)
}

#[test]
fn compiled_declarations_keep_their_ids_types_units_and_operations() {
    assert_eq!(
        declarations(MOTOR),
        [
            json!({"v": 1, "id": "motor.current", "type": "f32", "unit": "A",
                "roles": ["signal"], "operations": ["read", "subscribe"]}),
            json!({"v": 1, "id": "motor.kp", "type": "f32",
                "roles": ["parameter", "signal"], "operations": ["read", "write"],
                "mirror": {"symbol": "verlet.motor.kp", "operations": ["read"]}}),
            json!({"v": 1, "id": "motor.saturated", "type": "bool",
                "roles": ["signal"], "operations": ["read", "subscribe"],
                "mirror": {"symbol": "verlet.motor.saturated", "operations": ["read", "subscribe"]}}),
            json!({"v": 1, "id": "motor.speed", "type": "f32", "unit": "rad/s",
                "roles": ["signal"], "operations": ["read", "subscribe"],
                "mirror": {"symbol": "verlet.motor.speed", "operations": ["read", "subscribe"]}}),
            json!({"v": 1, "id": "motor.temperature", "type": "i16", "unit": "°C",
                "roles": ["signal"], "operations": ["read"]}),
        ]
    );
    for row in declarations(MOTOR) {
        row["id"].as_str().unwrap().parse::<CapabilityId>().unwrap();
        for role in row["roles"].as_array().unwrap() {
            role.as_str().unwrap().parse::<Role>().unwrap();
        }
        if let Some(unit) = row.get("unit") {
            unit.as_str().unwrap().parse::<Unit>().unwrap();
        }
    }
}

#[test]
fn discovery_plans_a_read_of_each_mirror_with_its_declared_type() {
    let index = ElfIndex::from_bytes(MOTOR).unwrap();
    let build_id = index.artifact().build_id.as_deref();
    let mut mirrored = Vec::new();
    for row in declarations(MOTOR) {
        let id = row["id"].as_str().unwrap();
        let Some(mirror) = row.get("mirror") else {
            let missing = index.resolve(SymbolQuery::Linkage(format!("verlet.{id}").as_bytes()));
            assert!(matches!(missing, Err(Error::Unknown)), "{id}");
            continue;
        };
        let symbol = mirror["symbol"].as_str().unwrap();
        let root = index
            .resolve(SymbolQuery::Linkage(symbol.as_bytes()))
            .unwrap();
        let members = index.search_members(Some(root.id), "").unwrap();
        let [member] = members.as_slice() else {
            panic!("{id} has {} scalar members", members.len());
        };
        // No explicit type: the debug information supplies it.
        let read = index
            .resolve_read(root.id, &member.path, build_id, None)
            .unwrap();
        assert_eq!(read.ty.to_string(), row["type"].as_str().unwrap(), "{id}");
        assert_eq!(read.address % read.ty.width(), 0, "{id}");
        assert!(read.deref_offsets.is_empty(), "{id}");
        mirrored.push((member.info.display_path.clone(), read.ty));
    }
    assert_eq!(
        mirrored,
        [
            ("KP".to_owned(), MemoryType::F32),
            ("SATURATED".to_owned(), MemoryType::Bool),
            ("SPEED".to_owned(), MemoryType::F32),
        ]
    );
}

#[test]
fn declarations_load_nothing_and_mirrors_cost_their_slots_and_stores() {
    for image in [DECLARATIONS, MOTOR] {
        let file = parse(image);
        let section = file.section_by_name(".verlet").unwrap();
        let SectionFlags::Elf { sh_flags, .. } = section.flags() else {
            panic!("expected ELF section flags");
        };
        assert!(!sh_flags.contains(SHF_ALLOC));
    }

    let baseline = footprint(BASELINE);
    assert_eq!(footprint(DECLARATIONS), baseline);

    let flash = |loads: &[(u64, Vec<u8>)]| loads.iter().map(|(_, d)| d.len()).sum::<usize>();
    let motor = footprint(MOTOR);
    // docs/firmware-sdk.md quotes these numbers.
    assert_eq!((flash(&baseline.0), baseline.1), (50, 0));
    assert_eq!((flash(&motor.0), motor.1), (106, 12));
}

/// Overwrites every match in place, so that offsets in the image hold.
fn patched(image: &[u8], from: &str, to: &str) -> ElfIndex {
    assert_eq!(from.len(), to.len());
    let mut image = image.to_vec();
    let found: Vec<_> = (0..image.len() - from.len())
        .filter(|&i| image[i..].starts_with(from.as_bytes()))
        .collect();
    assert!(!found.is_empty(), "{from}");
    for i in found {
        image[i..i + from.len()].copy_from_slice(to.as_bytes());
    }
    ElfIndex::from_bytes(&image).unwrap()
}

#[test]
fn stm32_declarations_load_nothing_and_leave_the_signal_rows_alone() {
    let file = parse(STM32);
    let section = file.section_by_name(".verlet.ext").unwrap();
    let SectionFlags::Elf { sh_flags, .. } = section.flags() else {
        panic!("expected ELF section flags");
    };
    assert!(!sh_flags.contains(SHF_ALLOC));
    assert_eq!(footprint(STM32), footprint(MOTOR));
    // All that a reader from before `.verlet.ext` looks at.
    assert_eq!(declarations(STM32), declarations(MOTOR));
}

#[test]
fn the_host_links_declared_peripherals_to_signals() {
    let index = ElfIndex::from_bytes(STM32).unwrap();
    let stm32 = index.stm32();
    assert_eq!(stm32.part(), Some("STM32H723VG"));
    assert_eq!(stm32.problems(), []);
    let rows: Vec<_> = stm32
        .instances()
        .iter()
        .map(|i| {
            let metrics: Vec<_> = i
                .metrics
                .iter()
                .map(|m| (m.key.as_str(), m.signal.as_str()))
                .collect();
            (i.name.as_str(), metrics)
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("ADC1", vec![]),
            (
                "TIM1",
                vec![("speed", "motor.speed"), ("saturated", "motor.saturated")]
            ),
        ]
    );
    assert!(ElfIndex::from_bytes(MOTOR).unwrap().stm32().is_empty());
}

#[test]
fn a_bad_peripheral_record_leaves_every_signal_usable() {
    use verlet_core::stm32::ProblemKind::*;
    let row = r#""metrics":{"speed":"motor.speed""#;
    for (from, to, kind, resource) in [
        (
            row,
            r#""metrics":["speed","motor.speed""#,
            Malformed,
            "record 3",
        ),
        (
            row,
            r#""metrics":{"speed":"motor.spare""#,
            UnknownCapability,
            "TIM1.speed",
        ),
        (
            r#""instance":"TIM1""#,
            r#""instance":"tim1""#,
            Malformed,
            "tim1",
        ),
        (
            r#""instance":"TIM1""#,
            r#""instance":"ADC1""#,
            DuplicateInstance,
            "ADC1",
        ),
        (
            r#""v":1,"chip""#,
            r#""v":9,"chip""#,
            UnsupportedVersion,
            "record 1",
        ),
        ("STM32H723VG\"", "STM32h723vg\"", Malformed, "STM32h723vg"),
    ] {
        let index = patched(STM32, from, to);
        assert_eq!(index.firmware().unwrap().len(), 5, "{to}");
        let problem = &index.stm32().problems()[0];
        assert_eq!((problem.kind, problem.resource.as_str()), (kind, resource));
    }

    // The other way round: no signal can be checked, and one problem says so.
    let index = patched(STM32, r#""type":"i16""#, r#""type":"i17""#);
    assert!(index.firmware().is_err());
    assert_eq!(index.stm32().instances(), []);
    let kinds: Vec<_> = index.stm32().problems().iter().map(|p| p.kind).collect();
    assert_eq!(kinds, [InvalidCatalog]);
}

#[test]
fn a_parameter_and_its_exchange_add_code_and_no_static_ram() {
    assert_eq!(declarations(PARAMETERS), declarations(MOTOR));
    let flash = |image| {
        footprint(image)
            .0
            .iter()
            .map(|(_, d)| d.len())
            .sum::<usize>()
    };
    // docs/firmware-sdk.md quotes these numbers. The storage is the caller's,
    // and the example asserts its size when it builds.
    assert_eq!(flash(PARAMETERS) - flash(MOTOR), 864);
    assert_eq!(footprint(PARAMETERS).1, footprint(MOTOR).1);
}

#[test]
fn swd_parameters_publish_an_active_value_and_a_distinct_mailbox() {
    let swd = include_bytes!("fixtures/swd.elf");
    let index = ElfIndex::from_bytes(swd).unwrap();
    let entries = index.firmware().unwrap();
    use verlet_core::{Limits, Operation, Value};
    assert_eq!(entries.len(), 2);
    for (entry, expected) in entries
        .iter()
        .zip([Limits::F32(0., 2.), Limits::F32Either(-1., 1.)])
    {
        let signature = |op| entry.declaration().signature(op).unwrap();
        let input = signature(Operation::Write).input().unwrap();
        assert_eq!(input.limits, Some(expected));
        assert!(input.accepts_input(&Value::F32(1.)));
        assert!(!input.accepts_input(&Value::F32(3.)));
        assert!(!input.accepts_input(&Value::F32(f32::NAN)));
        for op in [Operation::Read, Operation::Subscribe] {
            let out = signature(op).output().unwrap();
            assert!(out.compatible_with(input));
            assert_eq!(out.limits, None);
            assert!(out.accepts(&Value::F32(3.)));
        }
    }
    let sign = entries[1]
        .declaration()
        .signature(Operation::Write)
        .unwrap()
        .input()
        .unwrap();
    assert!(!sign.accepts_input(&Value::F32(0.)));
    assert!(sign.accepts_input(&Value::F32(-1.)));
    let gain = &entries[0];
    assert_eq!(gain.declaration().id.as_str(), "motor.gain");
    let mirror = gain.mirror().unwrap();
    assert_eq!(
        mirror.operations,
        [
            verlet_core::Operation::Read,
            verlet_core::Operation::Subscribe
        ]
    );
    assert_eq!(mirror.read.ty, MemoryType::F32);
    assert!(index.resolve_edit(mirror.symbol, &mirror.path).is_err());
    let port = index
        .resolve(SymbolQuery::Linkage(b"verlet.swd-v1"))
        .unwrap();
    assert_eq!(gain.swd_mailbox(), port.address);
    assert_ne!(gain.swd_mailbox(), Some(mirror.read.address));
    assert_eq!(
        port.size,
        Some(size_of::<verlet_firmware::swd::Mailbox>() as u64)
    );
    assert_eq!(size_of::<verlet_firmware::swd::Slot>(), 12);
}

#[test]
fn direct_and_automatic_signals_coexist_with_checked_parameters() {
    use verlet_core::{Operation, elf::SignalSource};
    let bytes = include_bytes!("fixtures/signals.elf");
    let index = ElfIndex::from_bytes(bytes).unwrap();
    let caps = index.firmware().unwrap();
    let [count, error, gain, sign] = caps else {
        panic!()
    };
    let counter = count.read_binding().unwrap();
    assert_eq!(counter.source, SignalSource::Direct);
    assert_eq!(counter.read.ty, MemoryType::U32);
    let root = index
        .resolve(SymbolQuery::Qualified("motor::COUNTERS"))
        .unwrap();
    assert_eq!(counter.read.address, root.address.unwrap() + 79 * 4);
    assert_eq!(counter.operations, [Operation::Read, Operation::Subscribe]);
    assert!(count.mirror().is_none());
    assert!(count.swd_mailbox().is_none());
    assert_eq!(error.mirror().unwrap().source, SignalSource::Mirror);
    assert_eq!(error.mirror().unwrap().read.ty, MemoryType::F32);
    assert!(gain.swd_mailbox().is_some() && sign.swd_mailbox().is_some());
    assert!(index.artifact().identity().is_some());
    let flags = parse(bytes).section_by_name(".verlet").unwrap().flags();
    assert!(matches!(flags, SectionFlags::Elf { sh_flags, .. } if !sh_flags.contains(SHF_ALLOC)));
}

const VARIANTS: &[u8] = include_bytes!("fixtures/variants.elf");

#[test]
fn enum_tables_describe_mirrors_without_changing_loadable_bytes_or_ram() {
    use verlet_core::{Operation, VariantPolicy};
    let plain = include_bytes!("fixtures/modes.elf");
    assert_eq!(footprint(VARIANTS), footprint(plain));
    assert_eq!(declarations(VARIANTS), declarations(plain));
    let file = parse(VARIANTS);
    let flags = file.section_by_name(".verlet.ext").unwrap().flags();
    assert!(matches!(flags, SectionFlags::Elf { sh_flags, .. } if !sh_flags.contains(SHF_ALLOC)));
    let index = ElfIndex::from_bytes(VARIANTS).unwrap();
    assert!(
        index.variant_problems().is_empty(),
        "{:?}",
        index.variant_problems()
    );
    let caps = index.firmware().unwrap();
    for op in [Operation::Read, Operation::Subscribe] {
        let table = |i: usize| {
            caps[i]
                .declaration()
                .signature(op)
                .unwrap()
                .output()
                .unwrap()
                .variants
                .as_deref()
                .unwrap()
        };
        assert_eq!(table(0).policy(), VariantPolicy::Closed);
        assert_eq!(table(0).name(-1), Some("Reverse"));
        assert_eq!(table(0).name(0), Some("Idle"));
        assert_eq!(table(0).name(4), Some("Forward"));
        assert_eq!(table(0).display(7), "Invalid (7)");
        assert_eq!(table(1).policy(), VariantPolicy::Open);
        assert_eq!(table(1).name(1), Some("Limited"));
        assert_eq!(table(1).tags()[2].1, "Saturated");
        assert_eq!(table(1).name(i64::from(u32::MAX)), Some("Fault"));
        assert_eq!(table(1).display(7), "Unknown (7)");
    }
}

#[test]
fn a_bad_enum_table_does_not_hide_the_scalar_or_other_tables() {
    for (from, to) in [
        (r#""policy":"closed""#, r#""policy":"broken""#),
        (r#""type":"i8","policy""#, r#""type":"u8","policy""#),
        ("Reverse", "Forward"),
        (r#"[-1,"Reverse"]"#, r#"[999,"Short!"]"#),
    ] {
        let index = patched(VARIANTS, from, to);
        let caps = index.firmware().unwrap();
        assert_eq!(index.variant_problems().len(), 1, "{to}");
        assert!(caps[0].read_binding().is_some());
        assert!(
            caps[0].declaration().operations[0]
                .output()
                .unwrap()
                .variants
                .is_none()
        );
        assert!(
            caps[1].declaration().operations[0]
                .output()
                .unwrap()
                .variants
                .is_some()
        );
    }
}
