use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};
use verlet_inspect::{
    Capture, ChartHistory, Kind, Listing, Output, Query, Scope, Server, Signal, Step, View,
    snapshot::{Chart, Clock, Event, Observation, Page, Scalar, Schema, Snapshot, Source, Window},
};

const BIN: &str = env!("CARGO_BIN_EXE_verlet");

/// Two signals that display one path.
fn colliding() -> Vec<Signal> {
    [
        ("motor.state", vec![Step::Field("speed".into())]),
        ("raw.speed", vec![]),
    ]
    .map(|(id, select)| Signal {
        path: "motor.state.speed".into(),
        capability: Some(id.into()),
        select,
        key: None,
        ty: "f32".into(),
        unit: None,
        bindings: vec!["mock".into()],
    })
    .into()
}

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
        height: 1,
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
            break_before: false,
            time_us: i * 1000,
            event: Event::Sample {
                sequence: i,
                value: Scalar::U64(u64::MAX - i),
            },
        }),
    );
    let capture_id = server.history().retain(share_id, &chart, data).unwrap();
    let plan_id = verlet_inspect::EditId::default();
    let worker = thread::spawn(move || {
        while let Ok(true) = rx.recv_timeout(Duration::from_secs(10)) {
            while let Some(request) = server.next_request() {
                let query = request.query.clone();
                let history = server.history();
                request.respond(async move {
                    Ok(match query {
                        Query::History(query) => Output::History(history.query(query)?),
                        Query::Analyze(q) => {
                            let range = history.interval(&q)?;
                            Output::Analysis(Box::new(verlet_inspect::Report {
                                share_id,
                                capture_id,
                                chart_id: 7,
                                key: q.key,
                                clock: range.clock,
                                start_us: range.start,
                                end_us: range.end,
                                truncated: false,
                                pending: false,
                                stats: verlet_inspect::Statistics {
                                    valid: range.events().len(),
                                    missing: 0,
                                    invalid: 0,
                                    warming_up: 0,
                                    partial: false,
                                    min: range.events().last().cloned(),
                                    max: range.events().first().cloned(),
                                    mean: Some((u64::MAX - 1).to_string()),
                                    rms: None,
                                    std_dev: None,
                                    peak_to_peak: Some("2".into()),
                                },
                                frequency: None,
                                frequency_unavailable: Some("Too few cycles".into()),
                                spectrum: None,
                                spectrum_unavailable: Some("Too few samples".into()),
                            }))
                        }
                        Query::Parameter { share_id, request } => {
                            use verlet_inspect::{
                                Attempt, Outcome, ParameterAction as A, ParameterReply,
                                ParameterResult as R, ParameterValue as V,
                            };
                            let parameter = match request {
                                A::List {} => R::List { parameters: vec![] },
                                A::PreviewSet { set } => {
                                    assert_eq!(
                                        set.parameters[0].value(),
                                        verlet_core::Value::U64(u64::MAX)
                                    );
                                    R::SetPreview(Box::new(verlet_inspect::sets::Preview {
                                        plan_id,
                                        expires_in_seconds: 120,
                                        name: set.name,
                                        source: None,
                                        target: "bench".into(),
                                        probe: None,
                                        build_id: None,
                                        rows: set
                                            .parameters
                                            .into_iter()
                                            .map(|proposed| verlet_inspect::sets::PreviewRow {
                                                proposed,
                                                active: None,
                                                bounds_changed: false,
                                                blocked: Some("Missing".into()),
                                            })
                                            .collect(),
                                    }))
                                }
                                A::RestoreSet { attempt_id } => {
                                    assert_eq!(attempt_id, Some(plan_id));
                                    R::SetPreview(Box::new(verlet_inspect::sets::Preview {
                                        plan_id,
                                        expires_in_seconds: 120,
                                        name: "Undo".into(),
                                        source: None,
                                        target: "bench".into(),
                                        probe: None,
                                        build_id: None,
                                        rows: vec![],
                                    }))
                                }
                                A::ApplySet { plan_id: id, ids } => {
                                    assert_eq!(id, plan_id);
                                    assert_eq!(ids, ["x", "y"]);
                                    R::SetStatus(verlet_inspect::sets::Status {
                                        attempt_id: id,
                                        completed: 0,
                                        total: 2,
                                        cancelling: false,
                                        stopped: None,
                                        rows: None,
                                    })
                                }
                                A::SetStatus { attempt_id } | A::CancelSet { attempt_id } => {
                                    assert_eq!(attempt_id, plan_id);
                                    R::SetStatus(verlet_inspect::sets::Status {
                                        attempt_id,
                                        completed: 1,
                                        total: 2,
                                        cancelling: false,
                                        stopped: Some("Stopped at y".into()),
                                        rows: Some(vec![]),
                                    })
                                }
                                A::Apply {
                                    id,
                                    edit_id,
                                    changes,
                                } => {
                                    assert_eq!(changes[0].field.as_deref(), Some("kp"));
                                    assert_eq!(changes[0].value, "1.8");
                                    let proposed = V::Record(
                                        [
                                            ("kp".into(), Scalar::F32(1.8)),
                                            ("count".into(), Scalar::U64(u64::MAX)),
                                        ]
                                        .into(),
                                    );
                                    R::Status(Attempt {
                                        edit_id,
                                        id,
                                        proposed: proposed.clone(),
                                        observed: Some(proposed),
                                        outcome: Outcome::Verified,
                                        code: None,
                                        message: None,
                                    })
                                }
                                _ => panic!("unexpected parameter request"),
                            };
                            Output::Parameter(Box::new(ParameterReply {
                                share_id,
                                parameter,
                            }))
                        }
                        Query::Control { share_id, command } => {
                            Output::Applied(verlet_inspect::Applied {
                                awaiting_confirmation: matches!(
                                    command,
                                    verlet_inspect::Command::Prepare { .. }
                                ),
                                share_id,
                                command,
                                chart_id: Some(7),
                                key: Some("error".into()),
                                cursors_us: None,
                            })
                        }
                        Query::Signals { share_id, .. } => {
                            Output::Signals(verlet_inspect::Signals {
                                share_id,
                                signals: colliding(),
                                next_offset: None,
                            })
                        }
                        Query::List {} => Output::List(Listing {
                            views: vec![View {
                                target: None,
                                owner: None,
                                session: None,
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
                                pending: None,
                                schema: Schema::V1,
                                firmware: None,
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
    let cli = Command::new(BIN)
        .args([
            "desktop",
            "formula",
            &share_id.to_string(),
            "--key",
            "error",
            "--expression",
            "a - b",
            "--driver",
            "a",
            "--previous",
            "b=500",
            "--chart",
            "7",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        cli.status.success(),
        "{}",
        String::from_utf8_lossy(&cli.stderr)
    );
    let applied: Value = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(applied["command"]["previous"]["b"], "500");
    assert_eq!(applied["command"]["action"], "formula");
    let mut controls = Vec::new();
    for (action, args, fields) in [
        (
            "edit",
            vec!["--chart", "7", "color", "speed", "#f80"],
            json!({"chart_id":7,"edit":{"kind":"color","key":"speed","color":"#f80"}}),
        ),
        ("show", vec!["states"], json!({"destination":"states"})),
        (
            "watch",
            vec!["--path", "motor.speed", "--hz", "50"],
            json!({"path":"motor.speed","rate_hz":50}),
        ),
        (
            "watch",
            vec![
                "--capability",
                "bank.motors",
                "--select",
                "[3].speed",
                "--hz",
                "50",
            ],
            json!({"capability":"bank.motors","select":[{"index":3},{"field":"speed"}],"rate_hz":50}),
        ),
        ("seek", vec!["1500000"], json!({"position_us":"1500000"})),
        ("undo", vec![], json!({})),
        (
            "prepare",
            vec!["record", "bench"],
            json!({"proposal":{"kind":"record","name":"bench"}}),
        ),
        (
            "prepare",
            vec!["update-watch", "speed", "50"],
            json!({"proposal":{"kind":"update_watch","key":"speed","rate_hz":50}}),
        ),
        (
            "prepare",
            vec![
                "trigger",
                "speed",
                "--level",
                "-2",
                "--before-ms",
                "150",
                "--after-ms",
                "400",
            ],
            json!({"proposal":{"kind":"trigger","key":"speed","level":"-2","before_ms":150,"after_ms":400}}),
        ),
        (
            "prepare",
            vec!["remove-watch", "speed"],
            json!({"proposal":{"kind":"remove_watch","key":"speed"}}),
        ),
    ] {
        let cli = Command::new(BIN)
            .args(["desktop", action, &share_id.to_string()])
            .args(args)
            .arg("--json")
            .output()
            .unwrap();
        assert!(
            cli.status.success(),
            "{}",
            String::from_utf8_lossy(&cli.stderr)
        );
        let result: Value = serde_json::from_slice(&cli.stdout).unwrap();
        assert_eq!(result["awaiting_confirmation"], action == "prepare");
        controls.push((action, fields, result));
    }
    let analyze = [
        "desktop",
        "analyze",
        &share_id.to_string(),
        &capture_id.to_string(),
        "--key",
        "speed",
        "--chart",
        "7",
    ];
    let cli = Command::new(BIN)
        .args(analyze)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        cli.status.success(),
        "{}",
        String::from_utf8_lossy(&cli.stderr)
    );
    let report: Value = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(report["stats"]["valid"], 3);
    assert_eq!(
        report["stats"]["max"]["value"]["value"],
        u64::MAX.to_string()
    );
    let human = Command::new(BIN).args(analyze).output().unwrap();
    assert!(String::from_utf8_lossy(&human.stdout).contains("3 valid"));
    // Reserve the global --offset flag for signed byte displacements.
    for args in [vec![], vec!["--page-offset", "32"]] {
        let page = Command::new(BIN)
            .args(["desktop", "signals", &share_id.to_string(), "--json"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            page.status.success(),
            "{}",
            String::from_utf8_lossy(&page.stderr)
        );
        let page: Value = serde_json::from_slice(&page.stdout).unwrap();
        assert_eq!(page["signals"], json!(colliding()));
    }
    // The text form ends with the arguments that watch this one signal.
    let text = Command::new(BIN)
        .args(["desktop", "signals", &share_id.to_string()])
        .output()
        .unwrap();
    let text = String::from_utf8(text.stdout).unwrap();
    let ends: Vec<_> = text
        .lines()
        .map(|l| &l[l.find("--capability").unwrap()..])
        .collect();
    assert_eq!(
        ends,
        [
            "--capability motor.state --select 'speed'",
            "--capability raw.speed"
        ]
    );
    let edit = verlet_inspect::EditId::default();
    let cli = Command::new(BIN)
        .args([
            "desktop",
            "parameter",
            "apply",
            &share_id.to_string(),
            "motor.config",
            "--edit",
            &edit.to_string(),
            "--set",
            "kp=1.8",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        cli.status.success(),
        "{}",
        String::from_utf8_lossy(&cli.stderr)
    );
    let written: Value = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(
        written["parameter"]["observed"]["record"]["count"]["value"],
        u64::MAX.to_string()
    );
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("bench.verlet-params.toml");
    let doc = "version=1\nname='Drive'\n[[parameters]]\nid='gain'\ntype='u64'\nvalue='18446744073709551615'\n";
    std::fs::write(&file, doc).unwrap();
    let set = verlet_inspect::sets::Document::open(&file).unwrap();
    let run = |cmd: &str, args: &[&str]| {
        Command::new(BIN)
            .args([
                "desktop",
                "parameter-set",
                cmd,
                &share_id.to_string(),
                "--json",
            ])
            .args(args)
            .output()
            .unwrap()
    };
    let plan = plan_id.to_string();
    let mut results = vec![];
    for (cmd, args, success) in [
        ("preview", vec![file.to_str().unwrap()], true),
        ("apply", vec![&plan, "--id", "x", "--id", "y"], true),
        ("status", vec![&plan], false),
        ("cancel", vec![&plan], false),
        ("restore", vec!["--attempt", &plan], true),
    ] {
        let output = run(cmd, &args);
        assert_eq!(output.status.success(), success, "{cmd} {output:?}");
        results.push(
            serde_json::from_slice::<Value>(if success {
                &output.stdout
            } else {
                &output.stderr
            })
            .unwrap(),
        );
    }
    assert_eq!(
        results[0]["parameter"]["rows"][0]["proposed"]["value"],
        u64::MAX.to_string()
    );
    assert_eq!(results[1]["parameter"]["attempt_id"], plan);
    assert_eq!(results[2]["parameter"]["stopped"], "Stopped at y");
    assert!(!run("apply", &[&plan]).status.success());
    let oversized = doc.replace("Drive", &"x".repeat(16 * 1024));
    std::fs::write(&file, oversized).unwrap();
    let large = run("preview", &[file.to_str().unwrap()]);
    assert_eq!(
        serde_json::from_slice::<Value>(&large.stderr).unwrap()["code"],
        "too_large"
    );
    for modern in [true, false] {
        let mut child = Command::new(BIN)
            .arg("mcp")
            .args(modern.then_some("--trace"))
            .stderr(Stdio::piped())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stderr = child.stderr.take().unwrap();
        let transcript = thread::spawn(move || {
            let mut text = String::new();
            stderr.read_to_string(&mut text).unwrap();
            text
        });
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
        let tools = tools["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 27);
        for t in tools {
            let read = matches!(
                t["name"].as_str().unwrap(),
                "desktop_list_views"
                    | "desktop_get_history"
                    | "desktop_get_snapshot"
                    | "desktop_analyze"
                    | "desktop_list_signals"
                    | "desktop_list_parameters"
                    | "desktop_read_parameter"
                    | "desktop_parameter_status"
                    | "desktop_preview_parameter_set"
                    | "desktop_restore_parameter_set"
                    | "desktop_parameter_set_status"
            );
            assert_eq!(t["annotations"]["readOnlyHint"], read);
            assert_eq!(
                t["annotations"]["destructiveHint"],
                t["name"] == "desktop_apply_parameter"
                    || t["name"] == "desktop_apply_parameter_set"
            );
        }
        for ((name, mut args), expected) in [
            ("desktop_preview_parameter_set", json!({"set":set})),
            (
                "desktop_apply_parameter_set",
                json!({"plan_id":plan,"ids":["x","y"]}),
            ),
            ("desktop_parameter_set_status", json!({"attempt_id":plan})),
            ("desktop_cancel_parameter_set", json!({"attempt_id":plan})),
            ("desktop_restore_parameter_set", json!({"attempt_id":plan})),
        ]
        .into_iter()
        .zip(&results)
        {
            args["share_id"] = json!(share_id);
            let result = rpc("tools/call", json!({"name":name,"arguments":args}));
            assert_eq!(&result["structuredContent"], expected);
            assert_eq!(
                result["isError"] == true,
                expected["parameter"]["stopped"].is_string()
            );
        }
        let applied_param = rpc(
            "tools/call",
            json!({"name":"desktop_apply_parameter","arguments":{"share_id":share_id,"id":"motor.config","edit_id":edit,"changes":[{"field":"kp","value":"1.8"}]}}),
        );
        assert_eq!(applied_param["structuredContent"], written);
        let measured = rpc(
            "tools/call",
            json!({"name":"desktop_analyze","arguments":{"share_id":share_id,"capture_id":capture_id,"key":"speed","chart_id":7}}),
        );
        assert_eq!(measured["structuredContent"], report);
        let frozen = rpc(
            "tools/call",
            json!({"name":"desktop_freeze","arguments":{"share_id":share_id}}),
        );
        assert_eq!(frozen["structuredContent"]["command"]["action"], "freeze");
        let formula = rpc(
            "tools/call",
            json!({"name":"desktop_formula","arguments":{"share_id":share_id,"key":"error","expression":"a - b","driver":"a","previous":{"b":"500"},"chart_id":7}}),
        );
        assert_eq!(formula["structuredContent"], applied);
        for (action, fields, result) in &controls {
            let mut fields = fields.clone();
            fields["share_id"] = json!(share_id);
            let reply = rpc(
                "tools/call",
                json!({"name":format!("desktop_{action}"),"arguments":fields}),
            );
            assert_eq!(&reply["structuredContent"], result);
        }
        let page = rpc(
            "tools/call",
            json!({"name":"desktop_list_signals","arguments":{"share_id":share_id}}),
        );
        assert_eq!(page["structuredContent"]["signals"], json!(colliding()));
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
        let trace = transcript.join().unwrap();
        if modern {
            assert!(trace.contains("→ desktop_apply_parameter"));
            assert!(trace.contains("    kp  \"1.8\""));
            assert!(trace.contains("← error"));
            assert!(!trace.contains(&share_id.to_string()));
            assert!(!trace.contains('\x1b'));
        } else {
            assert!(trace.is_empty(), "{trace}");
        }
    }
    tx.send(false).unwrap();
    worker.join().unwrap();
}

#[test]
fn a_desktop_watch_names_one_signal_one_way() {
    for args in [
        &[][..],
        &["--path", "a", "--capability", "a"],
        &["--path", "a", "--select", "speed"],
        &["--select", "speed"],
        &["--capability", "a", "--select", "speed["],
    ] {
        let out = Command::new(BIN)
            .args(["desktop", "watch", "00000000-0000-0000-0000-000000000000"])
            .args(["--hz", "10", "--json"])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
    }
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
