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
