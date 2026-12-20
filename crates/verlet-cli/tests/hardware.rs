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
fn a_live_request_needs_a_complete_explicit_attachment_and_valid_operation() {
    for args in [
        &[
            "--probe",
            "1234:5678-2:serial",
            "--speed-khz",
            "1000",
            "read",
            "drive.speed",
            "--json",
        ][..],
        &[
            "--attach",
            "debug",
            "--speed-khz",
            "1000",
            "read",
            "drive.speed",
            "--json",
        ],
        &[
            "--attach",
            "mem-ap",
            "--probe",
            "1234:5678",
            "watch",
            "drive.speed",
            "--jsonl",
        ],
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
