//! No test in this file enumerates or opens a physical probe.

use std::process::{Command, Output};

use serde_json::{Value, json};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_verlet"))
        .args(args)
        .output()
        .unwrap()
}

fn layout(args: &[&str]) -> Output {
    let mut command = vec![
        "--chip",
        "STM32H723VG",
        "--target",
        "bench",
        "--f32",
        "drive.speed:0x24000000:rad/s:100",
        "--f32",
        "temp:603979780:°C",
    ];
    command.extend(args);
    run(&command)
}

fn success(output: Output) -> Value {
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty());
    serde_json::from_slice(&output.stdout).unwrap()
}

fn error(output: Output, exit: i32, code: &str) {
    assert_eq!(output.status.code(), Some(exit), "{output:?}");
    assert!(output.stdout.is_empty());
    let value: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(value["code"], code, "{value}");
    assert!(value["message"].is_string());
}

#[test]
fn hardware_is_the_default_and_discovery_distinguishes_boards_from_probes() {
    assert_eq!(success(run(&["targets", "--json"])), json!([]));
    let help = String::from_utf8(run(&["--help"]).stdout).unwrap();
    assert!(help.contains("probes"));
    assert_eq!(help.contains("--mock"), cfg!(feature = "mock"));
    error(
        run(&["read", "sim.speed", "--json"]),
        2,
        "invalid_arguments",
    );
    error(
        run(&["--mock", "--probe", "0000:0000", "targets", "--json"]),
        2,
        "invalid_arguments",
    );
}

#[test]
fn offline_discovery_describes_the_declared_swd_layout() {
    assert_eq!(
        success(layout(&["targets", "--json"])),
        json!([{
            "id":"bench", "device":"probe", "interface":"debug", "transport":"swd"
        }])
    );
    let caps = success(layout(&["capabilities", "--json"]));
    assert_eq!(caps[0]["types"], json!(["f32"]));
    assert_eq!(caps[0]["operations"][0]["output"]["unit"], "rad/s");
    assert_eq!(
        caps[0]["bindings"][1],
        json!({
            "id":"swd","operation":"subscribe","source":"memory","status":"available",
            "acquisition":"poll","clock":"host","max_rate_hz":100
        })
    );
    assert_eq!(caps[1]["operations"].as_array().unwrap().len(), 1);
    assert_eq!(caps[1]["operations"][0]["output"]["unit"], "°C");
    let catalog = success(layout(&["capabilities", "--catalog", "--json"]));
    assert_eq!(catalog[0]["bindings"], json!([]));
    assert_eq!(catalog[0]["operations"], caps[0]["operations"]);
    let human = String::from_utf8(layout(&["capabilities"]).stdout).unwrap();
    assert!(human.contains("via swd") && human.contains("100 Hz"));
}

#[test]
fn a_live_request_needs_a_probe_and_valid_operation() {
    for args in [
        &[
            "--attach",
            "debug",
            "--speed-khz",
            "1000",
            "read",
            "drive.speed",
            "--json",
        ][..],
        &["watch", "drive.speed", "--jsonl"],
        &["--speed-khz", "0", "read", "drive.speed", "--json"],
        &["--probe", "invalid", "read", "drive.speed", "--json"],
        &["--attach", "auto", "read", "drive.speed", "--json"],
    ] {
        error(layout(args), 2, "invalid_arguments");
    }
    for (args, code) in [
        (&["read", "missing", "--json"][..], "unknown_capability"),
        (
            &["read", "drive.speed", "--select", "x", "--json"],
            "invalid_selection",
        ),
        (&["watch", "temp", "--jsonl"], "unsupported_operation"),
        (
            &["watch", "drive.speed", "--rate", "101", "--jsonl"],
            "invalid_rate",
        ),
        (
            &["watch", "drive.speed", "--clock", "target", "--jsonl"],
            "clock_mismatch",
        ),
        (
            &["watch", "drive.speed", "--binding", "telemetry", "--jsonl"],
            "unknown_binding",
        ),
    ] {
        error(layout(args), 1, code);
    }
}

#[test]
fn invalid_declarations_fail_offline() {
    for spec in ["id:0xzz:V", "id:123", "id:123:V:100:extra", "id:123::10"] {
        error(
            run(&[
                "--chip",
                "STM32H723VG",
                "--f32",
                spec,
                "capabilities",
                "--json",
            ]),
            2,
            "invalid_arguments",
        );
    }
    for spec in ["id:0x24000001:V", "id:0x08000000:V", "id:0x24000000:V:0"] {
        error(
            run(&[
                "--chip",
                "STM32H723VG",
                "--f32",
                spec,
                "capabilities",
                "--json",
            ]),
            1,
            "invalid_metadata",
        );
    }
}

const ELF: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../verlet-core/tests/fixtures/elf/app.elf"
);

#[test]
fn offline_symbols_separate_browsing_exact_inspection_and_ram_checks() {
    let rows = success(run(&["--elf", ELF, "symbols", "GIMBAL", "--json"]));
    assert_eq!(rows["artifact"]["match"], "unverified");
    assert_eq!(rows["artifact"]["machine"], "Arm");
    assert_eq!(rows["symbols"][0]["name"], "app::control::GIMBAL");
    assert_eq!(rows["symbols"][0]["ram"], "unchecked");
    let id = rows["symbols"][0]["id"].as_str().unwrap();
    let root = success(run(&["symbols", "--elf", ELF, "--symbol-id", id, "--json"]));
    assert_eq!(root["symbols"][0]["fields"][0]["type"]["count"], 2);
    let result = success(run(&[
        "--elf",
        ELF,
        "--chip",
        "STM32H723VG",
        "symbols",
        "--symbol-id",
        id,
        "--member",
        "motors[1].current",
        "--json",
    ]));
    let word = &result["symbols"][0];
    assert_eq!(word["address"], "0x2400000c");
    assert_eq!(word["type"]["name"], "f32");
    assert_eq!(word["ram"], "readable");
    assert_eq!(word["status"], "resolved");
    assert_eq!(
        word["member"],
        json!([{"field":"motors"},{"index":1},{"field":"current"}])
    );
    assert_eq!(
        success(run(&["--elf", ELF, "symbols", "nothing-matches", "--json"]))["symbols"],
        json!([])
    );
    let output = run(&[
        "--elf",
        ELF,
        "symbols",
        "--symbol",
        "drive::Loop<float, 4>::state",
    ]);
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("drive::Loop<float, 4>::state") && text.contains("unverified"));
    let ambiguity = run(&["--elf", ELF, "symbols", "--symbol", "duplicate", "--json"]);
    let reason: Value = serde_json::from_slice(&ambiguity.stderr).unwrap();
    assert_eq!(reason["candidates"].as_array().unwrap().len(), 2);
    error(ambiguity, 1, "ambiguous_symbol");
}

#[test]
fn elf_errors_precede_probe_selection() {
    for (args, code) in [
        (
            &["read", "x", "--symbol", "absent", "--json"][..],
            "unknown_symbol",
        ),
        (
            &["read", "x", "--symbol", "alias", "--json"],
            "missing_debug_info",
        ),
        (
            &["read", "x", "--symbol", "calibration", "--json"],
            "outside_ram",
        ),
        (
            &[
                "read",
                "x",
                "--symbol",
                "app::control::GIMBAL",
                "--member",
                "ptr",
                "--json",
            ],
            "unsupported_type",
        ),
        (
            &[
                "read", "x", "--symbol", "reading", "--select", "x", "--json",
            ],
            "invalid_selection",
        ),
        (
            &[
                "watch", "x", "--symbol", "reading", "--rate", "0", "--jsonl",
            ],
            "invalid_rate",
        ),
        (
            &[
                "watch", "x", "--symbol", "history", "--member", "[3]", "--jsonl",
            ],
            "invalid_member",
        ),
    ] {
        let mut command = vec!["--elf", ELF, "--chip", "STM32H723VG"];
        command.extend(args);
        error(run(&command), 1, code);
    }
    for args in [
        &["symbols", "--json"][..],
        &["--elf", ELF, "symbols", "--member", "x", "--json"],
        &[
            "--elf",
            ELF,
            "symbols",
            "--symbol",
            "x",
            "--linkage",
            "y",
            "--json",
        ],
        &["--elf", ELF, "symbols", "x", "--symbol", "x", "--json"],
        &["--elf", ELF, "--probe", "1234:5678", "symbols", "--json"],
        &[
            "--elf",
            ELF,
            "--f32",
            "x:0x24000000:V",
            "read",
            "x",
            "--json",
        ],
    ] {
        error(run(args), 2, "invalid_arguments");
    }
}

#[test]
fn union_members_are_explicit_and_discarded_words_fail_before_probe_selection() {
    let union = success(run(&[
        "--elf", ELF, "symbols", "--symbol", "choice", "--json",
    ]));
    let root = &union["symbols"][0];
    assert_eq!(root["type"]["encoding"], "union");
    assert_eq!(root["status"], "member_required");
    assert_eq!(root["fields"][0]["offset"], 0);
    assert_eq!(union["diagnostics"], json!([]));
    let selected = success(run(&[
        "--elf", ELF, "symbols", "--symbol", "choice", "--member", "gain", "--json",
    ]));
    let word = &selected["symbols"][0];
    assert_eq!(word["union_steps"], json!([0]));
    assert_eq!(word["address"], root["address"]);
    assert_eq!(word["status"], "resolved");
    error(
        run(&[
            "--elf",
            ELF,
            "--chip",
            "STM32H723VG",
            "read",
            "x",
            "--symbol",
            "choice",
            "--json",
        ]),
        1,
        "member_required",
    );
    let linked = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../verlet-core/tests/fixtures/elf/linked/linked.elf"
    );
    error(
        run(&[
            "--elf",
            linked,
            "--chip",
            "STM32H723VG",
            "watch",
            "gain",
            "--symbol",
            "discarded",
            "--jsonl",
        ]),
        1,
        "outside_storage",
    );
}

#[test]
fn typed_layouts_and_extra_read_ids_are_validated_before_open() {
    let caps = success(run(&[
        "--chip",
        "STM32H723VG",
        "--memory",
        "a:u8:0x24000003",
        "--memory",
        "b:i16:0x24000002::50",
        "--memory",
        "c:bool:0x2404ffff",
        "capabilities",
        "--json",
    ]));
    assert_eq!(caps[0]["types"], json!(["u8"]));
    assert_eq!(caps[1]["types"], json!(["i16"]));
    assert_eq!(caps[1]["bindings"][1]["max_rate_hz"], 50);
    assert_eq!(caps[2]["types"], json!(["bool"]));
    error(
        layout(&["read", "temp", "missing", "--json"]),
        1,
        "unknown_capability",
    );
    for (spec, status, code) in [
        ("x:u64:0x24000000", 2, "invalid_arguments"),
        ("x:i16:0x24000001", 1, "invalid_metadata"),
        ("x:u8:0x24050000", 1, "invalid_metadata"),
        ("x:bool:0x100000000", 1, "invalid_metadata"),
    ] {
        error(
            run(&[
                "--chip",
                "STM32H723VG",
                "--memory",
                spec,
                "capabilities",
                "--json",
            ]),
            status,
            code,
        );
    }
    error(
        run(&[
            "--chip",
            "STM32H723VG",
            "--elf",
            ELF,
            "--symbol",
            "count",
            "--memory",
            "a:u8:0x24000003",
            "read",
            "a",
            "--json",
        ]),
        1,
        "duplicate_capability",
    );
}

#[test]
fn explicit_views_keep_the_declared_type_and_distinguish_pointer_addresses() {
    let inspect = |args: &[&str]| {
        let mut command = vec!["--elf", ELF, "--chip", "STM32H723VG", "symbols", "--json"];
        command.extend_from_slice(args);
        run(&command)
    };
    let mirror = success(inspect(&["--linkage", "verlet.yaw.error", "--as", "f32"]));
    let row = &mirror["symbols"][0];
    assert_eq!(row["status"], "resolved");
    assert_eq!(row["ram"], "readable");
    assert_eq!(row["section"], ".dtcm");
    assert_eq!(row["size"], 4);
    let origin = &row["origin"];
    assert_eq!(origin["address"], "0x20010000");
    assert_eq!(origin["declared_type"], row["type"]["name"]);
    assert_eq!(origin["explicit_type"], true);
    assert_eq!(origin["type"], "f32");

    let root = "app::control::GIMBAL";
    let direct = success(inspect(&[
        "--symbol", root, "--offset", "0xc", "--as", "u32",
    ]));
    assert_eq!(direct["symbols"][0]["origin"]["offset"], 12);
    assert_eq!(direct["symbols"][0]["origin"]["address"], "0x2400000c");
    let chain = success(inspect(&[
        "--symbol", root, "--member", "ptr", "--deref", "4", "--deref", "-0x2", "--as", "i16",
    ]));
    let origin = &chain["symbols"][0]["origin"];
    assert_eq!(origin["pointer_address"], "0x24000010");
    assert_eq!(origin["deref_offsets"], json!([4, -2]));
    assert!(origin.get("address").is_none());
    error(
        inspect(&["--symbol", root, "--deref", "0"]),
        2,
        "invalid_arguments",
    );
    error(
        inspect(&["--symbol", root, "--offset", "1", "--as", "u32"]),
        1,
        "unaligned",
    );
    error(
        inspect(&["--symbol", root, "--offset", "-0x30000000", "--as", "u32"]),
        1,
        "invalid_metadata",
    );
}

#[test]
fn record_validates_the_whole_layout_before_opening_any_probe_or_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log.mcap");
    let file = path.to_str().unwrap();
    error(
        layout(&["record", "drive.speed", "missing", "-o", file, "--json"]),
        1,
        "unknown_capability",
    );
    error(
        layout(&[
            "record",
            "drive.speed",
            "--rate",
            "101",
            "-o",
            file,
            "--json",
        ]),
        1,
        "invalid_rate",
    );
    error(layout(&["replay", file, "--jsonl"]), 2, "invalid_arguments");
    assert!(!path.exists());
}

#[test]
fn member_browse_labels_preserve_the_exact_query_and_layout() {
    let doc = success(run(&[
        "--elf",
        ELF,
        "symbols",
        "--members",
        "MOUNT.yaw.angle",
        "--json",
    ]));
    let rows = doc["symbols"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row["display_path"], "MOUNT.yaw.angle");
    assert_eq!(
        row["full_path"],
        "app::wrappers::MOUNT.val.value.yaw.angle.__0"
    );
    assert_eq!(row["name"], "app::wrappers::MOUNT");
    assert_eq!(row["label"], "angle");
    let got = success(run(&[
        "--elf",
        ELF,
        "symbols",
        "--symbol-id",
        row["id"].as_str().unwrap(),
        "--member",
        "val.value.yaw.angle.__0",
        "--json",
    ]));
    let exact = &got["symbols"][0];
    for key in [
        "full_path",
        "member",
        "display_path",
        "type",
        "address",
        "status",
    ] {
        assert_eq!(exact[key], row[key], "{key}");
    }
    let steer = success(run(&[
        "--elf",
        ELF,
        "symbols",
        "--members",
        "--symbol",
        "app::wrappers::STEERING",
        "angle",
        "--json",
    ]));
    assert_eq!(steer["symbols"][0]["union_steps"], json!([2]));
    let err = run(&[
        "--elf",
        ELF,
        "symbols",
        "--members",
        "--as",
        "f32",
        "--json",
    ]);
    error(err, 2, "invalid_arguments");
}

const ENUMS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../verlet-core/tests/fixtures/elf/enums/enums.elf"
);

#[test]
fn enum_tags_and_guarded_payloads_are_visible_offline() {
    let exact = success(run(&[
        "--elf",
        ENUMS,
        "symbols",
        "--symbol",
        "commands::AXIS",
        "--member",
        "command",
        "--json",
    ]));
    let row = &exact["symbols"][0];
    assert_eq!(row["type"]["encoding"], "variants");
    assert_eq!(row["status"], "member_required");
    assert_eq!(row["fields"][0]["name"], "@tag");
    assert_eq!(row["alternatives"][1], json!({"name":"Velocity","tag":1}));
    let payload = success(run(&[
        "--elf",
        ENUMS,
        "symbols",
        "--members",
        "command.Velocity.target",
        "--json",
    ]));
    let row = &payload["symbols"][0];
    assert_eq!(row["status"], "resolved");
    assert_eq!(row["guard_mode"], "best_effort");
    let reply = success(run(&[
        "--elf",
        ENUMS,
        "symbols",
        "--members",
        "REPLY.Ok",
        "--json",
    ]));
    assert_eq!(reply["symbols"][0]["guard_mode"], "single_word");
    let guard = &row["guards"][0];
    assert_eq!(guard["name"], "Velocity");
    assert_eq!(guard["tag"], 1);
    assert_eq!(guard["step"], 1);
    assert_eq!(guard["type"]["name"], "u32");
    assert_eq!(payload["diagnostics"], json!([]));
    // Tags of 64 bits follow the u64 value convention.
    let serial = success(run(&["--elf", ENUMS, "symbols", "drive::serial", "--json"]));
    assert_eq!(
        serial["symbols"][0]["alternatives"][1],
        json!({"name":"Last","tag":"18446744073709551615"})
    );
    let output = run(&["--elf", ENUMS, "symbols", "--members", "Velocity"]);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("{0 Idle, 1 Velocity, 2 Position, 3 Torque}"));
    assert!(text.contains("(active if commands::AXIS.command.@tag is 1)"));
    error(
        run(&[
            "--elf",
            ENUMS,
            "--chip",
            "STM32H723VG",
            "watch",
            "x",
            "--symbol",
            "commands::SETPOINT",
            "--member",
            "Some.__0",
            "--as",
            "f32",
            "--jsonl",
        ]),
        1,
        "guarded_payload",
    );
}

const MOTOR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../verlet-firmware/tests/fixtures/motor.elf"
);

#[test]
fn sdk_catalog_keeps_declarations_and_limits_access_to_exposed_operations() {
    let caps = success(run(&[
        "--elf",
        MOTOR,
        "--chip",
        "STM32H723VG",
        "capabilities",
        "--json",
    ]));
    assert_eq!(caps.as_array().unwrap().len(), 5);
    assert_eq!(caps[0]["bindings"], json!([]));
    assert_eq!(caps[1]["id"], "motor.kp");
    assert_eq!(caps[1]["operations"][1]["operation"], "write");
    assert_eq!(caps[1]["bindings"].as_array().unwrap().len(), 1);
    assert_eq!(caps[1]["bindings"][0]["operation"], "read");
    assert_eq!(caps[3]["operations"][0]["output"]["unit"], "rad/s");
    assert_eq!(caps[3]["bindings"][1]["operation"], "subscribe");
    let catalog = success(run(&[
        "--elf",
        MOTOR,
        "capabilities",
        "--catalog",
        "--json",
    ]));
    assert!(
        catalog
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["bindings"] == json!([]))
    );
    error(
        run(&[
            "--elf",
            MOTOR,
            "--chip",
            "STM32H723VG",
            "watch",
            "motor.kp",
            "--jsonl",
        ]),
        1,
        "unsupported_operation",
    );
    error(
        run(&[
            "--elf",
            MOTOR,
            "--chip",
            "STM32H723VG",
            "read",
            "motor.current",
            "--json",
        ]),
        1,
        "binding_unavailable",
    );
    let out = run(&[
        "--elf",
        MOTOR,
        "--chip",
        "STM32H723VG",
        "read",
        "motor.speed",
        "motor.kp",
        "--batch",
        "--json",
    ]);
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("select an exact --probe")
    );
}

#[test]
fn ram_edits_preflight_selection_type_and_baseline_before_usb() {
    let edit = |opts: &[&str], value, expected| {
        let mut args = vec!["--chip", "STM32H723VG"];
        args.extend_from_slice(opts);
        args.extend(["write-ram", "p", value, "--expect", expected, "--json"]);
        run(&args)
    };
    for opts in [
        &["--memory", "p:i8:0x24000000", "--deref", "0"][..],
        &["--memory", "p:i8:0x24000000", "--as", "u8"],
        &["--memory", "q:i8:0x24000000"],
        &["--elf", MOTOR],
    ] {
        error(edit(opts, "1", "0"), 2, "invalid_arguments");
    }
    let lane = &["--memory", "p:i8:0x24000001"];
    error(edit(lane, "128", "0"), 2, "invalid_arguments");
    error(edit(lane, "1", "-129"), 2, "invalid_arguments");
    error(
        edit(
            &[
                "--elf",
                MOTOR,
                "--linkage",
                "verlet.motor.kp",
                "--member",
                "__0.value",
            ],
            "2",
            "1",
        ),
        1,
        "invalid_elf",
    );
    for out in [
        edit(lane, "-128", "0"),
        edit(&["--elf", ELF, "--symbol", "reading"], "1.5", "0"),
    ] {
        assert!(
            String::from_utf8(out.stderr)
                .unwrap()
                .contains("select an exact --probe")
        );
    }
}

#[test]
fn sdk_edits_require_an_explicit_firmware_route_before_usb() {
    const SWD: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../verlet-firmware/tests/fixtures/swd.elf"
    );
    let caps = success(run(&[
        "--elf",
        SWD,
        "--chip",
        "STM32H723VG",
        "capabilities",
        "--json",
    ]));
    assert_eq!(caps[0]["bindings"][2]["id"], "swd-parameter");
    assert_eq!(caps[0]["bindings"][2]["operation"], "write");
    let gain = &caps[0]["operations"][2]["input"];
    assert_eq!(gain["min"], 0.);
    assert_eq!(gain["max"], 2.);
    assert!(caps[0]["operations"][0]["output"].get("min").is_none());
    let sign = &caps[1]["operations"][2]["input"];
    assert_eq!(sign["choices"], json!([-1., 1.]));
    assert!(sign.get("min").is_none());
    let write = |elf, id, value| {
        run(&[
            "--elf",
            elf,
            "--chip",
            "STM32H723VG",
            "write",
            id,
            value,
            "--expect",
            "1",
            "--json",
        ])
    };
    error(write(MOTOR, "motor.kp", "1.5"), 1, "binding_unavailable");
    error(
        write(MOTOR, "motor.speed", "1.5"),
        1,
        "unsupported_operation",
    );
    error(write(SWD, "motor.gain", "nan"), 2, "invalid_arguments");
    error(
        layout(&["write", "drive.speed", "1.5", "--expect", "1", "--json"]),
        2,
        "invalid_arguments",
    );
    error(write(SWD, "motor.gain", "2.0001"), 2, "invalid_arguments");
    error(write(SWD, "motor.sign", "0"), 2, "invalid_arguments");
    let out = write(SWD, "motor.gain", "1.5");
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("select an exact --probe")
    );
}

#[test]
fn missing_direct_storage_is_reported_without_hiding_other_signals() {
    let mut image = include_bytes!("../../verlet-firmware/tests/fixtures/signals.elf").to_vec();
    let selector = br#""index":79"#;
    let start = image
        .windows(selector.len())
        .position(|s| s == selector)
        .unwrap();
    image[start + selector.len() - 2] = b'8';
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("index.elf");
    std::fs::write(&path, image).unwrap();
    let entries = success(run(&[
        "--elf",
        path.to_str().unwrap(),
        "--chip",
        "STM32H723VG",
        "capabilities",
        "--json",
    ]));
    assert_eq!(entries[0]["id"], "motor.count");
    assert_eq!(entries[0]["bindings"][0]["status"], "unsupported");
    assert_eq!(entries[1]["bindings"][0]["status"], "available");
    assert_eq!(entries[2]["bindings"][2]["operation"], "write");
}

const FIXTURES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../verlet-firmware/tests/fixtures"
);

fn sdk(image: &str, args: &[&str]) -> Output {
    let mut command = vec!["--elf", image, "--chip", "STM32H723VG", "capabilities"];
    command.extend(args);
    run(&command)
}

/// A failed check still prints the listing, then one JSON report.
fn check_report(output: Output) -> Value {
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(report["code"], "check_failed", "{report}");
    assert!(report["message"].is_string());
    report
}

#[test]
fn check_passes_a_fully_bound_image_and_keeps_both_listings() {
    let image = format!("{FIXTURES}/signals.elf");
    for format in [&[][..], &["--json"]] {
        let plain = sdk(&image, format);
        let checked = sdk(&image, &[format, &["--check"]].concat());
        assert!(checked.status.success(), "{checked:?}");
        assert!(checked.stderr.is_empty());
        assert!(!plain.stdout.is_empty());
        assert_eq!(plain.stdout, checked.stdout);
    }
}

#[test]
fn check_catches_a_missing_sdk_section_without_changing_legacy_discovery() {
    let image = format!("{FIXTURES}/baseline.elf");
    let plain = sdk(&image, &["--json"]);
    assert!(plain.status.success());
    let checked = sdk(&image, &["--check", "--json"]);
    assert_eq!(checked.stdout, plain.stdout);
    let report = check_report(checked);
    assert_eq!(report["operations"], json!([]));
    assert!(report["message"].as_str().unwrap().contains(".verlet"));
}

#[test]
fn check_names_each_catalog_only_operation_after_the_usual_listing() {
    let image = format!("{FIXTURES}/motor.elf");
    let plain = sdk(&image, &[]);
    assert!(plain.status.success() && plain.stderr.is_empty());
    let checked = sdk(&image, &["--check"]);
    assert_eq!(checked.status.code(), Some(1));
    assert_eq!(plain.stdout, checked.stdout);
    let text = String::from_utf8(checked.stderr).unwrap();
    for row in [
        "motor.current read: unbound",
        "motor.current subscribe: unbound",
        "motor.kp write: unbound",
        "motor.temperature read: unbound",
        "signals!, watch! or swd_parameters!",
    ] {
        assert!(text.contains(row), "{text}");
    }
    // The mirrored operations of the same image pass.
    assert!(!text.contains("motor.speed") && !text.contains("motor.kp read"));

    let plain = sdk(&image, &["--json"]);
    let checked = sdk(&image, &["--json", "--check"]);
    assert_eq!(plain.stdout, checked.stdout);
    let report = check_report(checked);
    assert_eq!(
        report["operations"],
        json!([
            {"id":"motor.current","operation":"read","status":"unbound"},
            {"id":"motor.current","operation":"subscribe","status":"unbound"},
            {"id":"motor.kp","operation":"write","status":"unbound"},
            {"id":"motor.temperature","operation":"read","status":"unbound"},
        ])
    );
}

#[test]
fn check_reports_why_a_direct_signal_did_not_resolve() {
    // The same image after its static was renamed: the row stays well formed.
    let mut image = std::fs::read(format!("{FIXTURES}/signals.elf")).unwrap();
    let old = br#""root":"motor::COUNTERS""#;
    let at = image.windows(old.len()).position(|w| w == old).unwrap();
    image[at..at + old.len()].copy_from_slice(br#""root":"motor::COUNTERZ""#);
    let path = std::env::temp_dir().join(format!("verlet-check-{}.elf", std::process::id()));
    std::fs::write(&path, image).unwrap();
    let checked = sdk(path.to_str().unwrap(), &["--json", "--check"]);
    std::fs::remove_file(&path).unwrap();
    let listing: Value = serde_json::from_slice(&checked.stdout).unwrap();
    assert_eq!(listing[0]["bindings"][0]["status"], "unsupported");
    let report = check_report(checked);
    let rows = report["operations"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{report}");
    for (row, operation) in rows.iter().zip(["read", "subscribe"]) {
        assert_eq!(row["id"], "motor.count");
        assert_eq!(row["operation"], operation);
        assert_eq!(row["status"], "unsupported");
        assert!(row["reason"].as_str().unwrap().contains("motor::COUNTERZ"));
    }
}

#[test]
fn check_needs_a_memory_map_and_bindings_to_inspect() {
    let image = format!("{FIXTURES}/signals.elf");
    error(
        run(&["--elf", &image, "capabilities", "--check", "--json"]),
        2,
        "invalid_arguments",
    );
    error(
        sdk(&image, &["--check", "--catalog", "--json"]),
        2,
        "invalid_arguments",
    );
    // A manual layout binds what it declares.
    let plain = layout(&["capabilities", "--json"]);
    let checked = layout(&["capabilities", "--json", "--check"]);
    assert!(checked.status.success() && checked.stderr.is_empty());
    assert_eq!(plain.stdout, checked.stdout);
}

#[test]
fn sdk_enum_names_are_metadata_on_both_integer_operations() {
    let elf = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../verlet-firmware/tests/fixtures/variants.elf"
    );
    let caps = success(run(&["--elf", elf, "capabilities", "--json"]));
    for op in [0, 1] {
        let table = &caps[0]["operations"][op]["output"]["variants"];
        assert_eq!(table["policy"], "closed");
        assert_eq!(table["tags"][0], json!([-1, "Reverse"]));
        let table = &caps[1]["operations"][op]["output"]["variants"];
        assert_eq!(table["policy"], "open");
        assert_eq!(table["tags"][3], json!([u32::MAX, "Fault"]));
    }
    let listing = run(&["--elf", elf, "capabilities"]);
    assert!(listing.status.success());
    assert!(
        String::from_utf8(listing.stdout)
            .unwrap()
            .contains("Reverse=-1")
    );
}
