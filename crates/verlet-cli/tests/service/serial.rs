//! A real OS serial path with the firmware runtime at the other end.
use super::{Duration, Instant, Mcp, Service, lines, sleep};
use serde_json::{Value, json};
use verlet_embassy::trace::{Kind, Label, Profiler};
use verlet_firmware::runtime::Config;

#[path = "../../../verlet-core/tests/support/board.rs"]
#[allow(dead_code)]
mod board;

// Overflow a small ring before the host attaches. The retained events
// contain a complete second poll, but the original spawn is gone.
fn profiled_board() -> (board::Board, &'static Profiler<1, 4>) {
    let profiler = Box::leak(Box::new(Profiler::<1, 4>::new()));
    profiler.label(
        24,
        &Label {
            name: "control",
            period_us: Some(1000),
            deadline_us: Some(300),
        },
    );
    for (at, kind) in [
        (1, Kind::Spawn(24)),
        (10, Kind::Ready(24)),
        (20, Kind::PollBegin(24)),
        (30, Kind::PollEnd(24)),
        (100, Kind::Ready(24)),
        (300, Kind::PollBegin(24)),
        (420, Kind::PollEnd(24)),
    ] {
        profiler.record(Some(at), 8, kind);
    }
    let board = board::Board::with_config(Config {
        trace: Some(profiler),
        ..Config::DEFAULT
    });
    (board, profiler)
}

#[test]
fn session_map_tracks_another_clients_trace_without_consuming_events() {
    use verlet_daemon::{Client, Endpoint};

    let (board, _) = profiled_board();
    let service = Service::started(&[]);
    let id = service.success(&["attach", "--serial", &board.path, "--target", "bench"]);
    let id = id.trim();
    let mut mcp = Mcp::start(&service, id);
    let trace_action = |reply: Value| {
        reply["actions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["action"] == "start_task_trace")
            .unwrap()
            .clone()
    };
    let cli = || {
        let map = service.success(&["capabilities", "--session", id, "--map", "--json"]);
        trace_action(serde_json::from_str(&map).unwrap())
    };
    let mut agent = || {
        let action = trace_action(mcp.ok("session_status", json!({})));
        assert_eq!(action["access"], "inspect_only");
        action
    };
    assert_eq!(cli()["status"], "unknown");
    assert_eq!(agent()["status"], "unknown");

    let client = Client::connect(&Endpoint::named(&service.endpoint))
        .unwrap()
        .unwrap();
    let session = client.open(id.parse().unwrap()).unwrap();
    let mut reader = session.trace().unwrap();
    for action in [cli(), agent()] {
        assert_eq!(action["status"], "blocked");
        assert_eq!(action["reason"], "trace_busy");
    }
    // The firmware queued its only events before attach. A discovery read
    // would have drained them before the actual reader got here.
    let start = std::time::Instant::now();
    while !reader
        .read()
        .unwrap()
        .iter()
        .any(|record| matches!(record, verlet_recording::TraceRecord::Event(_)))
    {
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    drop(reader);
    // Release is ordered before the next request on this connection.
    session.status().unwrap();
    assert_eq!(agent()["status"], "available");
    assert_eq!(cli()["status"], "available");
    mcp.close();
}

#[test]
fn a_serial_trace_reaches_mcap_and_replays_after_detach() {
    let service = Service::started(&[]);
    let dir = tempfile::tempdir().unwrap();
    let (board, profiler) = profiled_board();
    let id = service.success(&["attach", "--serial", &board.path, "--target", "bench"]);
    let id = id.trim();
    let path = dir.path().join("scheduler.mcap");
    let file = path.to_str().unwrap();
    let captured: Value = serde_json::from_str(&service.success(&[
        "trace",
        "--session",
        id,
        "--duration-ms",
        "350",
        "-o",
        file,
        "--json",
    ]))
    .unwrap();
    assert_eq!(captured["events"], "5");
    assert_eq!(captured["labels"], "1");
    assert_eq!(captured["lost"], "3");
    service.success(&["read", "loop.ticks", "--session", id]);
    // A new reader on the same attachment gets the task's label again
    // even though it never sees the spawn or the first reader's events.
    for (at, kind) in [
        (510, Kind::Ready(24)),
        (530, Kind::PollBegin(24)),
        (610, Kind::PollEnd(24)),
    ] {
        profiler.record(Some(at), 8, kind);
    }
    let next = dir.path().join("next.mcap");
    service.success(&[
        "trace",
        "--session",
        id,
        "--duration-ms",
        "100",
        "-o",
        next.to_str().unwrap(),
    ]);
    let next = verlet_recording::Recording::open_trace(next).unwrap();
    let next = next.trace().unwrap().timeline();
    assert_eq!(next.lanes[0].name.as_deref(), Some("control"));
    assert_eq!(next.lanes[0].stats().poll_us, 80);
    assert!(next.losses.is_empty());
    service.success(&["detach", id]);
    let recording = verlet_recording::Recording::open_trace(&path).unwrap();
    let trace = recording.trace().unwrap();
    assert_eq!(trace.target(), "bench");
    let timeline = trace.timeline();
    assert_eq!(timeline.malformed, 0);
    assert_eq!(timeline.lanes.len(), 1);
    let lane = &timeline.lanes[0];
    assert_eq!(lane.name.as_deref(), Some("control"));
    assert_eq!(lane.stats().wait_us, 200);
    assert_eq!(lane.stats().poll_us, 120);
    assert_eq!(lane.stats().deadline_misses, 1);
    let rows = lines(&service.success(&["replay", file, "--tasks", "--instant", "--jsonl"]));
    assert_eq!(
        rows.iter().find(|r| r["kind"] == "lost").unwrap()["count"],
        3
    );
}

#[test]
fn unplugging_a_private_trace_preserves_the_captured_prefix() {
    use std::time::{Duration, Instant};
    let service = Service::started(&[]);
    let dir = tempfile::tempdir().unwrap();
    let (mut board, _) = profiled_board();
    let path = dir.path().join("unplugged.mcap");
    let child = service
        .command(&[
            "--serial",
            &board.path,
            "trace",
            "-o",
            path.to_str().unwrap(),
            "--duration-ms",
            "10000",
            "--json",
        ])
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while !path.exists() {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "trace did not start"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    board.unplug();
    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    let fault: Value = serde_json::from_slice(&output.stderr).unwrap();
    let recording = verlet_recording::Recording::open_trace(path).unwrap();
    let trace = recording.trace().unwrap();
    assert_eq!(trace.records().len(), 6);
    assert_eq!(trace.failure().unwrap().0, fault["code"].as_str().unwrap());
}

#[test]
fn serial_firmware_serves_cli_mcp_and_recording_through_one_port() {
    let service = Service::started(&[]);
    let dir = tempfile::tempdir().unwrap();
    let json = |args: &[&str]| -> Value {
        serde_json::from_str(&service.success(&[args, &["--json"]].concat())).unwrap()
    };
    {
        let board = board::Board::start();
        let port = board.path.as_str();
        let attached = json(&[
            "attach", "--serial", port, "--baud", "115200", "--target", "bench",
        ]);
        assert_eq!(attached["target"], "bench");
        assert_eq!(attached["device"], "serial");
        assert_eq!(attached["interface"], "runtime");
        assert_eq!(attached["transport"], "usart");
        let duplicate = service.run(&[
            "attach", "--serial", port, "--baud", "115200", "--target", "other", "--json",
        ]);
        assert!(!duplicate.status.success());
        let id = attached["session"].as_str().unwrap();
        let unsupported = dir.path().join("no-profiler.mcap");
        service.error(
            &[
                "trace",
                "--session",
                id,
                "-o",
                unsupported.to_str().unwrap(),
                "--duration-ms",
                "50",
                "--json",
            ],
            1,
            "trace_unsupported",
        );
        assert!(!unsupported.exists());
        let stats = json(&["diagnostics", "--session", id]);
        assert_eq!(stats["link"]["entries"], 2);
        assert_eq!(stats["link"]["boot_id"], board::BOOT_ID.to_string());
        assert_eq!(stats["link"]["bad_frames"], "0");
        assert!(
            service
                .success(&["diagnostics", "--session", id])
                .contains("USART")
        );
        let catalog = json(&["capabilities", "--session", id, "--check"]);
        assert_eq!(catalog.as_array().unwrap().len(), 2);
        assert!(
            catalog
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["id"] == "loop.ticks")
        );
        assert!(!catalog.to_string().contains("loop.hidden"));
        let reading = json(&["read", "loop.ticks", "--session", id]);
        assert!(reading["time_us"].as_str().unwrap().parse::<u64>().unwrap() > 0);
        assert_eq!(reading["binding"], "runtime");

        let path = dir.path().join("shared.mcap");
        let job = json(&[
            "record",
            "--session",
            id,
            "loop.ticks",
            "--rate",
            "100",
            "-o",
            path.to_str().unwrap(),
        ]);
        let mut agent = Mcp::start(&service, id);
        let status = agent.ok("session_status", json!({}));
        assert_eq!(
            status["link"]["catalog_hash"],
            stats["link"]["catalog_hash"]
        );
        assert_eq!(status["link"]["tick_us"], 1000);
        assert!(status.get("probe").is_none());
        let read = agent.ok("session_read", json!({"capabilities":["loop.ticks"]}));
        assert_eq!(read["readings"][0]["clock"], "target");
        let samples = agent.ok(
            "session_sample",
            json!({"capability":"loop.ticks","rate_hz":100,"count":4}),
        );
        assert_eq!(samples["complete"], true);
        let rows = lines(&service.success(&[
            "watch",
            "loop.ticks",
            "--session",
            id,
            "--rate",
            "100",
            "--count",
            "4",
            "--jsonl",
        ]));
        assert_eq!(rows[2]["source"], "target");
        assert_eq!(rows.iter().filter(|r| r["kind"] == "sample").count(), 4);
        let result = json(&[
            "recordings",
            "--session",
            id,
            "--stop",
            job["job"].as_str().unwrap(),
        ]);
        assert_eq!(result["state"], "complete");
        let recording = verlet_recording::Recording::open(path).unwrap();
        assert_eq!(
            recording.streams()[0].clock,
            verlet_core::ClockSource::Target
        );
        assert_eq!(recording.streams()[0].binding.as_str(), "runtime");
        assert!(recording.seek(0).len() >= 4);
        service.success(&["detach", id]);
    }
    {
        let board = board::Board::start();
        let port = board.path.as_str();
        let path = dir.path().join("private.mcap");
        let stats = json(&[
            "--serial",
            port,
            "--baud",
            "115200",
            "record",
            "loop.ticks",
            "--rate",
            "100",
            "--count",
            "3",
            "-o",
            path.to_str().unwrap(),
        ]);
        assert_eq!(stats["samples"], "3");
        assert_eq!(
            verlet_recording::Recording::open(path)
                .unwrap()
                .seek(0)
                .len(),
            3
        );
        assert_eq!(json(&["sessions"]), json!([]));
    }
}

#[test]
fn raw_serial_console_shares_bytes_with_no_handshake() {
    use serialport::{SerialPort as _, TTYPort};
    use std::io::Write as _;

    let (mut cable, host) = TTYPort::pair().unwrap();
    let path = host.name().unwrap();
    drop(host);
    let service = Service::started(&[]);
    let id = service.success(&["attach", "--serial", &path, "--console"]);
    let id = id.trim();
    cable.write_all(b"boot\r\n\x00\xff").unwrap();
    let map: Value = serde_json::from_str(&service.success(&[
        "capabilities",
        "--session",
        id,
        "--map",
        "--json",
    ]))
    .unwrap();
    assert_eq!(map["target"]["interface"], "console");
    assert_eq!(map["capabilities"], json!([]));
    assert_eq!(
        map["actions"],
        json!([{"action":"read_serial","baud":115200,"status":"available","effects":[],"sharing":"shared","history_bytes":65536,"max_read_bytes":4096}])
    );
    let mut mcp = Mcp::start(&service, id);
    let status = mcp.ok("session_status", json!({}));
    assert_eq!(status["actions"][0]["access"], "inspect_only");
    mcp.close();
    let diag: Value =
        serde_json::from_str(&service.success(&["diagnostics", "--session", id, "--json"]))
            .unwrap();
    assert_eq!(diag["console"]["baud"], 115200);
    let args = [
        "console",
        "--session",
        id,
        "--duration-ms",
        "40",
        "--format",
        "raw",
    ];
    let raw = service.run(&args);
    assert!(raw.status.success(), "{raw:?}");
    assert_eq!(raw.stdout, b"boot\r\n\x00\xff");
    let rows = lines(&service.success(&[&args[..], &["--jsonl"]].concat()));
    assert_eq!(rows[0]["offset"], 0);
    let bytes: Vec<_> = rows
        .iter()
        .flat_map(|r| {
            r["bytes"]
                .as_array()
                .unwrap()
                .iter()
                .map(|b| b.as_u64().unwrap() as u8)
        })
        .collect();
    assert_eq!(bytes, raw.stdout);
    assert_eq!(cable.bytes_to_read().unwrap(), 0);
    service.success(&["detach", id]);

    // A private invocation also opens a quiet port without waiting for a reply.
    assert_eq!(
        service.success(&[
            "console",
            "--serial",
            &path,
            "--baud",
            "57600",
            "--duration-ms",
            "25"
        ]),
        ""
    );
    assert_eq!(cable.bytes_to_read().unwrap(), 0);
}

#[test]
fn a_replaced_board_ends_its_session_and_attaches_again_on_the_same_port() {
    let service = Service::started(&[]);
    let dir = tempfile::tempdir().unwrap();
    // A stable name, such as those udev makes, follows whichever board is there.
    let port = dir.path().join("board");
    let mut first = board::Board::start();
    std::os::unix::fs::symlink(&first.path, &port).unwrap();
    let attach = ["attach", "--serial", port.to_str().unwrap()];
    let old = service.success(&attach).trim_end().to_owned();
    let path = dir.path().join("lost.mcap");
    let start = [
        "record",
        "loop.ticks",
        "--rate",
        "100",
        "-o",
        path.to_str().unwrap(),
    ];
    service.success(&[&start[..], &["--session", &old]].concat());
    let mut agent = Mcp::start(&service, &old);
    agent.ok("session_read", json!({"capabilities": ["loop.ticks"]}));

    first.unplug();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !service.sessions().is_empty() {
        assert!(Instant::now() < deadline, "the lost board is still listed");
        sleep(Duration::from_millis(20));
    }
    // The fixture allows one board at a time.
    drop(first);
    let second = board::Board::start();
    std::fs::remove_file(&port).unwrap();
    std::os::unix::fs::symlink(&second.path, &port).unwrap();
    let new = service.success(&attach).trim_end().to_owned();
    assert_ne!(new, old);

    // The old ID never reaches the replacement, from a command or an agent.
    let read = ["read", "loop.ticks", "--json", "--session"];
    service.error(&[&read[..], &[&old]].concat(), 1, "unknown_session");
    agent.fails(
        "session_read",
        json!({"capabilities": ["loop.ticks"]}),
        "unknown_session",
    );
    service.success(&[&read[..], &[&new]].concat());

    // The capture kept its prefix and says why it ended.
    let recording = verlet_recording::Recording::open(&path).unwrap();
    assert!(!recording.seek(0).is_empty());
    assert_eq!(
        recording.streams()[0].failure.as_ref().unwrap().0,
        "source_failed"
    );
}
