use super::{Service, Value};

#[test]
fn command_hints_and_detach_alias() {
    let service = Service::started(&[]);
    let id = service.attach_mock();
    for (args, hint) in [
        (&["list"][..], "doctor --json"),
        (&["signals"], "capabilities"),
        (&["jobs"], "verlet status"),
        (&["flash"], "board flash"),
        (
            &["recordings", "stop"],
            "recordings --session ID --stop JOB",
        ),
    ] {
        for flags in [&[][..], &["--json"]] {
            let result = service.run(&[args, flags].concat());
            assert_eq!(result.status.code(), Some(2));
            assert!(result.stdout.is_empty());
            let error = String::from_utf8(result.stderr).unwrap();
            assert!(error.contains(hint), "{error}");
            if !flags.is_empty() {
                assert_eq!(
                    serde_json::from_str::<Value>(&error).unwrap()["code"],
                    "invalid_arguments"
                );
            }
        }
    }
    service.error(
        &["detach", &id, "--session", &id, "--json"],
        2,
        "invalid_arguments",
    );
    service.success(&["detach", "--session", &id]);
    assert!(service.sessions().is_empty());
}

#[test]
fn search_validate_and_read_shapes() {
    let service = Service::started(&[]);
    let id = service.attach_mock();
    for connection in [&["--mock"][..], &["--session", &id]] {
        let query = |args: &[&str]| -> Value {
            serde_json::from_str(
                &service.success(&[&args[..1], connection, &args[1..], &["--json"]].concat()),
            )
            .unwrap()
        };
        let rows = query(&["capabilities", "--search", "COUNTER"]);
        assert_eq!(rows.as_array().unwrap().len(), 1);
        assert_eq!(rows[0]["id"], "sim.counter");
        let one = query(&["read", "sim.counter"]);
        assert_eq!(one["capability"], "sim.counter");
        let array = query(&["read", "sim.counter", "--array"]);
        assert_eq!(array.as_array().unwrap().len(), 1);
        assert_eq!(array[0]["capability"], one["capability"]);
        for flags in [&[][..], &["--array"]] {
            let many = query(&[&["read", "sim.counter", "motor.state"][..], flags].concat());
            assert_eq!(many[0]["capability"], "sim.counter");
            assert_eq!(many[1]["capability"], "motor.state");
        }
        for flags in [&[][..], &["--batch"]] {
            let result = service.run(
                &[
                    &["read", "sim.countr", "sim.counter", "motor.stat", "--json"][..],
                    connection,
                    flags,
                ]
                .concat(),
            );
            assert_eq!(result.status.code(), Some(1));
            assert!(result.stdout.is_empty());
            let error: Value = serde_json::from_slice(&result.stderr).unwrap();
            assert_eq!(error["code"], "unknown_capability");
            for name in ["sim.countr", "sim.counter", "motor.stat", "motor.state"] {
                assert!(error["message"].as_str().unwrap().contains(name), "{error}");
            }
        }
    }
}

#[test]
fn bounded_sampling_preserves_source_times_and_gaps() {
    let service = Service::started(&[]);
    let id = service.attach_mock();
    for flags in [
        &[][..],
        &["--count", "0"],
        &["--duration-ms", "0"],
        &["--count", "1", "--duration-ms", "1"],
    ] {
        let result = service.run(&[&["--mock", "sample", "sim.counter"][..], flags].concat());
        assert_eq!(result.status.code(), Some(2));
        assert!(result.stdout.is_empty());
        assert!(!result.stderr.is_empty());
    }
    let args = [
        "sample",
        "sim.counter",
        "motor.state",
        "--session",
        &id,
        "--rate",
        "100",
    ];
    let rows = super::lines(&service.success(&[&args[..], &["--count", "3"]].concat()));
    assert_eq!(rows.len(), 8);
    for (header, name) in rows.iter().zip(["sim.counter", "motor.state"]) {
        assert_eq!(header["kind"], "stream");
        assert_eq!(header["capability"], name);
        assert!(header["clock"].is_string());
        let events = rows[2..]
            .iter()
            .filter(|row| row["stream"] == header["stream"])
            .collect::<Vec<_>>();
        assert_eq!(events.len(), 3);
        assert!(events.iter().all(|r| r["time_us"].is_string()));
        assert!(events.iter().all(|r| r.get("capability").is_none()));
    }
    let timed = service.success(&[&args[..], &["--duration-ms", "100"]].concat());
    assert!(!timed.is_empty());
    let rig = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/examples/mock/rig.toml"
    );
    let samples = service.success(&[
        "--mock-profile",
        rig,
        "sample",
        "chamber.temperature",
        "pack.cells",
        "--rate",
        "100",
        "--count",
        "210",
    ]);
    let rows = super::lines(&samples);
    assert_eq!(rows.len(), 422);
    assert_eq!(rows[0]["unit"], "cdegC");
    assert!(rows.iter().any(|r| r["kind"] == "gap"
        && r["reason"] == "sensor bus busy"
        && r["count"].is_string()
        && r["time_us"].is_string()));
}

#[test]
fn replay_summary_matches_independent_gap_fixture() {
    let service = Service::idle();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rig.mcap");
    let file = path.to_str().unwrap();
    let rig = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/examples/mock/rig.toml"
    );
    service.success(&[
        "--mock-profile",
        rig,
        "record",
        "chamber.temperature",
        "pack.cells",
        "--rate",
        "100",
        "--count",
        "230",
        "-o",
        file,
    ]);
    let replay = super::lines(&service.success(&["replay", file, "--instant", "--jsonl"]));
    let samples = replay
        .iter()
        .filter(|r| r["stream"] == 1 && r["kind"] == "sample")
        .collect::<Vec<_>>();
    let gaps = replay
        .iter()
        .filter(|r| r["stream"] == 1 && r["kind"] == "gap")
        .collect::<Vec<_>>();
    assert!(!gaps.is_empty());
    let missing = gaps
        .iter()
        .map(|r| r["count"].as_str().unwrap().parse::<u64>().unwrap())
        .sum::<u64>();
    let values = samples
        .iter()
        .map(|r| r["value"].as_f64().unwrap())
        .collect::<Vec<_>>();
    let n = values.len() as f64;
    let mean = values.iter().sum::<f64>() / n;
    let stddev = (values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n).sqrt();
    let first = &samples[0]["time_us"];
    let last = &samples.last().unwrap()["time_us"];
    let time = |v: &Value| v.as_str().unwrap().parse::<u64>().unwrap();
    let report: Value =
        serde_json::from_str(&service.success(&["replay", file, "--summary", "--json"])).unwrap();
    let stream = &report["streams"][0];
    assert_eq!(stream["samples"], values.len());
    assert_eq!(&stream["first_us"], first);
    assert_eq!(&stream["last_us"], last);
    assert!(
        (stream["rate_hz"].as_f64().unwrap() - (n - 1.) * 1e6 / (time(last) - time(first)) as f64)
            .abs()
            < 1e-9
    );
    assert_eq!(stream["missing"], missing.to_string());
    assert_eq!(
        stream["gaps"]["sample_gap"]["events"],
        gaps.iter().filter(|g| g["code"] == "sample_gap").count()
    );
    let field = &stream["fields"]["value"];
    assert_eq!(field["unit"], "cdegC");
    for (key, expected) in [
        ("min", values.iter().copied().reduce(f64::min).unwrap()),
        ("max", values.iter().copied().reduce(f64::max).unwrap()),
        ("mean", mean),
        ("stddev", stddev),
    ] {
        assert!((field[key].as_f64().unwrap() - expected).abs() < 1e-9);
    }
    assert_eq!(report["streams"][1]["fields"]["[3]"]["unit"], "V");
    let text = service.success(&["replay", file, "--summary"]);
    assert!(text.contains("sample_gap") && text.contains("stddev"));
    service.error(
        &["replay", file, "--summary", "--json", "--count", "1"],
        2,
        "invalid_arguments",
    );
    let data = std::fs::read(file).unwrap();
    std::fs::write(file, &data[..data.len() / 2]).unwrap();
    for flags in [&["--summary", "--json"][..], &["--instant", "--jsonl"]] {
        let result = service.run(&[&["replay", file][..], flags].concat());
        assert_eq!(result.status.code(), Some(1));
        assert!(result.stdout.is_empty());
        let error: Value = serde_json::from_slice(&result.stderr).unwrap();
        let message = error["message"].as_str().unwrap();
        assert!(
            message.contains("not finalized")
                && message.contains("--stop JOB")
                && message.contains("verlet recover")
        );
    }
}
