//! Board control through the binary. No test here enumerates or opens a probe.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};

const CHIP: [&str; 2] = ["--chip", "STM32H723VG"];
const PROBE: [&str; 2] = ["--probe", "0000:0000:none"];

fn run(home: Option<&Path>, args: &[&[&str]]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_verlet"));
    command.args(args.concat());
    if let Some(home) = home {
        command.env("HOME", home);
    }
    command.output().unwrap()
}

fn error(output: &Output, exit: i32, code: &str) -> String {
    assert_eq!(output.status.code(), Some(exit), "{output:?}");
    let value: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(value["code"], code, "{value}");
    value["message"].as_str().unwrap().to_owned()
}

/// An Arm executable with 64 bytes at the start of flash.
fn firmware(directory: &Path) -> PathBuf {
    let mut elf = b"\x7fELF\x01\x01\x01\0\0\0\0\0\0\0\0\0\x02\0\x28\0".to_vec();
    let mut words = |words: &[u32]| elf.extend(words.iter().flat_map(|w| w.to_le_bytes()));
    // Header, one program header at 52 and three section headers at 84.
    words(&[1, 0, 52, 84, 0, 32 << 16 | 52, 40 << 16 | 1, 2 << 16 | 3]);
    words(&[1, 204, 0x0800_0000, 0x0800_0000, 64, 64, 5, 4]);
    words(&[0; 10]);
    words(&[0, 1, 2, 0x0800_0000, 204, 64, 0, 0, 4, 0]);
    words(&[0, 3, 0, 0, 7, 1, 0, 0, 1, 0]);
    words(&[0x2002_0000, 0x0800_0011]);
    words(&[0; 14]);
    let path = directory.join("app.elf");
    std::fs::write(&path, elf).unwrap();
    path
}

#[test]
fn a_dry_run_needs_no_probe_and_names_every_sector() {
    let directory = tempfile::tempdir().unwrap();
    let elf = firmware(directory.path());
    let elf = ["--elf", elf.to_str().unwrap()];
    let output = run(
        None,
        &[&["board", "flash", "--dry-run", "--json"], &CHIP, &elf],
    );
    assert!(output.status.success(), "{output:?}");
    let plan: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(plan["status"], "planned");
    assert_eq!(
        plan["erase"],
        json!([{"address": "0x08000000", "size": 131072}])
    );
    assert_eq!(
        plan["segments"],
        json!([{"address": "0x08000000", "size": 64}])
    );
    assert_eq!(plan["chip_erase"], false);
    assert_eq!(
        plan["boot"],
        json!({"impact": "replaced", "address": "0x08000000"})
    );

    let output = run(None, &[&["board", "flash", "--dry-run"], &CHIP, &elf]);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("erase  0x08000000    131072 bytes"), "{text}");
    assert!(text.contains("Any bootloader there is lost"), "{text}");
}

#[test]
fn every_change_to_the_board_needs_yes() {
    let directory = tempfile::tempdir().unwrap();
    let elf = firmware(directory.path());
    let elf = ["--elf", elf.to_str().unwrap()];
    let output = run(None, &[&["board", "flash", "--json"], &CHIP, &PROBE, &elf]);
    let message = error(&output, 1, "confirmation_required");
    assert!(message.contains("overwrites RAM"), "{message}");
    // The plan is still printed, so the user can review it before adding --yes.
    let plan: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(plan["status"], "planned");

    for action in ["reset", "reset-halt", "run"] {
        let output = run(None, &[&["board", action, "--json"], &CHIP, &PROBE]);
        assert!(output.stdout.is_empty());
        let message = error(&output, 1, "confirmation_required");
        assert!(message.contains("Nothing was sent"), "{message}");
    }
}

#[test]
fn unusable_options_fail_before_the_probe() {
    let invalid = |args: &[&[&str]]| {
        let output = run(None, args);
        assert!(output.stdout.is_empty());
        error(&output, 2, "invalid_arguments")
    };
    let reset: &[&str] = &["board", "reset", "--yes", "--json"];
    invalid(&[reset, &PROBE]);
    invalid(&[reset, &CHIP]);
    invalid(&[reset, &CHIP, &PROBE, &["--attach", "debug"]]);
    invalid(&[reset, &CHIP, &PROBE, &["--memory", "x:u32:0x20000000"]]);
    invalid(&[reset, &CHIP, &PROBE, &["--serial", "/dev/none"]]);
    invalid(&[&["board", "verify", "--json"], &CHIP, &PROBE]);
    invalid(&[&["board", "flash", "--dry-run", "--yes", "--json"], &CHIP]);
    let output = run(None, &[reset, &["--chip", "STM32H723"], &PROBE]);
    error(&output, 1, "unsupported_chip");
}

/// The lock comes before USB enumeration, so a held one keeps this offline.
#[cfg(unix)]
#[test]
fn another_process_holding_the_probe_blocks_boards_and_reads() {
    let home = tempfile::tempdir().unwrap();
    let locks = home.path().join(".local/state/verlet/probes");
    std::fs::create_dir_all(&locks).unwrap();
    let path = locks.join("0000_3a0000_3anone.lock");
    std::fs::write(&path, "4242").unwrap();
    let held = std::fs::File::open(&path).unwrap();
    held.try_lock().unwrap();

    let elf = firmware(home.path());
    let elf = ["--elf", elf.to_str().unwrap()];
    let flash: &[&str] = &["board", "flash", "--yes", "--json"];
    let commands: [&[&[&str]]; 4] = [
        &[&["board", "reset", "--yes", "--json"], &CHIP, &PROBE],
        &[&["board", "run", "--yes", "--json"], &CHIP, &PROBE],
        &[&["board", "verify", "--json"], &CHIP, &PROBE, &elf],
        &[flash, &CHIP, &PROBE, &elf],
    ];
    for command in commands {
        let output = run(Some(home.path()), command);
        let message = error(&output, 1, "probe_busy");
        assert!(message.contains("process 4242"), "{message}");
        assert!(output.stdout.is_empty());
    }
    let reads: &[&[&str]] = &[
        &["read", "x", "--memory", "x:u32:0x20000000"],
        &["inspect", "core", "--halt"],
        &["inspect", "memory", "0x20000001", "3"],
        &["inspect", "register", "USART1.CR1"],
        &["inspect", "fault"],
    ];
    for read in reads {
        let output = run(Some(home.path()), &[read, &CHIP, &PROBE, &["--json"]]);
        error(&output, 1, "probe_busy");
        assert!(output.stdout.is_empty());
    }
}

#[cfg(feature = "mock")]
#[test]
fn simulated_board_uses_the_same_consent_and_reports_its_origin() {
    let mock = ["--mock", "--json"];
    let success = |args: &[&str]| -> Value {
        let output = run(None, &[args, &mock]);
        assert!(output.status.success(), "{output:?}");
        let row: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(row["mock"], true);
        row
    };
    let trace = success(&["inspect", "backtrace", "--halt"]);
    assert_eq!(trace["faults"]["active"]["name"], "HardFault");
    assert_eq!(trace["end"]["complete"], true);
    assert_eq!(trace["frames"].as_array().unwrap().len(), 5);
    let plan = success(&["board", "flash", "--dry-run"]);
    assert_eq!(trace["elf"]["compared_bytes"], plan["image_bytes"]);
    assert_eq!(
        success(&["board", "flash", "--yes", "--halt"])["core"]["halted"],
        true
    );
    assert_eq!(success(&["board", "verify"])["status"], "verified");
    assert_eq!(plan["board_check"], "not_requested");
    let id = success(&["board", "id"])["board_id"].clone();
    let named = ["--board-id", id.as_str().unwrap()];
    let plan = success(&[&["board", "flash", "--dry-run"], &named[..]].concat());
    assert_eq!(plan["board_check"], "required");
    assert_eq!(plan["board_id"], id);
    let flashed = success(&[&["board", "flash", "--yes"], &named[..]].concat());
    assert_eq!(flashed["board_check"], "matched");
    let other = ["--board-id", "000000010000000200000003"];
    let output = run(None, &[&["board", "flash", "--yes"], &other, &mock]);
    error(&output, 1, "wrong_board");
    assert!(output.stdout.is_empty());
    let blank = ["--board-id", "000000000000000000000000"];
    let output = run(None, &[&["board", "flash", "--yes"], &blank, &mock]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let output = run(None, &[&["board", "flash"], &mock]);
    error(&output, 1, "confirmation_required");
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["mock"],
        true
    );
    error(
        &run(None, &[&["inspect", "core"], &mock]),
        1,
        "halt_required",
    );
    for args in [&["inspect", "fault"][..], &["board", "reset", "--yes"]] {
        error(&run(None, &[args, &mock, &PROBE]), 2, "invalid_arguments");
    }
    let halted = run(None, &[&["--mock", "board", "reset-halt", "--yes"]]);
    let text = String::from_utf8(halted.stdout).unwrap();
    assert!(text.contains("0x08000064") && !text.contains("Resume it"));
    let output = run(None, &[&["--mock", "inspect", "register", "USART1.CR1"]]);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        text.contains("Mock board") && text.contains("0x0000000d"),
        "{text}"
    );
}

#[test]
fn digest_pins_a_review_to_the_complete_elf_before_any_device_operation() {
    let dir = tempfile::tempdir().unwrap();
    let path = firmware(dir.path());
    let elf = ["--elf", path.to_str().unwrap()];
    let review = ["board", "flash", "--dry-run", "--json"];
    let result = run(None, &[&review, &CHIP, &elf]);
    let plan: Value = serde_json::from_slice(&result.stdout).unwrap();
    let hash = plan["sha256"].as_str().unwrap();
    assert_eq!(hash.len(), 64);
    let expected = ["--sha256", hash];
    assert!(
        run(None, &[&review, &CHIP, &elf, &expected])
            .status
            .success()
    );
    let mut bytes = std::fs::read(&path).unwrap();
    bytes.push(0);
    std::fs::write(&path, bytes).unwrap();
    for command in [
        &review[..],
        &["board", "flash", "--yes", "--json"],
        &["board", "verify", "--json"],
    ] {
        let output = run(None, &[command, &CHIP, &PROBE, &elf, &expected]);
        assert!(output.stdout.is_empty());
        error(&output, 1, "image_mismatch");
    }
}

#[test]
fn a_build_rejects_device_options_before_running_cargo() {
    for option in [
        &CHIP,
        &PROBE,
        &["--target", "board"],
        &["--serial", "fake"],
        &["--elf", "missing"],
    ] {
        error(
            &run(None, &[&["build", "--json"], option]),
            2,
            "invalid_arguments",
        );
    }
}

#[cfg(unix)]
#[test]
fn build_presets_preserve_arguments_and_report_the_output_state() {
    let dir = tempfile::tempdir().unwrap();
    firmware(dir.path());
    let manifest = dir.path().join("verlet-build.toml");
    std::fs::write(
        &manifest,
        r#"
[presets.board]
command=["sh","-c",'echo "$MODE"; cp app.elf "$1"',"build","{name}.elf"]
vars.name={default="chassis"}
vars.mode={default="dev",choices=["dev","release"]}
env.MODE="{mode}"
elf="{name}.elf"
chip="STM32H723VGTx"
"#,
    )
    .unwrap();
    let args = ["build", "--json", "--project", dir.path().to_str().unwrap()];
    let list = run(None, &[&args, &["--list"]]);
    assert!(list.status.success(), "{list:?}");
    assert!(!dir.path().join("chassis.elf").exists());
    let preset = [
        "--preset",
        "board",
        "--set",
        "name=gimbal $(false)",
        "--set",
        "mode=release",
    ];
    for state in ["created", "unchanged", "changed"] {
        if state == "changed" {
            std::fs::write(dir.path().join("gimbal $(false).elf"), b"old").unwrap();
        }
        let out = run(None, &[&args, &preset]);
        assert!(out.status.success(), "{out:?}");
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["output_state"], state);
        assert_eq!(v["diagnostics"], "release");
        assert_eq!(v["chip"], "STM32H723VGTx");
        assert_eq!(v["sha256"].as_str().unwrap().len(), 64);
    }
    let bad = run(None, &[&args, &["--preset", "board", "--set", "mode=typo"]]);
    assert!(error(&bad, 1, "build_failed").contains("dev, release"));
    let bad = run(
        None,
        &[
            &args,
            &[
                "--output",
                "app.elf",
                "--",
                "sh",
                "-c",
                "echo stdout-note; echo stderr-note >&2; exit 9",
            ],
        ],
    );
    let message = error(&bad, 1, "build_failed");
    assert!(message.contains("stdout-note\n"));
    assert!(message.contains("stderr-note\n") && message.contains("exit status: 9"));
    assert!(bad.stdout.is_empty());
    let missing = run(None, &[&args, &["--output", "missing.elf", "--", "true"]]);
    assert!(error(&missing, 1, "build_failed").contains("missing.elf"));
    let bad = run(
        None,
        &[&args, &["--output", "verlet-build.toml", "--", "true"]],
    );
    assert!(error(&bad, 1, "build_failed").contains("Invalid output ELF"));
}

#[test]
fn mixed_build_flags_are_rejected_before_discovery() {
    for args in [
        &["--preset", "chassis", "--release"][..],
        &["--firmware", "chassis", "--bin", "app"],
        &["--builder", "cargo", "--output", "test.elf"],
        &["--list", "--", "make"],
        &["--preset", "board", "--", "tool"],
    ] {
        error(
            &run(None, &[&["build", "--json"], args]),
            2,
            "invalid_arguments",
        );
    }
}
