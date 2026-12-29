//! Fetch recordings of a service on the far side of a pretend SSH connection.

use super::*;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

#[test]
fn a_finished_recording_arrives_with_its_origin_and_a_running_one_does_not() {
    let service = Service::started(&["--fake-probes"]);
    let dir = tempfile::tempdir().unwrap();
    let ssh = dir.path().join("ssh");
    let script = "#!/bin/sh\nwhile test \"$1\" != --; do shift; done\nexec /bin/sh -c \"$3\"\n";
    std::fs::write(&ssh, script).unwrap();
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o700)).unwrap();
    let fetch = |source: &str, output: &Path| {
        service
            .command(&["remote", "fetch", "bench", source, "--json", "-o"])
            .arg(output)
            .env("PATH", dir.path())
            .env("VERLET_REMOTE_BIN", env!("CARGO_BIN_EXE_verlet"))
            .output()
            .unwrap()
    };
    let refused = |output: std::process::Output, code: &str| {
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let error: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(error["code"], code, "{error}");
    };
    let id = service.success(&[
        "attach",
        "--chip",
        "STM32H723VG",
        "--probe",
        "0000:0000:fetch",
        "--memory",
        "speed:u32:0x24000010::100",
    ]);
    let id = id.trim();
    let remote = dir.path().join("remote.mcap");
    let remote = remote.to_str().unwrap();
    let start = ["record", "speed", "--session", id, "-o", remote, "--json"];
    let job: Value = serde_json::from_str(&service.success(&start)).unwrap();
    let job = job["job"].as_str().unwrap();
    service.success(&["status", "--job", job, "--wait", "data"]);
    let local = dir.path().join("local.mcap");
    refused(fetch(job, &local), "recording_active");
    assert!(!local.exists());
    service.success(&["recordings", "--session", id, "--stop", job]);

    let output = fetch(job, &local);
    assert!(output.status.success(), "{output:?}");
    let manifest: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        std::fs::read(&local).unwrap(),
        std::fs::read(remote).unwrap()
    );
    let saved = std::fs::read(dir.path().join("local.mcap.json")).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&saved).unwrap(), manifest);
    assert_eq!(manifest["host"], "bench");
    assert_eq!(manifest["remote_file"], remote);
    assert_eq!(manifest["recording"]["job"], job);
    assert_eq!(manifest["recording"]["session"], id);
    assert_eq!(manifest["recording"]["state"], "complete");
    let origin = &manifest["origin"];
    assert_eq!(origin["chip"], "STM32H723VG");
    assert_eq!(origin["probe"], "0000:0000:fetch");
    assert_eq!(origin["board_id"].as_str().unwrap().len(), 24);
    refused(fetch(job, &local), "io_error");

    // After the session, the job still names its file, but not its board.
    service.success(&["detach", id]);
    for (source, state) in [(job, json!("complete")), (remote, Value::Null)] {
        let again = dir.path().join(format!("again-{}.mcap", state.is_null()));
        let output = fetch(source, &again);
        assert!(output.status.success(), "{output:?}");
        let manifest: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(manifest["recording"]["state"], state);
        assert!(manifest["origin"].is_null());
    }
    let partial = dir.path().join("partial.mcap");
    std::fs::write(&partial, "interrupted").unwrap();
    let output = fetch(partial.to_str().unwrap(), &dir.path().join("p.mcap"));
    refused(output, "recording_error");
}
