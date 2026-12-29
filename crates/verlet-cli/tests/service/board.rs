//! Board tools on shared sessions of simulated boards.

use super::*;
use verlet_core::probe::board::MockBoard;

const H723: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../docs/examples/mock/h723.toml"
);

fn json(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

#[test]
fn processes_inspect_and_control_one_lasting_board() {
    let service = Service::started(&[]);
    let id = service.success(&["--mock-profile", H723, "attach"]);
    let session = ["--session", id.trim(), "--json"];
    let run = |args: &[&str]| json(&service.success(&[args, &session].concat()));
    let refuse = |args: &[&str], code| service.error(&[args, &session].concat(), 1, code);

    let register = run(&["inspect", "register", "USART1.CR1"]);
    assert_eq!(register["value"], "0x0000000d");
    assert_eq!(register["mock"], true);
    let memory = run(&["inspect", "memory", "0x08000000", "8"]);
    assert_eq!(memory["length"], 8);
    let faults = run(&["inspect", "fault"]);
    assert!(
        faults["causes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["bit"] == "DIVBYZERO")
    );
    refuse(&["inspect", "core"], "halt_required");
    let core = run(&["inspect", "core", "--halt"]);
    assert_eq!(core["core"]["state"], "resumed");
    let trace = run(&["inspect", "backtrace", "--halt"]);
    assert_eq!(trace["end"]["complete"], true);
    assert_eq!(trace["clipped"], false);

    for action in ["reset", "reset-halt", "run"] {
        refuse(&["board", action], "confirmation_required");
    }
    let halted = run(&["board", "reset-halt", "--yes"]);
    assert_eq!(halted["core"]["halted"], true);
    assert_eq!(halted["session"], id.trim());
    assert_eq!(halted["session_ended"], false);
    // Another process sees the same stopped core, and needs no consent.
    let core = run(&["inspect", "core"]);
    assert_eq!(core["core"]["state"], "already_halted");
    let running = run(&["board", "reset", "--yes"]);
    assert_eq!(running["core"]["halted"], false);

    let plan = run(&["board", "flash", "--dry-run"]);
    assert_eq!(plan["status"], "planned");
    let flashed = run(&["board", "flash", "--yes"]);
    assert_eq!(flashed["status"], "verified");
    assert_eq!(flashed["mock"], true);
    assert_eq!(flashed["board_check"], "not_requested");
    let board = run(&["board", "id"]);
    assert_eq!(board["session"], id.trim());
    let named = ["--board-id", board["board_id"].as_str().unwrap()];
    let flashed = run(&[&["board", "flash", "--yes"], &named[..]].concat());
    assert_eq!(flashed["board_check"], "matched");
    assert_eq!(flashed["board_id"], board["board_id"]);
    let other = ["--board-id", "000000010000000200000003"];
    refuse(
        &[&["board", "flash", "--yes"], &other[..]].concat(),
        "wrong_board",
    );
    let verified = run(&["board", "verify"]);
    assert_eq!(verified["bytes"], flashed["image_bytes"]);
    assert_eq!(service.sessions().len(), 1);

    let text = service.success(&["board", "reset-halt", "--yes", "--session", id.trim()]);
    assert!(text.starts_with("Simulated board\n"), "{text}");
    assert!(text.contains(&format!("verlet board run --session {}", id.trim())));
}

#[test]
fn a_session_fixes_its_board_and_a_flash_needs_consent() {
    let service = Service::started(&["--fake-probes"]);
    let attach = [
        "attach",
        "--chip",
        MockBoard::CHIP,
        "--probe",
        "0000:0000:cli-board",
    ];
    let signal = ["--memory", "speed:u32:0x24000010"];
    let id = service.success(&[&attach[..], &signal].concat());
    let session = ["--session", id.trim(), "--json"];
    let run = |args: &[&str]| service.run(&[args, &session].concat());

    let output = run(&["board", "flash"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let plan: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(plan["status"], "planned");
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["code"], "confirmation_required");

    for extra in [
        &["--chip", MockBoard::CHIP][..],
        &["--probe", "0000:0000:cli-board"],
        &["--mock"],
        &["--serial", "x"],
    ] {
        let command = [&["inspect", "fault"], extra, &session].concat();
        service.error(&command, 2, "invalid_arguments");
    }
    service.error(
        &[&["board", "run", "--yes", "--elf", H723][..], &session].concat(),
        2,
        "invalid_arguments",
    );
    let demo = service.attach_mock();
    service.error(
        &["inspect", "fault", "--session", &demo, "--json"],
        1,
        "unsupported_target",
    );
    service.success(&["detach", &demo]);
    service.success(&["detach", id.trim()]);
    service.error(
        &[&["inspect", "fault"][..], &session].concat(),
        1,
        "unknown_session",
    );
}
