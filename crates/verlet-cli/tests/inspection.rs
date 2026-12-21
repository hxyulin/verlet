use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};
use verlet_inspect::{
    Capture, ChartHistory, Kind, Listing, Output, Query, Scope, Server, View,
    snapshot::{Chart, Clock, Event, Observation, Page, Scalar, Schema, Snapshot, Source, Window},
};

const BIN: &str = env!("CARGO_BIN_EXE_verlet");

#[test]
fn cli_and_both_mcp_versions_inspect_the_same_share() {
    let (tx, rx) = mpsc::channel();
    let wake = tx.clone();
    let mut server = Server::start(move || {
        let _ = wake.send(true);
    })
    .unwrap();
    let view_id = Default::default();
    server.sync_views([view_id]);
    let share_id = server.share_id(view_id).unwrap();
    let chart = Chart {
        id: 7,
        title: "Motor".into(),
        visible: true,
        clock: Clock::Target,
        start_us: 0,
        end_us: 2000,
        cursor_us: None,
        playhead_us: None,
        traces: vec![],
    };
    let mut data = ChartHistory::default();
    let window = Window {
        samples: 3,
        missing: 0,
        gaps: 0,
        invalid: 0,
        warming_up: 0,
        truncated: false,
        pending: false,
        displayed: None,
    };
    data.push(
        "speed",
        &window,
        [0, 1, 2].into_iter().map(|i| Observation {
            time_us: i * 1000,
            event: Event::Sample {
                sequence: i,
                value: Scalar::U64(u64::MAX - i),
            },
        }),
    );
    let capture_id = server.history().retain(share_id, &chart, data).unwrap();
    let worker = thread::spawn(move || {
        while let Ok(true) = rx.recv_timeout(Duration::from_secs(10)) {
            while let Some(request) = server.next_request() {
                let query = request.query.clone();
                let history = server.history();
                request.respond(move || {
                    Ok(match query {
                        Query::History(query) => Output::History(history.query(query)?),
                        Query::List {} => Output::List(Listing {
                            views: vec![View {
                                share_id,
                                workspace: Some("fixture".into()),
                                source: Kind::Offline,
                                page: Page::Offline,
                                selected: true,
                            }],
                            partial: false,
                        }),
                        Query::Snapshot {
                            share_id: id,
                            chart_id: None,
                        } if id == share_id => Output::Snapshot(Box::new(Capture {
                            share_id,
                            scope: Scope::Full,
                            capture_id: None,
                            history_unavailable: None,
                            omitted: vec![],
                            snapshot: Snapshot {
                                schema: Schema::V1,
                                view_id,
                                selected: true,
                                captured_unix_us: u64::MAX,
                                workspace: Some("fixture".into()),
                                source: Source::Offline {
                                    chip: "H7".into(),
                                    indexed: true,
                                    ready: 2,
                                    total: 2,
                                },
                                page: Page::Offline,
                                charts: vec![],
                                formulas: vec![],
                                selection: None,
                                chart_error: None,
                            },
                        })),
                        _ => panic!("unexpected inspection query"),
                    })
                });
            }
        }
    });
    let cli = Command::new(BIN)
        .args(["desktop", "snapshot", &share_id.to_string(), "--json"])
        .output()
        .unwrap();
    assert!(cli.status.success(), "{:?}", cli.stderr);
    let expected: Value = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(
        expected["snapshot"]["captured_unix_us"],
        u64::MAX.to_string()
    );
    let cli = Command::new(BIN)
        .args([
            "desktop",
            "history",
            &share_id.to_string(),
            &capture_id.to_string(),
            "--chart",
            "7",
            "--key",
            "speed",
            "--start-us",
            "0",
            "--end-us",
            "1000",
            "--limit",
            "1",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        cli.status.success(),
        "{}",
        String::from_utf8_lossy(&cli.stderr)
    );
    let slice: Value = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(slice["matching"], 2);
    assert_eq!(slice["returned"], 1);
    assert_eq!(slice["limited"], true);
    assert_eq!(
        slice["events"][0]["value"]["value"],
        (u64::MAX - 1).to_string()
    );
    for modern in [true, false] {
        let mut child = Command::new(BIN)
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let reader = BufReader::new(child.stdout.take().unwrap());
        let (lines, replies) = mpsc::channel();
        thread::spawn(move || {
            for line in reader.lines() {
                if lines.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        let mut id = 0;
        let mut rpc = |method: &str, mut params: Value| {
            if modern {
                params["_meta"] = json!({"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{"name":"test","version":"1"},"io.modelcontextprotocol/clientCapabilities":{}});
            }
            id += 1;
            writeln!(
                input,
                "{}",
                json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
            )
            .unwrap();
            let line = replies.recv_timeout(Duration::from_secs(5)).unwrap();
            let response: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(response["id"], id);
            assert!(response.get("error").is_none(), "{response}");
            if method == "initialize" {
                writeln!(
                    input,
                    "{}",
                    json!({"jsonrpc":"2.0","method":"notifications/initialized"})
                )
                .unwrap();
            }
            response["result"].clone()
        };
        if modern {
            assert!(rpc("server/discover", json!({}))["capabilities"]["tools"].is_object());
        } else {
            let init = rpc(
                "initialize",
                json!({"protocolVersion":"2025-11-25","clientInfo":{"name":"test","version":"1"},"capabilities":{}}),
            );
            assert_eq!(init["serverInfo"]["name"], "verlet");
        }
        let tools = rpc("tools/list", json!({}));
        assert_eq!(tools["tools"].as_array().unwrap().len(), 3);
        let list = rpc("tools/call", json!({"name":"desktop_list_views"}));
        assert!(
            list["structuredContent"]["views"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["share_id"] == json!(share_id))
        );
        let snapshot = rpc(
            "tools/call",
            json!({"name":"desktop_get_snapshot","arguments":{"share_id":share_id}}),
        );
        assert_eq!(snapshot["structuredContent"], expected);
        let history = rpc(
            "tools/call",
            json!({"name":"desktop_get_history","arguments":{
                "share_id":share_id,"capture_id":capture_id,"chart_id":7,"key":"speed","start_us":"0","end_us":"1000","limit":1
            }}),
        );
        assert_eq!(history["structuredContent"], slice);
        let unavailable = rpc(
            "tools/call",
            json!({"name":"desktop_get_history","arguments":{
                "share_id":share_id,"capture_id":capture_id,"chart_id":7,"key":"alias"
            }}),
        );
        assert_eq!(
            unavailable["structuredContent"]["code"],
            "trace_unavailable"
        );
        let missing = rpc(
            "tools/call",
            json!({"name":"desktop_get_snapshot","arguments":{"share_id":"00000000-0000-0000-0000-000000000000"}}),
        );
        assert_eq!(missing["isError"], true);
        assert_eq!(missing["structuredContent"]["code"], "share_unavailable");
        drop(input);
        assert!(child.wait().unwrap().success());
    }
    tx.send(false).unwrap();
    worker.join().unwrap();
}

#[test]
fn inspection_refuses_global_probe_and_target_flags() {
    for args in [
        ["--chip", "STM32H7", "desktop", "list"],
        ["--target", "board", "desktop", "list"],
    ] {
        let out = Command::new(BIN).args(args).arg("--json").output().unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert_eq!(
            serde_json::from_slice::<Value>(&out.stderr).unwrap()["code"],
            "invalid_arguments"
        );
    }
}
