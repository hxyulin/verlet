use super::*;
use object::{ObjectSection, ObjectSymbol};

const IMAGE: &[u8] = include_bytes!("../../../../verlet-firmware/tests/fixtures/can.elf");

/// Replaces every match without moving anything in the image.
fn patched(changes: &[(&str, &str)]) -> ElfIndex {
    let mut image = IMAGE.to_vec();
    for (old, new) in changes {
        assert_eq!(old.len(), new.len(), "{old}");
        let found: Vec<_> = (0..=image.len() - old.len())
            .filter(|&at| image[at..].starts_with(old.as_bytes()))
            .collect();
        assert!(!found.is_empty(), "{old} is not in the image");
        for at in found {
            image[at..at + old.len()].copy_from_slice(new.as_bytes());
        }
    }
    ElfIndex::from_bytes(&image).unwrap()
}

fn ids(index: &ElfIndex) -> Vec<&str> {
    let observers = index.can().observers();
    observers.iter().map(|o| o.id.as_str()).collect()
}

fn problems(index: &ElfIndex) -> Vec<(ProblemKind, &str)> {
    let problems = index.can().problems();
    problems
        .iter()
        .map(|p| (p.kind, p.resource.as_str()))
        .collect()
}

/// What must survive any damage to a CAN record.
fn assert_rest_usable(index: &ElfIndex) {
    let whole = ElfIndex::from_bytes(IMAGE).unwrap();
    let count = |i: &ElfIndex| i.firmware().unwrap().len();
    assert_eq!(count(index), count(&whole));
    assert_eq!(index.stm32(), whole.stm32());
    assert!(index.stm32().problems().is_empty());
}

#[test]
fn an_sdk_image_exports_its_observers() {
    let index = ElfIndex::from_bytes(IMAGE).unwrap();
    assert_eq!(index.can().problems(), []);
    let file = object::File::parse(IMAGE).unwrap();
    let found: Vec<_> = index
        .can()
        .observers()
        .iter()
        .map(|o| {
            let name = format!("verlet.can-v1.{}", o.id);
            let symbol = file.symbols().find(|s| s.name() == Ok(&name)).unwrap();
            assert_eq!((symbol.address(), symbol.size()), (o.address, o.size()));
            (o.id.as_str(), o.instance.as_deref(), o.capacity, o.payload)
        })
        .collect();
    assert_eq!(
        found,
        [
            ("arm.can", Some("FDCAN2"), 16, 64),
            ("chassis.can", Some("FDCAN1"), 64, 8),
            ("gimbal.can", Some("FDCAN3"), 32, 0),
            ("spare.can", None, 0, 0),
        ]
    );
    // The image also declares counters of one observer as signals.
    let frames = index.firmware().unwrap().iter().any(|s| {
        s.declaration().id.as_str() == "chassis.can_rx.frames" && s.read_binding().is_some()
    });
    assert!(frames);
    assert_rest_usable(&index);

    let plain = include_bytes!("../../../../verlet-firmware/tests/fixtures/stm32.elf");
    assert!(ElfIndex::from_bytes(plain).unwrap().can().is_empty());
}

#[test]
fn a_bad_record_costs_only_its_own_observer() {
    use ProblemKind::{InvalidSymbol, Malformed, MissingSymbol, UnsupportedVersion};
    let arm = r#""id":"arm.can","instance":"FDCAN2","capacity":16,"payload":64"#;
    for (old, new, kind, resource) in [
        // The declared layout no longer has the size of the symbol.
        (arm, arm.replace("16", "32"), InvalidSymbol, "arm.can"),
        (arm, arm.replace("16", "17"), Malformed, "arm.can"),
        (arm, arm.replace("64", "12"), Malformed, "arm.can"),
        (arm, arm.replace("16", "-1"), Malformed, "arm.can"),
        (arm, arm.replace("N2", "\\n"), Malformed, "arm.can"),
        (
            arm,
            arm.replace("capacity", "capacitx"),
            Malformed,
            "arm.can",
        ),
        (
            arm,
            arm.replace("arm.can", "arm.cat"),
            MissingSymbol,
            "arm.cat",
        ),
        (arm, arm.replace("arm.can", "arm can"), Malformed, "arm can"),
        (
            r#""can","v":1,"id":"arm.can""#,
            r#""can","v":2,"id":"arm.can""#.into(),
            UnsupportedVersion,
            "arm.can",
        ),
        (
            "verlet.can-v1.arm.can",
            "verlet.can-v2.arm.can".into(),
            MissingSymbol,
            "arm.can",
        ),
    ] {
        let index = patched(&[(old, &new)]);
        assert_eq!(problems(&index), [(kind, resource)], "{new}");
        assert_eq!(ids(&index), ["chassis.can", "gimbal.can", "spare.can"]);
        assert_rest_usable(&index);
    }
}

#[test]
fn duplicate_ids_are_all_set_aside() {
    let index = patched(&[(
        r#""id":"arm.can","instance":"FDCAN2","capacity":16,"payload":64"#,
        r#""id":"spare.can"          ,"capacity":0 ,"payload":0         "#,
    )]);
    assert_eq!(
        problems(&index),
        [(ProblemKind::DuplicateObserver, "spare.can")]
    );
    assert_eq!(ids(&index), ["chassis.can", "gimbal.can"]);
    assert_rest_usable(&index);
}

/// The offset of a symbol's value in the image.
fn symbol_value(name: &str) -> usize {
    let file = object::File::parse(IMAGE).unwrap();
    let symbol = file.symbols().find(|s| s.name() == Ok(name)).unwrap();
    let table = file.section_by_name(".symtab").unwrap();
    // Elf32_Sym has 16 bytes and starts with the name.
    table.file_range().unwrap().0 as usize + symbol.index().0 * 16 + 4
}

#[test]
fn shared_storage_is_refused() {
    let whole = ElfIndex::from_bytes(IMAGE).unwrap();
    let place = |name: &str, address: u64| {
        let mut image = IMAGE.to_vec();
        let at = symbol_value(name);
        image[at..at + 4].copy_from_slice(&(address as u32).to_le_bytes());
        ElfIndex::from_bytes(&image).unwrap()
    };
    let chassis = whole.can().get(&"chassis.can".parse().unwrap()).unwrap();
    let index = place("verlet.can-v1.spare.can", chassis.address + 64);
    assert_eq!(
        problems(&index),
        [
            (ProblemKind::Overlap, "chassis.can"),
            (ProblemKind::Overlap, "spare.can")
        ]
    );
    assert_rest_usable(&index);

    // A published value belongs to its signal.
    let mirror = whole.firmware().unwrap().iter().find_map(|s| s.mirror());
    let observer = Observer {
        address: mirror.unwrap().read.address - 60,
        ..chassis.clone()
    };
    let mut observers = Observers::new(None, vec![observer], vec![]);
    observers.reject_overlaps(&sdk_storage(&whole));
    assert_eq!(observers.problems()[0].kind, ProblemKind::Overlap);
    assert!(observers.observers().is_empty());
}

#[test]
fn an_image_needs_no_signals_to_have_observers() {
    let index = patched(&[("\0.verlet\0", "\0.absent\0")]);
    assert!(index.firmware().unwrap().is_empty());
    assert_eq!(ids(&index).len(), 4);
}
