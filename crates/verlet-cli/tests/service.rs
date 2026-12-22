//! Real `verlet` processes sharing sessions through the service.
//!
//! Every test uses its own endpoint, so it never meets a service the user
//! runs. No test in this file enumerates or opens a physical probe.

#![cfg(feature = "mock")]

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

static NEXT: AtomicU32 = AtomicU32::new(0);

/// One isolated endpoint, and the service this test started on it by hand.
struct Service {
    endpoint: String,
    daemon: Option<Child>,
}

impl Service {
    /// An endpoint with no service. The first `attach` starts one.
    fn idle() -> Self {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        Self {
            endpoint: format!("cli-{}-{n}", std::process::id()),
            daemon: None,
        }
    }

    /// A running service that exits 300 ms after its last session and client.
    fn started(extra: &[&str]) -> Self {
        let mut service = Self::idle();
        let daemon = service
            .command(&["daemon", "--idle-ms", "300"])
            .args(extra)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("could not launch the service");
        service.daemon = Some(daemon);
        let deadline = Instant::now() + Duration::from_secs(10);
        let endpoint = verlet_daemon::Endpoint::named(&*service.endpoint);
        while !matches!(verlet_daemon::Client::connect(&endpoint), Ok(Some(_))) {
            assert!(Instant::now() < deadline, "the service did not start");
            sleep(Duration::from_millis(20));
        }
        service
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_verlet"));
        command
            .env("VERLET_DAEMON_ENDPOINT", &self.endpoint)
            .args(args);
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args)
            .output()
            .expect("could not launch verlet")
    }

    fn success(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        assert!(output.stderr.is_empty(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).expect("CLI output must be UTF-8")
    }

    fn error(&self, args: &[&str], exit: i32, code: &str) {
        let output = self.run(args);
        assert_eq!(output.status.code(), Some(exit), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?}: {output:?}");
        let value: Value = serde_json::from_slice(&output.stderr).expect("typed error");
        assert_eq!(value["code"], code, "{args:?}: {value}");
        assert!(value["message"].is_string());
    }

    /// Attach the mock and return the session ID the command printed.
    fn attach_mock(&self) -> String {
        let id = self.success(&["--mock", "attach"]);
        id.trim_end().to_owned()
    }

    fn sessions(&self) -> Vec<Value> {
        let listed: Value = serde_json::from_str(&self.success(&["sessions", "--json"])).unwrap();
        listed
            .as_array()
            .expect("sessions must be an array")
            .clone()
    }
}

impl Drop for Service {
    /// Detach what is left so the service goes idle and removes its endpoint.
    fn drop(&mut self) {
        if let Ok(output) = self.command(&["sessions", "--json"]).output()
            && let Ok(Value::Array(sessions)) = serde_json::from_slice(&output.stdout)
        {
            for session in sessions {
                if let Some(id) = session["session"].as_str() {
                    let _ = self.command(&["detach", id]).output();
                }
            }
        }
        let Some(mut daemon) = self.daemon.take() else {
            return;
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if matches!(daemon.try_wait(), Ok(Some(_))) {
                return;
            }
            sleep(Duration::from_millis(20));
        }
        let _ = daemon.kill();
        let _ = daemon.wait();
    }
}

fn lines(text: &str) -> Vec<Value> {
    text.lines()
        .map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("{e} in {line:?}")))
        .collect()
}

fn in_process(args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_verlet"))
        .arg("--mock")
        .args(args)
        .output()
        .expect("could not launch verlet");
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn only_attach_starts_the_service() {
    let service = Service::idle();
    assert_eq!(service.sessions(), Vec::<Value>::new());
    assert_eq!(service.success(&["sessions"]), "");
    let local: Value = serde_json::from_str(&service.success(&["diagnostics", "--json"])).unwrap();
    assert_eq!(local["driver"]["version"], "0.32.0");
    let driver = verlet_core::probe::ProbeDriver::current();
    assert_eq!(local["driver"]["patched"], driver.patched);
    assert_eq!(local["driver"]["batch_enabled"], driver.batch_enabled);
    assert!(local.get("session").is_none());
    assert!(
        service
            .success(&["diagnostics"])
            .contains(if driver.patched {
                "Verlet patch"
            } else {
                "upstream"
            })
    );
    let stale = "00000000-0000-4000-8000-000000000000-1";
    service.error(
        &["diagnostics", "--session", stale, "--json"],
        1,
        "unknown_session",
    );
    service.error(
        &["read", "sim.speed", "--session", stale, "--json"],
        1,
        "unknown_session",
    );
    service.error(&["detach", stale, "--json"], 1, "unknown_session");

    // The first attach spawns a daemon. Captured stdout and stderr must
    // reach EOF before we detach, even though the daemon is still alive.
    let mut attach = service.command(&["--mock", "attach", "--json"]);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(attach.output());
    });
    let output = rx
        .recv_timeout(Duration::from_secs(15))
        .expect("attach did not close its output pipes while the daemon was running")
        .unwrap();
    assert!(
        output.status.success() && output.stderr.is_empty(),
        "{output:?}"
    );
    let attached: Value = serde_json::from_slice(&output.stdout).unwrap();
    let id = attached["session"].as_str().expect("session ID").to_owned();
    assert_eq!(attached["target"], "sim-1");
    service.error(
        &["diagnostics", "--session", &id, "--json"],
        1,
        "invalid_request",
    );
    assert_eq!(attached["access"], "user");
    assert_eq!(attached["keep"], true);

    // The attaching process has exited, and the session is still there.
    let listed = service.sessions();
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0]["session"], id.as_str());
    assert_eq!(listed[0]["target"], "sim-1");
    assert!(service.success(&["sessions"]).contains(&id));

    let detached: Value =
        serde_json::from_str(&service.success(&["detach", &id, "--json"])).unwrap();
    assert_eq!(detached, json!({"detached": true, "session": id}));
    assert_eq!(service.sessions(), Vec::<Value>::new());
    // The service is still running, so it can tell a detached session from none.
    service.error(&["detach", &id, "--json"], 1, "unknown_session");
    service.error(
        &["watch", "sim.speed", "--session", &id, "--jsonl"],
        1,
        "unknown_session",
    );
}

#[test]
fn session_output_matches_the_in_process_commands() {
    let service = Service::started(&[]);
    let id = service.attach_mock();

    // A fresh mock starts its schedule at zero in both places.
    let watch = [
        "watch",
        "sim.speed",
        "--rate",
        "100",
        "--count",
        "5",
        "--jsonl",
    ];
    let shared = service.success(&[&watch[..], &["--session", &id]].concat());
    assert_eq!(shared, in_process(&watch));
    assert_eq!(lines(&shared).len(), 8, "{shared}");

    let selected = [
        "watch",
        "motor.state",
        "--select",
        "speed",
        "--count",
        "2",
        "--jsonl",
    ];
    let fresh = service.attach_mock();
    assert_eq!(
        service.success(&[&selected[..], &["--session", &fresh]].concat()),
        in_process(&selected)
    );

    // Text output has the same shape. The values depend on when each ran.
    let text = service.success(&["watch", "sim.counter", "--count", "2", "--session", &id]);
    let local = in_process(&["watch", "sim.counter", "--count", "2"]);
    assert_eq!(text.lines().count(), local.lines().count(), "{text}");

    for read in [
        &["read", "motor.config", "--json"][..],
        &["read", "motor.config", "--select", "gains.kp", "--json"],
        &["read", "motor.config"],
        &["read", "motor.config", "sim.limits", "--batch", "--json"],
    ] {
        let fresh = service.attach_mock();
        let shared = service.run(&[read, &["--session", &fresh]].concat());
        let local = Command::new(env!("CARGO_BIN_EXE_verlet"))
            .arg("--mock")
            .args(read)
            .output()
            .unwrap();
        assert_eq!(
            shared.status.code(),
            local.status.code(),
            "{read:?}: {shared:?}"
        );
        assert_eq!(
            String::from_utf8_lossy(&shared.stdout),
            String::from_utf8_lossy(&local.stdout),
            "{read:?}: {shared:?}"
        );
        assert_eq!(
            String::from_utf8_lossy(&shared.stderr),
            String::from_utf8_lossy(&local.stderr),
            "{read:?}"
        );
    }

    service.error(
        &["read", "missing", "--session", &id, "--json"],
        1,
        "unknown_capability",
    );
    service.error(
        &[
            "watch",
            "sim.speed",
            "--rate",
            "5000",
            "--session",
            &id,
            "--jsonl",
        ],
        1,
        "invalid_rate",
    );
}

#[test]
fn two_processes_watch_one_session_and_one_can_die() {
    let service = Service::started(&[]);
    let id = service.attach_mock();
    let watch = |count: &str| {
        let mut child = service
            .command(&[
                "watch",
                "sim.counter",
                "--rate",
                "200",
                "--count",
                count,
                "--jsonl",
                "--session",
                &id,
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        (child, out)
    };
    let (mut doomed, mut doomed_out) = watch("100000");
    let (survivor, survivor_out) = watch("400");

    // Wait until the first watcher is streaming, then kill it mid-stream.
    let mut line = String::new();
    for _ in 0..20 {
        line.clear();
        assert_ne!(doomed_out.read_line(&mut line).unwrap(), 0);
    }
    doomed.kill().unwrap();
    doomed.wait().unwrap();

    let records: Vec<Value> = survivor_out
        .lines()
        .map(|line| serde_json::from_str(&line.unwrap()).unwrap())
        .collect();
    let output = survivor.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let samples: Vec<&Value> = records.iter().filter(|r| r["kind"] == "sample").collect();
    assert_eq!(samples.len(), 400, "the survivor lost or gained records");
    assert!(
        records.iter().all(|r| r["kind"] != "gap"),
        "the survivor saw a gap"
    );
    // Consecutive slots, 5 ms apart: nothing was skipped while the other died.
    let times: Vec<u64> = samples
        .iter()
        .map(|s| s["time_us"].as_str().unwrap().parse().unwrap())
        .collect();
    assert!(times.windows(2).all(|w| w[1] - w[0] == 5000), "{times:?}");

    // The session outlives both watchers, and a later reader shares it.
    assert_eq!(service.sessions().len(), 1);
    service.success(&["read", "sim.speed", "--session", &id, "--json"]);
}

#[test]
fn detaching_ends_a_running_watch_with_a_typed_error() {
    let service = Service::started(&[]);
    let id = service.attach_mock();
    let mut watcher = service
        .command(&[
            "watch",
            "sim.speed",
            "--rate",
            "100",
            "--jsonl",
            "--session",
            &id,
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = BufReader::new(watcher.stdout.take().unwrap());
    let mut line = String::new();
    for _ in 0..5 {
        line.clear();
        assert_ne!(out.read_line(&mut line).unwrap(), 0);
    }
    service.success(&["detach", &id]);
    let output = watcher.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let error: Value = serde_json::from_slice(&output.stderr).expect("typed error");
    assert!(
        error["code"].is_string() && error["message"].is_string(),
        "{error}"
    );
}

#[test]
fn an_swd_attach_is_shared_like_the_mock() {
    let service = Service::started(&["--fake-probes"]);
    let layout = [
        "--chip",
        "STM32H723VG",
        "--target",
        "bench",
        "--probe",
        "1209:4853:cli-swd",
        "--f32",
        "drive.speed:0x24000000:rad/s:100",
        "--memory",
        "drive.flags:u32:0x24000004",
    ];
    let attached: Value =
        serde_json::from_str(&service.success(&[&layout[..], &["attach", "--json"]].concat()))
            .unwrap();
    let id = attached["session"].as_str().unwrap().to_owned();
    assert_eq!(attached["target"], "bench");
    assert_eq!(attached["transport"], "swd");

    let mut watcher = service
        .command(&[
            "watch",
            "drive.speed",
            "--rate",
            "100",
            "--jsonl",
            "--session",
            &id,
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stream = BufReader::new(watcher.stdout.take().unwrap());
    let mut line = String::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        line.clear();
        assert_ne!(stream.read_line(&mut line).unwrap(), 0);
        let row: Value = serde_json::from_str(&line).unwrap();
        assert!(Instant::now() < deadline, "no complete diagnostics window");
        if row["kind"] == "sample"
            && row["sequence"].as_str().unwrap().parse::<u64>().unwrap() >= 110
        {
            break;
        }
    }
    let stats: Value =
        serde_json::from_str(&service.success(&["diagnostics", "--session", &id, "--json"]))
            .unwrap();
    let human = service.success(&["diagnostics", "--session", &id]);
    watcher.kill().unwrap();
    watcher.wait().unwrap();
    assert_eq!(stats["session"], id);
    assert_eq!(
        stats["driver"]["patched"],
        verlet_core::probe::ProbeDriver::current().patched
    );
    assert_eq!(stats["batch_active"], false);
    assert_eq!(stats["mode"], "mem-ap");
    assert_eq!(stats["speed_khz"], 4000);
    assert_eq!(stats["requested_khz"], Value::Null);
    assert_eq!(stats["read_errors"], "0");
    assert!(
        stats["payload_bytes_per_sec"]
            .as_str()
            .unwrap()
            .parse::<u64>()
            .unwrap()
            > 0
    );
    assert!(
        stats["read_busy_us_per_sec"]
            .as_str()
            .unwrap()
            .parse::<u64>()
            .unwrap()
            <= 1_000_000
    );
    assert_eq!(stats["sources"].as_array().unwrap().len(), 1);
    let source = &stats["sources"][0];
    assert_eq!(source["capability"], "drive.speed");
    assert_eq!(source["requested_hz"], 100);
    assert!(source["effective_hz"].as_u64().unwrap() > 0);
    assert!(source["samples"].is_string() && source["missed"].is_string());
    assert!(
        human.contains("drive.speed") && human.contains("read busy"),
        "{human}"
    );

    // The service holds the probe, so a second attach cannot open it.
    service.error(
        &[&layout[..], &["attach", "--json"]].concat(),
        1,
        "probe_busy",
    );

    let reading: Value = serde_json::from_str(&service.success(&[
        "read",
        "drive.speed",
        "--session",
        &id,
        "--json",
    ]))
    .unwrap();
    assert_eq!(reading["capability"], "drive.speed");
    assert_eq!(reading["target"], "bench");
    let records = lines(&service.success(&[
        "watch",
        "drive.speed",
        "--rate",
        "100",
        "--count",
        "3",
        "--jsonl",
        "--session",
        &id,
    ]));
    // A host poll can miss its deadline on a busy runner. --count includes
    // those gap records. Other gaps still indicate a failure in this test.
    let events: Vec<_> = records
        .iter()
        .filter(|r| r["kind"] == "sample" || r["kind"] == "gap")
        .collect();
    assert_eq!(events.len(), 3, "{records:?}");
    assert!(events.iter().any(|r| r["kind"] == "sample"), "{events:?}");
    for gap in events.iter().filter(|r| r["kind"] == "gap") {
        assert_eq!(gap["code"], "late_poll", "{gap}");
    }
    // A layout entry without a rate limit is readable but not watchable.
    service.success(&["read", "drive.flags", "--session", &id, "--json"]);
    service.error(
        &[
            "watch",
            "drive.flags",
            "--count",
            "1",
            "--jsonl",
            "--session",
            &id,
        ],
        1,
        "unsupported_operation",
    );
    service.error(
        &[
            "watch",
            "drive.speed",
            "--rate",
            "500",
            "--count",
            "1",
            "--jsonl",
            "--session",
            &id,
        ],
        1,
        "invalid_rate",
    );

    // Detaching releases the probe for the next attach.
    service.success(&["detach", &id]);
    let again = service.success(&[&layout[..], &["attach"]].concat());
    assert_ne!(again.trim_end(), id);
}

#[test]
fn the_service_commands_reject_options_they_cannot_honor() {
    let service = Service::idle();
    let id = "00000000-0000-4000-8000-000000000000-1";
    for args in [
        &["--mock", "read", "sim.speed", "--session", id][..],
        &["--mock", "watch", "sim.speed", "--session", id],
        &["--target", "sim-1", "read", "sim.speed", "--session", id],
        &["--chip", "STM32H723VG", "sessions"],
        &["--mock", "sessions"],
        &["--chip", "STM32H723VG", "diagnostics"],
        &["--mock", "diagnostics"],
        &["--mock", "detach", id],
        &["read", "sim.speed", "--session", "not-a-session"],
        // An SWD attach needs the same exact layout as a direct command.
        &["attach"],
        &[
            "--chip",
            "STM32H723VG",
            "--f32",
            "a:0x24000000:rad/s",
            "attach",
        ],
    ] {
        let output = service.run(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?}: {output:?}");
    }
    // None of the rejected commands started a service.
    assert_eq!(service.sessions(), Vec::<Value>::new());
    let help = String::from_utf8(service.run(&["--help"]).stdout).unwrap();
    for command in ["attach", "detach", "sessions"] {
        assert!(help.contains(command), "{help}");
    }
    assert!(!help.contains("daemon"), "{help}");
}

#[test]
fn recording_jobs_outlive_the_start_command_and_replay_after_stop() {
    let service = Service::started(&[]);
    let id = service.attach_mock();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("background.mcap");
    let file = path.to_str().unwrap();
    let start = [
        "record",
        "motor.state",
        "--select",
        "speed",
        "--binding",
        "telemetry",
        "--rate",
        "200",
        "--session",
        &id,
        "-o",
        file,
        "--json",
    ];
    let job: Value = serde_json::from_str(&service.success(&start)).unwrap();
    assert_eq!(job["state"], "running");
    assert_eq!(job["session"], id);
    let key = job["job"].as_str().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let info: Value = serde_json::from_str(&service.success(&[
            "recordings",
            "--session",
            &id,
            "--status",
            key,
            "--json",
        ]))
        .unwrap();
        if info["samples"].as_str().unwrap().parse::<u64>().unwrap() > 0 {
            break;
        }
        assert!(Instant::now() < deadline);
        sleep(Duration::from_millis(10));
    }
    assert!(
        service
            .success(&["recordings", "--session", &id])
            .contains(key)
    );
    let finished: Value = serde_json::from_str(&service.success(&[
        "recordings",
        "--session",
        &id,
        "--stop",
        key,
        "--json",
    ]))
    .unwrap();
    assert_eq!(finished["state"], "complete");
    let movie = verlet_recording::Recording::open(&path).unwrap();
    assert_eq!(movie.streams()[0].id.as_str(), "motor.state");
    assert_eq!(movie.streams()[0].selection.len(), 1);
    assert_eq!(movie.streams()[0].rate_hz, 200);
    assert_eq!(movie.streams()[0].binding.as_str(), "telemetry");
    assert!(!movie.seek(0).is_empty());
    let bytes = std::fs::read(&path).unwrap();
    service.error(&start, 1, "io_error");
    assert_eq!(bytes, std::fs::read(&path).unwrap());

    let limited = dir.path().join("limited.mcap");
    let start = [
        "record",
        "sim.speed",
        "sim.counter",
        "--count",
        "3",
        "--rate",
        "100",
        "--session",
        &id,
        "-o",
        limited.to_str().unwrap(),
        "--json",
    ];
    let job: Value = serde_json::from_str(&service.success(&start)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let jobs: Vec<Value> =
            serde_json::from_str(&service.success(&["recordings", "--session", &id, "--json"]))
                .unwrap();
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs[1]["job"], job["job"]);
        if jobs[1]["state"] == "complete" {
            break;
        }
        assert!(Instant::now() < deadline);
        sleep(Duration::from_millis(10));
    }
    assert_eq!(
        verlet_recording::Recording::open(&limited)
            .unwrap()
            .seek(0)
            .len(),
        6
    );
    let invalid = dir.path().join("invalid.mcap");
    let bad = [
        "record",
        "sim.speed",
        "--rate",
        "0",
        "--session",
        &id,
        "-o",
        invalid.to_str().unwrap(),
        "--json",
    ];
    assert!(!service.run(&bad).status.success());
    assert!(!invalid.exists());
    service.success(&["detach", &id]);
}

#[test]
fn shared_catalog_adds_reads_and_preserves_sdk_operation_exposure() {
    let service = Service::started(&["--fake-probes"]);
    let attach = |fixture: &str| {
        service
            .success(&[
                "--elf",
                &format!(
                    "{}/../verlet-firmware/tests/fixtures/{fixture}.elf",
                    env!("CARGO_MANIFEST_DIR")
                ),
                "--chip",
                "STM32H723VG",
                "--probe",
                "1209:4853:catalog",
                "attach",
            ])
            .trim()
            .to_string()
    };
    let capabilities = |id: &str| {
        serde_json::from_str::<Value>(&service.success(&[
            "capabilities",
            "--session",
            id,
            "--check",
            "--json",
        ]))
        .unwrap()
    };
    let id = attach("swd");
    let rows = capabilities(&id);
    assert_eq!(rows[0]["bindings"][2]["id"], "swd-parameter");
    assert_eq!(rows[0]["operations"][2]["input"]["max"], 2.);
    assert_eq!(
        rows[1]["operations"][2]["input"]["choices"],
        json!([-1., 1.])
    );
    let reply: Value = serde_json::from_str(&service.success(&[
        "add-signals",
        "--session",
        &id,
        "--memory",
        "bench.ticks:u32:0x24001000::100",
        "--json",
    ]))
    .unwrap();
    assert_eq!(reply["signals"], json!(["bench.ticks"]));
    assert_eq!(
        capabilities(&id).as_array().unwrap().last().unwrap()["id"],
        "bench.ticks"
    );
    service.success(&["read", "bench.ticks", "--session", &id]);
    service.error(
        &[
            "add-signals",
            "--session",
            &id,
            "--memory",
            "unaligned:u32:0x24000001",
            "--json",
        ],
        1,
        "invalid_metadata",
    );
    service.success(&["detach", &id]);

    let id = attach("motor");
    let rows = capabilities(&id);
    let kp = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "motor.kp")
        .unwrap();
    assert_eq!(kp["operations"].as_array().unwrap().len(), 1);
    assert_eq!(kp["operations"][0]["operation"], "read");
    service.success(&["detach", &id]);
}

#[test]
fn sdk_identity_is_checked_by_the_daemon_before_publication() {
    let service = Service::started(&["--fake-probes"]);
    let image = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../verlet-firmware/tests/fixtures/identity.elf"
    );
    service.error(
        &[
            "--elf",
            image,
            "--chip",
            "STM32H723VG",
            "--probe",
            "1209:4853:catalog-identity",
            "attach",
            "--json",
        ],
        1,
        "identity_unavailable",
    );
    assert!(service.sessions().is_empty());
}

#[test]
fn tuning_writes_reach_live_journal_and_recording_once() {
    let service = Service::started(&[]);
    let id = service
        .success(&["--mock", "--target", "pi-demo", "attach"])
        .trim()
        .to_string();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("step.mcap");
    let job: Value = serde_json::from_str(&service.success(&[
        "record",
        "motor.state",
        "--session",
        &id,
        "--rate",
        "100",
        "-o",
        path.to_str().unwrap(),
        "--json",
    ]))
    .unwrap();
    let mut watcher = service
        .command(&["journal", "--session", &id, "--count", "1", "--jsonl"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stream = BufReader::new(watcher.stdout.take().unwrap());
    let mut line = String::new();
    assert_ne!(stream.read_line(&mut line).unwrap(), 0);
    assert_eq!(
        serde_json::from_str::<Value>(&line).unwrap()["kind"],
        "journal"
    );

    let base = r#"{"kp":0.5,"ki":10}"#;
    let next = r#"{"kp":1.2,"ki":10}"#;
    let run = |expected: &str, value: &str| -> Value {
        serde_json::from_str(&service.success(&[
            "write",
            "motor.config",
            value,
            "--session",
            &id,
            "--expect",
            expected,
            "--json",
        ]))
        .unwrap()
    };
    service.error(
        &[
            "write",
            "motor.config",
            r#"{"kp":101,"ki":10}"#,
            "--session",
            &id,
            "--expect",
            base,
            "--json",
        ],
        2,
        "invalid_arguments",
    );
    service.error(
        &[
            "write",
            "motor.config",
            r#"{"kp":1}"#,
            "--session",
            &id,
            "--expect",
            base,
            "--json",
        ],
        2,
        "invalid_arguments",
    );
    assert_eq!(run(base, base)["status"], "unchanged");
    assert_eq!(run(base, next)["status"], "verified");
    assert_eq!(run(next, next)["status"], "unchanged");
    service.error(
        &[
            "write",
            "motor.config",
            base,
            "--session",
            &id,
            "--expect",
            base,
            "--json",
        ],
        1,
        "parameter_conflict",
    );
    service.error(
        &["invoke", "motor.config", base, "--session", &id, "--json"],
        1,
        "unsupported_operation",
    );
    service.success(&[
        "recordings",
        "--session",
        &id,
        "--stop",
        job["job"].as_str().unwrap(),
    ]);
    service.success(&["detach", &id]);
    assert!(watcher.wait().unwrap().success());
    line.clear();
    assert_ne!(stream.read_line(&mut line).unwrap(), 0);
    let change: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(change["capability"], "motor.config");
    assert_eq!(change["sequence"], "0");
    assert_eq!(change["outcome"], "acknowledged");
    assert_eq!(change["checked"]["before"]["value"]["kp"], 0.5);
    let recording = verlet_recording::Recording::open(path).unwrap();
    assert_eq!(recording.changes().len(), 1);
    let replay = service.success(&[
        "replay",
        dir.path().join("step.mcap").to_str().unwrap(),
        "--instant",
        "--jsonl",
    ]);
    let mut replayed = lines(&replay)
        .into_iter()
        .find(|v| v["kind"] == "write")
        .unwrap();
    replayed.as_object_mut().unwrap().remove("elapsed_us");
    assert_eq!(replayed, change);
}
