use super::{
    bench::{Bench, Review},
    connect::Connection,
    *,
};

impl Desk {
    /// As `reuse_bench`, for a desk without a window.
    fn reuse_now(&mut self, sid: crate::SessionId) -> Result<(), String> {
        let (batch, session) = self.shared_batch(sid)?;
        let extend =
            crate::hardware::extend_catalog(self.runtime.clone(), session, batch.signals.clone());
        let session = verlet_client::wait(extend)?;
        self.finish_batch(batch, Connection::Shared(sid, session))
    }
}
use crate::{
    hardware::{Board, Image, Memory, Pending},
    reader::Pump,
    tests::until,
};
use std::fs;
use verlet_core::{
    Runtime,
    probe::{AttachMode, SwdSpeed},
};
use web_time::{Duration, Instant};

const EXAMPLE: &str = include_str!("../../../../docs/examples/gimbal.verlet.toml");
const ELF: &[u8] = include_bytes!("../../../verlet-core/tests/fixtures/elf/app.elf");

fn fixture(dir: &Path) -> Loaded {
    fs::write(dir.join("app.elf"), ELF).unwrap();
    let path = dir.join("test.verlet.toml");
    fs::write(
        &path,
        EXAMPLE.replace(
            "[sources.board.hardware.images.app]",
            "[sources.board.hardware.images.app]\npath = \"app.elf\"",
        ),
    )
    .unwrap();
    Loaded::open(path).unwrap()
}

fn desk() -> Desk {
    Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap()
}

fn board(serial: &str) -> Board {
    Board {
        rtt: None,
        chip: "STM32H723VG".into(),
        selector: format!("1234:5678:{serial}").parse().unwrap(),
        speed: SwdSpeed::Khz(4000.try_into().unwrap()),
        mode: AttachMode::MemAp,
        image: None,
        origins: HashMap::new(),
    }
}

fn attach(d: &mut Desk, serial: &str) -> verlet_core::SessionId {
    let board = board(serial);
    let batch = d.bench().unwrap().batch(board.clone(), MAX_ROWS).unwrap();
    let id = d
        .runtime
        .attach_mock_probe(
            batch.layout().unwrap(),
            board.selector,
            board.speed,
            board.mode,
        )
        .unwrap();
    d.finish_batch(
        batch,
        Connection::New(Pending::local(d.runtime.clone(), id).unwrap()),
    )
    .unwrap();
    id
}

#[test]
fn schema_rejects_mixed_or_incomplete_declarations() {
    for (from, to) in [
        ("version = 4", "version = 3"),
        ("speed_khz = 4000", "speed_khz = 0"),
        ("image = \"app\"", "image = \"missing\""),
        ("select = []", "select = [{index = 1}]"),
        ("kind = \"elf\"", "kind = \"address\""),
        ("kind = \"elf\"", "kind = \"elf\"\naddress = 123"),
        ("clock = \"host\"", "clock = \"target\""),
        ("symbol_id = \"be", "symbol_id = \"zz"),
        ("member =", "deref = [0]\nmember ="),
    ] {
        assert!(File::parse(&EXAMPLE.replace(from, to)).is_err(), "{to}")
    }
}

#[test]
fn restored_mirrors_still_require_a_live_identity() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = fixture(dir.path());
    let path = dir.path().join("app.elf");
    fs::write(
        &path,
        include_bytes!("../../../verlet-firmware/tests/fixtures/identity.elf"),
    )
    .unwrap();
    let image = Image::indexed(path).unwrap();
    let mirror = image.firmware().unwrap()[0].mirror().unwrap();
    loaded.file.charts.clear();
    loaded.file.derived.clear();
    let mut signal = loaded.file.signals[0].clone();
    signal.memory = Some(
        image
            .declaration("app".into(), mirror.symbol, &mirror.path)
            .unwrap()
            .memory,
    );
    loaded.file.signals.clear();
    loaded.file.signals.insert("gain".into(), signal);
    let bench = Bench::open(loaded).unwrap();
    let board = board("restore-without-heartbeat");
    let batch = bench.batch(board.clone(), MAX_ROWS).unwrap();
    let runtime = Runtime::new();
    let result = runtime.attach_mock_probe(
        batch.layout().unwrap(),
        board.selector,
        board.speed,
        board.mode,
    );
    assert_eq!(result.unwrap_err().code(), "identity_unavailable");
}

#[test]
fn review_advances_only_accepted_rows_and_keeps_the_old_definition() {
    let dir = tempfile::tempdir().unwrap();
    let mut l = fixture(dir.path());
    let original = l.file.signals[0].clone();
    // An appended byte changes the artifact without changing debug info.
    let mut bytes = ELF.to_vec();
    bytes.push(0);
    fs::write(dir.path().join("app.elf"), bytes).unwrap();
    if let Some(Memory::Elf(sym)) = &mut l.file.signals[0].memory {
        sym.previous_address = 0x24001110
    }
    let mut b = Bench::open(l).unwrap();
    assert_eq!(b.count(), 0);
    assert!(
        b.rows
            .iter()
            .all(|r| matches!(r.review, Review::Compatible(_)))
    );
    b.accept(0);
    assert_eq!(b.rows[0].ready().unwrap().read.address, 0x24000004);
    assert_eq!(b.rows[1].affected, ["difference"]);
    let path = dir.path().join("review.toml");
    b.snapshot(&path).save(path.clone(), None).unwrap();
    let b = Bench::open(Loaded::open(path).unwrap()).unwrap();
    assert_eq!(b.count(), 1);
    assert_ne!(original, b.loaded.file.signals[0]);
    assert!(matches!(b.rows[1].review, Review::Compatible(_)));
    assert_eq!(
        b.loaded.file.signals[1],
        File::parse(EXAMPLE).unwrap().signals[1]
    );
}

#[test]
fn moved_or_conflicting_images_need_explicit_repair() {
    let dir = tempfile::tempdir().unwrap();
    let mut l = fixture(dir.path());
    let path = dir.path().join("moved.elf");
    fs::rename(dir.path().join("app.elf"), &path).unwrap();
    if let Some(Memory::Elf(s)) = &mut l.file.signals[1].memory {
        s.declared_type = "i32".into()
    }
    let mut b = Bench::open(l).unwrap();
    assert_eq!(b.count(), 0);
    let image = Arc::new(Image::indexed(path).unwrap());
    b.replace("app", image.clone());
    assert_eq!(b.count(), 1);
    let flags = field(&image, "motors[1].flags");
    let current = field(&image, "motors[1].current");
    assert!(
        b.rebind(1, &image, &flags, verlet_core::MemoryType::F32)
            .is_err()
    );
    b.rebind(1, &image, &current, verlet_core::MemoryType::F32)
        .unwrap();
    assert_eq!(b.count(), 2);
    assert_eq!(
        b.hardware().images["app"].path.as_deref(),
        Some("moved.elf")
    );
}

#[test]
fn manual_reads_need_confirmation_and_do_not_bypass_ram_checks() {
    let dir = tempfile::tempdir().unwrap();
    let mut l = fixture(dir.path());
    for (i, address) in [0x24000010, 0x08000000].into_iter().enumerate() {
        l.file.signals[i].memory = Some(Memory::Address { address });
    }
    let mut b = Bench::open(l).unwrap();
    assert_eq!(b.count(), 0);
    b.accept(0);
    b.accept(1);
    assert_eq!(b.count(), 1);
    assert!(matches!(b.rows[1].review, Review::Blocked(_)));
    let path = dir.path().join("manual.toml");
    b.snapshot(&path).save(path.clone(), None).unwrap();
    let b = Bench::open(Loaded::open(path).unwrap()).unwrap();
    assert_eq!(b.count(), 0);
    assert!(matches!(b.rows[0].review, Review::Manual(_)));
}

#[test]
fn restore_watch_save_replay_and_share_one_session() {
    let dir = tempfile::tempdir().unwrap();
    let l = fixture(dir.path());
    let mut d = desk();
    d.show_bench(Bench::open(l.clone()).unwrap());
    assert!(d.tabs.is_empty() && d.setup.is_none());
    assert_eq!(d.bench().unwrap().count(), 2);
    assert!(d.bench().unwrap().batch(board("low"), 1).is_err());
    let id = attach(&mut d, "v4");
    until(&mut d, |w| {
        w.rows.len() == 2 && w.rows.iter().all(|r| r.live.total >= 3)
    });
    let w = &d.tabs[0].work;
    let path = dir.path().join("save.toml");
    let snapshot = Active::Live(w).snapshot(&path).unwrap();
    assert_eq!(snapshot.file.version, 4);
    assert_eq!(snapshot.file.signals, l.file.signals);
    assert_eq!(snapshot.file.derived, l.file.derived);
    assert_eq!(snapshot.file.charts, l.file.charts);
    snapshot.save(path.clone(), None).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(!text.contains("1234:5678") && !text.contains(&*dir.path().to_string_lossy()));
    let saved = Loaded::open(path.clone()).unwrap();
    assert_eq!(Bench::open(saved.clone()).unwrap().count(), 2);
    let recording = dir.path().join("test.mcap");
    let mut job = crate::media::Job::start(&d.tabs[0], recording.clone()).unwrap();
    let mut more = saved.clone();
    let mut extra = more.file.signals[0].clone();
    extra.capability = "motor.temperature".into();
    extra.memory = Some(Memory::Address {
        address: 0x24000020,
    });
    more.file.signals.insert("temp".into(), extra);
    let mut b = Bench::open(more).unwrap();
    b.accept(2);
    d.show_bench(b);
    d.reuse_now(crate::SessionId::Local(id)).unwrap();
    until(&mut d, |w| {
        w.rows.len() == 3 && w.rows.iter().all(|r| r.live.total >= 5)
    });
    assert_eq!(d.tabs.len(), 2);
    assert_eq!(d.tabs[0].work.rows.len(), 2);
    assert!(d.tabs.iter().all(
        |t| t.work.id == crate::SessionId::Local(id) && t.work.session.discovery().count() == 3
    ));
    job.stop();
    job.join().unwrap();
    let p = Playback::open(&recording).unwrap();
    assert_eq!(p.tracks.len(), 2);
    fs::remove_file(dir.path().join("app.elf")).unwrap();
    let mut review = Preview::new(saved.clone(), Destination::Replay(p)).unwrap();
    review.restore(&d.pump, 0).unwrap();
    let Destination::Replay(p) = review.target else {
        panic!()
    };
    assert_eq!(
        Active::Replay(&p).snapshot(&path).unwrap().file.signals,
        saved.file.signals
    );
    d.close();
    assert!(d.runtime.client().open(id).is_ok());
    d.close();
    d.runtime.shutdown().unwrap();
}

#[test]
fn sharing_a_probe_preserves_each_tabs_elf() {
    let dir = tempfile::tempdir().unwrap();
    let l = fixture(dir.path());
    let mut d = desk();
    d.show_bench(Bench::open(l.clone()).unwrap());
    let id = attach(&mut d, "two-images");
    d.add_signal();
    let first = d.setup.take().unwrap().image.unwrap();
    fs::write(dir.path().join("app.elf"), [ELF, &[0]].concat()).unwrap();
    let first_id = d.selected_view_id().unwrap();
    let mut other = Bench::open(l).unwrap();
    for i in 0..2 {
        other.accept(i);
        other.edit(i);
        other.editing.as_mut().unwrap().capability = format!("next.motor{i}");
        other.apply_edit().unwrap();
    }
    d.show_bench(other);
    let offline = d.selected_view_id().unwrap();
    let preview = d.desktop_snapshot(offline).unwrap();
    assert!(matches!(
        preview.source,
        crate::snapshot::Source::Offline {
            ready: 2,
            total: 2,
            ..
        }
    ));
    assert!(preview.charts.is_empty());
    d.reuse_now(crate::SessionId::Local(id)).unwrap();
    assert!(d.desktop_snapshot(offline).is_err());
    let second_id = d.selected_view_id().unwrap();
    assert_ne!(first_id, second_id);
    assert!(!d.desktop_snapshot(first_id).unwrap().selected);
    assert!(d.desktop_snapshot(second_id).unwrap().selected);
    d.add_signal();
    let second = d.setup.take().unwrap().image.unwrap();
    assert_ne!(first.label(), second.label());
    d.current = 0;
    d.add_signal();
    assert!(Arc::ptr_eq(&first, &d.setup.take().unwrap().image.unwrap()));
    assert_eq!(d.tabs[0].work.session.discovery().count(), 4);
    d.runtime.shutdown().unwrap();
}

#[test]
fn offline_edit_rejects_conflicting_paths_before_save() {
    let dir = tempfile::tempdir().unwrap();
    let mut b = Bench::open(fixture(dir.path())).unwrap();
    let before = b.loaded.file.signals.clone();
    b.edit(1);
    for id in [
        "motor.left.current",
        "motor.left",
        "motor.left.current.value",
    ] {
        b.editing.as_mut().unwrap().capability = id.into();
        assert!(b.apply_edit().unwrap_err().contains("conflicts"));
        assert_eq!(b.loaded.file.signals, before);
        assert!(!b.dirty);
    }
}

#[test]
fn partial_restore_does_not_bind_a_skipped_id_on_the_shared_session() {
    let dir = tempfile::tempdir().unwrap();
    let l = fixture(dir.path());
    let mut d = desk();
    d.show_bench(Bench::open(l.clone()).unwrap());
    let id = attach(&mut d, "partial");
    let mut b = Bench::open(l.clone()).unwrap();
    b.rows[1].skipped = true;
    d.show_bench(b);
    d.reuse_now(crate::SessionId::Local(id)).unwrap();
    let w = &d.tabs[1].work;
    assert_eq!(w.rows.len(), 1);
    assert_eq!(w.charts.document.missing.len(), 1);
    assert_eq!(
        Active::Live(w).snapshot(&l.path).unwrap().file.signals,
        l.file.signals
    );
    let mut conflict = l.clone();
    conflict.file.signals[0].memory = Some(Memory::Address {
        address: 0x24000008,
    });
    let mut b = Bench::open(conflict).unwrap();
    b.accept(0);
    d.show_bench(b);
    assert!(d.reuse_now(crate::SessionId::Local(id)).is_err());
    assert_eq!(d.tabs.len(), 2);
    let b = d.bench_mut().unwrap();
    b.edit(0);
    b.editing.as_mut().unwrap().capability = "other.current".into();
    b.apply_edit().unwrap();
    b.accept(0);
    d.reuse_now(crate::SessionId::Local(id)).unwrap();
    assert_eq!(d.tabs.len(), 3);
    assert_eq!(d.tabs[0].work.session.discovery().count(), 3);
    d.runtime.shutdown().unwrap();
}

#[test]
fn stale_batch_releases_a_new_probe() {
    let dir = tempfile::tempdir().unwrap();
    let l = fixture(dir.path());
    let mut d = desk();
    d.show_bench(Bench::open(l.clone()).unwrap());
    let board = board("stale");
    let batch = d.bench().unwrap().batch(board.clone(), MAX_ROWS).unwrap();
    let id = d
        .runtime
        .attach_mock_probe(
            batch.layout().unwrap(),
            board.selector,
            board.speed,
            board.mode,
        )
        .unwrap();
    d.show_bench(Bench::open(l).unwrap());
    assert!(
        d.finish_batch(
            batch,
            Connection::New(Pending::local(d.runtime.clone(), id).unwrap())
        )
        .is_err()
    );
    assert!(d.runtime.client().open(id).is_err());
    assert!(d.tabs.is_empty());
    d.runtime.shutdown().unwrap();
}

#[test]
fn duplicate_roots_union_arms_and_changed_enum_tags_require_individual_review() {
    let dir = tempfile::tempdir().unwrap();
    let mut l = fixture(dir.path());
    l.file.charts.clear();
    l.file.derived.clear();
    let base = l.file.signals[0].clone();
    l.file.signals.clear();
    let image = Image::indexed(dir.path().join("app.elf")).unwrap();
    for name in ["duplicate", "choice.gain"] {
        let f = field(&image, name);
        let mut s = base.clone();
        s.ty = f.read.ty.to_string();
        s.memory = Some(
            image
                .declaration("app".into(), f.id, &f.path)
                .unwrap()
                .memory,
        );
        l.file.signals.insert(name.into(), s);
    }
    assert_eq!(Bench::open(l.clone()).unwrap().count(), 2);
    let mut bytes = ELF.to_vec();
    bytes.push(0);
    fs::write(dir.path().join("app.elf"), bytes).unwrap();
    let b = Bench::open(l.clone()).unwrap();
    assert!(
        b.rows
            .iter()
            .all(|r| matches!(r.review, Review::Blocked(_)))
    );
    fs::write(
        dir.path().join("app.elf"),
        include_bytes!("../../../verlet-core/tests/fixtures/elf/enums/enums.elf"),
    )
    .unwrap();
    let image = Image::indexed(dir.path().join("app.elf")).unwrap();
    let f = field(&image, "commands::MODE");
    let mut s = base;
    s.ty = f.read.ty.to_string();
    s.memory = Some(
        image
            .declaration("app".into(), f.id, &f.path)
            .unwrap()
            .memory,
    );
    l.file.signals.clear();
    l.file.signals.insert("mode".into(), s);
    let text = toml::to_string_pretty(&l.file).unwrap();
    assert!(text.contains("Fault"));
    l.file = File::parse(&text).unwrap();
    assert_eq!(Bench::open(l.clone()).unwrap().count(), 1);
    l.file = File::parse(&text.replace("Fault", "Idle")).unwrap();
    assert_eq!(Bench::open(l).unwrap().count(), 0);
}

#[test]
fn hints_outside_the_workspace_require_locate() {
    let dir = tempfile::tempdir().unwrap();
    let nested = dir.path().join("nested");
    fs::create_dir(&nested).unwrap();
    let mut l = fixture(&nested);
    let outside = dir.path().join("external.elf");
    fs::write(&outside, ELF).unwrap();
    for path in [
        outside.to_string_lossy().into_owned(),
        "../external.elf".to_owned(),
    ] {
        l.file.sources[0].hardware.as_mut().unwrap().images["app"].path = Some(path);
        assert_eq!(Bench::open(l.clone()).unwrap().count(), 0);
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, nested.join("escape.elf")).unwrap();
        assert!(l.suggested_path("escape.elf").is_none());
    }
    let mut b = Bench::open(l).unwrap();
    b.replace("app", Arc::new(Image::indexed(outside).unwrap()));
    assert_eq!(b.count(), 2);
    assert_eq!(b.hardware().images["app"].path, None);
    let as_path = dir.path().join("copy.toml");
    let (saved, _) = b.snapshot(&as_path).save(as_path, None).unwrap();
    assert_eq!(
        saved.file.sources[0].hardware.as_ref().unwrap().images["app"]
            .path
            .as_deref(),
        Some("external.elf")
    );
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_controls_for_hardware_workspaces() {
    use rxui::{TestUi, drawing::GraphicsContext};
    let dir = tempfile::tempdir().unwrap();
    let path = fixture(dir.path()).path;
    let mut bytes = ELF.to_vec();
    bytes.push(0);
    fs::write(dir.path().join("app.elf"), bytes).unwrap();
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut ui = TestUi::new(&graphics, [960, 660], desk()).unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.runtime()
        .configure_tasks(
            Arc::new(rxui::ThreadPoolExecutor::new(1, 1).unwrap()),
            || {},
        )
        .unwrap();
    let root = ui.entity().clone();
    let finish = |ui: &mut TestUi<Desk>| {
        let start = Instant::now();
        while ui.runtime().pending_tasks() > 0 {
            ui.runtime().poll_tasks();
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    let mut invalid = Loaded::open(path.clone()).unwrap();
    invalid.file.sources[0].hardware.as_mut().unwrap().chip = "unknown-chip".into();
    ui.runtime()
        .update(|cx| root.update(cx, |app, _| app.show_bench(Bench::loading(invalid))));
    ui.render().unwrap();
    assert!(ui.element("rebind-0").unwrap().is_none());
    assert!(ui.click("close-bench").unwrap());
    let bad_path = dir.path().join("unknown.verlet.toml");
    fs::write(&bad_path, EXAMPLE.replace("STM32H723VG", "unknown-chip")).unwrap();
    ui.runtime()
        .update(|cx| root.update(cx, |app, cx| app.load_dashboard(bad_path, false, cx)));
    finish(&mut ui);
    ui.render().unwrap();
    assert!(ui.read(|d| d.bench().unwrap().error.is_some()));
    assert!(ui.semantics("edit-0").unwrap().unwrap().disabled);
    assert!(ui.click("close-bench").unwrap());
    ui.runtime()
        .update(|cx| root.update(cx, |app, cx| app.load_dashboard(path.clone(), false, cx)));
    finish(&mut ui);
    assert!(ui.read(|d| d.bench().unwrap().count() == 0 && d.setup.is_none() && d.tabs.is_empty()));
    assert!(ui.click("accept-compatible").unwrap());
    assert_eq!(ui.read(|d| d.bench().unwrap().count()), 2);
    assert!(ui.click("skip-0").unwrap());
    assert_eq!(ui.read(|d| d.bench().unwrap().count()), 1);
    assert!(ui.click("rebind-0").unwrap());
    finish(&mut ui);
    assert!(ui.element("find-field").unwrap().is_some());
    assert!(ui.click("cancel-probe").unwrap());
    crate::tests::open_more(&mut ui, "workspace");
    assert!(ui.click("save-workspace").unwrap());
    finish(&mut ui);
    assert!(!ui.read(|d| d.bench().unwrap().dirty));
    assert_eq!(Bench::open(Loaded::open(path).unwrap()).unwrap().count(), 2);
    assert!(ui.click("cancel-workspace").unwrap());
    assert!(ui.click("close-bench").unwrap());
    assert!(ui.read(|d| d.bench().is_none() && d.tabs.is_empty()));
}

fn field(image: &Image, query: &str) -> crate::hardware::browser::Field {
    image
        .members(None, query)
        .unwrap()
        .rows
        .into_iter()
        .find_map(|n| n.field)
        .unwrap()
}

#[test]
fn new_session_rebinds_a_live_workspace_without_reusing_history_or_view_ids() {
    let dir = tempfile::tempdir().unwrap();
    let loaded = fixture(dir.path());
    let mut d = desk();
    d.show_bench(Bench::open(loaded.clone()).unwrap());
    attach(&mut d, "before");
    until(&mut d, |w| w.rows.iter().all(|r| r.live.total >= 3));
    let before = d.tabs[0].work.id;
    let view = d.tabs[0].work.charts.document.view_id;
    d.disconnect(before);
    d.show_bench(Bench::open(loaded.clone()).unwrap());
    attach(&mut d, "after");
    let fresh = d.tabs.pop().unwrap();
    let after = fresh.work.id;
    let board = fresh.work.board.clone().unwrap();
    let session = fresh.work.session.clone();
    drop(fresh);
    let tab = d
        .resume_tab(&d.tabs[0].work, session.clone(), board.clone())
        .unwrap();
    assert_eq!(tab.work.id, after);
    assert_ne!(tab.work.id, before);
    assert_ne!(tab.work.charts.document.view_id, view);
    assert_eq!(tab.work.rows.len(), 2);
    let snap = Active::Live(&tab.work).snapshot(&loaded.path).unwrap();
    assert_eq!(snap.file.signals, loaded.file.signals);
    assert_eq!(snap.file.charts, loaded.file.charts);
    assert_eq!(snap.file.derived, loaded.file.derived);
    drop(tab);

    // Even when the ID and wire type still match, a changed declaration
    // cannot resume a watch on the new firmware.
    let mut changed = (*board).clone();
    changed.origins.remove(
        &loaded.file.signals[0]
            .capability
            .parse::<verlet_core::CapabilityId>()
            .unwrap(),
    );
    d.tabs[0].work.charts.document.loaded = None;
    let unsaved = Active::Live(&d.tabs[0].work)
        .snapshot(&dir.path().join("partial.toml"))
        .unwrap();
    let partial = d
        .resume_tab(&d.tabs[0].work, session, Arc::new(changed))
        .unwrap();
    assert_eq!(partial.work.rows.len(), 1);
    assert_eq!(partial.work.charts.document.missing.len(), 1);
    assert!(partial.work.charts.document.loaded.is_none());
    let save_as = Active::Live(&partial.work)
        .snapshot(&dir.path().join("partial.toml"))
        .unwrap();
    assert_eq!(save_as.file.signals.len(), 2);
    assert_eq!(save_as.file.charts, unsaved.file.charts);
    assert_eq!(save_as.file.derived, unsaved.file.derived);
}

#[test]
fn a_remembered_probe_is_offered_again_but_never_replaced_or_shared() {
    let dir = tempfile::tempdir().unwrap();
    let loaded = fixture(dir.path());
    let path = loaded.path.clone();
    let mut d = desk();
    d.show_bench(Bench::open(loaded.clone()).unwrap());
    attach(&mut d, "mine");
    d.remember_layout();
    let mine = d.remembered_probe(&loaded).unwrap();
    assert_eq!(mine, board("mine").selector);
    // The workspace file names no probe, and Debug is never remembered.
    let saved = saved(&d.tabs[0].work, &dir.path().join("copy.verlet.toml"));
    assert!(!fs::read_to_string(saved.path).unwrap().contains("mine"));
    let stored = serde_json::to_string(&d.prefs).unwrap();
    assert!(stored.contains("mine") && !stored.contains("Debug"));

    let mut setup = crate::hardware::Setup {
        missing_probe: Some(mine.clone()),
        ..Default::default()
    };
    let other = board("other").selector;
    setup.refresh(vec![other.clone()]);
    assert_eq!(setup.selected, None);
    setup.refresh(vec![other, mine]);
    assert_eq!(setup.selected, Some(1));

    let elsewhere = Loaded {
        path: path.with_file_name("elsewhere.verlet.toml"),
        ..loaded
    };
    assert!(d.remembered_probe(&elsewhere).is_none());
}

#[test]
fn layouts_from_before_probes_were_remembered_still_load() {
    let mut d = desk();
    let dir = tempfile::tempdir().unwrap();
    d.show_bench(Bench::open(fixture(dir.path())).unwrap());
    attach(&mut d, "old");
    d.remember_layout();
    let mut json = serde_json::to_value(&d.prefs.layouts[0]).unwrap();
    assert!(json.as_object_mut().unwrap().remove("probe").is_some());
    assert!(serde_json::from_value::<Layout>(json).is_ok());
}
