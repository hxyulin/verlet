//! The built-in STM32H723VG description against values from its pinned PAC.

use verlet_chip::{Access, Array, Description, Error, Hit, PAGE};

fn h723() -> Description {
    Description::builtin("STM32H723VG").unwrap()
}

/// Checksum of the PAC release in a lockfile of this repository.
fn locked_pac(lockfile: &str) -> String {
    let path = format!("{}/../{lockfile}", env!("CARGO_MANIFEST_DIR"));
    let lock = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let entry = lock
        .split("[[package]]")
        .find(|entry| entry.contains("name = \"stm32-metapac\""))
        .expect("the lockfile pins the PAC");
    assert!(entry.contains("version = \"21.0.0\""), "{entry}");
    let checksum = entry
        .lines()
        .find_map(|line| line.strip_prefix("checksum = \""))
        .expect("a registry checksum");
    format!("sha256:{}", checksum.trim_end_matches('"'))
}

#[test]
fn the_description_names_the_pac_release_the_example_builds_with() {
    let d = h723();
    assert_eq!(
        (d.chip(), d.family(), d.line()),
        ("STM32H723VG", "STM32H7", "STM32H723/733")
    );
    let source = d.source();
    assert_eq!(
        (source.package.as_str(), source.version.as_str()),
        ("stm32-metapac", "21.0.0")
    );
    assert_eq!(source.license, "MIT OR Apache-2.0");
    for lockfile in [
        "verlet-chip/generator/Cargo.lock",
        "verlet-embassy/examples/h723-usart/Cargo.lock",
    ] {
        assert_eq!(source.checksum, locked_pac(lockfile), "{lockfile}");
    }
    let digest = d.digest();
    assert_eq!(digest.len(), 64);
    assert!(digest.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(digest, h723().digest());
}

#[test]
fn only_the_exact_part_has_a_description() {
    assert_eq!(
        Description::builtin("stm32h723vg").unwrap().chip(),
        "STM32H723VG"
    );
    for other in ["STM32H723ZG", "STM32H723", "STM32H743VI", ""] {
        let error = Description::builtin(other).unwrap_err();
        assert_eq!(error, Error::UnknownChip(other.to_owned()));
        assert_eq!(error.code(), "unknown_chip");
    }
}

#[test]
fn usart1_routes_requests_and_offsets_match_the_pac() {
    let d = h723();
    let usart = d.peripheral("usart1").unwrap();
    assert_eq!(
        (usart.name.as_str(), usart.address),
        ("USART1", 0x4001_1000)
    );
    let block = usart.registers.as_ref().unwrap();
    assert_eq!(
        (block.kind.as_str(), block.version.as_str()),
        ("usart", "v4")
    );

    let route = |signal: &str, pin: &str| {
        usart
            .pins
            .iter()
            .find(|p| p.signal == signal && p.pin == pin)
            .unwrap_or_else(|| panic!("no route {signal} {pin}"))
            .af
    };
    assert_eq!(route("TX", "PA9"), Some(7));
    assert_eq!(route("RX", "PA10"), Some(7));
    assert_eq!(route("TX", "PB14"), Some(4));

    let request = |signal: &str| {
        let r = usart.dma.iter().find(|r| r.signal == signal).unwrap();
        (r.dmamux.as_deref(), r.request, r.channel.as_deref())
    };
    // A request number on the multiplexer. The firmware picks the channel.
    assert_eq!(request("RX"), (Some("DMAMUX1"), Some(41), None));
    assert_eq!(request("TX"), (Some("DMAMUX1"), Some(42), None));

    assert_eq!(usart.interrupts.len(), 1);
    assert_eq!(usart.interrupts[0].interrupt, "USART1");
    assert_eq!(d.interrupt_number("USART1"), Some(37));

    let registers = d.registers(usart).unwrap();
    let at = |name: &str| {
        let r = d.register(usart, name).unwrap();
        (r.offset, r.access, r.bits)
    };
    assert_eq!(at("CR1"), (0x00, Access::ReadWrite, 32));
    assert_eq!(at("BRR"), (0x0c, Access::ReadWrite, 32));
    // The same annotation, although reading RDR takes the received byte.
    assert_eq!(at("isr"), (0x1c, Access::Read, 32));
    assert_eq!(at("RDR"), (0x24, Access::Read, 32));
    assert_eq!(at("ICR"), (0x20, Access::Write, 32));
    assert!(registers.is_sorted_by_key(|r| r.offset));

    let isr = d.register(usart, "ISR").unwrap();
    let fields = d.fields(usart, &isr).unwrap();
    let bit = |name: &str| {
        fields
            .iter()
            .find(|f| f.name == name)
            .unwrap()
            .ranges
            .clone()
    };
    assert_eq!(bit("ORE"), [(3, 3)]);
    assert_eq!(bit("RXNE"), [(5, 5)]);

    let cr2 = d.register(usart, "CR2").unwrap();
    let fields = d.fields(usart, &cr2).unwrap();
    let stop = fields.iter().find(|f| f.name == "STOP").unwrap();
    assert_eq!((stop.ranges.clone(), stop.bits), (vec![(12, 13)], 2));
    let values: Vec<_> = stop
        .enumeration
        .as_ref()
        .unwrap()
        .variants
        .iter()
        .map(|v| (v.value, v.name.as_str()))
        .collect();
    assert_eq!(values[0], (0, "STOP1"));
    assert_eq!(values.len(), 4);

    assert_eq!(
        d.register(usart, "SR").unwrap_err().code(),
        "unknown_register"
    );
    assert_eq!(
        d.peripheral("USART11").unwrap_err().code(),
        "unknown_peripheral"
    );
}

#[test]
fn a_layout_is_parsed_on_first_expansion_and_shared() {
    let d = h723();
    assert!(d.peripherals().len() > 100);
    let _ = d.peripheral("USART1").unwrap();
    assert_eq!(d.parsed_layouts(), 0, "listing parses no layout");
    d.registers(d.peripheral("USART1").unwrap()).unwrap();
    assert_eq!(d.parsed_layouts(), 1);
    d.registers(d.peripheral("USART2").unwrap()).unwrap();
    d.registers(d.peripheral("LPUART1").unwrap()).unwrap();
    assert_eq!(d.parsed_layouts(), 1, "one layout serves every USART");
    d.registers(d.peripheral("GPIOA").unwrap()).unwrap();
    assert_eq!(d.parsed_layouts(), 2);
}

#[test]
fn nested_blocks_arrays_and_inherited_registers_resolve() {
    let d = h723();
    let dma = d.peripheral("DMA1").unwrap();
    let cr = d.register(dma, "ST.CR").unwrap();
    assert_eq!((cr.offset, cr.label().as_str()), (0x10, "ST[8].CR"));
    assert_eq!(
        cr.arrays,
        [("ST".to_owned(), Array::Regular { len: 8, stride: 24 })]
    );

    let gpio = d.peripheral("GPIOA").unwrap();
    let afr = d.register(gpio, "AFR").unwrap();
    assert_eq!((afr.offset, afr.label().as_str()), (0x20, "AFR[2]"));
    let moder = d.register(gpio, "MODER").unwrap();
    let fields = d.fields(gpio, &moder).unwrap();
    assert_eq!(fields.len(), 1);
    assert_eq!(fields[0].array, Some(Array::Regular { len: 16, stride: 2 }));
    assert_eq!(fields[0].ranges, [(0, 1)]);

    // The advanced timer block inherits the core registers through five parents.
    let tim = d.peripheral("TIM1").unwrap();
    let names: Vec<_> = d
        .registers(tim)
        .unwrap()
        .into_iter()
        .map(|r| (r.name, r.offset))
        .collect();
    for expected in [("CR1", 0x00), ("ARR", 0x2c), ("BDTR", 0x44), ("CCR5", 0x58)] {
        assert!(
            names.contains(&(expected.0.to_owned(), expected.1)),
            "{expected:?}"
        );
    }
}

#[test]
fn every_instance_expands_without_an_error() {
    let d = h723();
    let (mut registers, mut fields) = (0, 0);
    for p in d.peripherals() {
        for r in d.registers(p).unwrap() {
            assert!(r.offset.is_multiple_of(r.bits / 8), "{}.{}", p.name, r.name);
            registers += 1;
            for f in d.fields(p, &r).unwrap() {
                assert!(
                    f.ranges
                        .iter()
                        .all(|&(low, high)| low <= high && high < r.bits)
                );
                fields += 1;
            }
        }
    }
    // Arrays count once. A change here means the fixture was regenerated.
    assert_eq!(
        (d.peripherals().len(), registers, fields),
        (113, 1642, 7781)
    );
}

#[test]
fn search_matches_names_in_pages() {
    let d = h723();
    let page = d.search(None, "pa9", 0).unwrap();
    assert_eq!(page.total, page.hits.len());
    assert_eq!(page.next_offset, None);
    assert!(
        page.hits
            .iter()
            .all(|h| matches!(h, Hit::Pin { pin, .. } if pin.pin == "PA9"))
    );
    assert!(page.hits.iter().any(
        |h| matches!(h, Hit::Pin { instance, pin } if instance == "USART1" && pin.signal == "TX")
    ));

    let usart = d.peripheral("USART1").unwrap();
    let page = d.search(Some(usart), "isr.rxne", 0).unwrap();
    assert_eq!(page.total, 1);
    assert!(matches!(
        &page.hits[0],
        Hit::Field { instance, register, field }
            if instance == "USART1" && register == "ISR" && field.name == "RXNE"
    ));

    let first = d.search(None, "cr1", 0).unwrap();
    assert!(first.total > 2 * PAGE);
    assert_eq!((first.hits.len(), first.next_offset), (PAGE, Some(PAGE)));
    let second = d.search(None, "CR1", PAGE).unwrap();
    assert_eq!((second.total, second.offset), (first.total, PAGE));
    assert_ne!(first.hits, second.hits);
    let last = d.search(None, "cr1", first.total - 1).unwrap();
    assert_eq!((last.hits.len(), last.next_offset), (1, None));
    let past = d.search(None, "cr1", first.total).unwrap();
    assert_eq!((past.hits.len(), past.next_offset), (0, None));

    for nothing in ["", "  ", "no-such-name"] {
        assert_eq!(d.search(None, nothing, 0).unwrap().total, 0);
    }
}

const INDEX: &str = r#"{"format":1,"chip":"TEST1","family":"T","line":"T1","source":{"crate":"c","version":"1","checksum":"sha256:00","license":"MIT","repository":"r"},"interrupts":{"A":3},"peripherals":[{"name":"P0","address":4096,"registers":{"kind":"k","version":"v1","block":"B"},"interrupts":[{"signal":"GLOBAL","interrupt":"A"}]},{"name":"P1","address":8192}],"layouts":["k/v1"]}"#;

fn custom(layout: &str) -> Result<Description, Error> {
    Description::parse(format!("{INDEX}\n{layout}\n"))
}

#[test]
fn split_fields_explicit_offsets_and_overrides_decode() {
    let d = custom(
        r#"{"kind":"k","version":"v1","blocks":[{"name":"Base","items":[{"name":"A","offset":0,"access":"read","bits":32},{"name":"C","offset":8,"access":"write","bits":16,"array":{"offsets":[0,6]}}]},{"name":"B","extends":"Base","items":[{"name":"A","offset":0,"access":"read-write","bits":32,"fieldset":"F"}]}],"fieldsets":[{"name":"F","bits":32,"fields":[{"name":"HI","bits":4,"ranges":[[0,1],[8,9]]},{"name":"LO","bits":1,"offset":4}]}]}"#,
    )
    .unwrap();
    let p0 = d.peripheral("P0").unwrap();
    let registers = d.registers(p0).unwrap();
    assert_eq!(registers.len(), 2);
    assert_eq!(
        registers[0].access,
        Access::ReadWrite,
        "the child replaces A"
    );
    assert_eq!(registers[1].label(), "C[2]");
    assert_eq!(
        registers[1].arrays[0].1,
        Array::Offsets {
            offsets: vec![0, 6]
        }
    );
    let fields = d.fields(p0, &registers[0]).unwrap();
    assert_eq!(fields[0].ranges, [(0, 1), (8, 9)]);
    assert_eq!(fields[1].ranges, [(4, 4)]);
    // An instance without a layout lists nothing and is no error.
    let p1 = d.peripheral("P1").unwrap();
    assert!(d.registers(p1).unwrap().is_empty());
    // P0, its interrupt, two registers and two fields, then P1.
    assert_eq!(d.search(None, "p", 0).unwrap().total, 7);
}

#[test]
fn overflowing_field_position_fails_on_expansion() {
    let d = custom(
        r#"{"kind":"k","version":"v1","blocks":[{"name":"B","items":[{"name":"A","offset":0,"access":"read","bits":32,"fieldset":"F"}]}],"fieldsets":[{"name":"F","fields":[{"name":"X","bits":2,"offset":4294967295}]}]}"#,
    )
    .unwrap();
    let p = d.peripheral("P0").unwrap();
    let reg = d.register(p, "A").unwrap();
    let error = d.fields(p, &reg).unwrap_err();
    assert_eq!(error.code(), "invalid_description");
}

#[test]
fn malformed_descriptions_are_rejected() {
    let invalid = |result: Result<Description, Error>| {
        let error = result.unwrap_err();
        assert_eq!(error.code(), "invalid_description", "{error}");
        error.to_string()
    };
    assert!(invalid(Description::parse("")).contains("empty"));
    assert!(
        invalid(Description::parse(
            INDEX.replace("\"format\":1", "\"format\":2")
        ))
        .contains("format 2")
    );
    assert!(invalid(Description::parse(INDEX)).contains("1 layouts listed, 0 present"));
    let twice = format!("{}\n{{}}\n", INDEX.replace("P1", "P0"));
    assert!(invalid(Description::parse(twice)).contains("duplicate"));
    let renamed = format!("{}\n{{}}\n", INDEX.replace("\"k/v1\"", "\"k/v2\""));
    assert!(invalid(Description::parse(renamed)).contains("P0 has no layout"));

    // The index is accepted. The fault surfaces when the layout is expanded.
    let expand = |layout: &str| {
        let d = custom(layout).unwrap();
        d.registers(d.peripheral("P0").unwrap()).map(|_| ())
    };
    let wrong_key = expand(r#"{"kind":"k","version":"v9","blocks":[]}"#);
    assert!(invalid(wrong_key.map(|()| h723())).contains("k/v9"));
    let cycle =
        expand(r#"{"kind":"k","version":"v1","blocks":[{"name":"B","extends":"B","items":[]}]}"#);
    assert!(invalid(cycle.map(|()| h723())).contains("too deep"));
    let nested = expand(
        r#"{"kind":"k","version":"v1","blocks":[{"name":"B","items":[{"name":"X","offset":0,"block":"B"}]}]}"#,
    );
    assert!(invalid(nested.map(|()| h723())).contains("too deep"));
    assert!(invalid(expand("not json").map(|()| h723())).contains("invalid chip description"));
}

#[test]
fn a_path_locates_one_register_element() {
    let d = h723();
    let address = |instance: &str, path: &str| {
        let p = d.peripheral(instance).unwrap();
        d.locate(p, path).map(|(_, address)| address - p.address)
    };
    assert_eq!(address("GPIOA", "moder"), Ok(0));
    assert_eq!(address("GPIOA", "AFR[1]"), Ok(0x24));
    assert_eq!(address("DMA1", "ST[2].CR"), Ok(0x10 + 2 * 24));
    for (instance, path) in [
        ("GPIOA", "AFR"),
        ("GPIOA", "AFR[2]"),
        ("GPIOA", "MODER[0]"),
        ("DMA1", "ST.CR"),
        ("DMA1", "ST.CR[2]"),
    ] {
        let error = address(instance, path).unwrap_err();
        assert_eq!(error.code(), "register_index", "{path}");
    }
    for path in ["AFR[", "AFR[x]", "NOPE"] {
        assert_eq!(
            address("GPIOA", path).unwrap_err().code(),
            "unknown_register"
        );
    }
}

#[test]
fn a_register_value_splits_into_named_fields() {
    let d = h723();
    let gpio = d.peripheral("GPIOA").unwrap();
    let (moder, _) = d.locate(gpio, "MODER").unwrap();
    let fields = d.decode(gpio, &moder, 0xa000_0001).unwrap();
    assert_eq!(fields.len(), 16);
    assert_eq!((fields[0].value, fields[0].ranges[0]), (1, (0, 1)));
    assert_eq!(fields[0].variant.as_deref(), Some("OUTPUT"));
    assert_eq!((fields[15].value, fields[15].ranges[0]), (2, (30, 31)));
    // Every layout of the part must decode, including split fields.
    for p in d.peripherals() {
        for r in d.registers(p).unwrap() {
            for f in d.decode(p, &r, u64::MAX >> (64 - r.bits)).unwrap() {
                let width: u32 = f.ranges.iter().map(|(low, high)| high - low + 1).sum();
                assert_eq!(f.value, u64::MAX >> (64 - width), "{} {}", p.name, r.name);
            }
        }
    }
}
