use super::*;
use crate::{
    media::{Job, Playback},
    reader::Pump,
    tests::until,
};
use std::time::Duration;
use verlet_core::{Value, WatchEvent};

fn setup() -> Setup {
    let mut s = Setup {
        chip: "STM32H723VG".into(),
        ..Default::default()
    };
    s.refresh(vec!["1234:5678:serial".parse().unwrap()]);
    s
}

fn fixture() -> Arc<Image> {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../verlet-core/tests/fixtures/elf/app.elf");
    Arc::new(Image::open(path).unwrap())
}

#[test]
fn selection_preserves_the_physical_path_and_an_unverified_identity() {
    let mut s = setup();
    s.manual = false;
    s.image = Some(fixture());
    let fields = &s.image.as_ref().unwrap().fields;
    let i = fields
        .iter()
        .position(|f| f.full.ends_with("GIMBAL.motors[1].current"))
        .unwrap();
    s.choose(i);
    let req = s.request().unwrap();
    assert_eq!(req.signal.read, MemoryRead::at(0x2400000c, MemoryType::F32));
    assert_eq!(req.board.speed, SwdSpeed::Auto);
    assert_eq!(req.board.mode, AttachMode::MemAp);
    let origin = req.origin.recording();
    assert_eq!(origin["artifact"]["match"], "unverified");
    assert_eq!(origin["member"][1]["index"], 1);
    assert_eq!(origin["artifact"]["sha256"].as_str().unwrap().len(), 64);
    s.refresh(vec!["1234:5678:other".parse().unwrap()]);
    assert_eq!(s.selected, None);
    assert!(s.request().is_err());
}

#[test]
fn preflight_rejects_invalid_requests_offline() {
    let mut s = setup();
    s.name = "bench.temperature".into();
    s.address = "0x20000000".into();
    s.ty = MemoryType::I16;
    let req = s.request().unwrap();
    assert_eq!(req.signal.read, MemoryRead::at(0x20000000, MemoryType::I16));
    s.rate = "1001".into();
    assert!(s.request().is_err());
    s.rate = "50".into();
    for address in ["0x20000001", "0x08000000"] {
        s.address = address.into();
        let err = s.request().unwrap().layout().unwrap_err();
        assert!(err.contains("aligned"), "{err}");
    }
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_controls_for_probe_preflight() {
    use rxui::{TestUi, drawing::GraphicsContext};
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut desk = Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap();
    let image = fixture();
    let f = image
        .fields
        .iter()
        .position(|r| r.full.ends_with("GIMBAL.motors[1].current"))
        .unwrap();
    let mut s = setup();
    s.image = Some(image);
    s.manual = false;
    s.query = "motors[1].current".into();
    desk.setup = Some(s);
    let mut ui = TestUi::new(&graphics, [960, 660], desk).unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.parts().1.set_theme(crate::view::themes().dark).unwrap();
    ui.render().unwrap();
    assert!(ui.click(format!("field-{f}")).unwrap());
    assert_eq!(ui.read(|d| d.setup.as_ref().unwrap().field), Some(f));
    for key in ["chip", "find-field", "submit-probe", "cancel-probe"] {
        let b = ui.element(key).unwrap().unwrap().bounds;
        assert!(
            b.y >= 0. && b.y + b.height <= 660. && b.width > 0.,
            "{key}: {b:?}"
        );
    }
    assert!(ui.click("debug-mode").unwrap());
    assert_eq!(
        ui.read(|d| d.setup.as_ref().unwrap().mode),
        AttachMode::Debug
    );
    assert!(ui.click("mem-ap").unwrap());
    assert!(ui.click("manual").unwrap());
    assert!(ui.click("submit-probe").unwrap());
    assert!(ui.read(|d| d.setup.as_ref().unwrap().error.is_some()));
    assert!(ui.click("cancel-probe").unwrap());
    assert!(ui.read(|d| d.setup.is_none() && d.tabs.is_empty()));
}

#[test]
fn mock_probe_desktop_session() {
    let s = Setup {
        image: Some(fixture()),
        manual: false,
        ..setup()
    };
    exercise_session(
        s,
        "gimbal.motors[0].flags",
        "gimbal.motors[1].current",
        true,
    );
}

#[test]
fn cancelled_setup_does_not_leave_a_published_session() {
    let mut s = setup();
    s.refresh(vec!["1234:5678:cancel".parse().unwrap()]);
    s.selected = Some(0);
    s.address = "0x24000000".into();
    s.name = "test".into();
    let req = s.request().unwrap();
    let runtime = Arc::new(Runtime::new());
    let id = runtime
        .attach_mock_probe(
            req.layout().unwrap(),
            req.board.selector.clone(),
            req.board.speed,
            req.board.mode,
        )
        .unwrap();
    drop(req.pending(runtime.clone(), id).unwrap());
    assert!(runtime.client().open(id).is_err());
    runtime.shutdown().unwrap();
}

#[test]
#[ignore = "explicit H723 bench with its matching ELF and probe selector"]
fn h723_desktop_session() {
    let elf =
        std::env::var_os("VERLET_H723_ELF").expect("set VERLET_H723_ELF to the flashed image");
    let probe = std::env::var("VERLET_H723_PROBE").unwrap().parse().unwrap();
    let mut s = Setup {
        chip: "STM32H723VG".into(),
        image: Some(Arc::new(Image::open(elf.into()).unwrap())),
        manual: false,
        ..Default::default()
    };
    s.refresh(vec![probe]);
    exercise_session(s, "verlet.bench.heartbeat", "verlet.bench.wave", false);
}

fn exercise_session(mut s: Setup, first: &str, second: &str, simulated: bool) {
    let field = |s: &Setup, query: &str| {
        s.image
            .as_ref()
            .unwrap()
            .fields
            .iter()
            .position(|f| f.search.contains(query))
            .unwrap()
    };
    s.choose(field(&s, first));
    let mut desk = Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap();
    let req = s.request().unwrap();
    let (pending, session, req) = if simulated {
        let id = desk
            .runtime
            .attach_mock_probe(
                req.layout().unwrap(),
                req.board.selector.clone(),
                req.board.speed,
                req.board.mode,
            )
            .unwrap();
        req.pending(desk.runtime.clone(), id).unwrap()
    } else {
        req.connect(desk.runtime.clone()).unwrap()
    };
    session.read(&req.signal.id).unwrap();
    let sid = session.id().unwrap();
    println!("Driver reports {} kHz", session.probe_speed_khz().unwrap());
    desk.accept_probe(pending, session, req).unwrap();
    until(&mut desk, |w| w.rows[0].live.total >= 5);
    let old = desk.active().work.rows[0].live.clone();
    let original = desk.active().work.session.clone();
    assert_eq!(original.capabilities().count(), 1);
    desk.add_signal();
    let mut s = desk.setup.take().unwrap();
    s.choose(field(&s, second));
    let physical = s.image.as_ref().unwrap().fields[s.field.unwrap()]
        .full
        .to_lowercase();
    desk.extend_probe(sid, s.request().unwrap()).unwrap();
    until(&mut desk, |w| {
        w.rows.len() == 2 && w.rows[1].live.total >= 10
    });
    let w = &desk.tabs[0].work;
    assert_eq!(w.id, sid);
    assert_eq!(original.capabilities().count(), 1);
    assert_eq!(w.session.capabilities().count(), 2);
    let ids: Vec<_> = w.session.capabilities().map(|cap| cap.id.clone()).collect();
    let readings = w.session.read_many(&ids).unwrap();
    assert_eq!(readings.len(), 2);
    assert_eq!(readings[0].capability.id, ids[0]);
    assert_eq!(readings[1].capability.id, ids[1]);
    assert!(matches!(readings[1].value, Value::F32(v) if (-1.0..=1.0).contains(&v)));
    assert_eq!(w.charts.list().len(), 2);
    assert!(Arc::ptr_eq(&old.generation, &w.rows[0].live.generation));
    assert!(w.rows[0].live.total > old.total);
    assert!(w.rows[1].live.events.iter().any(|e|matches!(e, WatchEvent::Sample(s) if matches!(s.value,Value::F32(v) if (-1.0..=1.0).contains(&v)))));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("desktop.mcap");
    let mut job = Job::start(&desk.tabs[0], path.clone()).unwrap();
    std::thread::sleep(Duration::from_millis(550));
    job.stop();
    let stats = job.join().unwrap();
    assert!(stats.samples >= 20);
    let p = Playback::open(&path).unwrap();
    assert_eq!(p.tracks.len(), 2);
    assert!(p.tracks.iter().any(|t| t.matches(&physical)));
    println!(
        "Recorded and replayed {} samples, {} missed",
        stats.samples, stats.missing
    );
    desk.close();
    desk.runtime.shutdown().unwrap();
}
