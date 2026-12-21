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
        ("version = 1", "version = 2"),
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
    ] {
        assert!(File::parse(&EXAMPLE.replace(from, to)).is_err(), "{to}");
    }
    assert!(
        File::parse(include_str!(
            "../../../../docs/examples/analysis.verlet.toml"
        ))
        .unwrap_err()
        .contains("derived")
    );
    let mixed = EXAMPLE.replacen("clock = \"target\"", "clock = \"host\"", 1);
    assert!(File::parse(&mixed).unwrap_err().contains("mixed clock"));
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
    assert_eq!(desk.active().work.rows.len(), 2);
    assert!(!desk.active().work.charts.can_undo());
    desk.close();
    assert!(desk.active().connected);
    assert!(
        desk.active()
            .work
            .session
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
    preview.matches[i].choice = Ok(preview.alternatives(i).remove(0));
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
    Capture::subscribe(&desk.tabs[0].work.session, requests)
        .unwrap()
        .write(&path, std::num::NonZeroU64::new(4), || false)
        .unwrap();
    let p = Playback::open(&path).unwrap();
    let review = Preview::new(example(), Destination::Replay(p.another_view().unwrap()));
    let current = review.matches[1].choice.as_ref().unwrap();
    assert_eq!(p.tracks[current.id.raw().unwrap()].stream, 3);
    let mut loaded = example();
    loaded.file.signals["current"].unit = Some("mA".into());
    loaded.file.charts[0].right.as_mut().unwrap().unit = Some("mA".into());
    let preview = Preview::new(loaded, Destination::Replay(p));
    assert!(
        preview.matches[0]
            .choice
            .as_ref()
            .err()
            .unwrap()
            .contains("matching streams")
    );
    assert_eq!(preview.alternatives(0).len(), 3);
    assert!(preview.matches[1].choice.is_err());
    assert!(preview.alternatives(1).is_empty());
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
    use std::time::{Duration, Instant};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.verlet.toml");
    fs::write(&path, EXAMPLE).unwrap();
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut ui = TestUi::new(&graphics, [960, 660], demo_desk()).unwrap();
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
    assert!(ui.click("workspace").unwrap());
    assert!(ui.element("save-workspace").unwrap().is_some());
    ui.runtime()
        .update(|cx| root.update(cx, |app, cx| app.load_dashboard(path.clone(), false, cx)));
    finish(&mut ui);
    assert!(ui.click("bind-active").unwrap());
    ui.render().unwrap();
    assert!(ui.click("apply-workspace").unwrap());
    assert_eq!(ui.read(|d| d.tabs.len()), 2);
    assert!(ui.click("workspace").unwrap());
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
        .alternatives(index)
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
    let preview = Preview::new(loaded, Destination::Replay(Playback::open(&path).unwrap()));
    let index = preview.loaded.file.signals.get_index_of("current").unwrap();
    assert!(preview.matches[index].choice.is_err());
    assert_eq!(preview.alternatives(index).len(), 1);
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

#[test]
fn version_one_save_never_silently_drops_a_derived_trace() {
    let mut desk = demo_desk();
    let tab = desk.active();
    let raw = tab.work.rows[0].node;
    let descriptor = &tab.work.nodes[raw].signal.as_ref().unwrap().descriptor;
    let clock = tab.work.rows[0].clock;
    let input = crate::charts::Input {
        raw,
        descriptor,
        clock,
    };
    let transform = crate::charts::Transform {
        name: "absolute".into(),
        expression: "abs(x)".into(),
    };
    tab.work.charts.derive(input, transform, None).unwrap();
    let path = Path::new("test.verlet.toml");
    assert!(
        desk.board()
            .unwrap()
            .snapshot(path)
            .err()
            .unwrap()
            .contains("derived")
    );
    desk.active().work.charts.undo();
    assert!(desk.board().unwrap().snapshot(path).is_ok());
}
