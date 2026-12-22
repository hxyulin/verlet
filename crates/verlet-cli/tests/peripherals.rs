//! Offline chip lookup. No test here enumerates a probe or starts the service.

use std::process::{Command, Output};

use serde_json::{Value, json};

fn run(args: &[&str]) -> Output {
    // An endpoint that nothing serves. A lookup must neither use nor create it.
    let endpoint = tempfile::tempdir().unwrap();
    let socket = endpoint.path().join("daemon");
    let output = Command::new(env!("CARGO_BIN_EXE_verlet"))
        .args(["--chip", "STM32H723VG", "peripherals"])
        .args(args)
        .env("VERLET_DAEMON_ENDPOINT", &socket)
        .output()
        .unwrap();
    assert_eq!(std::fs::read_dir(endpoint.path()).unwrap().count(), 0);
    output
}

fn json(args: &[&str]) -> Value {
    let output = run(args);
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn text(args: &[&str]) -> String {
    let output = run(args);
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn error(output: Output, exit: i32, code: &str) -> String {
    assert_eq!(output.status.code(), Some(exit), "{output:?}");
    assert!(output.stdout.is_empty());
    let value: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(value["code"], code, "{value}");
    value["message"].as_str().unwrap().to_owned()
}

fn named<'a>(rows: &'a Value, name: &str) -> &'a Value {
    rows.as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == name)
        .unwrap_or_else(|| panic!("no {name} in {rows}"))
}

#[test]
fn the_listing_names_the_part_its_source_and_every_instance() {
    let listing = json(&["--json"]);
    assert_eq!(listing["chip"], "STM32H723VG");
    assert_eq!(listing["family"], "STM32H7");
    let source = &listing["source"];
    assert_eq!(source["crate"], "stm32-metapac");
    assert_eq!(source["version"], "21.0.0");
    assert!(source["checksum"].as_str().unwrap().starts_with("sha256:"));
    assert_eq!(source["description_sha256"].as_str().unwrap().len(), 64);
    assert_eq!(listing["peripherals"].as_array().unwrap().len(), 113);
    assert_eq!(
        *named(&listing["peripherals"], "USART1"),
        json!({
            "name": "USART1", "address": "0x40011000",
            "registers": {"kind": "usart", "version": "v4", "block": "Usart"},
            "pins": 11, "dma_requests": 2, "interrupts": 1,
        })
    );
    // An instance the description has no layout for is still listed.
    assert_eq!(
        named(&listing["peripherals"], "HSEM")["registers"],
        Value::Null
    );

    let table = text(&[]);
    let mut lines = table.lines();
    assert_eq!(lines.next(), Some("STM32H723VG  STM32H7  STM32H723/733"));
    assert!(
        lines
            .next()
            .unwrap()
            .starts_with("stm32-metapac 21.0.0  sha256:")
    );
    assert!(lines.next().unwrap().starts_with("NAME"));
    assert_eq!(lines.count(), 113);
    assert!(table.contains("\nUSART1         0x40011000  usart/v4 Usart"));
}

#[test]
fn an_instance_shows_routes_requests_interrupts_and_register_offsets() {
    // The name is matched without regard to case.
    let reply = json(&["usart1", "--json"]);
    assert_eq!(reply["chip"], "STM32H723VG");
    assert_eq!(reply["source"]["version"], "21.0.0");
    let usart = &reply["instance"];
    assert_eq!(usart["name"], "USART1");
    assert_eq!(usart["address"], "0x40011000");
    let pins = usart["pins"].as_array().unwrap();
    for route in [
        json!({"signal": "TX", "pin": "PA9", "af": 7}),
        json!({"signal": "RX", "pin": "PA10", "af": 7}),
    ] {
        assert!(pins.contains(&route), "{route}");
    }
    assert_eq!(
        usart["dma_requests"],
        json!([
            {"signal": "RX", "dmamux": "DMAMUX1", "request": 41},
            {"signal": "TX", "dmamux": "DMAMUX1", "request": 42},
        ])
    );
    assert_eq!(
        usart["interrupts"],
        json!([{"signal": "GLOBAL", "interrupt": "USART1", "number": 37}])
    );
    assert_eq!(
        *named(&usart["layout"], "ISR"),
        json!({
            "name": "ISR", "offset": 28, "address": "0x4001101c", "access": "read",
            "bit_size": 32, "fieldset": "Isr", "description": "Interrupt & status register",
        })
    );
    let rdr = named(&usart["layout"], "RDR");
    assert_eq!(
        (&rdr["offset"], &rdr["access"]),
        (&json!(36), &json!("read"))
    );
    // A layout describes storage. It offers no operation and no binding.
    let printed = reply.to_string();
    for word in ["binding", "operation", "capabilit", "value"] {
        assert!(!printed.contains(word), "{word}");
    }

    let page = text(&["USART1"]);
    for line in [
        "USART1  0x40011000  usart/v4 Usart",
        "Possible pins",
        "  TX   PA9   AF7",
        "DMA requests",
        "  RX  DMAMUX1  request 41",
        "Interrupts",
        "  GLOBAL  USART1  37",
        "Registers",
        "  0x01c  ISR    read        Interrupt & status register",
        "  0x024  RDR    read        Receive data register",
    ] {
        assert!(page.lines().any(|l| l == line), "{line:?} in\n{page}");
    }
}

#[test]
fn a_register_shows_fields_and_named_values() {
    let reply = json(&["USART1", "--register", "cr2", "--json"]);
    assert_eq!(reply["instance"], "USART1");
    let register = &reply["register"];
    assert_eq!(register["name"], "CR2");
    assert_eq!(register["address"], "0x40011004");
    let stop = named(&register["fields"], "STOP");
    assert_eq!(stop["ranges"], json!([[12, 13]]));
    assert_eq!(stop["bit_size"], 2);
    assert_eq!(stop["enum"]["variants"][0]["name"], "STOP1");
    assert_eq!(stop["enum"]["variants"][0]["value"], 0);

    let page = text(&["USART1", "--register", "ISR"]);
    assert!(
        page.starts_with("USART1.ISR  0x4001101c  read  32 bits\nInterrupt & status register\n")
    );
    assert!(
        page.contains("\n  [5]   RXNE   Read data register not empty\n"),
        "{page}"
    );

    // Nested blocks and repeated fields keep their element counts.
    let stream = json(&["DMA1", "--register", "ST.CR", "--json"]);
    assert_eq!(
        stream["register"]["arrays"],
        json!([{"of": "ST", "len": 8, "stride": 24}])
    );
    assert!(text(&["DMA1"]).contains("\n  0x010  ST[8].CR "));
    let moder = text(&["GPIOA", "--register", "MODER"]);
    assert!(moder.contains("  [1:0]  MODER[16]  "), "{moder}");
    assert!(
        moder.contains("\n      2  ALTERNATE  Alternate function mode"),
        "{moder}"
    );
}

#[test]
fn search_finds_names_across_the_part_in_pages() {
    let pins = json(&["--search", "PA9", "--json"]);
    assert_eq!(pins["search"], "PA9");
    assert_eq!(pins["total"], 12);
    assert!(pins.get("next_offset").is_none());
    let matches = pins["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 12);
    assert!(matches.contains(&json!({
        "kind": "pin", "instance": "USART1", "signal": "TX", "pin": "PA9", "af": 7,
    })));

    let within = json(&["USART1", "--search", "isr.rx", "--json"]);
    assert_eq!(within["instance"], "USART1");
    let fields: Vec<_> = within["matches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| (m["kind"].as_str().unwrap(), m["name"].as_str().unwrap()))
        .collect();
    assert_eq!(
        fields,
        [("field", "RXNE"), ("field", "RXFF"), ("field", "RXFT")]
    );

    let first = json(&["--search", "cr1", "--json"]);
    let total = first["total"].as_u64().unwrap();
    assert!(total > 128);
    assert_eq!(first["matches"].as_array().unwrap().len(), 64);
    assert_eq!(first["next_offset"], 64);
    let second = json(&["--search", "cr1", "--skip", "64", "--json"]);
    assert_eq!(
        (&second["offset"], &second["total"]),
        (&json!(64), &json!(total))
    );
    assert_ne!(first["matches"], second["matches"]);

    let page = text(&["--search", "cr1"]);
    assert_eq!(page.lines().count(), 65);
    assert_eq!(
        page.lines().last().unwrap(),
        format!("1 to 64 of {total} matches. Continue with --skip 64")
    );
    assert_eq!(text(&["--search", "no-such-name"]), "0 matches\n");
    assert!(text(&["--search", "usart1.tx"]).contains("pin  USART1.TX  PA9      AF7\n"));
}

#[test]
fn unknown_names_and_other_hardware_options_are_refused() {
    let verlet = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_verlet"))
            .args(args)
            .output()
            .unwrap()
    };
    let message = error(
        verlet(&["--chip", "STM32H743VI", "peripherals", "--json"]),
        1,
        "unknown_chip",
    );
    assert!(message.contains("STM32H743VI") && message.contains("STM32H723VG"));
    error(run(&["USART11", "--json"]), 1, "unknown_peripheral");
    error(
        run(&["USART1", "--register", "SR", "--json"]),
        1,
        "unknown_register",
    );
    error(
        run(&["--register", "CR1", "--json"]),
        2,
        "invalid_arguments",
    );
    error(run(&["--skip", "64", "--json"]), 2, "invalid_arguments");
    error(verlet(&["peripherals", "--json"]), 2, "invalid_arguments");

    // A lookup takes the chip alone. Nothing here may select a device.
    for extra in [
        vec!["--probe", "1234:5678"],
        vec!["--elf", "app.elf", "--symbol", "app::TICKS"],
        vec!["--session", "00000000-0000-0000-0000-000000000000-1"],
        vec!["--memory", "ticks:u32:0x20010000"],
        vec!["--target", "bench"],
        vec!["--serial", "/dev/null"],
        vec!["--speed-khz", "1000"],
        vec!["--attach", "debug"],
        vec!["--as", "u32"],
    ] {
        let mut args = extra.clone();
        args.extend(["USART1", "--json"]);
        let message = error(run(&args), 2, "invalid_arguments");
        assert!(
            message.contains("accepts only --chip, --elf or --session"),
            "{extra:?}: {message}"
        );
    }
    #[cfg(feature = "mock")]
    error(run(&["--mock", "--json"]), 2, "invalid_arguments");
}

const STM32: &[u8] = include_bytes!("../../verlet-firmware/tests/fixtures/stm32.elf");

/// The motor example, with every match of a text replaced in place.
fn image(edits: &[(&str, &str)]) -> tempfile::NamedTempFile {
    let mut bytes = STM32.to_vec();
    for (from, to) in edits {
        assert_eq!(from.len(), to.len());
        let mut found = 0;
        for i in 0..bytes.len() - from.len() {
            if bytes[i..].starts_with(from.as_bytes()) {
                bytes[i..i + from.len()].copy_from_slice(to.as_bytes());
                found += 1;
            }
        }
        assert!(found > 0, "{from}");
    }
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), bytes).unwrap();
    file
}

fn verlet(image: &tempfile::NamedTempFile, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_verlet"))
        .arg("--elf")
        .arg(image.path())
        .args(args)
        .output()
        .unwrap()
}

fn listing(image: &tempfile::NamedTempFile, args: &[&str]) -> Value {
    let output = verlet(image, args);
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn an_image_puts_its_declared_peripherals_first_and_links_their_signals() {
    let elf = image(&[]);
    // The image names the part. Naming the same one again changes nothing.
    let all = listing(&elf, &["peripherals", "--json"]);
    assert_eq!(
        all,
        listing(&elf, &["--chip", "stm32h723vg", "peripherals", "--json"])
    );
    assert_eq!(
        all["firmware"],
        json!({"part": "STM32H723VG", "problems": []})
    );
    let rows = all["peripherals"].as_array().unwrap();
    assert_eq!(rows.len(), 113);
    assert_eq!(
        (&rows[0]["name"], &rows[1]["name"]),
        (&json!("ADC1"), &json!("TIM1"))
    );
    assert_eq!(rows[1]["declared"], true);
    assert_eq!(rows[1]["validation"], "valid");
    assert_eq!(
        rows[1]["metrics"],
        json!([
            {"key": "speed", "capability": "motor.speed"},
            {"key": "saturated", "capability": "motor.saturated"},
        ])
    );
    assert_eq!(rows[2]["declared"], false);
    assert!(rows[2].get("metrics").is_none());

    let one = listing(&elf, &["peripherals", "TIM1", "--json"]);
    assert_eq!(one["instance"]["metrics"], rows[1]["metrics"]);
    assert!(!one["instance"]["pins"].as_array().unwrap().is_empty());

    let table = verlet(&elf, &["peripherals"]);
    let table = String::from_utf8(table.stdout).unwrap();
    let declared = "Declared\n  ADC1\n  TIM1\n    speed      motor.speed\n    saturated  motor.saturated\nNAME";
    assert!(table.contains(declared), "{table}");
}

#[test]
fn a_part_without_a_description_lists_unchecked_declarations_only() {
    let elf = image(&[(r#"STM32H723VG""#, r#"STM32H743VI""#)]);
    let all = listing(&elf, &["peripherals", "--json"]);
    assert_eq!(all["chip"], "STM32H743VI");
    let rows = all["peripherals"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1]["validation"], "unchecked");
    assert!(rows[1].get("pins").is_none() && rows[1].get("address").is_none());
    let one = listing(&elf, &["peripherals", "TIM1", "--json"]);
    assert_eq!(one["instance"], rows[1]);
    for args in [
        &["USART1"][..],
        &["TIM1", "--register", "CR1"],
        &["--search", "TIM"],
    ] {
        let args = [&["peripherals", "--json"], args].concat();
        error(verlet(&elf, &args), 1, "unknown_chip");
    }

    // The selected chip wins over the image, and the overlay goes away.
    let all = listing(&elf, &["--chip", "STM32H723VG", "peripherals", "--json"]);
    assert_eq!(all["firmware"]["problems"][0]["kind"], "part_mismatch");
    let rows = all["peripherals"].as_array().unwrap();
    assert!(rows.len() == 113 && rows.iter().all(|row| row["declared"] == false));
}

#[test]
fn check_reports_each_bad_association_and_keeps_the_listing() {
    let check = &["--chip", "STM32H723VG", "capabilities", "--check", "--json"];
    let good = verlet(&image(&[]), check);
    let good_error: Value = serde_json::from_slice(&good.stderr).unwrap();
    // The example declares operations that it never binds.
    assert!(good_error.get("associations").is_none());

    let elf = image(&[
        (r#""speed":"motor.speed""#, r#""speed":"motor.spare""#),
        (r#""instance":"ADC1""#, r#""instance":"ADC9""#),
    ]);
    let bad = verlet(&elf, check);
    assert_eq!(bad.status.code(), Some(1));
    let failure: Value = serde_json::from_slice(&bad.stderr).unwrap();
    assert_eq!(failure["code"], "check_failed");
    assert_eq!(failure["operations"], good_error["operations"]);
    assert_eq!(
        failure["associations"],
        json!([
            {"kind": "unknown_capability", "resource": "TIM1.speed", "message": "no signal motor.spare"},
            {"kind": "unknown_instance", "resource": "ADC9", "message": "STM32H723VG has no such peripheral"},
        ])
    );
    let text = verlet(&elf, &check[..4]);
    let text = String::from_utf8(text.stderr).unwrap();
    assert!(text.ends_with(
        "\n  TIM1.speed: no signal motor.spare\n  ADC9: STM32H723VG has no such peripheral\n"
    ));
    assert_eq!(good.stdout, bad.stdout);

    let without = image(&[(".verlet.ext", ".verlet.old")]);
    let error = verlet(&without, &["peripherals", "--json"]);
    assert_eq!(error.status.code(), Some(2));
    assert_eq!(verlet(&without, check).stdout, good.stdout);
}
