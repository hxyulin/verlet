//! A real OS serial path with the firmware runtime at the other end.
use super::{Mcp, Service, lines};
use serde_json::{Value, json};

#[path = "../../../verlet-core/tests/support/board.rs"]
#[allow(dead_code)]
mod board;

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
