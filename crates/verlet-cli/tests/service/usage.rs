use super::{Service, Value};

#[test]
fn command_hints_and_detach_alias() {
    let service = Service::started(&[]);
    let id = service.attach_mock();
    for (args, hint) in [
        (&["list"][..], "doctor --json"),
        (&["signals"], "capabilities"),
        (&["jobs"], "recordings"),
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
    assert_eq!(rows.len(), 6);
    for name in ["sim.counter", "motor.state"] {
        let events = rows
            .iter()
            .filter(|row| row["capability"] == name)
            .collect::<Vec<_>>();
        assert_eq!(events.len(), 3);
        assert!(
            events
                .iter()
                .all(|r| r["time_us"].is_string() && r["clock"].is_string())
        );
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
    assert_eq!(rows.len(), 420);
    assert!(rows.iter().any(|r| r["kind"] == "gap"
        && r["reason"] == "sensor bus busy"
        && r["count"].is_string()
        && r["time_us"].is_string()));
}
