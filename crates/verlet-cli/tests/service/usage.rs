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
