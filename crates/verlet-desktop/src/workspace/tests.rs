use super::*;
use crate::{
    charts::Edit,
    tests::{demo_desk, sample_file},
};
use std::fs;

const EXAMPLE: &str = include_str!("../../../../docs/examples/motor.verlet.toml");

fn example() -> Loaded {
    Loaded {
        path: "motor.verlet.toml".into(),
        text: EXAMPLE.into(),
        file: File::parse(EXAMPLE).unwrap(),
    }
}

#[test]
fn schema_rejects_unimplemented_features_and_invalid_references() {
    for (from, to) in [
        ("version = 1", "version = 4"),
        ("id = \"response\"", "id = \"speed\""),
        ("span_us = 2000000", "span_us = 0"),
        ("height = 2", "height = 0"),
        ("signal = \"current\"", "signal = \"absent\""),
        ("rate_hz = 100", "rate_hz = 0"),
        ("range = \"auto\"", "range = \"symmetric\""),
        ("type = \"f32\"", "type = \"f64\""),
        ("field = \"current\"", "index = -1"),
        ("axis = \"right\"", "axis = \"left\""),
        (
            "height = 1",
            "height = 1\nmeasurements = [{signal = \"unknown\", metrics = [\"min\"]}]",
        ),
        (
            "height = 1",
            "height = 1\nmeasurements = [{signal = \"speed\", metrics = [\"min\", \"min\"]}]",
        ),
        (
            "height = 1",
            "height = 1\nmeasurements = [{signal = \"speed\", metrics = [\"fft\"]}]",
        ),
        ("version = 1", "version = 1\nrun = true"),
        ("color = \"amber\"", "color = \"orange\""),
        ("color = \"amber\"", "color = \"#ff88\""),
        ("color = \"amber\"", "color = \"rgb(255, 136, 256)\""),
    ] {
        assert!(File::parse(&EXAMPLE.replace(from, to)).is_err(), "{to}");
    }
    let mixed = EXAMPLE.replacen("clock = \"target\"", "clock = \"host\"", 1);
    assert!(File::parse(&mixed).unwrap_err().contains("mixed clock"));
}

#[test]
fn trace_colors_load_from_any_form_and_save_as_names_or_hex() {
    use crate::charts::TraceColor;
    let error = File::parse(&EXAMPLE.replace("\"amber\"", "\"#ff88zz\"")).unwrap_err();
    assert_eq!(
        error,
        "charts[0] (response).traces[1]: color \"#ff88zz\": Hex colors need 3 or 6 digits"
    );
    let text = EXAMPLE
        .replace("\"blue\"", "\"hsl(210, 50%, 40%)\"")
        .replace("\"amber\"", "\"RGB(255 136 0)\"")
        .replace("\"teal\"", "\"#F80\"");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("colors.verlet.toml");
    fs::write(&path, text).unwrap();
    let mut desk = demo_desk();
    desk.dashboard.loaded = Some(Loaded::open(path).unwrap());
    desk.preview_active();
    desk.apply_workspace();
    assert_eq!(desk.dashboard.message, None);
    let colors = |desk: &mut Desk| -> Vec<TraceColor> {
        let charts = desk.active().work.charts.list();
        charts
            .iter()
            .flat_map(|c| c.traces.iter().map(|t| t.color))
            .collect()
    };
    let orange = TraceColor::rgb([255, 136, 0]);
    let expected = vec![TraceColor::rgb([0x33, 0x66, 0x99]), orange, orange];
    assert_eq!(colors(&mut desk), expected);
    let first = desk.active().work.charts.list()[0].id;
    let speed = desk.active().work.charts.list()[0].traces[0].signal;
    desk.active()
        .work
        .charts
        .edit(Edit::Color(first, speed, TraceColor::palette(4)))
        .unwrap();
    let path = dir.path().join("saved.verlet.toml");
    let out = desk.board().unwrap().snapshot(&path).unwrap();
    out.save(path.clone(), None).unwrap();
    let saved = Loaded::open(path).unwrap();
    let written: Vec<_> = saved
        .file
        .charts
        .iter()
        .flat_map(|c| c.traces.iter().map(|t| t.color.as_str()))
        .collect();
    assert_eq!(written, ["pink", "#ff8800", "#ff8800"]);
    assert_eq!(saved.file.version, 1);
    desk.dashboard.loaded = Some(saved);
    desk.preview_active();
    desk.apply_workspace();
    assert_eq!(colors(&mut desk), [TraceColor::palette(4), orange, orange]);
}

#[test]
fn live_round_trip_and_close_keep_the_original_session_running() {
    let mut desk = demo_desk();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bench.verlet.toml");
    let w = &mut desk.active().work;
    let first = w.charts.list()[0].id;
    let current = w.source(&w.rows[1]);
    w.charts
        .edit(Edit::Place(current.clone(), Some(first)))
        .unwrap();
    w.charts.edit(Edit::Toggle(first, current.id)).unwrap();
    w.charts
        .edit(Edit::Pin(first, current.id, crate::measure::Metric::Mean))
        .unwrap();
    w.charts
        .edit(Edit::Rename(first, Some(current.id), "Motor #1".into()))
        .unwrap();
    w.charts.edit(Edit::Resize(first, 3)).unwrap();
    w.span = 1_000_000;
    w.charts.document.dock.toggle_browser();
    let expected = w.charts.list().to_vec();
    let out = desk.board().unwrap().snapshot(&path).unwrap();
    out.save(path.clone(), None).unwrap();
    let loaded = Loaded::open(path.clone()).unwrap();
    assert_eq!(loaded.file.time_groups[0].span_us, 5_000_000);
    assert!(!loaded.text.contains("session_id"));
    desk.dashboard.loaded = Some(loaded);
    desk.preview_active();
    assert!(
        matches!(&desk.dashboard.preview.as_ref().unwrap().target,Destination::Live(w) if w.rows.is_empty())
    );
    desk.apply_workspace();
    assert_eq!(desk.tabs.len(), 2);
    assert_eq!(desk.tabs[0].work.id, desk.tabs[1].work.id);
    assert_eq!(desk.active().work.charts.list(), expected);
    assert!(
        !desk
            .active()
            .work
            .charts
            .document
            .dock
            .visible(crate::docking::Panel::Browser)
    );
    desk.active().work.charts.document.dock.reset();
    assert!(
        !desk.tabs[0]
            .work
            .charts
            .document
            .dock
            .visible(crate::docking::Panel::Browser)
    );
    assert_eq!(desk.active().work.rows.len(), 2);
    assert!(!desk.active().work.charts.can_undo());
    desk.close();
    assert!(desk.active().connected);
    assert!(
        desk.active()
            .work
            .session
            .local()
            .read(&"motor.state".parse().unwrap())
            .is_ok()
    );
}

#[test]
fn replay_projects_parent_fields_and_handles_moved_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("run.mcap");
    sample_file(&path);
    let mut desk = demo_desk();
    desk.dashboard.loaded = Some(example());
    let mut p = Playback::open(&path).unwrap();
    p.tracks.reverse();
    desk.preview_source(Ok(Destination::Replay(p)));
    desk.apply_workspace();
    let p = desk.playback();
    assert_eq!(p.span, 2_000_000);
    let trace = &p.charts.list()[0].traces[0];
    assert_eq!(
        p.tracks[trace.signal.raw().unwrap()].name,
        "motor.state.speed"
    );
    let output = dir.path().join("updated.toml");
    let snapshot = Active::Replay(p).snapshot(&output).unwrap();
    assert_eq!(snapshot.file.charts[0].id, "response");
    assert_eq!(
        snapshot.file.signals["speed"].select,
        example().file.signals["speed"].select
    );
    snapshot
        .save(output.clone(), p.charts.document.loaded.clone())
        .unwrap();
    desk.media.files.clear();
    desk.media.selected = None;
    let loaded = Loaded::open(output).unwrap();
    assert_eq!(
        loaded.suggested_recording(),
        Some(path.canonicalize().unwrap())
    );
    let moved = dir.path().join("moved.mcap");
    fs::rename(path, &moved).unwrap();
    assert!(loaded.suggested_recording().is_none());
    desk.dashboard.loaded = Some(loaded);
    desk.preview_source(Playback::open(&moved).map(Destination::Replay));
    desk.apply_workspace();
    assert_eq!(desk.playback().charts.list().len(), 2);
    assert!(desk.playback().charts.document.missing.is_empty());
}

#[test]
fn partial_match_preserves_positions_and_allows_explicit_repair() {
    let mut desk = demo_desk();
    let mut loaded = example();
    loaded.file.signals["current"].select = vec![format::Step::Field("gone".into())];
    desk.dashboard.loaded = Some(loaded);
    desk.preview_active();
    desk.apply_workspace();
    let w = &desk.active().work;
    assert_eq!(w.rows.len(), 1);
    assert_eq!(w.charts.list()[0].traces.len(), 2);
    assert!(
        w.charts
            .document
            .missing
            .contains_key(&w.charts.list()[0].traces[1].signal)
    );
    desk.rebind_workspace();
    let preview = desk.dashboard.preview.as_mut().unwrap();
    let i = preview.loaded.file.signals.get_index_of("current").unwrap();
    preview.matches[i].choice = Ok(preview.alternatives(i, "").remove(0));
    desk.apply_workspace();
    assert_eq!(desk.active().work.rows.len(), 2);
    assert!(desk.active().work.charts.document.missing.is_empty());
}

#[test]
fn replay_requires_unique_stream_and_exact_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("run.mcap");
    use verlet_recording::{Capture, Request};
    let desk = demo_desk();
    let requests = [None, Some("speed"), Some("speed"), Some("current")].map(|field| Request {
        id: "motor.state".parse().unwrap(),
        selection: field
            .into_iter()
            .map(|s| verlet_core::Selector::Field(s.into()))
            .collect(),
        options: WatchOptions::new(100).binding("telemetry".parse().unwrap()),
        origin_json: None,
    });
    Capture::subscribe(desk.tabs[0].work.session.local(), requests)
        .unwrap()
        .write(&path, std::num::NonZeroU64::new(4), || false)
        .unwrap();
    let p = Playback::open(&path).unwrap();
    let review = Preview::new(example(), Destination::Replay(p.another_view().unwrap())).unwrap();
    let current = review.matches[1].choice.as_ref().unwrap();
    assert_eq!(p.tracks[current.id.raw().unwrap()].stream, 3);
    let mut loaded = example();
    loaded.file.signals["current"].unit = Some("mA".into());
    loaded.file.charts[0].right.as_mut().unwrap().unit = Some("mA".into());
    let preview = Preview::new(loaded, Destination::Replay(p)).unwrap();
    assert!(
        preview.matches[0]
            .choice
            .as_ref()
            .err()
            .unwrap()
            .contains("matching streams")
    );
    assert_eq!(preview.alternatives(0, "").len(), 3);
    assert!(preview.matches[1].choice.is_err());
    assert!(preview.alternatives(1, "").is_empty());
}

#[test]
fn atomic_save_preserves_extensions_comments_and_external_changes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bench.toml");
    fs::write(
        &path,
        format!("{EXAMPLE}\n[extensions.scope]\nkey = \"#data\" # note\n"),
    )
    .unwrap();
    let mut desk = demo_desk();
    desk.dashboard.loaded = Some(Loaded::open(path.clone()).unwrap());
    desk.preview_active();
    desk.apply_workspace();
    let board = desk.board().unwrap();
    let original = board.charts().document.loaded.clone();
    let (_, saved) = board
        .snapshot(&path)
        .unwrap()
        .save(path.clone(), original)
        .unwrap();
    assert!(saved.text.contains("# note"));
    assert_eq!(
        saved.file.extensions["scope"]["key"].as_str(),
        Some("#data")
    );
    fs::write(&path, "external change").unwrap();
    assert!(
        board
            .snapshot(&path)
            .unwrap()
            .save(path.clone(), Some(saved))
            .is_err()
    );
    assert!(
        board
            .snapshot(&path)
            .unwrap()
            .save(path.clone(), None)
            .is_err()
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), "external change");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_controls_for_workspaces() {
    use rxui::{TestUi, drawing::GraphicsContext};
    use web_time::{Duration, Instant};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.verlet.toml");
    fs::write(&path, EXAMPLE).unwrap();
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut desk = demo_desk();
    desk.inspect_wake = Some(Arc::new(|| {}));
    let mut ui = TestUi::new(&graphics, [960, 660], desk).unwrap();
    ui.runtime()
        .configure_tasks(
            Arc::new(rxui::ThreadPoolExecutor::new(1, 1).unwrap()),
            || {},
        )
        .unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    let root = ui.entity().clone();
    let finish = |ui: &mut TestUi<Desk>| {
        let start = Instant::now();
        while ui.runtime().pending_tasks() > 0 {
            ui.runtime().poll_tasks();
            assert!(start.elapsed() < Duration::from_secs(3));
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    crate::tests::open_more(&mut ui, "workspace");
    assert!(ui.element("save-workspace").unwrap().is_some());
    assert!(ui.element("share-desktop").unwrap().is_none());
    assert!(ui.click("cancel-workspace").unwrap());
    crate::tests::open_more(&mut ui, "share");
    ui.prepare().unwrap();
    let published = rxui::AccessKitTree::new()
        .update(ui.ui(), "Verlet", 1.)
        .unwrap()
        .unwrap();
    assert!(
        published
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Copy snapshot")
                && node.supports_action(rxui::accesskit::Action::Click))
    );
    assert!(
        !published
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Disconnect")
                && node.supports_action(rxui::accesskit::Action::Click))
    );
    assert!(published.nodes.iter().any(|(_, node)| node.label()
        == Some("Share all tabs with local apps")
        && node.supports_action(rxui::accesskit::Action::Click)));
    assert_eq!(
        ui.semantics("share-desktop").unwrap().unwrap().checked,
        Some(rxui::Checked::False)
    );
    assert!(ui.click("share-desktop").unwrap());
    assert!(ui.read(|d| d.inspection.is_some()));
    assert_eq!(
        ui.semantics("share-desktop").unwrap().unwrap().checked,
        Some(rxui::Checked::True)
    );
    assert!(ui.click("cancel-workspace").unwrap());
    ui.render().unwrap();
    let shared = rxui::AccessKitTree::new()
        .update(ui.ui(), "Verlet", 1.)
        .unwrap()
        .unwrap();
    assert!(
        shared
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Sharing"))
    );
    assert!(ui.click("share").unwrap());
    assert!(ui.click("share-desktop").unwrap());
    assert!(ui.read(|d| d.inspection.is_none()));
    assert!(ui.click("cancel-workspace").unwrap());
    crate::tests::open_more(&mut ui, "settings");
    assert_eq!(
        ui.semantics("appearance-System").unwrap().unwrap().checked,
        Some(rxui::Checked::True)
    );
    assert_eq!(
        ui.semantics("appearance-High contrast")
            .unwrap()
            .unwrap()
            .checked,
        Some(rxui::Checked::False)
    );
    ui.parts()
        .1
        .set_theme(crate::view::themes().high_contrast)
        .unwrap();
    ui.render().unwrap();
    ui.runtime()
        .update(|cx| root.update(cx, |app, cx| app.load_dashboard(path.clone(), false, cx)));
    finish(&mut ui);
    assert!(ui.click("bind-active").unwrap());
    ui.render().unwrap();
    assert!(ui.click("apply-workspace").unwrap());
    assert_eq!(ui.read(|d| d.tabs.len()), 2);
    crate::tests::open_more(&mut ui, "workspace");
    assert!(ui.click("default-view").unwrap());
    assert!(ui.click("save-workspace").unwrap());
    finish(&mut ui);
    assert_eq!(
        ui.read(|d| d.dashboard.message.clone()).as_deref(),
        Some("Workspace saved")
    );
    assert!(ui.click("cancel-workspace").unwrap());
    assert!(ui.click("close").unwrap());
    assert_eq!(ui.read(|d| d.tabs.len()), 1);
    // Simulate the originating tab closing before the load completes.
    ui.runtime().update(|cx| {
        root.update(cx, |app, cx| {
            app.load_dashboard(path.clone(), false, cx);
            app.close();
        })
    });
    finish(&mut ui);
    assert!(ui.read(|d| d.tabs.is_empty() && d.dashboard.loaded.is_none()));
}

#[test]
fn pinned_bindings_and_changed_rates_need_explicit_choices() {
    let mut desk = demo_desk();
    let mut loaded = example();
    loaded.file.signals["speed"].binding = Some("removed".into());
    loaded.file.signals["current"].binding = None;
    desk.dashboard.loaded = Some(loaded);
    desk.preview_active();
    let review = desk.dashboard.preview.as_mut().unwrap();
    let index = review.loaded.file.signals.get_index_of("speed").unwrap();
    assert!(review.matches[index].choice.is_err());
    review.matches[index].choice = Ok(review
        .alternatives(index, "")
        .into_iter()
        .find(|c| c.label.contains("motor.state.speed"))
        .unwrap());
    desk.apply_workspace();
    let board = desk.board().unwrap();
    let saved = board.snapshot(Path::new("demo.toml")).unwrap();
    assert_eq!(
        saved.file.signals["speed"].binding.as_deref(),
        Some("telemetry")
    );
    assert!(saved.file.signals["current"].binding.is_none());

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("run.mcap");
    sample_file(&path);
    let mut loaded = example();
    loaded.file.signals["current"].rate_hz = 20;
    let preview =
        Preview::new(loaded, Destination::Replay(Playback::open(&path).unwrap())).unwrap();
    let index = preview.loaded.file.signals.get_index_of("current").unwrap();
    assert!(preview.matches[index].choice.is_err());
    assert_eq!(preview.alternatives(index, "").len(), 1);
}

#[test]
fn recording_hints_cannot_escape_the_document_directory() {
    let dir = tempfile::tempdir().unwrap();
    let child = dir.path().join("child");
    fs::create_dir(&child).unwrap();
    let outside = dir.path().join("recording.mcap");
    fs::write(&outside, []).unwrap();
    let mut loaded = example();
    loaded.path = child.join("test.toml");
    for path in ["../recording.mcap", outside.to_str().unwrap()] {
        loaded.file.sources[0].recording = Some(path.into());
        assert!(loaded.suggested_recording().is_none());
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside, child.join("linked.mcap")).unwrap();
        loaded.file.sources[0].recording = Some("linked.mcap".into());
        assert!(loaded.suggested_recording().is_none());
    }
}

const ANALYSIS: &str = include_str!("../../../../docs/examples/analysis.verlet.toml");

fn analysis() -> Loaded {
    Loaded {
        path: "analysis.verlet.toml".into(),
        text: ANALYSIS.into(),
        file: File::parse(ANALYSIS).unwrap(),
    }
}

#[test]
fn derived_rms_and_derivative_round_trip_in_both_formula_versions() {
    for (example, input) in [(ANALYSIS, "speed"), (TRACKING, "error")] {
        let text = format!(
            r#"{example}

[derived.level]
expression = "rms({input}, 250ms)"

[derived.rate]
expression = "derivative(level)"
"#
        );
        let file = File::parse(&text).unwrap();
        assert_eq!(File::parse(&toml::to_string(&file).unwrap()).unwrap(), file);
        let error = File::parse(&text.replace("derivative(level)", "unknown(level)")).unwrap_err();
        assert!(error.contains("unknown function"), "{error}");
    }
}

#[test]
fn version_two_validates_graph_and_axes_before_binding() {
    assert!(File::parse(&EXAMPLE.replace("version = 1", "version = 2")).is_ok());
    for (from, to) in [
        ("version = 2", "version = 1"),
        ("moving_mean(speed, 100ms)", "moving_mean(ripple, 100ms)"),
        ("moving_mean(speed, 100ms)", "execute(speed)"),
        ("speed - smooth", "current - speed"),
        ("speed - smooth", r#"convert(speed, \"rpm\")"#),
        ("speed - smooth", "delta(absent)"),
        ("[derived.ripple]", "[derived.speed]"),
        ("[derived.ripple]", "[derived.ripple]\nunit = \"A\""),
        (
            "[derived.ripple]",
            "[derived.unused]\nexpression = \"bad(speed)\"\n[derived.ripple]",
        ),
    ] {
        assert!(File::parse(&ANALYSIS.replace(from, to)).is_err(), "{to}");
    }
    let forward = ANALYSIS
        .replace("moving_mean(speed, 100ms)", "delta(ripple)")
        .replace("speed - smooth", "-speed");
    assert!(File::parse(&forward).is_ok());
}

#[test]
fn saved_formulas_keep_unplotted_drivers_unused_definitions_and_pins_on_replay() {
    let mut desk = demo_desk();
    desk.dashboard.loaded = Some(analysis());
    desk.preview_active();
    desk.apply_workspace();
    let w = &mut desk.active().work;
    assert_eq!(w.rows.len(), 2);
    let c = w.charts.list()[0].id;
    w.charts.edit(Edit::Close(c)).unwrap();
    let chart_id = w.charts.list()[0].id.0;
    let draft = desk
        .draft_snapshot(desk.selected_view_id().unwrap(), Some(chart_id))
        .unwrap();
    let (focused, _) = crate::sharing::focus(draft.finish(), Some(chart_id)).unwrap();
    assert_eq!(focused.formulas.len(), 2);
    let crate::snapshot::Source::Live { watches, .. } = focused.source else {
        panic!("expected live view")
    };
    assert_eq!(watches.len(), 1);
    assert_eq!(watches[0].key, "speed");
    let inputs = desk.board().unwrap().inputs();
    let charts = &mut desk.active().work.charts;
    let plan = charts
        .propose(
            &inputs,
            Definition {
                sampling: None,
                id: charts.next_formula(),
                key: "wheel delta".into(),
                expression: "delta(speed)".into(),
            },
        )
        .unwrap();
    charts.apply_formula(plan, "wheel delta", None).unwrap();
    charts.edit(Edit::Close(charts.list()[1].id)).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.verlet.toml");
    let snap = desk.board().unwrap().snapshot(&path).unwrap();
    snap.save(path.clone(), None).unwrap();
    let loaded = Loaded::open(path.clone()).unwrap();
    assert_eq!(loaded.file.version, 2);
    assert_eq!(loaded.file.derived.len(), 3);
    assert_eq!(loaded.file.charts.len(), 1);
    assert_eq!(loaded.file.charts[0].measurements[0].signal, "ripple");
    assert_eq!(loaded.file.signals.len(), 2);
    let mcap = dir.path().join("test.mcap");
    sample_file(&mcap);
    desk.dashboard.loaded = Some(loaded);
    desk.preview_source(Playback::open(&mcap).map(Destination::Replay));
    desk.apply_workspace();
    let p = desk.playback();
    let trace = &p.charts.list()[0].traces[0];
    assert_eq!(trace.pins.len(), 4);
    assert_eq!(p.charts.derived_name(trace.signal), Some("ripple"));
    assert_eq!(
        p.tracks[p.charts.driver(trace.signal).unwrap()].name,
        "motor.state.speed"
    );
    assert_eq!(p.charts.definitions().count(), 3);
    let saved = desk.board().unwrap().snapshot(&path).unwrap();
    assert_eq!(saved.file.derived["ripple"].expression, "speed - smooth");
    assert!(saved.file.signals.contains_key("speed"));
}

#[test]
fn missing_driver_keeps_all_results_and_one_rebind_repairs_the_chain() {
    let mut desk = demo_desk();
    let mut loaded = analysis();
    loaded.file.signals["speed"].select = vec![format::Step::Field("gone".into())];
    desk.dashboard.loaded = Some(loaded);
    desk.preview_active();
    desk.apply_workspace();
    let w = &desk.active().work;
    assert_eq!(w.rows.len(), 1);
    let ripple = w.charts.list()[1].traces[0].signal;
    assert_eq!(w.charts.missing(ripple).unwrap().0, "speed");
    assert!(w.charts.driver(ripple).is_none());
    assert!(!w.charts.prepare(|_| panic!("must not read missing driver")));
    let snapshot = desk
        .desktop_snapshot(desk.selected_view_id().unwrap())
        .unwrap();
    assert_eq!(snapshot.formulas.len(), 2);
    let trace = &snapshot.charts[1].traces[0];
    assert_eq!(trace.key, "ripple");
    assert!(trace.unavailable.as_ref().unwrap().contains("speed"));
    assert!(trace.window.is_none());
    desk.rebind_workspace();
    let preview = desk.dashboard.preview.as_mut().unwrap();
    assert_eq!(preview.loaded.file.derived.len(), 2);
    let i = preview.loaded.file.signals.get_index_of("speed").unwrap();
    preview.matches[i].choice = Ok(preview.alternatives(i, "").remove(0));
    desk.apply_workspace();
    let w = &desk.active().work;
    assert_eq!(w.rows.len(), 2);
    assert!(w.charts.missing(ripple).is_none());
    let driver = w.charts.driver(ripple).unwrap();
    assert!(w.nodes[driver].path.ends_with("speed"));
    assert_eq!(
        w.charts.driver(w.charts.list()[0].traces[1].signal),
        Some(driver)
    );
}

#[test]
fn shared_edits_are_atomic_and_undoable_and_referenced_definitions_cannot_be_deleted() {
    let mut desk = demo_desk();
    desk.dashboard.loaded = Some(analysis());
    desk.preview_active();
    desk.apply_workspace();
    let inputs = desk.board().unwrap().inputs();
    let charts = &mut desk.active().work.charts;
    let smooth = charts.list()[0].traces[1].signal;
    let uses = charts.uses(smooth);
    assert!(uses.contains(&"ripple".to_string()));
    assert!(uses.contains(&"Motor response".to_string()));
    assert!(uses.contains(&"Speed residual".to_string()));
    assert!(charts.delete_formula(&inputs, smooth).is_err());
    let draft = |expression: &str| Definition {
        sampling: None,
        id: smooth,
        key: "smooth".into(),
        expression: expression.into(),
    };
    assert!(charts.propose(&inputs, draft("delta(ripple)")).is_err());
    assert!(!charts.can_undo());
    let plan = charts
        .propose(&inputs, draft("moving_mean(speed, 50ms)"))
        .unwrap();
    charts.apply_formula(plan, "smooth", None).unwrap();
    assert!(charts.definitions().any(|d| d.expression.contains("50ms")));
    charts.undo();
    assert!(charts.definitions().any(|d| d.expression.contains("100ms")));
    let ripple = charts.list()[1].traces[0].signal;
    charts.edit(Edit::Close(charts.list()[1].id)).unwrap();
    charts.delete_formula(&inputs, ripple).unwrap();
    let before = charts.list().to_vec();
    let plan = charts
        .propose(&inputs, draft(r#"convert(speed, "rpm")"#))
        .unwrap();
    assert!(
        charts
            .apply_formula(plan, "smooth", None)
            .unwrap_err()
            .contains("Incompatible units")
    );
    assert_eq!(charts.list(), before);
    assert!(charts.definitions().any(|d| d.expression.contains("100ms")));
    charts.undo();
    assert_eq!(charts.definitions().count(), 2);
}

#[test]
fn first_save_and_undo_choose_the_oldest_compatible_format() {
    let mut desk = demo_desk();
    let inputs = desk.board().unwrap().inputs();
    let charts = &mut desk.active().work.charts;
    let plan = charts
        .propose(
            &inputs,
            Definition {
                sampling: None,
                id: charts.next_formula(),
                key: "smooth".into(),
                expression: "moving_mean(speed, 75ms)".into(),
            },
        )
        .unwrap();
    charts.apply_formula(plan, "smooth", None).unwrap();
    let path = Path::new("test.verlet.toml");
    let saved = desk.board().unwrap().snapshot(path).unwrap();
    assert_eq!(saved.file.version, 2);
    assert_eq!(saved.file.signals["speed"].capability, "motor.state");
    assert_eq!(
        saved.file.derived["smooth"].expression,
        "moving_mean(speed, 75ms)"
    );
    desk.active().work.charts.undo();
    let raw = desk.board().unwrap().snapshot(path).unwrap();
    assert_eq!(raw.file.version, 1);
    assert!(!toml::to_string(&raw.file).unwrap().contains("derived"));
}

#[test]
fn quoted_keys_and_independent_inputs_survive_changes_to_the_watch_list() {
    let mut desk = demo_desk();
    let inputs = desk.board().unwrap().inputs();
    let speed = inputs["speed"].id;
    let current = inputs["current"].id;
    let w = &mut desk.active().work;
    for (key, expression) in [
        ("left wheel", "delta(speed)"),
        ("load", "abs(current)"),
        ("negative", r#"-ref("left wheel")"#),
    ] {
        let id = w.charts.next_formula();
        let plan = w
            .charts
            .propose(
                &inputs,
                Definition {
                    sampling: None,
                    id,
                    key: key.into(),
                    expression: expression.into(),
                },
            )
            .unwrap();
        w.charts.apply_formula(plan, key, None).unwrap();
    }
    assert_eq!(w.charts.driver(SignalId::Derived(2)), speed.raw());
    let path = Path::new("multi.verlet.toml");
    let saved = desk.board().unwrap().snapshot(path).unwrap();
    assert_eq!(
        File::parse(&toml::to_string(&saved.file).unwrap()).unwrap(),
        saved.file
    );
    let w = &mut desk.active().work;
    w.remove(speed.raw().unwrap());
    let load = SignalId::Derived(1);
    assert_eq!(w.charts.driver(load), current.raw());
    assert_eq!(w.charts.derived_ids().collect::<Vec<_>>(), [load]);
    let saved = desk.board().unwrap().snapshot(path).unwrap();
    assert_eq!(saved.file.derived.len(), 1);
    assert_eq!(saved.file.derived["load"].expression, "abs(current)");
    assert_eq!(saved.file.signals.len(), 1);
}

const TRACKING: &str = include_str!("../../../../docs/examples/tracking.verlet.toml");

fn tracking() -> Loaded {
    Loaded {
        path: "tracking.verlet.toml".into(),
        text: TRACKING.into(),
        file: File::parse(TRACKING).unwrap(),
    }
}

#[test]
fn version_three_checks_driver_and_policy_before_binding() {
    for (from, to) in [
        ("version = 3", "version = 2"),
        ("driver = \"measured\"", ""),
        ("driver = \"measured\"", "driver = \"error\""),
        ("align.command", "align.measured"),
        ("align.command", "align.absent"),
        ("mode = \"previous\"", "mode = \"exact\""),
        ("mode = \"previous\"", "mode = \"next\""),
        ("max_age_us = 15000", ""),
        ("max_age_us = 15000", "max_age_us = 0"),
        ("max_age_us = 15000", "max_age_us = 10000001"),
        ("max_age_us = 15000", "max_age_us = 10000000"),
        ("max_age_us = 15000", "max_age_us = 1\nunknown = true"),
        ("clock = \"target\"", "clock = \"host\""),
        (
            "[derived.filtered_error]",
            "[derived.filtered_error]\ndriver = \"measured\"",
        ),
    ] {
        let text = TRACKING.replacen(from, to, 1);
        assert_ne!(text, TRACKING);
        assert!(File::parse(&text).is_err(), "{from} -> {to}");
    }
    let exact = TRACKING.replace(
        "mode = \"previous\"\nmax_age_us = 15000",
        "mode = \"exact\"",
    );
    assert!(File::parse(&exact).is_ok());
    let implicit = exact.replace("[derived.error.align.command]\nmode = \"exact\"", "");
    assert!(File::parse(&implicit).is_ok());
    assert!(File::parse(&implicit.replace("driver = \"measured\"", "")).is_err());
    assert!(
        File::parse(&ANALYSIS.replace("[derived.smooth]", "[derived.smooth]\nalign = {}")).is_err()
    );
}

#[test]
fn missing_secondary_lists_and_repairs_every_dependent_formula() {
    let mut desk = demo_desk();
    let mut doc = tracking();
    doc.file.signals["command"].capability = "not.available".into();
    desk.dashboard.loaded = Some(doc);
    desk.preview_active();
    assert_eq!(
        desk.dashboard.preview.as_ref().unwrap().matches[1].affected,
        ["error", "filtered_error"]
    );
    desk.apply_workspace();
    let w = &desk.active().work;
    assert_eq!(w.rows.len(), 1);
    for id in w.charts.derived_ids() {
        assert!(w.charts.driver(id).is_some());
        assert_eq!(w.charts.missing(id).unwrap().0, "command");
    }
    assert!(!w.charts.prepare(|_| panic!("unbound secondary")));
    desk.rebind_workspace();
    let preview = desk.dashboard.preview.as_mut().unwrap();
    let i = preview.loaded.file.signals.get_index_of("command").unwrap();
    preview.matches[i].choice = Ok(preview.alternatives(i, "").remove(0));
    desk.apply_workspace();
    let w = &desk.active().work;
    assert_eq!(w.rows.len(), 2);
    assert!(
        w.charts
            .derived_ids()
            .all(|id| w.charts.missing(id).is_none())
    );
    let saved = Active::Live(w).snapshot(Path::new("rebound.toml")).unwrap();
    assert_eq!(saved.file.derived, tracking().file.derived);
    assert_eq!(saved.file.signals["command"].capability, "sim.speed");
}

#[test]
fn version_three_round_trips_hidden_inputs_and_inherited_matches_on_replay() {
    use verlet_recording::{Capture, Request};
    let mut desk = demo_desk();
    desk.dashboard.loaded = Some(tracking());
    desk.preview_active();
    desk.apply_workspace();
    let w = &desk.active().work;
    assert_eq!(w.rows.len(), 2);
    assert!(w.charts.document.missing.is_empty());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tracking.verlet.toml");
    let saved = Active::Live(w).snapshot(&path).unwrap();
    assert_eq!(saved.file.version, 3);
    saved.save(path.clone(), None).unwrap();
    let loaded = Loaded::open(path.clone()).unwrap();
    assert_eq!(loaded.file.derived, tracking().file.derived);

    // Step the demo clock once per recorder turn. The two streams have
    // different rates but share deterministic source timestamps.
    let target = std::cell::RefCell::new(verlet_core::demo::target().unwrap());
    let session = target.borrow().open().unwrap();
    let requests = w.rows.iter().map(|r| {
        let signal = w.nodes[r.node].signal.as_ref().unwrap();
        Request {
            id: signal.id.clone(),
            selection: signal.selection.clone(),
            options: r.options.clone(),
            origin_json: None,
        }
    });
    let capture = Capture::subscribe(&session, requests).unwrap();
    let mcap = dir.path().join("tracking.mcap");
    let stats = capture
        .write(&mcap, None, || {
            let mut target = target.borrow_mut();
            if target.time_us().unwrap() > 150_000 {
                return true;
            }
            target.sample_due();
            target.advance_us(1000).unwrap();
            false
        })
        .unwrap();
    assert_eq!(stats.samples, 151 + 16);
    desk.dashboard.loaded = Some(loaded);
    desk.preview_source(Playback::open(&mcap).map(Destination::Replay));
    desk.apply_workspace();
    let p = desk.playback();
    assert!(p.charts.document.missing.is_empty());
    let chart = &p.charts.list()[0];
    assert_eq!(chart.traces[0].pins.len(), 2);
    let start = web_time::Instant::now();
    while p.charts.prepare(|i| p.calculation(i, p.end)) {
        assert!(start.elapsed().as_secs() < 3);
        std::thread::yield_now();
    }
    assert_eq!(p.charts.calculation_error(), None);
    for trace in &chart.traces {
        let history = p.charts.calculated(trace.signal).unwrap();
        assert_eq!(history.events().len(), 151);
        assert!(history.events().get(137).unwrap().finite().is_some());
        let evidence = history.matched_inputs(137_000);
        assert!(
            evidence[0].contains("command")
                && evidence[0].contains("@ 130000 µs")
                && evidence[0].contains("age 7000 µs")
        );
    }
    let saved = Active::Replay(p).snapshot(&path).unwrap();
    assert_eq!(saved.file.signals.len(), 2);
    assert_eq!(saved.file.derived, tracking().file.derived);
    p.charts.edit(Edit::Close(p.charts.list()[0].id)).unwrap();
    let unused = Active::Replay(p).snapshot(&path).unwrap();
    assert_eq!(unused.file.version, 3);
    assert_eq!(unused.file.signals.len(), 2);
    assert_eq!(unused.file.derived, tracking().file.derived);
}

#[test]
fn edits_keep_the_driver_and_undo_restores_the_required_version() {
    let mut desk = demo_desk();
    desk.dashboard.loaded = Some(tracking());
    desk.preview_active();
    desk.apply_workspace();
    let inputs = desk.board().unwrap().inputs();
    let w = &mut desk.active().work;
    let path = Path::new("edited.toml");
    assert_eq!(
        w.charts
            .timelines(&inputs, r#"ref("filtered_error") - measured"#)
            .unwrap(),
        ["measured"]
    );
    assert_eq!(
        w.charts.timelines(&inputs, "error - command").unwrap(),
        ["measured", "command"]
    );
    let mut draft = w.charts.definitions().next().unwrap().clone();
    draft.expression = "measured - command".into();
    let plan = w.charts.propose(&inputs, draft.clone()).unwrap();
    w.charts.apply_formula(plan, "error", None).unwrap();
    let reversed = Active::Live(w).snapshot(path).unwrap();
    assert_eq!(
        reversed.file.derived["error"].driver.as_deref(),
        Some("measured")
    );
    draft.expression = "abs(measured)".into();
    assert!(w.charts.propose(&inputs, draft.clone()).is_err());
    assert_eq!(Active::Live(w).snapshot(path).unwrap().file, reversed.file);
    draft.sampling = None;
    let plan = w.charts.propose(&inputs, draft).unwrap();
    w.charts.apply_formula(plan, "error", None).unwrap();
    assert_eq!(Active::Live(w).snapshot(path).unwrap().file.version, 2);
    w.charts.undo();
    assert_eq!(Active::Live(w).snapshot(path).unwrap().file, reversed.file);
}

#[test]
fn shared_multi_input_formula_preserves_sampling_and_native_undo() {
    use verlet_inspect::{Command, snapshot::Time};
    let mut desk = demo_desk();
    desk.dashboard.loaded = Some(tracking());
    desk.preview_active();
    desk.apply_workspace();
    let id = desk.selected_view_id().unwrap();
    let share = "b05bee60-5631-452e-86bc-e5f6ef987068".parse().unwrap();
    let path = Path::new("controlled.toml");
    let saved = desk.board().unwrap().snapshot(path).unwrap().file;
    let formula = |driver: Option<String>| Command::Formula {
        key: "residual".into(),
        expression: "measured - command".into(),
        chart_id: None,
        driver,
        previous: [("command".into(), Time(5000))].into(),
    };
    assert!(desk.control(id, share, formula(None)).is_err());
    assert!(
        desk.control(id, share, formula(Some("command".into())))
            .is_err()
    );
    desk.control(id, share, formula(Some("measured".into())))
        .unwrap();
    let snapshot = desk.desktop_snapshot(id).unwrap();
    let f = snapshot
        .formulas
        .iter()
        .find(|f| f.key == "residual")
        .unwrap();
    assert_eq!(f.driver.as_deref(), Some("measured"));
    assert!(matches!(
        f.alignment["command"],
        verlet_inspect::snapshot::Alignment::Previous { max_age_us: 5000 }
    ));
    assert!(
        desk.board()
            .unwrap()
            .snapshot(path)
            .unwrap()
            .file
            .derived
            .contains_key("residual")
    );
    desk.active().work.charts.undo();
    assert_eq!(desk.board().unwrap().snapshot(path).unwrap().file, saved);
}

#[test]
fn inputs_restore_by_id_and_selectors_without_listing_their_array() {
    use crate::tests::browse::{declared, open, target, value};
    use verlet_core::Selector;
    let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let runtime = verlet_core::Runtime::new();
    let pump = crate::reader::Pump::new(|| true).unwrap();
    let speed = value(
        "bank.motors",
        vec![Selector::Index(150), Selector::Field("speed".into())],
    );
    let live = || Workspace::empty(open(&runtime, target(&reads, declared()))).unwrap();

    // One tab plots an element far outside the first page and a formula of it.
    let mut first = live();
    let slot = first.ensure_signal(&speed).unwrap();
    first
        .watch(slot, WatchOptions::new(20), true, &pump)
        .unwrap();
    let draft = Definition {
        id: first.charts.next_formula(),
        key: "double".into(),
        expression: "speed * 2".into(),
        sampling: None,
    };
    let plan = first
        .charts
        .propose(&Active::Live(&first).inputs(), draft)
        .unwrap();
    first.charts.apply_formula(plan, "double", None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bank.verlet.toml");
    let saved = Active::Live(&first).snapshot(&path).unwrap();
    saved.save(path.clone(), None).unwrap();
    let loaded = Loaded::open(path).unwrap();
    let request = &loaded.file.signals["speed"];
    assert_eq!(request.capability, "bank.motors");
    assert_eq!(
        request.select,
        [Step::Index(150), Step::Field("speed".into())]
    );

    // Another tab has no slot and has never opened the array.
    let mut catalog = declared();
    let rpm = verlet_core::Descriptor::scalar(verlet_core::ScalarType::F32)
        .with_unit(verlet_core::Unit::RadiansPerSecond);
    catalog.push((
        "spare",
        "spare",
        verlet_core::Descriptor::array(rpm, verlet_core::Length::Fixed(10_000)),
    ));
    let second = Workspace::empty(open(&runtime, target(&reads, catalog))).unwrap();
    assert!(second.nodes.is_empty());
    let mut preview = Preview::new(loaded, Destination::Live(second)).unwrap();
    // Manual repair must search before truncating the choice list.
    let choices = preview.alternatives(0, "spare[9000]");
    assert_eq!(choices.len(), 1);
    assert!(choices[0].label.starts_with("spare[9000]"));
    assert!(preview.matches.iter().all(|m| m.choice.is_ok()));
    assert_eq!(preview.matches[0].affected, ["double"]);
    preview.restore(&pump, MAX_ROWS).unwrap();
    let Destination::Live(w) = preview.target else {
        panic!("live destination");
    };
    assert_eq!(w.nodes.len(), 1);
    assert_eq!(w.nodes[0].at, speed);
    assert_eq!(w.nodes[0].path, "bank.motors[150].speed");
    assert_eq!(w.signal_slot(&speed), Some(0));
    let rows: Vec<_> = w.rows.iter().map(|r| (r.node, r.options.rate_hz)).collect();
    assert_eq!(rows, [(0, 20)]);
    let input = SignalId::Raw(0);
    assert_eq!(
        w.charts.dependencies().collect::<Vec<_>>(),
        [(input, "speed")]
    );
    let derived = w.charts.definitions().next().unwrap();
    assert_eq!(
        (derived.key.as_str(), derived.expression.as_str()),
        ("double", "speed * 2")
    );
    let traces: Vec<_> = w.charts.list().iter().flat_map(|c| &c.traces).collect();
    assert!(traces.iter().any(|t| t.signal == input));
    assert!(traces.iter().any(|t| t.signal == derived.id));
}

#[test]
fn chart_rows_round_trip_and_ignore_entries_that_no_longer_fit() {
    use verlet_ui::layout::Edge;
    let open = |text: String| {
        let mut desk = demo_desk();
        desk.dashboard.loaded = Some(Loaded {
            path: "rows.verlet.toml".into(),
            file: File::parse(&text).unwrap(),
            text,
        });
        desk.preview_active();
        desk.apply_workspace();
        assert_eq!(desk.dashboard.message, None);
        desk
    };
    let shape = |desk: &mut Desk| -> Vec<(u8, u16, Option<u16>)> {
        let charts = desk.active().work.charts.list();
        charts
            .iter()
            .map(|c| (c.height, c.weight, c.beside))
            .collect()
    };
    let save = |desk: &Desk| {
        let file = desk
            .board()
            .unwrap()
            .snapshot("rows.verlet.toml".as_ref())
            .unwrap()
            .file;
        toml::to_string(&file).unwrap()
    };
    let mut desk = open(EXAMPLE.into());
    // Plain rows need no extension.
    assert!(!save(&desk).contains("verlet_chart_rows"));
    let charts = &mut desk.active().work.charts;
    let [first, second] = [0, 1].map(|i| charts.list()[i].id);
    charts
        .edit(Edit::Arrange(second, first, Edge::Right))
        .unwrap();
    use crate::charts::Resize;
    use verlet_ui::layout::rows::Grip;
    charts.resize(Resize::Begin(Grip::Column(second, 1000.)));
    charts.resize(Resize::To(-120.));
    charts.resize(Resize::End);
    let text = save(&desk);
    assert!(text.contains("beside = \"response\""), "{text}");
    let saved = shape(&mut desk);
    assert_eq!(saved, [(2, 2000, None), (2, 2000, Some(380))]);
    assert_eq!(shape(&mut open(text.clone())), saved);

    // A renamed neighbour, a wrong type or an impossible value falls back.
    let plain = [(2, 2000, None), (2, 2000, None)];
    for (from, to, expected) in [
        ("beside = \"response\"", "beside = \"gone\"", plain),
        ("beside = \"response\"", "beside = 3", plain),
        (
            "share = 380",
            "share = 20000",
            [(2, 2000, None), (2, 2000, Some(500))],
        ),
    ] {
        let edited = text.replace(from, to);
        assert_ne!(edited, text);
        assert_eq!(shape(&mut open(edited)), expected, "{to}");
    }
    // A fine height applies while it still agrees with the coarse one.
    let fine = |weight| {
        format!("{EXAMPLE}\n[extensions.verlet_chart_rows_v1.response]\nweight = {weight}\n")
    };
    assert_eq!(shape(&mut open(fine(2300)))[0], (2, 2300, None));
    assert_eq!(shape(&mut open(fine(3300)))[0], (2, 2000, None));
    let mut desk = open(fine(2300));
    assert!(save(&desk).contains("weight = 2300"));
    desk.active()
        .work
        .charts
        .edit(Edit::Equalize(None))
        .unwrap();
    assert!(!save(&desk).contains("verlet_chart_rows"));
}
