use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};
use verlet_inspect::{
    Capture, Kind, Listing, Output, Query, Scope, Server, View,
    snapshot::{Page, Schema, Snapshot, Source},
};

const BIN: &str = env!("CARGO_BIN_EXE_verlet");

#[test]
fn cli_and_both_mcp_versions_inspect_the_same_share() {
    let mut server = Server::default();
    let (tx, rx) = mpsc::channel();
    let grant = server
        .share(move || {
            let _ = tx.send(());
        })
        .unwrap();
    let share_id = grant.id();
    let view_id = Default::default();
    let worker = thread::spawn(move || {
        while rx.recv_timeout(Duration::from_secs(10)).is_ok() {
            while let Some(request) = server.next_request() {
                let query = request.query;
                request.respond(move || {
                    Ok(match query {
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
        assert_eq!(tools["tools"].as_array().unwrap().len(), 2);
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
        let missing = rpc(
            "tools/call",
            json!({"name":"desktop_get_snapshot","arguments":{"share_id":"00000000-0000-0000-0000-000000000000"}}),
        );
        assert_eq!(missing["isError"], true);
        assert_eq!(missing["structuredContent"]["code"], "share_unavailable");
        drop(input);
        assert!(child.wait().unwrap().success());
    }
    drop(grant);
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
