//! Attaching an ELF makes its CAN observers readable through the service.

use super::*;
use verlet_daemon::{Endpoint, Limits, Server, SessionId, Stop};

const ELF: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../verlet-firmware/tests/fixtures/can.elf"
);

#[test]
fn an_attached_image_brings_its_can_observers() {
    let service = Service::idle();
    let server = Server::new(Limits::default());
    use verlet_firmware::can::{CanObserver, Fd, Frame, Id};
    let index = verlet_core::elf::ElfIndex::from_bytes(&std::fs::read(ELF).unwrap()).unwrap();
    let base = index
        .can()
        .get(&"chassis.can".parse().unwrap())
        .unwrap()
        .address;
    let ring = CanObserver::<64, 8>::new();
    for n in 0..3 {
        ring.record(
            1000 * n,
            &Frame::fd(
                Id::Standard(0x201),
                &[n as u8; 12],
                Fd {
                    brs: true,
                    esi: None,
                },
            )
            .unwrap(),
        );
    }
    server.use_fake_probes_with_ram(
        ring.simulated_words()
            .iter()
            .enumerate()
            .map(|(i, w)| (base + 4 * i as u64, w.load(Ordering::Relaxed)))
            .collect(),
    );
    let endpoint = Endpoint::named(&*service.endpoint);
    let stop = Stop::default();
    let (at, signal) = (endpoint.clone(), stop.clone());
    let runner = std::thread::spawn(move || server.run(&at, &signal));
    service.wait_for_start();

    // An image that declares no signal still has its observers.
    let mut bare = std::fs::read(ELF).unwrap();
    let name = b"\0.verlet\0";
    let start = bare.windows(name.len()).position(|w| w == name).unwrap();
    bare[start..start + name.len()].copy_from_slice(b"\0.absent\0");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bare.elf");
    std::fs::write(&path, bare).unwrap();

    let client = verlet_daemon::connect(&endpoint).unwrap().unwrap();
    for (elf, probe, signals) in [
        (ELF, "1209:4853:can-sdk", true),
        (path.to_str().unwrap(), "1209:4853:can-only", false),
    ] {
        let swd = ["--chip", "STM32H723VG", "--probe", probe, "--elf", elf];
        let id = service.success(&[&swd[..], &["attach"]].concat());
        let id: SessionId = id.trim().parse().unwrap();
        let session = client.open(id).unwrap();
        assert_eq!(session.discovery().count() > 0, signals);
        let can = session.can().unwrap();
        assert_eq!(can.problems(), []);
        let ids: Vec<_> = can.observers().iter().map(|o| o.id.as_str()).collect();
        assert_eq!(ids, ["arm.can", "chassis.can", "gimbal.can", "spare.can"]);
        let list = service.success(&["can", "--session", &id.to_string(), "--json"]);
        let list: Value = serde_json::from_str(&list).unwrap();
        assert_eq!(list["sources"].as_array().unwrap().len(), 4);
        assert!(list["sources"][0].get("address").is_none());
        let mut mcp = Mcp::start(&service, &id.to_string());
        assert_eq!(mcp.ok("session_history", json!({})), list);
        assert!(
            mcp.ok("session_status", json!({}))["actions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["action"] == "read_history" && a["sources"] == 4)
        );
        let path = dir.path().join(format!("{signals}.mcap"));
        let page: Value = serde_json::from_str(&service.success(&[
            "can",
            "--session",
            &id.to_string(),
            "chassis.can",
            "--limit",
            "2",
            "--jsonl",
            "--output",
            path.to_str().unwrap(),
        ]))
        .unwrap();
        assert_eq!(page["next"], "2");
        assert_eq!(page["more"], true);
        let capture =
            verlet_recording::Recording::any_from_reader(std::fs::File::open(&path).unwrap())
                .unwrap();
        let log = capture.observer().unwrap();
        let replay: Value = serde_json::from_str(&service.success(&[
            "replay",
            path.to_str().unwrap(),
            "--instant",
            "--jsonl",
        ]))
        .unwrap();
        assert_eq!(replay["events"], page["events"]);
        assert_eq!(log.pages()[0].1.events.len(), 2);
        let tail = mcp.ok(
            "session_history",
            json!({"observer":"chassis.can","cursor":page["next"]}),
        );
        assert_eq!(tail["next"], "3");
        assert_eq!(tail["events"][0]["length"], 12);
        assert!(tail["events"][0]["esi"].is_null());
        assert_eq!(tail["events"][0]["data"], json!(vec![2; 8]));
        assert_eq!(
            mcp.ok(
                "session_history",
                json!({"observer":"chassis.can","mode":"stats"})
            )["stats"]["frames"],
            "3"
        );
        mcp.fails(
            "session_history",
            json!({"observer":"arm.can"}),
            "sample_gap",
        );
        mcp.close();

        let background = dir.path().join(format!("background-{signals}.mcap"));
        let job: Value = serde_json::from_str(&service.success(&[
            "can",
            "chassis.can",
            "--session",
            &id.to_string(),
            "--background",
            "-o",
            background.to_str().unwrap(),
            "--json",
        ]))
        .unwrap();
        assert_eq!(job["state"], "running");
        let done: Value = serde_json::from_str(&service.success(&[
            "recordings",
            "--session",
            &id.to_string(),
            "--stop",
            job["job"].as_str().unwrap(),
            "--json",
        ]))
        .unwrap();
        assert_eq!(done["state"], "complete");
        assert_eq!(done["samples"], "3");
        let recording =
            verlet_recording::Recording::any_from_reader(std::fs::File::open(background).unwrap())
                .unwrap();
        assert_eq!(recording.observer().unwrap().pages()[0].1.events.len(), 3);
        // The other observers have not initialized their RAM.
        let error = session.read_can_stats(&can.observers()[0].id).unwrap_err();
        assert_eq!(error.code(), "sample_gap");
    }
    drop(client);
    stop.request();
    runner.join().unwrap().unwrap();
}
