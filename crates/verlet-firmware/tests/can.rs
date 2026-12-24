//! Reads the observers of the linked motor image as a host would.

use object::{Object, ObjectSection, ObjectSymbol, SectionFlags, elf::SHF_ALLOC};
use serde_json::{Value, json};
use verlet_core::{MemoryType, elf::ElfIndex};
use verlet_firmware::can::{CanObserver, wire::*};

const IMAGE: &[u8] = include_bytes!("fixtures/can.elf");

fn image() -> object::File<'static> {
    object::File::parse(IMAGE).unwrap()
}

/// The address, the size and the initial words of an observer.
fn observer(id: &str) -> (u64, u64, Vec<u32>) {
    let file = image();
    let symbol = file
        .symbol_by_name(&format!("{SYMBOL_PREFIX}{id}"))
        .unwrap_or_else(|| panic!("{id} is not in the image"));
    let section = file
        .section_by_index(symbol.section_index().unwrap())
        .unwrap();
    let bytes = section
        .data_range(symbol.address(), symbol.size())
        .unwrap()
        .unwrap();
    let (words, rest) = bytes.as_chunks();
    assert!(rest.is_empty());
    let words = words.iter().map(|word| u32::from_le_bytes(*word)).collect();
    (symbol.address(), symbol.size(), words)
}

#[test]
fn metadata_describes_each_observer_and_loads_nothing() {
    let file = image();
    let section = file.section_by_name(".verlet.ext").unwrap();
    let SectionFlags::Elf { sh_flags, .. } = section.flags() else {
        panic!("expected ELF section flags");
    };
    assert!(!sh_flags.contains(SHF_ALLOC));

    let text = std::str::from_utf8(section.data().unwrap()).unwrap();
    let mut rows: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .filter(|row: &Value| row["domain"] == "can")
        .collect();
    rows.sort_by_key(|row| row["id"].to_string());
    assert_eq!(
        rows,
        [
            json!({"domain": "can", "v": 1, "id": "arm.can", "instance": "FDCAN2",
                "capacity": 16, "payload": 64}),
            json!({"domain": "can", "v": 1, "id": "chassis.can", "instance": "FDCAN1",
                "capacity": 64, "payload": 8}),
            json!({"domain": "can", "v": 1, "id": "gimbal.can", "instance": "FDCAN3",
                "capacity": 32, "payload": 0}),
            json!({"domain": "can", "v": 1, "id": "spare.can", "capacity": 0, "payload": 0}),
        ]
    );
    for row in rows {
        let number = |key: &str| row[key].as_u64().unwrap();
        let (address, size, words) = observer(row["id"].as_str().unwrap());
        assert_eq!(address % 4, 0);
        assert!((0x2000_0000..0x2002_0000).contains(&address));
        let slot = 4 * SLOT_WORDS as u64 + number("payload");
        assert_eq!(size, 4 * HEADER_WORDS as u64 + number("capacity") * slot);
        // Startup code copies these words, so no call is needed to start.
        let mut expected = vec![0; words.len()];
        expected[MAGIC_WORD] = MAGIC;
        expected[CAPACITY] = number("capacity") as u32;
        expected[PAYLOAD] = number("payload") as u32;
        assert_eq!(words, expected);
    }
}

#[test]
fn the_static_and_its_symbol_have_the_same_size() {
    assert_eq!(
        observer("chassis.can").1,
        size_of::<CanObserver<64, 8>>() as u64
    );
    assert_eq!(
        observer("arm.can").1,
        size_of::<CanObserver<16, 64>>() as u64
    );
}

#[test]
fn ordinary_signals_name_the_counters_in_place() {
    let index = ElfIndex::from_bytes(IMAGE).unwrap();
    let (start, ..) = observer("chassis.can");
    check_counters(&index, start);
}

#[test]
#[ignore = "build the h723-can release example first"]
fn h723_can_release_image() {
    let image = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../verlet-embassy/examples/h723-usart/target/thumbv7em-none-eabihf/release/h723-can"
    ))
    .unwrap();
    let index = ElfIndex::from_bytes(&image).unwrap();
    check_h723_observer(&index);
}

#[test]
#[ignore = "build the dm-mc02-demo release example first"]
fn dm_mc02_demo_release_image() {
    let image = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../verlet-embassy/examples/h723-usart/target/thumbv7em-none-eabihf/release/dm-mc02-demo"
    ))
    .unwrap();
    let index = ElfIndex::from_bytes(&image).unwrap();
    check_h723_observer(&index);
    assert!(index.artifact().identity().is_some());
    assert!(verlet_core::elf::rtt_address(&image).unwrap().is_some());
    let file = object::File::parse(&*image).unwrap();
    assert!(file.section_by_name(".defmt").unwrap().size() > 0);
    assert_eq!(index.stm32().instance("USART1").unwrap().metrics.len(), 3);
    let signals = index.firmware().unwrap();
    let mut parameters: Vec<_> = signals
        .iter()
        .filter(|s| s.swd_mailbox().is_some())
        .map(|s| s.declaration().id.as_str())
        .collect();
    parameters.sort_unstable();
    assert_eq!(
        parameters,
        ["motor.config.ki", "motor.config.kp", "motor.config.target"]
    );
}

fn check_h723_observer(index: &ElfIndex) {
    assert_eq!(index.can().problems(), []);
    let [observer] = index.can().observers() else {
        panic!("expected one FDCAN1 observer");
    };
    assert_eq!(observer.id.as_str(), "chassis.can");
    assert_eq!(observer.instance.as_deref(), Some("FDCAN1"));
    assert_eq!((observer.capacity, observer.payload), (32, 64));
    assert_eq!(index.stm32().part(), Some("STM32H723VG"));
    check_counters(index, observer.address);
}

fn check_counters(index: &ElfIndex, start: u64) {
    let signals = index.firmware().unwrap();
    assert_eq!(index.stm32().problems(), []);
    let fdcan = index.stm32().instance("FDCAN1").unwrap();
    assert_eq!(fdcan.metrics.len(), 4);
    for (key, word) in [
        ("frames", RX_LO),
        ("errors", ERRORS),
        ("fifo_loss", FIFO_LOSS),
        ("queue_drops", QUEUE_DROPS),
    ] {
        let metric = fdcan
            .metrics
            .iter()
            .find(|m| m.key.as_str() == key)
            .unwrap();
        assert_eq!(metric.signal.as_str(), format!("chassis.can_rx.{key}"));
        let signal = signals
            .iter()
            .find(|signal| signal.declaration().id == metric.signal)
            .unwrap();
        let read = &signal.read_binding().unwrap().read;
        assert_eq!(
            (read.address, read.ty),
            (start + 4 * word as u64, MemoryType::U32)
        );
    }
}
