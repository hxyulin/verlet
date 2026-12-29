//! Real `verlet` processes sharing sessions through the service.
//!
//! Every test uses its own endpoint, so it never meets a service the user
//! runs. No test in this file enumerates or opens a physical probe.

#![cfg(feature = "mock")]

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::thread::sleep;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

#[path = "service/board.rs"]
mod board;
#[path = "service/can.rs"]
mod can;
#[cfg(unix)]
#[path = "service/fetch.rs"]
mod fetch;
#[path = "service/mock_profile.rs"]
mod mock_profile;
#[cfg(unix)]
#[path = "service/serial.rs"]
mod serial;
#[path = "service/tuning.rs"]
mod tuning;

/// A fake probe's RAM with two RTT up channels that hold pending bytes.
#[path = "fixtures/rtt/mod.rs"]
mod rtt;

#[test]
fn serial_options_are_checked_before_the_service_starts() {
    let service = Service::idle();
    for args in [
        &["--baud", "115200", "capabilities"][..],
        &["--serial", "unused", "attach", "--baud", "0"],
        &["--serial", "unused", "attach", "--baud", "12000001"],
        &["--serial", "unused", "attach", "--mock"],
        &["attach", "--console"],
        &["attach", "--serial", "unused", "--rtt", "--console"],
        &["--serial", "unused", "--chip", "board", "capabilities"],
        &["--serial", "unused", "capabilities", "--catalog"],
        &["--serial", "unused", "sessions"],
        &["trace", "-o", "tasks.mcap"],
        &[
            "--serial",
            "unused",
            "trace",
            "-o",
            "tasks.mcap",
            "--duration-ms",
            "0",
        ],
        &[
            "--serial",
            "unused",
            "trace",
            "-o",
            "tasks.mcap",
            "--session",
            "00000000-0000-0000-0000-000000000000-1",
        ],
        &[
            "--serial",
            "unused",
            "read",
            "speed",
            "--memory",
            "speed:u32:0x20000000",
        ],
        &["--serial", "unused", "probes"],
    ] {
        service.error(&[args, &["--json"]].concat(), 2, "invalid_arguments");
    }
    for args in [
        &["console"][..],
        &["console", "--serial", "unused", "--chip", "board"],
        &["console", "--serial", "unused", "--format", "defmt"],
        &[
            "console",
            "--serial",
            "unused",
            "--session",
            "00000000-0000-0000-0000-000000000000-1",
        ],
        &["console", "--serial", "unused", "--channel", "0"],
    ] {
        service.error(&[args, &["--jsonl"]].concat(), 2, "invalid_arguments");
    }
    assert!(
        verlet_daemon::connect(&verlet_daemon::Endpoint::named(&*service.endpoint))
            .unwrap()
            .is_none()
    );
}

#[test]
fn task_replay_preserves_target_time_loss_and_failure_without_a_session() {
    use verlet_recording::{
        TraceWriter,
        verlet_trace::{Event, Kind, TaskInfo},
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tasks.mcap");
    let mut writer = TraceWriter::create(&path, "bench").unwrap();
    writer
        .task(TaskInfo {
            task: 7,
            name: "control",
            period_us: Some(1000),
            deadline_us: Some(250),
        })
        .unwrap();
    for kind in [Kind::Ready(7), Kind::Lost(4)] {
        writer
            .event(Event {
                time_us: u64::MAX,
                executor: 3,
                kind,
            })
            .unwrap();
    }
    writer
        .finish_with_failure("disconnected", "cable removed")
        .unwrap();

    let service = Service::idle();
    let args = ["replay", path.to_str().unwrap(), "--tasks", "--instant"];
    let rows = lines(&service.success(&[&args[..], &["--jsonl"]].concat()));
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[0], json!({"kind":"trace", "target":"bench"}));
    assert_eq!(rows[1]["name"], "control");
    assert_eq!(rows[1]["deadline_us"], 250);
    assert_eq!(rows[2]["kind"], "ready");
    assert_eq!(rows[2]["task"], 7);
    assert_eq!(rows[2]["executor"], 3);
    assert_eq!(rows[2]["time_us"], u64::MAX.to_string());
    assert_eq!(rows[2]["elapsed_us"], rows[1]["elapsed_us"]);
    assert_eq!(rows[3]["kind"], "lost");
    assert_eq!(rows[3]["count"], 4);
    assert_eq!(rows[4]["code"], "disconnected");
    // A file with just the trace needs no channel selection.
    let text = service.success(&[
        "replay",
        path.to_str().unwrap(),
        "--instant",
        "--count",
        "1",
    ]);
    assert!(text.contains("control") && text.contains("ready 0x00000007"));
    assert!(!text.contains("lost"));
}

#[test]
fn trace_requires_a_serial_source_and_never_overwrites_a_file() {
    let service = Service::started(&[]);
    let id = service.attach_mock();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tasks.mcap");
    let args = [
        "trace",
        "--session",
        &id,
        "-o",
        path.to_str().unwrap(),
        "--json",
    ];
    service.error(&args, 1, "trace_unsupported");
    assert!(!path.exists());
    std::fs::write(&path, b"keep").unwrap();
    service.error(&args, 1, "io_error");
    assert_eq!(std::fs::read(path).unwrap(), b"keep");
}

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
        service.launch(extra);
        service
    }

    fn launch(&mut self, extra: &[&str]) {
        let daemon = self
            .command(&["daemon", "--idle-ms", "300"])
            .args(extra)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("could not launch the service");
        self.daemon = Some(daemon);
        self.wait_for_start();
    }

    fn wait_for_start(&self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        let endpoint = verlet_daemon::Endpoint::named(&*self.endpoint);
        while !matches!(verlet_daemon::connect(&endpoint), Ok(Some(_))) {
            assert!(Instant::now() < deadline, "the service did not start");
            sleep(Duration::from_millis(20));
        }
    }

    /// Kill the service and start another on the same endpoint. The new
    /// instance holds none of the earlier sessions.
    fn restart(&mut self) {
        let mut daemon = self.daemon.take().expect("a started service");
        daemon.kill().unwrap();
        daemon.wait().unwrap();
        self.launch(&[]);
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

// --count includes missed deadlines on a busy host. Require a real sample
// and reject every gap other than a late poll.
fn poll_samples(records: &[Value], count: usize) -> Vec<&Value> {
    let samples: Vec<_> = records.iter().filter(|r| r["kind"] == "sample").collect();
    let mut gaps = 0;
    for gap in records.iter().filter(|r| r["kind"] == "gap") {
        assert_eq!(gap["code"], "late_poll", "{gap}");
        gaps += 1;
    }
    assert_eq!(samples.len() + gaps, count, "{records:?}");
    assert!(!samples.is_empty(), "{records:?}");
    samples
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
        &["read", "motor.config", "--select", "kp", "--json"],
        &["read", "motor.config"],
        &["read", "motor.config", "sim.speed", "--batch", "--json"],
    ] {
        let fresh = service.attach_mock();
        let shared = service.success(&[read, &["--session", &fresh]].concat());
        assert_eq!(shared, in_process(read), "{read:?}");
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
    poll_samples(&records, 3);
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
fn status_follows_a_recording_past_the_end_of_its_session() {
    let service = Service::idle();
    let json = |args: &[&str]| -> Value {
        serde_json::from_str(&service.success(&[&["status", "--json"], args].concat())).unwrap()
    };
    assert_eq!(
        json(&[]),
        json!({"daemon_running": false, "sessions": [], "recordings": []})
    );
    let mut service = service;
    service.launch(&[]);
    let service = service;
    let json = |args: &[&str]| -> Value {
        serde_json::from_str(&service.success(&[&["status", "--json"], args].concat())).unwrap()
    };
    let id = service.attach_mock();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("status.mcap");
    let started = service.success(&[
        "record",
        "motor.state",
        "--session",
        &id,
        "-o",
        path.to_str().unwrap(),
    ]);
    let job = started.split_whitespace().next().unwrap();
    assert!(started.contains(&format!("verlet status --job {job}")));
    let ready = json(&["--job", job, "--wait", "data"]);
    assert_eq!(ready["sessions"][0]["session"], id);
    let row = &ready["recordings"][0];
    assert_eq!(row["session_state"], "running");
    assert!(row["last_sample_age_ms"].is_u64() && row["elapsed_ms"].is_u64());
    assert!(row["ended_age_ms"].is_null() && row["stop_reason"].is_null());
    let end = ["status", "--job", job, "--wait", "end", "--timeout-ms", "1"];
    let output = service.run(&[&end[..], &["--json"]].concat());
    assert_eq!(output.status.code(), Some(1));
    let shown: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(shown["recordings"][0]["state"], "running");
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["code"], "timeout");

    service.success(&["detach", &id]);
    // The service would otherwise be idle for long enough to exit.
    sleep(Duration::from_millis(700));
    let ended = json(&["--session", &id]);
    assert_eq!(ended["sessions"], json!([]));
    let row = &ended["recordings"][0];
    assert_eq!(row["session_state"], "ended");
    assert_eq!(row["state"], "complete");
    assert_eq!(row["stop_reason"], "detached");
    assert!(row["ended_age_ms"].is_u64());
    assert_eq!(
        json(&["--job", job, "--wait", "end"])["recordings"][0]["job"],
        job
    );
    assert!(service.success(&["status"]).contains("session"));
    service.error(
        &[
            "status",
            "--job",
            "00000000-0000-4000-8000-000000000000",
            "--json",
        ],
        1,
        "unknown_recording",
    );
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

/// One `verlet mcp --session` process and the replies it has sent.
struct Mcp {
    child: Child,
    input: Option<ChildStdin>,
    replies: mpsc::Receiver<Value>,
    next: u64,
}

impl Mcp {
    fn start(service: &Service, session: &str) -> Self {
        Self::start_with(service, &["mcp", "--session", session])
    }

    fn start_with(service: &Service, args: &[&str]) -> Self {
        let mut child = service
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("could not launch the adapter");
        let output = BufReader::new(child.stdout.take().unwrap());
        let (lines, replies) = mpsc::channel();
        std::thread::spawn(move || {
            for line in output.lines().map_while(Result::ok) {
                let message = serde_json::from_str(&line).expect("a JSON-RPC message");
                if lines.send(message).is_err() {
                    break;
                }
            }
        });
        let mut mcp = Self {
            input: child.stdin.take(),
            child,
            replies,
            next: 0,
        };
        let hello = mcp.request(
            "initialize",
            json!({"protocolVersion":"2025-11-25","clientInfo":{"name":"test","version":"1"},"capabilities":{}}),
        );
        assert_eq!(hello["result"]["serverInfo"]["name"], "verlet", "{hello}");
        mcp.notify("notifications/initialized", json!({}));
        mcp
    }

    fn write(&mut self, message: Value) {
        writeln!(self.input.as_mut().expect("an open adapter"), "{message}").unwrap();
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.write(json!({"jsonrpc":"2.0","method":method,"params":params}));
    }

    /// Send a request and return its ID without waiting.
    fn send(&mut self, method: &str, params: Value) -> u64 {
        self.next += 1;
        self.write(json!({"jsonrpc":"2.0","id":self.next,"method":method,"params":params}));
        self.next
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.send(method, params);
        self.reply(id)
    }

    fn reply(&mut self, id: u64) -> Value {
        loop {
            let reply = self
                .replies
                .recv_timeout(Duration::from_secs(20))
                .expect("the adapter did not answer");
            // An answer to a cancelled request may still arrive.
            if reply["id"] == id {
                return reply;
            }
        }
    }

    /// The structured result of a tool call, and whether the tool failed.
    fn call(&mut self, tool: &str, arguments: Value) -> (Value, bool) {
        let id = self.send("tools/call", json!({"name":tool,"arguments":arguments}));
        self.result(id, tool)
    }

    fn result(&mut self, id: u64, tool: &str) -> (Value, bool) {
        let reply = self.reply(id);
        assert!(reply.get("error").is_none(), "{tool}: {reply}");
        let result = &reply["result"];
        let structured = result["structuredContent"].clone();
        let text: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap())
            .expect("a JSON text fallback");
        assert_eq!(text, structured, "{tool}");
        let wire = structured.to_string().len();
        assert!(wire <= 64 * 1024, "{tool} returned {wire} bytes");
        (structured, result["isError"] == true)
    }

    fn ok(&mut self, tool: &str, arguments: Value) -> Value {
        let (result, failed) = self.call(tool, arguments);
        assert!(!failed, "{tool}: {result}");
        result
    }

    fn fails(&mut self, tool: &str, arguments: Value, code: &str) {
        let (result, failed) = self.call(tool, arguments);
        assert!(failed, "{tool}: {result}");
        assert_eq!(result["code"], code, "{tool}: {result}");
        assert!(result["message"].is_string(), "{tool}: {result}");
    }

    /// Closing stdin ends the adapter. The session keeps running.
    fn close(mut self) {
        drop(self.input.take());
        assert!(self.child.wait().unwrap().success());
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

const SESSION_TOOLS: [&str; 5] = [
    "session_status",
    "session_list_signals",
    "session_read",
    "session_sample",
    "session_history",
];

/// One valid call of each session tool.
fn session_calls() -> [(&'static str, Value); 5] {
    [
        ("session_status", json!({})),
        ("session_history", json!({})),
        ("session_list_signals", json!({})),
        ("session_read", json!({"capabilities":["sim.speed"]})),
        (
            "session_sample",
            json!({"capability":"sim.speed","rate_hz":10,"count":1}),
        ),
    ]
}

#[test]
fn mcp_session_tools_return_the_cli_records() {
    let service = Service::started(&[]);
    let id = service.attach_mock();
    let mut mcp = Mcp::start(&service, &id);

    let listed = mcp.request("tools/list", json!({}));
    let tools = listed["result"]["tools"].as_array().unwrap();
    let names: Vec<_> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, SESSION_TOOLS);
    for tool in tools {
        assert_eq!(tool["annotations"]["readOnlyHint"], true, "{tool}");
        assert_eq!(tool["annotations"]["destructiveHint"], false, "{tool}");
        assert_eq!(tool["inputSchema"]["additionalProperties"], false, "{tool}");
    }

    // The session row of `verlet sessions`, without the daemon's bookkeeping.
    let mut row = service.sessions().remove(0);
    for key in ["state", "access", "keep"] {
        row.as_object_mut().unwrap().remove(key);
    }
    // A mock has a catalog and no session actions.
    row["actions"] = json!([]);
    assert_eq!(mcp.ok("session_status", json!({})), row);

    let catalog: Value =
        serde_json::from_str(&service.success(&["capabilities", "--session", &id, "--json"]))
            .unwrap();
    let catalog = catalog.as_array().unwrap();
    let mut paged = Vec::new();
    loop {
        let page = mcp.ok("session_list_signals", json!({"offset": paged.len()}));
        assert_eq!(page["target"], "sim-1");
        assert_eq!(page["total"], catalog.len());
        let rows = page["signals"].as_array().unwrap();
        assert!((1..=32).contains(&rows.len()), "{page}");
        paged.extend(rows.iter().cloned());
        match page["next_offset"].as_u64() {
            Some(next) => assert_eq!(next as usize, paged.len()),
            None => break,
        }
    }
    assert_eq!(&paged, catalog);
    let motors: Vec<_> = catalog
        .iter()
        .filter(|c| {
            [&c["id"], &c["path"]]
                .iter()
                .any(|s| s.as_str().unwrap().contains("motor"))
        })
        .cloned()
        .collect();
    assert!(!motors.is_empty() && motors.len() < catalog.len());
    let found = mcp.ok("session_list_signals", json!({"search":"MOTOR"}));
    assert_eq!(found["signals"], json!(motors));
    assert_eq!(found["total"], motors.len());
    assert!(found.get("next_offset").is_none());

    // A reading is the CLI record plus its clock. Only the time differs,
    // and with it the value of the counter.
    let timeless = |mut reading: Value| {
        let fields = reading.as_object_mut().unwrap();
        let time = fields.remove("time_us").expect("a time");
        assert!(time.as_str().unwrap().parse::<u64>().is_ok(), "{time}");
        if let Some(clock) = fields.remove("clock") {
            assert!(clock == "host" || clock == "target", "{clock}");
        }
        if fields["capability"] == "sim.counter" {
            let count = fields.remove("value").expect("a value");
            assert!(count.as_str().unwrap().parse::<u64>().is_ok(), "{count}");
        }
        reading
    };
    let cli = |args: &[&str]| -> Value {
        serde_json::from_str(&service.success(&[args, &["--session", &id, "--json"]].concat()))
            .unwrap()
    };
    let one = mcp.ok(
        "session_read",
        json!({"capabilities":["motor.config"],"select":"kp"}),
    );
    let readings = one["readings"].as_array().unwrap();
    assert_eq!(readings.len(), 1);
    assert!(readings[0]["clock"].is_string());
    assert_eq!(
        timeless(readings[0].clone()),
        timeless(cli(&["read", "motor.config", "--select", "kp"]))
    );
    let several = mcp.ok(
        "session_read",
        json!({"capabilities":["motor.config","sim.counter"]}),
    );
    let batch = cli(&["read", "motor.config", "sim.counter", "--batch"]);
    let expected: Vec<_> = batch
        .as_array()
        .unwrap()
        .iter()
        .cloned()
        .map(timeless)
        .collect();
    let readings: Vec<_> = several["readings"]
        .as_array()
        .unwrap()
        .iter()
        .cloned()
        .map(timeless)
        .collect();
    assert_eq!(readings.len(), 2);
    assert_eq!(readings, expected);

    mcp.fails(
        "session_read",
        json!({"capabilities":["missing"]}),
        "unknown_capability",
    );
    mcp.fails(
        "session_read",
        json!({"capabilities":["motor.config"],"select":"gains.kp"}),
        "invalid_selection",
    );
    mcp.fails(
        "session_sample",
        json!({"capability":"sim.speed","rate_hz":5000,"count":1}),
        "invalid_rate",
    );

    // A fresh mock starts its schedule at zero, so a sample is exactly the
    // records of the same watch in the CLI.
    for (arguments, watch) in [
        (
            json!({"capability":"sim.speed","rate_hz":100,"count":5}),
            &[
                "watch",
                "sim.speed",
                "--rate",
                "100",
                "--count",
                "5",
                "--jsonl",
            ][..],
        ),
        (
            json!({"capability":"motor.state","select":"speed","rate_hz":10,"count":2}),
            &[
                "watch",
                "motor.state",
                "--select",
                "speed",
                "--count",
                "2",
                "--jsonl",
            ],
        ),
    ] {
        let fresh = service.attach_mock();
        let mut adapter = Mcp::start(&service, &fresh);
        let sample = adapter.ok("session_sample", arguments);
        let mut records = sample["declaration"].as_array().unwrap().clone();
        assert_eq!(records.len(), 3);
        records.extend(sample["events"].as_array().unwrap().iter().cloned());
        assert_eq!(records, lines(&in_process(watch)));
        assert_eq!(sample["complete"], true);
        assert_eq!(sample["ended"], "count");
        adapter.close();
    }
    // The adapters are gone and every session is still attached.
    assert_eq!(service.sessions().len(), 3);
}

#[test]
fn an_mcp_sample_shares_the_schedule_of_a_cli_watch() {
    let service = Service::started(&[]);
    let id = service.attach_mock();
    let mut mcp = Mcp::start(&service, &id);
    let mut watcher = service
        .command(&[
            "watch",
            "sim.counter",
            "--rate",
            "200",
            "--count",
            "400",
            "--jsonl",
            "--session",
            &id,
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = BufReader::new(watcher.stdout.take().unwrap());
    let mut head = Vec::new();
    for _ in 0..20 {
        let mut line = String::new();
        assert_ne!(out.read_line(&mut line).unwrap(), 0);
        head.push(serde_json::from_str::<Value>(&line).unwrap());
    }

    // Join the live watch and keep draining its stdout while MCP collects.
    // The mock advances one tick per wakeup, even on a busy runner.
    let call = mcp.send(
        "tools/call",
        json!({"name":"session_sample","arguments":{
            "capability":"sim.counter","rate_hz":200,"count":40,"timeout_ms":10_000
        }}),
    );

    let records: Vec<Value> = head
        .into_iter()
        .chain(
            out.lines()
                .map(|line| serde_json::from_str(&line.unwrap()).unwrap()),
        )
        .collect();
    let output = watcher.wait_with_output().unwrap();
    assert!(
        output.status.success() && output.stderr.is_empty(),
        "{output:?}"
    );
    let (sample, failed) = mcp.result(call, "session_sample");
    assert!(!failed, "{sample}");
    let events = sample["events"].as_array().unwrap();
    assert_eq!(sample["ended"], "count", "received {} events", events.len());
    assert_eq!(sample["complete"], true);
    assert_eq!(events.len(), 40);
    // The CLI saw every slot while the agent sampled.
    assert_eq!(
        records.iter().filter(|r| r["kind"] == "sample").count(),
        400
    );
    assert!(records.iter().all(|r| r["kind"] != "gap"));
    assert_eq!(sample["declaration"][0], records[0]);
    assert_eq!(sample["declaration"][2], records[2]);

    // Both read one acquisition: the same instants carry the same values.
    // Sequence numbers are each reader's own.
    for (index, event) in events.iter().enumerate() {
        assert_eq!(event["kind"], "sample", "{event}");
        assert_eq!(event["sequence"], index.to_string());
        let shared = records
            .iter()
            .find(|r| r["kind"] == "sample" && r["time_us"] == event["time_us"])
            .unwrap_or_else(|| panic!("the CLI has no sample at {}", event["time_us"]));
        assert_eq!(shared["value"], event["value"]);
        assert_ne!(shared["sequence"], event["sequence"]);
    }
}

#[test]
fn an_mcp_sample_ends_at_its_timeout() {
    let service = Service::started(&[]);
    let id = service.attach_mock();
    let mut mcp = Mcp::start(&service, &id);
    let started = Instant::now();
    let sample = mcp.ok(
        "session_sample",
        json!({"capability":"sim.speed","rate_hz":1,"count":5,"timeout_ms":300}),
    );
    // Five samples at 1 Hz would take four seconds.
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(sample["complete"], false);
    assert_eq!(sample["ended"], "timeout");
    assert_eq!(sample["declaration"][1]["rate_hz"], 1);
    assert!(sample["events"].as_array().unwrap().len() < 5, "{sample}");
    // The watch is gone. The session and the adapter are not.
    mcp.ok("session_read", json!({"capabilities":["sim.speed"]}));
}

#[test]
fn cancelling_or_detaching_ends_an_mcp_sample_and_its_watch() {
    let service = Service::started(&["--fake-probes"]);
    let attached: Value = serde_json::from_str(&service.success(&[
        "--chip",
        "STM32H723VG",
        "--target",
        "bench",
        "--probe",
        "1209:4853:mcp-swd",
        "--f32",
        "drive.speed:0x24000000:rad/s:100",
        "attach",
        "--json",
    ]))
    .unwrap();
    let id = attached["session"].as_str().unwrap().to_owned();
    let mut mcp = Mcp::start(&service, &id);

    let status = mcp.ok("session_status", json!({}));
    assert_eq!(status["session"], id);
    assert_eq!(status["target"], "bench");
    assert_eq!(status["transport"], "swd");
    assert_eq!(status["probe"]["mode"], "mem-ap");
    assert_eq!(status["probe"]["speed_khz"], 4000);
    assert_eq!(
        status["probe"]["driver"]["patched"],
        verlet_core::probe::ProbeDriver::current().patched
    );
    assert!(status["probe"].get("session").is_none());

    // Another connection reports the sources the daemon is polling.
    let sources = || -> usize {
        let stats: Value =
            serde_json::from_str(&service.success(&["diagnostics", "--session", &id, "--json"]))
                .unwrap();
        stats["sources"].as_array().unwrap().len()
    };
    let wait_for = |count: usize| {
        let deadline = Instant::now() + Duration::from_secs(8);
        while sources() != count {
            assert!(Instant::now() < deadline, "expected {count} sources");
            sleep(Duration::from_millis(20));
        }
    };
    assert_eq!(sources(), 0);
    let started = Instant::now();
    let call = mcp.send(
        "tools/call",
        json!({"name":"session_sample","arguments":{
            "capability":"drive.speed","rate_hz":1,"count":512,"timeout_ms":10_000
        }}),
    );
    wait_for(1);
    mcp.notify(
        "notifications/cancelled",
        json!({"requestId": call, "reason": "test"}),
    );
    wait_for(0);
    // The adapter answers the next call well before the sample's timeout.
    mcp.ok("session_read", json!({"capabilities":["drive.speed"]}));
    assert!(
        started.elapsed() < Duration::from_secs(9),
        "{:?}",
        started.elapsed()
    );

    // Detaching ends a running sample with what it has and an explicit gap.
    let call = mcp.send(
        "tools/call",
        json!({"name":"session_sample","arguments":{
            "capability":"drive.speed","rate_hz":100,"count":512,"timeout_ms":10_000
        }}),
    );
    wait_for(1);
    service.success(&["detach", &id]);
    let (sample, failed) = mcp.result(call, "session_sample");
    assert!(!failed, "{sample}");
    assert_eq!(sample["complete"], false);
    assert_eq!(sample["ended"], "interrupted");
    let (end, received) = sample["events"].as_array().unwrap().split_last().unwrap();
    assert!(received.len() < 512);
    assert!(
        received.iter().all(|e| e["time_us"].is_string()),
        "{sample}"
    );
    assert_eq!(end["kind"], "gap");
    assert_eq!(end["code"], "disconnected", "{end}");
    assert_eq!(end["count"], Value::Null);
    assert_eq!(end["time_us"], Value::Null);
    let next: u64 = received
        .iter()
        .map(|e| e["count"].as_str().map_or(1, |n| n.parse().unwrap()))
        .sum();
    assert_eq!(end["sequence"], next.to_string());
    mcp.fails("session_status", json!({}), "unknown_session");
}

#[test]
fn mcp_session_tools_report_a_session_the_service_does_not_hold() {
    // No service runs, and the adapter does not start one.
    let idle = Service::idle();
    let stale = "00000000-0000-4000-8000-000000000000-1";
    let mut mcp = Mcp::start(&idle, stale);
    for (tool, arguments) in session_calls() {
        mcp.fails(tool, arguments, "unknown_session");
    }
    let endpoint = verlet_daemon::Endpoint::named(&*idle.endpoint);
    assert!(matches!(verlet_daemon::connect(&endpoint), Ok(None)));
    mcp.close();

    // A running service does not know an ID of another instance.
    let mut service = Service::started(&[]);
    let mut foreign = Mcp::start(&service, stale);
    for (tool, arguments) in session_calls() {
        foreign.fails(tool, arguments, "unknown_session");
    }

    // A detached session is unknown to an adapter that was using it.
    let detached = service.attach_mock();
    let mut mcp = Mcp::start(&service, &detached);
    for (tool, arguments) in session_calls() {
        mcp.ok(tool, arguments);
    }
    service.success(&["detach", &detached]);
    for (tool, arguments) in session_calls() {
        mcp.fails(tool, arguments, "unknown_session");
    }

    // After a restart the adapter reconnects and finds its session gone. It
    // never follows a new session of the same target.
    let lost = service.attach_mock();
    let mut mcp = Mcp::start(&service, &lost);
    mcp.ok("session_status", json!({}));
    service.restart();
    let replacement = service.attach_mock();
    assert_ne!(replacement, lost);
    for (tool, arguments) in session_calls() {
        mcp.fails(tool, arguments, "unknown_session");
    }
    let mut current = Mcp::start(&service, &replacement);
    assert_eq!(
        current.ok("session_status", json!({}))["session"],
        replacement
    );
}

#[test]
fn mcp_session_refuses_writes_and_other_tools() {
    let service = Service::started(&[]);
    let id = service.attach_mock();
    let mut mcp = Mcp::start(&service, &id);
    let before = service.success(&["read", "motor.config", "--session", &id]);

    for tool in [
        "session_read_parameter",
        "session_write",
        "session_invoke",
        "session_recent_writes",
        "session_record_start",
        "session_recordings",
        "session_record_stop",
    ] {
        mcp.fails(
            tool,
            json!({"capability":"motor.config","value":"1","expect":"0","input":"1","name":"trial","streams":["sim.speed"]}),
            "permission_denied",
        );
    }
    assert_eq!(
        service.success(&["read", "motor.config", "--session", &id]),
        before
    );
    assert_eq!(
        service
            .success(&["recordings", "--session", &id, "--json"])
            .trim(),
        "[]"
    );

    // Desktop tools, another session and arguments outside the schema are
    // protocol errors. Nothing reaches the service.
    for (tool, arguments) in [
        ("desktop_list_views", json!({})),
        ("session_attach", json!({})),
        (
            "session_status",
            json!({"session": "00000000-0000-4000-8000-000000000000-1"}),
        ),
        ("session_read", json!({"capabilities": []})),
        (
            "session_sample",
            json!({"capability":"sim.speed","rate_hz":10,"count":513}),
        ),
        (
            "session_sample",
            json!({"capability":"sim.speed","rate_hz":10,"count":1,"timeout_ms":10_001}),
        ),
    ] {
        let reply = mcp.request("tools/call", json!({"name":tool,"arguments":arguments}));
        assert_eq!(reply["error"]["code"], -32602, "{tool}: {reply}");
    }

    // The adapter takes no target, probe or mock options.
    for args in [
        &["--mock", "mcp", "--session", &id][..],
        &["--target", "sim-1", "mcp", "--session", &id],
        &["--chip", "STM32H723VG", "mcp", "--session", &id],
    ] {
        let output = service.command(args).stdin(Stdio::null()).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?}: {output:?}");
    }
    let output = service
        .command(&["mcp", "--session", "not-a-session"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
}

#[test]
fn rtt_requires_opt_in_and_a_bad_ring_leaves_the_session_usable() {
    let service = Service::started(&["--fake-probes"]);
    let swd = ["--chip", "STM32H723VG", "--probe", "1209:4853:cli-rtt"];
    let manual = ["--memory", "word:u32:0x24000000"];
    let id = service.success(&[&swd[..], &manual, &["attach"]].concat());
    let id = id.trim();
    let console = ["rtt", "--session", id, "--duration-ms", "1", "--jsonl"];
    service.error(&console, 1, "invalid_metadata");
    service.success(&["detach", id]);
    let id = service.success(
        &[
            &swd[..],
            &manual,
            &["attach", "--rtt", "--rtt-address", "0x20000000"],
        ]
        .concat(),
    );
    let id = id.trim();
    service.error(
        &["rtt", "--session", id, "--duration-ms", "1", "--jsonl"],
        1,
        "sample_gap",
    );
    service.success(&["read", "word", "--session", id]);
    service.success(&["detach", id]);
    let elf = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/rtt/rtt.elf");
    let id = service.success(&[&swd[..], &["attach", "--rtt", "--elf", elf]].concat());
    service.error(
        &[
            "rtt",
            "--session",
            id.trim(),
            "--elf",
            elf,
            "--format",
            "defmt",
            "--duration-ms",
            "1",
            "--jsonl",
        ],
        1,
        "sample_gap",
    );
    service.success(&["detach", id.trim()]);
    service.error(
        &[
            &swd[..],
            &["rtt", "--elf", elf, "--duration-ms", "1", "--jsonl"],
        ]
        .concat(),
        1,
        "sample_gap",
    );
    assert!(service.sessions().is_empty());
}

#[test]
fn a_session_lists_the_peripherals_of_the_attached_image() {
    use verlet_daemon::{Endpoint, Limits, Server, Stop};
    let service = Service::idle();
    let server = Server::new(Limits::default());
    server.use_fake_probes();
    let endpoint = Endpoint::named(&*service.endpoint);
    let stop = Stop::default();
    let signal = stop.clone();
    let runner = std::thread::spawn(move || server.run(&endpoint, &signal));
    service.wait_for_start();
    let elf = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../verlet-firmware/tests/fixtures/stm32.elf"
    );
    let swd = ["--chip", "STM32H723VG", "--probe", "1209:4853:peripherals"];
    let id = service.success(&[&swd[..], &["--elf", elf, "attach"]].concat());
    let session = ["--session", id.trim()];

    // The client that lists has neither the chip nor the ELF.
    for args in [
        &["peripherals", "--json"][..],
        &["peripherals", "TIM1", "--json"],
        &["peripherals"],
    ] {
        assert_eq!(
            service.success(&[args, &session].concat()),
            service.success(&[&["--elf", elf], args].concat())
        );
    }
    // Every association holds, and so does every binding of this session.
    service.success(&[&["capabilities", "--check"][..], &session].concat());
    stop.request();
    runner.join().unwrap().unwrap();
}

#[test]
fn the_session_map_follows_rtt_reads_and_leaves_the_cursor_alone() {
    use verlet_daemon::{Endpoint, Limits, Server, Stop};
    let service = Service::idle();
    let server = Server::new(Limits::default());
    server.use_fake_probes_with_ram(rtt::words());
    let endpoint = Endpoint::named(&*service.endpoint);
    let stop = Stop::default();
    let signal = stop.clone();
    let runner = std::thread::spawn(move || server.run(&endpoint, &signal));
    service.wait_for_start();
    let elf = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/rtt/rtt.elf");
    // The target's read offsets of up channels 0 and 1.
    let id = service.success(&[
        "--chip",
        "STM32H723VG",
        "--probe",
        "1209:4853:rtt-map",
        "--elf",
        elf,
        "--memory",
        "cursor0:u32:0x20000028",
        "--memory",
        "cursor1:u32:0x20000040",
        "attach",
        "--rtt",
    ]);
    let id = id.trim();
    let json = |args: &[&str]| -> Value { serde_json::from_str(&service.success(args)).unwrap() };
    let map = || json(&["capabilities", "--session", id, "--map", "--json"]);
    let cursors = || {
        let read = json(&["read", "cursor0", "cursor1", "--session", id, "--json"]);
        [read[0]["value"].clone(), read[1]["value"].clone()]
    };

    // The usual listing stays an array, and the map embeds it unchanged.
    let listing = json(&["capabilities", "--session", id, "--json"]);
    assert_eq!(listing.as_array().unwrap().len(), 2);
    let before = map();
    assert_eq!(before["session"], id);
    assert_eq!(before["target"]["transport"], "swd");
    assert_eq!(before["capabilities"], listing);
    assert_eq!(
        before["actions"],
        json!([
            {
                "action": "read_rtt_up", "status": "unknown", "reason": "channel_unchecked",
                "sharing": "shared", "effects": ["advance_target_read_offset"],
                "channel_limit": 32, "history_bytes": 65536, "max_drain_bytes": 512
            },
            {"action": "inspect_probe", "status": "available", "effects": []}
        ])
    );
    // Looking again changes nothing on the host or the target.
    for _ in 0..3 {
        assert_eq!(map(), before);
    }
    assert_eq!(cursors(), [json!(0), json!(0)]);

    // Reading channel 1 validates that channel and moves its offset alone.
    let console = ["rtt", "--session", id, "--duration-ms", "10"];
    assert_eq!(
        service.success(&[&console[..], &["--channel", "1"]].concat()),
        "ok\n"
    );
    let after = map();
    let rtt = &after["actions"][0];
    assert_eq!(
        (&rtt["status"], &rtt["reason"]),
        (&json!("unknown"), &json!("channel_unchecked"))
    );
    assert_eq!(rtt["up_count"], 2);
    assert_eq!(
        rtt["channels"],
        json!([{"index": 1, "status": "available"}])
    );
    assert_eq!(map(), after);
    assert_eq!(cursors(), [json!(0), json!(3)]);

    let text = service.success(&["capabilities", "--session", id, "--map"]);
    for row in [
        "board  probe · debug · swd\n",
        "cursor0",
        "\nActions\n",
        "  read_rtt_up    unknown  No read has checked this RTT channel yet\n",
        "    up channels  2\n",
        "    channel 1  available\n",
        "  inspect_probe  available\n",
    ] {
        assert!(text.contains(row), "missing {row:?} in {text}");
    }
    // Without the flag the listing is the tree alone, as before.
    let tree = service.success(&["capabilities", "--session", id]);
    assert!(tree.starts_with("board\n") && !tree.contains("Actions"));

    // An agent sees the same actions and no tool that drains a console.
    let mut mcp = Mcp::start(&service, id);
    let mut seen = mcp.ok("session_status", json!({}))["actions"].clone();
    assert_eq!(seen[0]["access"], "inspect_only");
    assert!(seen[1].get("access").is_none());
    seen[0].as_object_mut().unwrap().remove("access");
    assert_eq!(seen, after["actions"]);
    mcp.close();
    assert_eq!(cursors(), [json!(0), json!(3)]);

    // The map needs an open session and replaces neither other mode.
    for args in [
        &["capabilities", "--map"][..],
        &["--mock", "capabilities", "--map"],
        &["capabilities", "--session", id, "--map", "--check"],
        &["capabilities", "--session", id, "--map", "--catalog"],
    ] {
        let output = service.run(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?}: {output:?}");
    }
    service.success(&["detach", id]);
    service.error(
        &["capabilities", "--session", id, "--map", "--json"],
        1,
        "unknown_session",
    );
    stop.request();
    runner.join().unwrap().unwrap();
}

#[test]
fn two_cli_readers_share_one_rtt_cursor_with_a_ram_watch() {
    use verlet_daemon::{Endpoint, Limits, Server, Stop};
    let service = Service::idle();
    let server = Server::new(Limits::default());
    server.use_fake_probes_with_ram(rtt::words());
    let endpoint = Endpoint::named(&*service.endpoint);
    let stop = Stop::default();
    let signal = stop.clone();
    let runner = std::thread::spawn(move || server.run(&endpoint, &signal));
    service.wait_for_start();
    let elf = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/rtt/rtt.elf");
    let id = service.success(&[
        "--chip",
        "STM32H723VG",
        "--probe",
        "1209:4853:rtt-ok",
        "--elf",
        elf,
        "--memory",
        "cursor:u32:0x20000028::100",
        "attach",
        "--rtt",
    ]);
    let id = id.trim();
    let console = ["rtt", "--session", id, "--duration-ms", "10"];
    let raw = service.run(&[&console[..], &["--format", "raw"]].concat());
    assert!(raw.status.success(), "{raw:?}");
    assert_eq!(raw.stdout, [0, 42, 0x7b, 0]);
    let frames = service.success(
        &[
            &console[..],
            &["--format", "defmt", "--elf", elf, "--jsonl"],
        ]
        .concat(),
    );
    assert_eq!(lines(&frames)[0]["message"], "speed=42");
    assert_eq!(
        service.success(&[&console[..], &["--channel", "1"]].concat()),
        "ok\n"
    );
    let watch = service.success(&[
        "watch",
        "cursor",
        "--session",
        id,
        "--rate",
        "10",
        "--count",
        "3",
        "--jsonl",
    ]);
    for sample in poll_samples(&lines(&watch), 3) {
        assert_eq!(sample["value"], 4, "{watch}");
    }
    service.success(&["detach", id]);
    stop.request();
    runner.join().unwrap().unwrap();
}

#[test]
fn discovery_requires_an_explicit_session_and_survives_reattach() {
    let service = Service::started(&[]);
    let mut mcp = Mcp::start_with(&service, &["mcp", "--sessions"]);
    let empty = mcp.ok("session_list", json!({}));
    assert_eq!(empty["hint"]["code"], "no_user_sessions");
    let id = service.attach_mock();
    let report: Value = serde_json::from_str(&service.success(&["doctor", "--json"])).unwrap();
    assert_eq!(report["sessions"][0]["session"], id);
    assert_eq!(
        report["sessions"],
        mcp.ok("session_list", json!({}))["sessions"]
    );
    let tools = mcp.request("tools/list", json!({}));
    for tool in tools["result"]["tools"].as_array().unwrap() {
        assert_eq!(tool["annotations"]["readOnlyHint"], true);
        let required = tool["inputSchema"]["required"].as_array().unwrap();
        assert_eq!(
            required.contains(&json!("session")),
            tool["name"] != "session_list"
        );
    }
    let missing = mcp.request(
        "tools/call",
        json!({"name":"session_status","arguments":{}}),
    );
    assert_eq!(missing["error"]["code"], -32602);
    assert_eq!(
        mcp.ok("session_status", json!({"session":id}))["session"],
        id
    );
    service.success(&["detach", &id]);
    let next = service.attach_mock();
    assert_ne!(id, next);
    assert!(mcp.call("session_status", json!({"session":id})).1);
    assert_eq!(
        mcp.ok("session_status", json!({"session":next}))["session"],
        next
    );
}

#[test]
fn doctor_reports_the_previous_daemon_after_a_forced_restart() {
    let mut service = Service::idle();
    service.endpoint = format!("test-{}", verlet_daemon::Uuid::new_v4());
    service.launch(&[]);
    let endpoint = verlet_daemon::Endpoint::named(&service.endpoint);
    let old: verlet_daemon::SessionId = service.attach_mock().parse().unwrap();
    let client = verlet_daemon::connect(&endpoint).unwrap().unwrap();
    assert_eq!(client.instance(), old.instance);
    service.restart();
    assert_eq!(client.sessions().unwrap_err().code(), "disconnected");
    let new = service
        .attach_mock()
        .parse::<verlet_daemon::SessionId>()
        .unwrap();
    assert_ne!(old.instance, new.instance);
    let report: Value = serde_json::from_str(&service.success(&["doctor", "--json"])).unwrap();
    assert_eq!(
        report["previous_daemon"],
        json!({
            "instance": old.instance.to_string(),
            "version": verlet_daemon::BUILD,
            "last_operation": "attach",
            "exit_reason": "unknown"
        })
    );
    assert!(
        service
            .success(&["doctor"])
            .contains(&old.instance.to_string())
    );
    let path = verlet_inspect::endpoint::log_path(&service.endpoint).unwrap();
    drop(service);
    let last = endpoint.previous_daemon().unwrap();
    assert_eq!(last.instance, new.instance);
    assert_eq!(last.exit_reason, "idle");
    std::fs::remove_file(path.with_extension("previous")).unwrap();
    std::fs::remove_file(path).unwrap();
}

#[path = "service/usage.rs"]
mod usage;
