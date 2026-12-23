//! Exercise discovery and capture through a scripted helper, without the SDK.
#![cfg(unix)]

use serde_json::Value;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    process::{Command, Output},
};
use verlet_can::{Body, Clock, Mode, Stage};
use verlet_recording::Recording;

const ID: &str = "damiao:0123456789ABCDEF0123456789ABCDEF";
const HEADER: &str = "dm1 0123456789ABCDEF0123456789ABCDEF 1000000 2000000 app v1.0.0.5";

fn fixture(script: &str) -> (tempfile::TempDir, Command) {
    let temp = tempfile::tempdir().unwrap();
    let helper = temp.path().join("adapter helper");
    fs::write(&helper, format!("#!/bin/sh\nset -eu\n{script}\n")).unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_verlet"));
    cmd.current_dir(temp.path())
        .env("HOME", temp.path())
        .env("VERLET_DAMIAO_HELPER", &helper)
        .arg("can");
    (temp, cmd)
}

fn error(out: Output, code: &str) {
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stderr).unwrap()["code"],
        code
    );
}

fn dump(cmd: &mut Command) -> &mut Command {
    cmd.args([
        "dump",
        ID,
        "--bitrate",
        "1000000",
        "--data-bitrate",
        "2000000",
        "--duration-ms",
        "123",
        "--jsonl",
    ])
}

#[test]
fn no_enable_on_discovery_or_wrong_settings() {
    for args in [
        vec!["adapters", "--json"],
        vec!["dump", ID, "--bitrate", "1000000", "--jsonl", "--read-only"],
        vec![
            "dump",
            "damiao:wrong",
            "--bitrate",
            "1000000",
            "--data-bitrate",
            "2000000",
            "--jsonl",
            "--read-only",
        ],
    ] {
        let (tmp, mut cmd) = fixture(&format!(
            "echo '{HEADER}'\nif read -r line; then touch enabled; fi"
        ));
        let out = cmd.args(&args).output().unwrap();
        if args[0] == "adapters" {
            assert!(out.status.success(), "{out:?}");
            let rows: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(rows[0]["selector"], ID);
            assert_eq!(rows[0]["data_bitrate"], 2000000);
        } else {
            error(out, "can_adapter_mismatch")
        }
        assert!(!tmp.path().join("enabled").exists());
    }
    let (tmp, mut cmd) = fixture("touch opened");
    error(dump(&mut cmd).output().unwrap(), "listen_only_unsupported");
    assert!(!tmp.path().join("opened").exists());
}

#[test]
fn fd_echo_loss_and_errors_survive_bus_recording() {
    let (tmp, mut cmd) = fixture(&format!(
        r#"
echo '{HEADER}'
read -r request
test "$request" = 'read_only 123 1000000 2000000'
echo started
echo 'rx 8 42 29 9 000102030405060708090a0b'
echo 'echo 9 42 2 7 -'
echo 'sent 9'
echo 'lost 10 12'
echo 'error 11'
echo done"#
    ));
    let out = dump(&mut cmd)
        .args(["--read-only", "--output", "bus.mcap"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let lines: Vec<Value> = serde_json::Deserializer::from_slice(&out.stdout)
        .into_iter()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(lines.len(), 6);
    assert_eq!(lines[1]["kind"], "rx");
    assert_eq!(lines[1]["extended"], true);
    assert_eq!(lines[1]["brs"], true);
    assert_eq!(lines[1]["esi"], true);
    assert_eq!(lines[2]["kind"], "tx_echo");
    assert_eq!(lines[2]["remote"], true);
    assert_eq!(lines[3]["stage"], "backend");
    assert_eq!(lines[5]["send_completions"], 1);
    assert_eq!(lines[5]["backend_drops"], 12);
    let replay = Command::new(env!("CARGO_BIN_EXE_verlet"))
        .current_dir(tmp.path())
        .args(["can", "replay", "bus.mcap", "--jsonl"])
        .output()
        .unwrap();
    assert!(replay.status.success(), "{replay:?}");
    let reread: Vec<Value> = serde_json::Deserializer::from_slice(&replay.stdout)
        .into_iter()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(reread[1..], lines[1..5]);
    let rec = Recording::open_buses(tmp.path().join("bus.mcap")).unwrap();
    let bus = &rec.buses()[0];
    assert_eq!(bus.info().mode, Mode::ReadOnly);
    assert_eq!(bus.info().clock, Clock::Host);
    assert_eq!(bus.info().data_bitrate, Some(2_000_000));
    let e = bus.events();
    assert_eq!(e.len(), 4);
    let Body::Rx(f) = e[0].body else { panic!() };
    assert_eq!(f.data(), &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
    assert!(matches!(e[1].body,Body::TxEcho(f) if f.is_remote() && f.dlc()==Some(7)));
    assert_eq!(
        e[2].body,
        Body::Dropped {
            stage: Stage::Backend,
            count: Some(12)
        }
    );
    assert!(matches!(e[3].body, Body::BusError(_)));
}

#[test]
fn no_retry_after_enable_and_no_success_on_disconnect() {
    for tail in [
        "exit 0",
        "echo 'fail timing_unconfirmed'",
        "echo 'rx 8 1 4 16 -'",
        "echo done; exit 1",
    ] {
        let (tmp, mut cmd) = fixture(&format!(
            "echo '{HEADER}'\nread -r request\necho x >>runs\necho started\n{tail}"
        ));
        let out = dump(&mut cmd).arg("--read-only").output().unwrap();
        error(out, "can_adapter_error");
        assert_eq!(fs::read_to_string(tmp.path().join("runs")).unwrap(), "x\n");
    }
}

const BENCH: &str = "dm2 0123456789ABCDEF0123456789ABCDEF 1000000 0 app v1.0.0.5";

fn bench(cmd: &mut Command) -> &mut Command {
    cmd.args(["bench-send", ID, "--run-id", "1193046", "--json"])
}

#[test]
fn bench_plan_is_offline_and_wrong_timing_cannot_arm() {
    let (tmp, mut cmd) = fixture("touch opened");
    let out = bench(&mut cmd).arg("--vectors").output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let plan: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(plan["status"], "planned");
    assert_eq!(plan["frames"], 18);
    assert_eq!(plan["id"], 0x5a2);
    assert!(!tmp.path().join("opened").exists());
    for (hello, code) in [
        (HEADER.into(), "can_adapter_mismatch"),
        (BENCH.replace("dm2", "dm1"), "can_adapter_error"),
        (BENCH.replace("0123", "BBBB"), "can_adapter_mismatch"),
        (BENCH.replace("1000000", "500000"), "can_adapter_mismatch"),
    ] {
        let (tmp, mut cmd) = fixture(&format!(
            "echo '{hello}'\nif read -r line; then touch armed; fi"
        ));
        error(bench(&mut cmd).arg("--yes").output().unwrap(), code);
        assert!(!tmp.path().join("armed").exists());
    }
}

#[test]
fn bench_requires_every_completion_and_clean_shutdown_without_retry() {
    for (vectors, tail, ok) in [
        (false, "echo 'sent 1'; echo done", true),
        (false, "echo 'echo 1 1442 0 0 -'; echo done", false),
        (false, "echo 'sent 1'; echo done; exit 1", false),
        (false, "echo 'sent 1'; echo 'sent 2'; echo done", false),
        (false, "echo 'fail send_unconfirmed'", false),
        (true, "echo 'sent 1'; echo done", false),
        (
            true,
            "i=0; while [ $i -lt 18 ]; do echo 'sent 1'; i=$((i+1)); done; echo done",
            true,
        ),
    ] {
        let name = if vectors { "vectors" } else { "challenge" };
        let (tmp, mut cmd) = fixture(&format!(
            "echo '{BENCH}'\nread -r line\necho \"$line\" >> requests\necho started\n{tail}"
        ));
        let cmd = bench(&mut cmd).arg("--yes");
        if vectors {
            cmd.arg("--vectors");
        }
        let out = cmd.output().unwrap();
        if ok {
            assert!(out.status.success(), "{out:?}");
            let result: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(result["status"], "sdk_completed");
            assert_eq!(result["send_completions"], if vectors { 18 } else { 1 });
        } else {
            error(out, "can_transmission_incomplete");
        }
        assert_eq!(
            fs::read_to_string(tmp.path().join("requests")).unwrap(),
            format!("bench 0123456789ABCDEF0123456789ABCDEF 123456 {name}\n")
        );
    }
}
