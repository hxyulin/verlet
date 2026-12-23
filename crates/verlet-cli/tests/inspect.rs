//! Inspection through the binary. No test here enumerates or opens a probe.

use std::process::Command;

use serde_json::Value;

/// Exit status 2 and a JSON message, before any probe access.
fn rejected(args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_verlet"))
        .arg("inspect")
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "{args:?} {output:?}");
    assert!(output.stdout.is_empty());
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["code"], "invalid_arguments", "{error}");
    error["message"].as_str().unwrap().to_owned()
}

#[test]
fn options_are_checked_before_the_probe() {
    let chip = ["--chip", "STM32H723VG"];
    let probe = ["--probe", "0000:0000:none"];
    let elf = ["--elf", env!("CARGO_BIN_EXE_verlet")];
    let with = |head: &[&'static str], rest: &[&[&'static str]]| {
        rejected(&[head, &rest.concat()].concat())
    };
    assert!(with(&["fault"], &[&probe]).contains("--chip"));
    assert!(with(&["fault"], &[&chip]).contains("--probe"));
    let debug = ["--attach", "debug"];
    assert!(with(&["fault"], &[&chip, &probe, &debug]).contains("mem-ap"));
    let signal = ["--memory", "a:u32:0x24000000"];
    assert!(with(&["core"], &[&chip, &probe, &signal]).contains("inspect takes"));
    assert!(with(&["core", "--serial", "x"], &[&chip, &probe]).contains("inspect takes"));
    assert!(with(&["fault"], &[&chip, &probe, &elf]).contains("--elf"));
    assert!(with(&["backtrace"], &[&chip, &probe]).contains("--elf"));
    assert!(with(&["register", "TIM2"], &[&chip, &probe]).contains("PERIPHERAL.REGISTER"));
    with(&["memory", "0xnope"], &[&chip, &probe]);
    // Only operations that can halt offer to.
    with(&["memory", "0x24000000", "--halt"], &[&chip, &probe]);
}
