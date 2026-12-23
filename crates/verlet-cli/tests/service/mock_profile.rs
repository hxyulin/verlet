//! Profiles in this process and in the shared service.

use super::*;

const H723: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../docs/examples/mock/h723.toml"
);
const RIG: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../docs/examples/mock/rig.toml"
);

fn with<'a>(profile: &'a str, args: &[&'a str]) -> Vec<&'a str> {
    [&["--mock-profile", profile], args].concat()
}

fn json(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

#[test]
fn a_profile_serves_the_in_process_commands_without_a_service() {
    let service = Service::idle();
    let run = |profile, args: &[&str]| service.success(&with(profile, args));

    let targets = json(&run(H723, &["targets", "--json"]));
    assert_eq!(targets[0]["id"], "h723");
    service.success(&with(H723, &["capabilities", "--check"]));
    service.success(&with(RIG, &["--target", "rig", "capabilities", "--check"]));
    let kp = json(&run(H723, &["read", "motor.kp", "--json"]));
    assert_eq!(kp["value"], 1.5);

    // Integers above 2^53 keep every digit.
    let serial = json(&run(RIG, &["read", "rig.serial", "--json"]));
    assert_eq!(serial["value"], u64::MAX.to_string());
    let status = json(&run(RIG, &["read", "pack.status", "--json"]));
    assert_eq!(status["value"]["uptime_ns"], "9007199254740993");

    // The values follow target time, so a second process repeats them.
    let watch = ["watch", "pack.cells", "--rate", "100", "--count", "30"];
    let watch = [&watch[..], &["--jsonl"]].concat();
    let samples = |text: &str| -> Vec<Value> {
        lines(text)
            .into_iter()
            .filter(|row| row["kind"] == "sample")
            .map(|row| json!([row["time_us"], row["value"]]))
            .collect()
    };
    let first = samples(&run(RIG, &watch));
    assert_eq!(first.len(), 30);
    assert_eq!(first, samples(&run(RIG, &watch)));

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rig.mcap");
    let path = path.to_str().unwrap();
    let record = ["record", "chamber.temperature", "--rate", "100"];
    let record = [&record[..], &["--count", "210", "-o", path]].concat();
    service.success(&with(RIG, &record));
    let replay = service.success(&["replay", path, "--instant", "--jsonl"]);
    let gaps: Vec<_> = lines(&replay)
        .into_iter()
        .filter(|row| row["kind"] == "gap")
        .collect();
    assert_eq!(gaps[0]["reason"], "sensor bus busy", "{gaps:?}");

    // The declared links stand beside what the chip offers.
    let usart = json(&run(H723, &["peripherals", "USART1", "--json"]));
    let chip =
        json(&service.success(&["--chip", "STM32H723VG", "peripherals", "USART1", "--json"]));
    let declared = &usart["instance"];
    assert_eq!(declared["address"], "0x40011000");
    assert_eq!(declared["address"], chip["instance"]["address"]);
    assert_eq!(declared["validation"], "valid");
    let metrics = declared["metrics"].as_array().unwrap();
    assert_eq!(metrics.len(), 3);
    for (key, signal) in [
        ("rx_overrun", "telemetry.rx.overruns"),
        ("rx_framing", "telemetry.rx.framing"),
        ("rx_noise", "telemetry.rx.noise"),
    ] {
        assert!(metrics.contains(&json!({"key": key, "capability": signal})));
    }
    assert!(chip["instance"].get("metrics").is_none());

    let endpoint = verlet_daemon::Endpoint::named(&*service.endpoint);
    assert!(verlet_daemon::Client::connect(&endpoint).unwrap().is_none());
}

#[test]
fn a_bad_profile_stops_before_the_service_starts() {
    let service = Service::idle();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bad.toml");
    let bad = path.to_str().unwrap();
    for (text, reason) in [
        ("[target]\nid = \"a\"\nspeed = 1", "line 3"),
        (
            "[target]\nid = \"a\"\n[[signals]]\nid = \"x\"\ntype = \"u8\"\nsource = { constant = 256 }",
            "x: ",
        ),
        (
            "[target]\nid = \"a\"\nchip = \"STM32H723VG\"\n[peripherals.USART1]\nrx_noise = \"none\"",
            "USART1",
        ),
    ] {
        std::fs::write(&path, text).unwrap();
        for command in ["capabilities", "attach"] {
            let args = with(bad, &[command, "--json"]);
            service.error(&args, 1, "invalid_profile");
            let output = service.run(&args);
            let message = json(std::str::from_utf8(&output.stderr).unwrap())["message"].to_string();
            assert!(message.contains(reason), "{message}");
            assert!(message.contains("bad.toml"), "{message}");
        }
    }
    let missing = with("no-such-profile.toml", &["attach", "--json"]);
    service.error(&missing, 1, "io_error");
    let other = with(H723, &["--target", "sim-1", "attach", "--json"]);
    service.error(&other, 1, "unknown_target");
    for args in [
        &["--mock", "capabilities"][..],
        &["--chip", "STM32H723VG", "capabilities"],
        &["--serial", "unused", "capabilities"],
        &["console"],
    ] {
        let args = with(H723, &[args, &["--json"]].concat());
        service.error(&args, 2, "invalid_arguments");
    }
    service.error(
        &with(RIG, &["peripherals", "--json"]),
        2,
        "invalid_arguments",
    );
    let endpoint = verlet_daemon::Endpoint::named(&*service.endpoint);
    assert!(verlet_daemon::Client::connect(&endpoint).unwrap().is_none());
}

#[test]
fn processes_share_one_profile_session() {
    let service = Service::started(&[]);
    let attached = json(&service.success(&with(H723, &["attach", "--json"])));
    assert_eq!(attached["target"], "h723");
    let id = attached["session"].as_str().unwrap();
    let session = ["--session", id];
    let on = |args: &[&str]| service.success(&[args, &session].concat());

    // Two watches at different rates run at the same time and agree wherever
    // they sample the same instant.
    let watch = |rate: &str, count: &str| {
        service
            .command(&["watch", "motor.speed", "--rate", rate, "--count", count])
            .args(["--jsonl", "--session", id])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let samples = |child: Child| -> std::collections::BTreeMap<u64, Value> {
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        lines(std::str::from_utf8(&output.stdout).unwrap())
            .into_iter()
            .filter(|row| row["kind"] == "sample")
            .map(|row| {
                let time = row["time_us"].as_str().unwrap().parse().unwrap();
                (time, row["value"].clone())
            })
            .collect()
    };
    let (fast, slow) = (watch("1000", "2000"), watch("100", "150"));
    let (fast, slow) = (samples(fast), samples(slow));
    assert_eq!((fast.len(), slow.len()), (2000, 150));
    let shared = slow.iter().filter(|(time, _)| fast.contains_key(time));
    let mut compared = 0;
    for (time, value) in shared {
        assert_eq!(&fast[time], value, "at {time} us");
        compared += 1;
    }
    assert!(compared > 0, "the watches never overlapped");

    on(&["write", "motor.kp", "2.5", "--expect", "1.5"]);
    let kp = json(&on(&["read", "motor.kp", "--json"]));
    assert_eq!(kp["value"], 2.5);
    let outside = ["write", "motor.kp", "21", "--expect", "2.5", "--json"];
    let output = service.run(&[&outside[..], &session].concat());
    assert!(!output.status.success(), "{output:?}");
    let kp = json(&on(&["read", "motor.kp", "--json"]));
    assert_eq!(kp["value"], 2.5);

    for args in [
        &["peripherals", "--json"][..],
        &["peripherals", "USART1", "--json"],
    ] {
        assert_eq!(on(args), service.success(&with(H723, args)));
    }
    on(&["capabilities", "--check"]);
    // The chip name opens no probe path.
    let probe = [&["diagnostics", "--json"][..], &session].concat();
    service.error(&probe, 1, "invalid_request");
}

#[test]
fn a_daemon_recording_keeps_live_reports_and_replays_without_the_session_or_elf() {
    let service = Service::started(&[]);
    let id = service.success(&with(H723, &["attach"]));
    let id = id.trim();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("captures.mcap");
    let file = path.to_str().unwrap();
    let elf = dir.path().join("debug.elf");
    std::fs::write(&elf, verlet_core::probe::board::MockBoard::ELF).unwrap();
    let job = json(&service.success(&[
        "record",
        "motor.speed",
        "--rate",
        "100",
        "--session",
        id,
        "-o",
        file,
        "--json",
    ]));
    let key = job["job"].as_str().unwrap();

    let faults = json(&service.success(&["inspect", "fault", "--session", id, "--json"]));
    let trace = json(&service.success(&[
        "inspect",
        "backtrace",
        "--halt",
        "--elf",
        elf.to_str().unwrap(),
        "--session",
        id,
        "--json",
    ]));
    // Raw reads must not appear in this recording.
    service.success(&["inspect", "memory", "0x24000fc8", "4", "--session", id]);
    service.success(&["recordings", "--session", id, "--stop", key]);
    service.success(&["detach", id]);
    std::fs::remove_file(elf).unwrap();

    let replay = |args: &[&str]| {
        lines(&service.success(&[&["replay", file, "--instant", "--jsonl"], args].concat()))
    };
    let reports = replay(&["--diagnostics"]);
    assert_eq!(reports.len(), 2, "{reports:#?}");
    for (i, expected) in [faults, trace].iter().enumerate() {
        assert_eq!(reports[i]["kind"], "diagnostic");
        assert_eq!(reports[i]["sequence"], i.to_string());
        assert_eq!(&reports[i]["report"], expected);
    }
    assert_eq!(replay(&["--diagnostics", "--count", "1"]), reports[..1]);
    let all = replay(&[]);
    assert!(all.iter().any(|r| r["kind"] == "sample"));
    assert_eq!(
        all.into_iter()
            .filter(|r| r["kind"] == "diagnostic")
            .collect::<Vec<_>>(),
        reports
    );
    let text = service.success(&["replay", file, "--instant", "--diagnostics"]);
    assert!(
        text.contains("DIVBYZERO") && text.contains("divide"),
        "{text}"
    );
}
