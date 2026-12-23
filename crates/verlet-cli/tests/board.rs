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
