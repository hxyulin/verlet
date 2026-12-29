#![cfg(feature = "mock")]

use std::process::{Command, Output};

use serde_json::{Value, json};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_verlet"))
        .arg("--mock")
        .args(args)
        .output()
        .expect("could not launch verlet")
}

fn success(args: &[&str]) -> String {
    let output = run(args);
    assert!(output.status.success(), "{args:?}: {output:?}");
    assert!(output.stderr.is_empty(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).expect("CLI output must be UTF-8")
}

fn parse(line: &str) -> Value {
    serde_json::from_str(line).unwrap_or_else(|err| panic!("{err} in {line:?}"))
}

#[test]
fn discover_then_read_by_advertised_id() {
    let targets = parse(&success(&["targets", "--json"]));
    let target = targets[0]["id"].as_str().expect("missing target ID");
    assert_eq!(target, "sim-1");
    for field in ["device", "interface", "transport"] {
        assert!(targets[0][field].is_string(), "missing {field}");
    }

    let tree = parse(&success(&["--target", target, "capabilities", "--json"]));
    let entries = tree.as_array().expect("capabilities must be an array");
    for (id, ty, unit) in [
        ("sim.speed", "f32", "rad/s"),
        ("sim.counter", "u64", "count"),
    ] {
        let entry = entries
            .iter()
            .find(|e| e["id"] == id)
            .expect("missing signal");
        assert_eq!(entry["roles"], json!(["signal"]));
        assert!(entry.get("type").is_none() && entry.get("unit").is_none());
        assert_eq!(entry["types"], json!([ty]));
        let output = json!({"type": 0, "unit": unit});
        assert_eq!(
            entry["operations"],
            json!([
                {"operation":"read", "output":output},
                {"operation":"subscribe", "output":output}
            ])
        );
        assert_eq!(
            entry["bindings"],
            json!([
                {"id":"mock", "source":"mock", "operation":"read", "status":"available"},
                {"id":"mock", "source":"mock", "operation":"subscribe", "acquisition":"poll", "clock":"target", "max_rate_hz":1000, "status":"available"}
            ])
        );

        let result = parse(&success(&["read", id, "--target", target, "--json"]));
        assert_eq!(result["target"], target);
        assert_eq!(result["capability"], id);
        assert_eq!(result["time_us"], "0");
        assert_eq!(result["binding"], entry["bindings"][0]["id"]);
        assert_eq!(result["types"], entry["types"]);
        assert_eq!(result["type"], output["type"]);
        assert_eq!(result["unit"], output["unit"]);
        assert!(result.get("type_id").is_none());
        if ty == "u64" {
            assert_eq!(result["value"], "9007199254740993");
        } else {
            assert!(result["value"].is_number());
        }
    }
}

#[test]
fn watch_describes_the_stream_once_and_preserves_large_integers() {
    let output = success(&[
        "watch",
        "sim.counter",
        "--count",
        "3",
        "--rate",
        "1000",
        "--jsonl",
    ]);
    let lines: Vec<_> = output.lines().map(parse).collect();
    assert_eq!(lines.len(), 6, "{output}");
    let schema = &lines[0];
    let stream = &lines[1];
    assert_eq!(schema["kind"], "schema");
    assert_eq!(schema["types"], json!(["u64"]));
    assert_eq!(stream["kind"], "stream");
    assert_eq!(stream["schema"], schema["id"]);
    assert_eq!(stream["type"], 0);
    assert_eq!(stream["capability"], "sim.counter");
    assert_eq!(stream["unit"], "count");
    assert_eq!(stream["rate_hz"], 1000);
    assert_eq!(lines[2]["kind"], "clock");
    assert_eq!(lines[2]["stream"], stream["id"]);
    assert_eq!(lines[2]["source"], "target");
    assert_eq!(lines[2]["unit"], "us");
    for (i, sample) in lines[3..].iter().enumerate() {
        assert_eq!(sample["kind"], "sample");
        assert_eq!(sample["stream"], stream["id"]);
        assert_eq!(sample["sequence"], i.to_string());
        assert_eq!(sample["time_us"], (i * 1000).to_string());
        assert!(sample.get("time").is_none());
        assert_eq!(
            sample["value"],
            (9_007_199_254_740_993_u64 + i as u64).to_string()
        );
    }
}

#[test]
fn human_output_exposes_ids_and_units() {
    assert!(success(&["targets"]).contains("sim-1"));
    let tree = success(&["capabilities"]);
    for label in ["firmware", "sim.speed", "sim.counter", "rad/s", "u64"] {
        assert!(tree.contains(label), "missing {label} in {tree}");
    }
    assert!(success(&["read", "sim.counter"]).contains("9007199254740993"));
    let watch = success(&["watch", "sim.speed", "--count", "1"]);
    assert!(
        watch.contains("sim.speed") && watch.contains("rad/s"),
        "{watch}"
    );
}

#[test]
fn a_human_watch_labels_each_field_and_preserves_its_unit() {
    let watch = success(&["watch", "motor.state", "--count", "1"]);
    assert!(!watch.contains('\x1b'));
    let mut lines = watch.lines().filter(|line| !line.is_empty());
    assert!(lines.next().unwrap().starts_with("motor.state  MotorState"));
    let headings: Vec<_> = lines.next().unwrap().split_whitespace().collect();
    assert_eq!(headings, ["Time", "speed", "current", "temperature"]);
    let sample = lines.next().unwrap();
    for unit in [" s", "rad/s", " A", "°C"] {
        assert!(sample.contains(unit), "{sample}");
    }
    let field = success(&["read", "motor.state", "--select", "speed"]);
    assert!(field.starts_with("motor.state.speed  "), "{field}");
    let missing = run(&["read", "motor.state.speed"]);
    assert!(
        String::from_utf8(missing.stderr)
            .unwrap()
            .contains("--select FIELD")
    );
}

#[test]
fn structured_failures_leave_stdout_empty() {
    let cases: &[(&[&str], &str)] = &[
        (
            &["--target", "missing", "capabilities", "--json"],
            "unknown_target",
        ),
        (&["read", "missing", "--json"], "unknown_capability"),
        (
            &["read", "motor.state.speed", "--json"],
            "unknown_capability",
        ),
        (&["read", "motor.home", "--json"], "unknown_capability"),
        (
            &["read", "motor.state", "--select", "unknown", "--json"],
            "invalid_selection",
        ),
        (
            &["read", "motor.state", "--select", "bad[", "--json"],
            "invalid_arguments",
        ),
        (
            &[
                "watch",
                "sim.speed",
                "--select",
                "x",
                "--count",
                "1",
                "--jsonl",
            ],
            "invalid_selection",
        ),
        (&["read", "", "--json"], "invalid_arguments"),
        (
            &["--target", "bad id", "capabilities", "--json"],
            "invalid_arguments",
        ),
        (
            &["watch", "missing", "--count", "1", "--jsonl"],
            "unknown_capability",
        ),
        (
            &[
                "watch",
                "sim.speed",
                "--rate",
                "1001",
                "--count",
                "1",
                "--jsonl",
            ],
            "invalid_rate",
        ),
        (
            &[
                "watch",
                "motor.state",
                "--binding",
                "unknown",
                "--count",
                "1",
                "--jsonl",
            ],
            "unknown_binding",
        ),
        (
            &[
                "watch",
                "motor.state",
                "--binding",
                "mock",
                "--rate",
                "101",
                "--count",
                "1",
                "--jsonl",
            ],
            "invalid_rate",
        ),
        (
            &[
                "watch",
                "motor.state",
                "--binding",
                "telemetry",
                "--clock",
                "host",
                "--count",
                "1",
                "--jsonl",
            ],
            "clock_mismatch",
        ),
        (
            &["watch", "sim.speed", "--count", "0", "--jsonl"],
            "invalid_arguments",
        ),
    ];
    for &(args, code) in cases {
        let output = run(args);
        assert!(!output.status.success(), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?}: {output:?}");
        let err = parse(std::str::from_utf8(&output.stderr).expect("invalid stderr"));
        assert_eq!(err["code"], code, "{args:?}: {err}");
        assert!(err["message"].is_string(), "{err}");
    }
}

#[test]
fn catalog_and_runtime_agree_on_shapes_but_have_different_operations() {
    let runtime = parse(&success(&["capabilities", "--json"]));
    let catalog = parse(&success(&["capabilities", "--catalog", "--json"]));
    for entries in [&runtime, &catalog] {
        for cap in entries.as_array().unwrap() {
            assert!(
                cap.get("type").is_none() && cap.get("unit").is_none(),
                "{cap}"
            );
        }
    }
    let find = |entries: &Value, id: &str| {
        entries
            .as_array()
            .unwrap()
            .iter()
            .find(|cap| cap["id"] == id)
            .cloned()
    };
    let cfg = find(&runtime, "motor.config").unwrap();
    let full = find(&catalog, "motor.config").unwrap();
    assert_eq!(
        cfg["operations"],
        json!([{"operation":"read","output":{"type":1}},{"operation":"subscribe","output":{"type":1}}])
    );
    assert_eq!(cfg["types"], full["types"]);
    assert_eq!(
        cfg["types"][1]["fields"][0],
        json!({"name":"kp","min":0.0,"max":100.0,"type":0})
    );
    assert_eq!(
        full["operations"][1],
        json!({"operation":"write","input":{"type":1}})
    );
    assert_eq!(full["bindings"], json!([]));
    assert!(find(&runtime, "motor.home").is_none());
    let home = find(&catalog, "motor.home").unwrap();
    assert_eq!(home["operations"][0]["operation"], "invoke");
    assert_eq!(home["types"][1]["record"], "HomeRequest");
    assert_eq!(home["operations"][0]["input"]["type"], 1);
    assert_eq!(home["operations"][0]["output"]["type"], 2);
    assert_eq!(home["types"][2], "invocation_id");
    let tree = success(&["capabilities"]);
    assert!(tree.contains("speed") && tree.contains("temperature") && !tree.contains("motor.home"));
}

#[test]
fn check_passes_a_runtime_session_and_refuses_the_unbound_catalog() {
    // The demo binds every operation it advertises at runtime.
    for format in [&[][..], &["--json"]] {
        let plain = success(&[&["capabilities"], format].concat());
        let checked = success(&[&["capabilities", "--check"], format].concat());
        assert_eq!(plain, checked);
    }
    let output = run(&["capabilities", "--catalog", "--check", "--json"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let error = parse(std::str::from_utf8(&output.stderr).unwrap());
    assert_eq!(error["code"], "invalid_arguments");
}

#[test]
fn structured_reads_and_streams_have_resolvable_field_types() {
    let read = parse(&success(&["read", "motor.state", "--json"]));
    assert_eq!(read["value"]["speed"], 8.0);
    assert_eq!(read["type"], 1);
    assert!(read.get("type_id").is_none());
    assert_eq!(read["types"][1]["record"], "MotorState");
    let field = parse(&success(&[
        "read",
        "motor.state",
        "--select",
        "current",
        "--json",
    ]));
    assert_eq!(
        field,
        json!({
            "target":"sim-1", "capability":"motor.state", "binding":"mock",
            "select":[{"field":"current"}], "types":["f32"], "type":0, "unit":"A",
            "time_us":"0", "value":read["value"]["current"]
        })
    );
    let whole = success(&["watch", "motor.state", "--count", "1", "--jsonl"]);
    let records: Vec<_> = whole.lines().map(parse).collect();
    assert_eq!(records[0]["types"], read["types"]);
    assert_eq!(records[1]["type"], read["type"]);
    assert_eq!(records[3]["value"], read["value"]);
    let selected = success(&[
        "watch",
        "motor.state",
        "--select",
        "current",
        "--count",
        "1",
        "--jsonl",
    ]);
    let records: Vec<_> = selected.lines().map(parse).collect();
    assert_eq!(records[0]["types"], field["types"]);
    for key in ["target", "capability", "binding", "select", "type", "unit"] {
        assert_eq!(records[1][key], field[key], "{key}");
    }
    assert_eq!(records[3]["value"], field["value"]);
    assert_eq!(records[3]["time_us"], field["time_us"]);
}

#[test]
fn selected_read_retains_the_fields_limits_without_the_parent_type() {
    let gain = parse(&success(&[
        "read",
        "motor.config",
        "--select",
        "kp",
        "--json",
    ]));
    assert_eq!(
        gain,
        json!({
            "target":"sim-1", "capability":"motor.config", "binding":"mock",
            "select":[{"field":"kp"}], "types":["f32"], "type":0,
            "min":0.0, "max":100.0, "time_us":"0", "value":2.0
        })
    );
}

#[test]
fn demo_gain_can_be_watched_as_a_scalar() {
    let output = success(&[
        "watch",
        "motor.config",
        "--select",
        "kp",
        "--count",
        "2",
        "--jsonl",
    ]);
    let frames: Vec<_> = output.lines().map(parse).collect();
    assert_eq!(frames[0]["types"], json!(["f32"]));
    assert_eq!(frames[1]["select"], json!([{"field":"kp"}]));
    assert_eq!(frames.len(), 5);
    for sample in &frames[3..] {
        assert_eq!(sample["kind"], "sample");
        assert_eq!(sample["value"], 2.0);
    }
}

#[test]
fn motor_watch_resolves_and_reports_routes_before_emitting_frames() {
    let capabilities = parse(&success(&["capabilities", "--json"]));
    let state = capabilities
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "motor.state")
        .unwrap();
    let bindings = &state["bindings"];
    assert_eq!(bindings[1]["max_rate_hz"], 100);
    assert_eq!(bindings[2]["max_rate_hz"], 1000);
    for (args, index, interval) in [
        (&["--rate", "100"][..], 1, "10000"),
        (&["--rate", "500"][..], 2, "2000"),
        (&["--binding", "telemetry", "--rate", "100"][..], 2, "10000"),
        (&["--clock", "target"][..], 2, "100000"),
    ] {
        let mut command = vec![
            "watch",
            "motor.state",
            "--select",
            "speed",
            "--count",
            "2",
            "--jsonl",
        ];
        command.extend(args);
        let output = success(&command);
        let lines: Vec<_> = output.lines().map(parse).collect();
        assert_eq!(lines.len(), 5);
        assert_eq!(lines[1]["binding"], bindings[index]["id"]);
        assert_eq!(lines[1]["acquisition"], bindings[index]["acquisition"]);
        assert_eq!(lines[2]["source"], bindings[index]["clock"]);
        assert_eq!(lines[3]["time_us"], "0");
        assert_eq!(lines[3]["value"], 8.0);
        assert_eq!(lines[4]["time_us"], interval);
        assert_eq!(lines[4]["sequence"], "1");
    }
}

#[test]
fn multi_read_is_ordered_and_never_emits_partial_results() {
    let rows = parse(&success(&["read", "sim.counter", "sim.speed", "--json"]));
    assert_eq!(rows[0]["capability"], "sim.counter");
    assert_eq!(rows[0]["value"], "9007199254740993");
    assert_eq!(rows[1]["capability"], "sim.speed");
    assert_eq!(rows[1]["types"], json!(["f32"]));
    assert!(rows[1]["time_us"].is_string());
    let batch = parse(&success(&[
        "read",
        "sim.counter",
        "sim.speed",
        "--batch",
        "--json",
    ]));
    assert_eq!(batch, rows);
    assert!(!run(&["read", "sim.counter", "--batch"]).status.success());
    let missing = run(&["read", "sim.speed", "missing", "--batch", "--json"]);
    assert!(missing.stdout.is_empty());
    assert!(!missing.status.success());
    let error = run(&["read", "sim.speed", "missing", "--json"]);
    assert!(error.stdout.is_empty());
    assert_eq!(
        parse(&String::from_utf8(error.stderr).unwrap())["code"],
        "unknown_capability"
    );
}

#[test]
fn record_then_replay_two_streams_without_a_target() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log.mcap");
    let file = path.to_str().unwrap();
    let args = [
        "record",
        "sim.counter",
        "motor.state",
        "--rate",
        "100",
        "--count",
        "3",
        "-o",
        file,
        "--json",
    ];
    let stats = parse(&success(&args));
    assert_eq!(stats["streams"], 2);
    assert_eq!(stats["samples"], "6");
    assert!(!run(&args).status.success());
    let replay = Command::new(env!("CARGO_BIN_EXE_verlet"))
        .args(["replay", file, "--instant", "--jsonl"])
        .output()
        .unwrap();
    assert!(replay.status.success(), "{replay:?}");
    let lines = String::from_utf8(replay.stdout)
        .unwrap()
        .lines()
        .map(parse)
        .collect::<Vec<_>>();
    assert_eq!(lines.len(), 12);
    assert_eq!(lines[1]["id"], 1);
    assert_eq!(lines[4]["id"], 2);
    let samples = &lines[6..];
    assert!(samples.iter().all(|s| s["elapsed_us"].is_string()));
    assert!(
        samples.iter().any(|s| s["stream"] == 1
            && s["value"].as_str().unwrap().parse::<u64>().unwrap() > (1 << 53))
    );
    assert!(
        samples
            .iter()
            .any(|s| s["stream"] == 2 && s["value"]["current"] == 1.5)
    );
    assert_eq!(run(&["replay", file, "--jsonl"]).status.code(), Some(2));
}

#[test]
fn triggered_record_replays_the_crossing_before_samples() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("window.mcap");
    let file = path.to_str().unwrap();
    success(&[
        "record",
        "motor.state",
        "--rate",
        "100",
        "--trigger",
        "motor.state.speed",
        "--level",
        "9.00",
        "--hysteresis",
        "0.1",
        "--before-ms",
        "100",
        "--after-ms",
        "0",
        "-o",
        file,
    ]);
    let replay = Command::new(env!("CARGO_BIN_EXE_verlet"))
        .args(["replay", file, "--instant", "--jsonl"])
        .output()
        .unwrap();
    assert!(replay.status.success(), "{replay:?}");
    let lines: Vec<_> = std::str::from_utf8(&replay.stdout)
        .unwrap()
        .lines()
        .map(parse)
        .collect();
    let marker = &lines[3];
    assert_eq!(marker["kind"], "trigger");
    assert_eq!(marker["stream"], 1);
    assert_eq!(marker["select"], json!([{"field":"speed"}]));
    assert_eq!(marker["cause"], "level");
    assert_eq!(marker["level"], "9.00");
    assert_eq!(lines.iter().filter(|l| l["kind"] == "trigger").count(), 1);
    assert!(
        lines[4..]
            .iter()
            .any(|l| l["sequence"] == marker["sequence"] && l["time_us"] == marker["time_us"])
    );
}

#[test]
fn triggered_record_rejects_incompatible_flags() {
    for extra in [
        &["--falling"][..],
        &[
            "--trigger",
            "sim.speed",
            "--session",
            "00000000-0000-0000-0000-000000000001-1",
        ],
        &["--trigger", "sim.speed", "--count", "1"],
    ] {
        let mut args = vec!["record", "sim.speed", "-o", "unused.mcap"];
        args.extend_from_slice(extra);
        let output = run(&args);
        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("--trigger"),
            "{output:?}"
        );
    }
}

#[test]
fn triggered_record_rejects_bad_conditions_before_reserving() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("invalid.mcap");
    for flags in [
        &["motor.state", "--trigger", "motor.state", "--level", "5"][..],
        &["motor.state", "--trigger", "motor.state.speed"],
        &[
            "sim.speed",
            "sim.speed",
            "--trigger",
            "sim.speed",
            "--level",
            "1",
        ],
        &[
            "sim.speed",
            "--trigger",
            "sim.speed",
            "--level",
            "1",
            "--before-ms",
            "0",
            "--after-ms",
            "0",
        ],
        &[
            "sim.speed",
            "--trigger",
            "sim.speed",
            "--level",
            "1",
            "--after-ms",
            "60001",
        ],
        &[
            "sim.speed",
            "--trigger",
            "sim.speed",
            "--level",
            "1",
            "--before-ms",
            "30001",
        ],
    ] {
        let mut args = vec!["record", "-o", path.to_str().unwrap()];
        args.extend_from_slice(flags);
        let result = run(&args);
        assert!(!result.status.success(), "{result:?}");
        assert!(!path.exists());
    }
}
