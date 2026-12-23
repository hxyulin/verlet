//! The tuning loop across processes: edit, race, record, replace and reattach.

use super::*;

const H723: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../docs/examples/mock/h723.toml"
);

fn json(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

struct Bench<'a> {
    service: &'a Service,
    id: String,
}

impl<'a> Bench<'a> {
    fn attach(service: &'a Service) -> Self {
        let id = service.success(&["--mock-profile", H723, "attach"]);
        let id = id.trim_end().to_owned();
        Self { service, id }
    }

    fn run(&self, args: &[&str]) -> Value {
        json(
            &self
                .service
                .success(&[args, &["--session", &self.id, "--json"]].concat()),
        )
    }

    fn refuse(&self, args: &[&str], code: &str) {
        self.service.error(
            &[args, &["--session", &self.id, "--json"]].concat(),
            1,
            code,
        );
    }

    /// The gain as a script would pass it on to `--expect`.
    fn kp(&self) -> String {
        self.run(&["read", "motor.kp"])["value"].to_string()
    }

    fn record(&self, file: &str) -> Value {
        self.run(&["record", "motor.speed", "--rate", "100", "-o", file])
    }
}

/// Recorded writes as `(before, value)`.
fn writes(service: &Service, file: &str) -> Vec<(f64, f64)> {
    lines(&service.success(&["replay", file, "--instant", "--jsonl"]))
        .iter()
        .filter(|row| row["kind"] == "write")
        .map(|row| {
            assert_eq!(row["outcome"], "acknowledged", "{row}");
            let before = row["checked"]["before"]["value"].as_f64().unwrap();
            (before, row["value"].as_f64().unwrap())
        })
        .collect()
}

#[test]
fn a_tuning_run_ends_cleanly_and_never_leaks_into_the_next_attachment() {
    let mut service = Service::started(&[]);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("run.mcap");
    let file = path.to_str().unwrap();
    let old = Bench::attach(&service);
    let mut agent = Mcp::start(&service, &old.id);
    let agent_kp = |agent: &mut Mcp| {
        let read = agent.ok("session_read", json!({"capabilities": ["motor.kp"]}));
        read["readings"][0]["value"].clone()
    };
    let job = old.record(file);
    assert_eq!(job["state"], "running");

    // A printed value is an exact baseline, also for one with no short binary form.
    for next in ["0.1", "2.7", "3.3"] {
        let write = ["write", "motor.kp", next, "--expect", &old.kp()];
        assert_eq!(old.run(&write)["status"], "verified");
        assert_eq!(agent_kp(&mut agent).to_string(), old.kp());
    }
    let tuned = old.kp();

    // Detach finishes the file before it answers.
    service.success(&["detach", &old.id]);
    let recording = verlet_recording::Recording::open(&path).unwrap();
    assert!(recording.streams()[0].failure.is_none());
    let recorded = writes(&service, file);
    assert_eq!(recorded.len(), 3);
    assert_eq!(recorded[0].0, 1.5);
    assert!(recorded.windows(2).all(|w| w[0].1 == w[1].0));

    // The next attachment starts from its own values. A command or an agent
    // that still holds the old ID, or the old baseline, changes nothing.
    let new = Bench::attach(&service);
    assert_ne!(new.id, old.id);
    for stale in [
        &["read", "motor.kp"][..],
        &["write", "motor.kp", "9", "--expect", "1.5"],
        &["recordings"],
    ] {
        old.refuse(stale, "unknown_session");
    }
    agent.fails(
        "session_read",
        json!({"capabilities": ["motor.kp"]}),
        "unknown_session",
    );
    let write = ["write", "motor.kp", "9", "--expect", &tuned];
    new.refuse(&write, "parameter_conflict");
    assert_eq!(new.kp(), "1.5");

    // The finished capture survives a second run with the same command.
    let bytes = std::fs::read(&path).unwrap();
    new.refuse(
        &["record", "motor.speed", "--rate", "100", "-o", file],
        "io_error",
    );
    assert_eq!(std::fs::read(&path).unwrap(), bytes);

    // Nor does an edit follow the target into a restarted service.
    let lost = new.id.clone();
    service.restart();
    let write = ["write", "motor.kp", "9", "--expect", "1.5"];
    service.error(
        &[&write[..], &["--session", &lost, "--json"]].concat(),
        1,
        "unknown_session",
    );
    assert_eq!(Bench::attach(&service).kp(), "1.5");
}

#[test]
fn one_of_many_racing_edits_wins_and_only_it_is_recorded() {
    let service = Service::started(&[]);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("race.mcap");
    let file = path.to_str().unwrap();
    let bench = Bench::attach(&service);
    let job = bench.record(file);
    let racers: Vec<_> = (2..10)
        .map(|value| {
            let text = value.to_string();
            let child = service
                .command(&["write", "motor.kp", &text, "--expect", "1.5"])
                .args(["--session", &bench.id, "--json"])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            (f64::from(value), child)
        })
        .collect();
    let mut winners = Vec::new();
    for (value, child) in racers {
        let output = child.wait_with_output().unwrap();
        if output.status.success() {
            let row: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(row["status"], "verified");
            winners.push(value);
        } else {
            let error: Value = serde_json::from_slice(&output.stderr).unwrap();
            let code = error["code"].as_str().unwrap();
            assert!(
                ["parameter_conflict", "write_busy"].contains(&code),
                "{error}"
            );
        }
    }
    assert_eq!(winners.len(), 1, "{winners:?}");
    let now = bench.run(&["read", "motor.kp"]);
    assert_eq!(now["value"].as_f64(), Some(winners[0]));
    let key = job["job"].as_str().unwrap();
    assert_eq!(
        bench.run(&["recordings", "--stop", key])["state"],
        "complete"
    );
    assert_eq!(writes(&service, file), [(1.5, winners[0])]);
}

#[test]
fn a_flash_waits_for_the_recording_and_leaves_it_playable() {
    let service = Service::started(&[]);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("before.mcap");
    let file = path.to_str().unwrap();
    let bench = Bench::attach(&service);
    let job = bench.record(file);
    let key = job["job"].as_str().unwrap();
    bench.run(&["write", "motor.kp", "4", "--expect", "1.5"]);

    for args in [
        &["board", "reset", "--yes"][..],
        &["board", "reset-halt", "--yes"],
    ] {
        bench.refuse(args, "recording_active");
    }
    let flash = service.run(&["board", "flash", "--yes", "--session", &bench.id, "--json"]);
    assert!(!flash.status.success(), "{flash:?}");
    let error: Value = serde_json::from_slice(&flash.stderr).unwrap();
    assert_eq!(error["code"], "recording_active");
    // The refusal cost the capture nothing.
    assert_eq!(
        bench.run(&["recordings", "--status", key])["state"],
        "running"
    );

    bench.run(&["recordings", "--stop", key]);
    assert_eq!(writes(&service, file), [(1.5, 4.)]);
    assert_eq!(
        bench.run(&["board", "flash", "--yes"])["status"],
        "verified"
    );
    let after = dir.path().join("after.mcap");
    assert_eq!(bench.record(after.to_str().unwrap())["state"], "running");
    service.success(&["detach", &bench.id]);
    verlet_recording::Recording::open(&after).unwrap();
}
