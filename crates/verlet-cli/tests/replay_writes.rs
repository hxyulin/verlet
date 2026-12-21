//! Replay prints recorded writes as data and opens no target.
use std::{
    num::NonZeroU64,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering::SeqCst},
    },
};

use serde_json::{Value as Json, json};
use verlet_core::{
    CallError, Capability, CapabilityId, CheckedWrite, Descriptor, MockHandlers, MockTarget,
    Operation, ScalarType, Signature, Value, WatchOptions,
};
use verlet_recording::{Capture, Request};

fn replay(file: &str, args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_verlet"))
        .args(["replay", file, "--instant"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn replay_prints_recorded_writes_in_file_order_without_sending_them() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tuned.mcap");
    let file = path.to_str().unwrap();
    let id: CapabilityId = "limit".parse().unwrap();
    let level = Descriptor::scalar(ScalarType::U64);
    let cell = Arc::new(AtomicU64::new(4));
    let sent = Arc::new(AtomicUsize::new(0));
    let (read, count) = (cell.clone(), sent.clone());
    let mut target = MockTarget::new("bench".parse().unwrap());
    target
        .add_capability(
            Capability::new(
                id.clone(),
                vec![],
                vec![
                    Signature::Read(level.clone()),
                    Signature::Write(level.clone()),
                    Signature::Subscribe(level),
                ],
            ),
            &[Operation::Read, Operation::Write, Operation::Subscribe],
            MockHandlers::default()
                .sample(move |_| Ok(Value::U64(read.load(SeqCst))))
                .write(move |v| {
                    count.fetch_add(1, SeqCst);
                    match v {
                        Value::U64(9) => Err(CallError::Failed("lost reply".into())),
                        Value::U64(n) => {
                            cell.store(n, SeqCst);
                            Ok(())
                        }
                        _ => unreachable!(),
                    }
                }),
        )
        .unwrap();
    let session = target.open().unwrap();
    let request = Request {
        id: id.clone(),
        selection: vec![],
        options: WatchOptions::new(100),
        origin_json: None,
    };
    let capture = Capture::subscribe(&session, [request]).unwrap();
    target.sample_due();
    target.advance_us(10_000).unwrap();
    assert_eq!(
        session.write_checked(&id, &Value::U64(4), Value::U64(u64::MAX)),
        Ok(CheckedWrite::Applied {
            readback: Ok(Value::U64(u64::MAX))
        })
    );
    assert!(session.write(&id, Value::U64(9)).is_err());
    target.sample_due();
    capture.write(&path, NonZeroU64::new(2), || false).unwrap();
    assert_eq!(sent.load(SeqCst), 2);

    let lines: Vec<Json> = replay(file, &["--jsonl"])
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let kinds: Vec<_> = lines.iter().map(|l| l["kind"].as_str().unwrap()).collect();
    assert_eq!(
        kinds,
        [
            "schema", "stream", "clock", "sample", "write", "write", "sample"
        ]
    );
    let max = u64::MAX.to_string();
    let mut checked = lines[4].clone();
    assert!(checked["elapsed_us"].is_string());
    checked.as_object_mut().unwrap().remove("elapsed_us");
    assert_eq!(
        checked,
        json!({
            "kind": "write",
            "sequence": "0",
            "capability": "limit",
            "binding": "mock",
            "type": 0,
            "types": ["u64"],
            "value": max,
            "dispatched_us": "10000",
            "received_us": "10000",
            "outcome": "acknowledged",
            "checked": {
                "before": {"clock": "target", "time_us": "10000", "value": "4"},
                "readback": {"clock": "target", "time_us": "10000", "value": max},
            },
        })
    );
    assert_eq!(lines[5]["outcome"], "unknown");
    assert_eq!(lines[5]["reason"], "lost reply");
    assert_eq!(lines[5]["sequence"], "1");
    assert!(lines[5].get("checked").is_none());

    let text = replay(file, &[]);
    assert!(
        text.contains(&format!(
            "write limit = {max} · sent 10000 us · reply 10000 us · acknowledged · was 4 · read back {max}"
        )),
        "{text}"
    );
    assert!(
        text.contains(
            "write limit = 9 · sent 10000 us · reply 10000 us · outcome unknown: lost reply"
        ),
        "{text}"
    );
    // `--count` limits stream events. The writes after the first sample stay unprinted.
    assert_eq!(
        replay(file, &["--jsonl", "--count", "1"]).lines().count(),
        4
    );

    // The live target saw nothing while three replays ran.
    assert_eq!(sent.load(SeqCst), 2);
    assert_eq!(session.read(&id).unwrap().value, Value::U64(u64::MAX));
}
