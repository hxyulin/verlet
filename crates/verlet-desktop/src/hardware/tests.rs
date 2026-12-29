use super::*;
use verlet_client::wait;

impl Desk {
    /// As `extend_probe`, for a desk without a window.
    fn extend_now(&mut self, sid: SessionId, request: Request) -> Result<(), String> {
        let index = self.current;
        self.check_extension(index, sid, &request)?;
        let session = self.tabs[index].work.session.clone();
        let extend = extend_catalog(self.runtime.clone(), session, request.signals());
        self.place_extension(index, sid, wait(extend)?, &request)
    }
}
use crate::{
    actions::Entry,
    browse::Filter,
    can::Record,
    media::{Job, Playback},
    reader::Pump,
    tests::until,
};
use verlet_core::{Value, WatchEvent, tree::ActionKey};
use web_time::Duration;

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
    Arc::new(Image::indexed(path).unwrap())
}

#[test]
fn refresh_remembers_the_selected_probe_across_an_empty_scan() {
    let mut s = Setup::default();
    let a: ProbeSelector = "1234:5678:a".parse().unwrap();
    let b: ProbeSelector = "1234:5678:b".parse().unwrap();
    s.refresh(vec![]);
    s.refresh(vec![a.clone()]);
    assert_eq!(s.selected, Some(0));
    s.refresh(vec![]);
    s.refresh(vec![b.clone()]);
    assert_eq!(s.selected, None);
    assert_eq!(s.missing_probe.as_ref(), Some(&a));
    s.refresh(vec![b, a]);
    assert_eq!(s.selected, Some(1));
    assert!(s.missing_probe.is_none());
}

#[test]
fn failed_reload_retires_only_the_affected_image_and_its_rtt_address() {
    let mut s = setup();
    let image = fixture();
    s.install(image.clone());
    s.rtt = true;
    s.rtt_address = "0x24000000".into();
    s.finish_elf(std::path::Path::new("other.elf"), Err("missing".into()));
    assert!(s.image.is_some() && s.rtt);
    s.finish_elf(&image.path, Err("invalid ELF".into()));
    assert!(s.image.is_none() && !s.rtt && s.rtt_address.is_empty());
    let message = s.error.unwrap();
    assert!(message.contains("app.elf") && message.contains("invalid ELF"));
}

#[test]
fn only_a_confirmed_image_records_boot_provenance() {
    let mut setup = setup();
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../verlet-firmware/tests/fixtures/identity.elf");
    let image = Arc::new(Image::indexed(path).unwrap());
    let expected = image.index.artifact().identity().unwrap();
    setup.install(image);
    let req = setup.request(Action::Connect).unwrap();
    let origin = &req.items[0].origin;
    let live = verlet_core::probe::FirmwareIdentity {
        build_id: expected.build_id,
        boot_id: 32,
        generation: 0,
    };
    assert_eq!(origin.recording(None)["match"], "unverified");
    assert_eq!(origin.recording(Some(live))["artifact"]["boot_id"], "32");
    let other = verlet_core::probe::FirmwareIdentity {
        build_id: [0; 20],
        ..live
    };
    assert_eq!(origin.recording(Some(other))["match"], "unverified");
}

#[test]
fn selection_preserves_the_physical_path_and_an_unverified_identity() {
    let mut s = setup();
    s.install(fixture());
    select(&mut s, "GIMBAL.motors[1].current");
    let req = s.request(Action::Plot(None)).unwrap();
    assert_eq!(
        req.items[0].origin.read,
        MemoryRead::at(0x2400000c, MemoryType::F32)
    );
    assert_eq!(req.board.speed, SwdSpeed::Auto);
    assert_eq!(req.board.mode, AttachMode::MemAp);
    let origin = req.items[0].origin.recording(None);
    assert_eq!(origin["artifact"]["match"], "unverified");
    assert_eq!(origin["member"][1]["index"], 1);
    assert_eq!(origin["artifact"]["sha256"].as_str().unwrap().len(), 64);
    s.refresh(vec!["1234:5678:other".parse().unwrap()]);
    assert_eq!(s.selected, None);
    assert!(s.request(Action::Plot(None)).is_err());
}

#[test]
fn preflight_rejects_invalid_requests_offline() {
    let mut s = setup();
    s.name = "bench.temperature".into();
    s.address = "0x20000000".into();
    s.ty = MemoryType::I16;
    let req = s.request(Action::Plot(None)).unwrap();
    assert_eq!(
        req.items[0].origin.read,
        MemoryRead::at(0x20000000, MemoryType::I16)
    );
    s.rate = "1001".into();
    assert!(s.request(Action::Plot(None)).is_err());
    s.rate = "50".into();
    for address in ["0x20000001", "0x08000000"] {
        s.address = address.into();
        let err = s.request(Action::Plot(None)).unwrap().layout().unwrap_err();
        assert!(err.contains("aligned"), "{err}");
    }
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_serial_connection_validates_before_starting_a_service() {
    use rxui::{
        TestUi,
        TextInputEvent::{Insert, SelectAll},
        drawing::GraphicsContext,
    };
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut desk = Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap();
    desk.setup = Some(Setup::default());
    let mut ui = TestUi::new(&graphics, [840, 600], desk).unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.parts().1.set_theme(crate::view::themes().dark).unwrap();
    ui.render().unwrap();
    assert!(ui.click("transport-serial").unwrap());
    assert!(ui.element("submit-probe").unwrap().is_none());
    assert!(ui.click("connect-serial").unwrap());
    assert!(ui.read(|d| d.setup.as_ref().unwrap().error.is_some()));
    assert!(ui.click("serial-port").unwrap());
    ui.text_input(Insert("/dev/virtual".into())).unwrap();
    assert!(ui.read(|d| matches!(
        d.setup.as_ref().unwrap().serial_target(),
        Ok(verlet_daemon::Attach::Serial { baud: 921600, .. })
    )));
    assert!(ui.click("serial-console").unwrap());
    assert!(ui.read(|d| matches!(
        d.setup.as_ref().unwrap().serial_target(),
        Ok(verlet_daemon::Attach::SerialConsole { baud: 115200, .. })
    )));
    crate::tests::frame(&mut ui, "serial-setup", [840, 600]);
    assert!(ui.click("serial-runtime").unwrap());
    assert!(ui.read(|d| matches!(
        d.setup.as_ref().unwrap().serial_target(),
        Ok(verlet_daemon::Attach::Serial { baud: 921600, .. })
    )));
    assert!(ui.click("serial-baud").unwrap());
    ui.text_input(SelectAll).unwrap();
    ui.text_input(Insert("0".into())).unwrap();
    assert!(ui.click("connect-serial").unwrap());
    assert!(ui.read(|d| d.setup.as_ref().unwrap().error.is_some()));
    assert!(ui.click("transport-swd").unwrap());
    assert!(ui.element("serial-port").unwrap().is_none());

    // A browser asks for the port itself and reaches nothing else.
    let root = ui.entity().clone();
    let change = |ui: &mut TestUi<Desk>, change: fn(&mut Desk)| {
        ui.runtime().update(|cx| root.update(cx, |d, _| change(d)));
        ui.render().unwrap();
    };
    change(&mut ui, |d| {
        d.setup = Some(Setup {
            browser_port: true,
            ..Setup::for_connection(ConnectionPage::Serial)
        });
    });
    for absent in ["transport-swd", "serial-port", "serial-console"] {
        assert!(ui.element(absent).unwrap().is_none(), "{absent}");
    }
    assert!(ui.element("choose-port").unwrap().is_some());
    assert!(ui.semantics("connect-serial").unwrap().unwrap().disabled);
    change(&mut ui, |d| {
        d.setup.as_mut().unwrap().port = "USB 1209:4853".into();
    });
    assert!(!ui.semantics("connect-serial").unwrap().unwrap().disabled);
    assert!(ui.click("cancel-probe").unwrap());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_controls_for_probe_preflight() {
    use rxui::{TestUi, drawing::GraphicsContext};
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut desk = Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap();
    let mut s = setup();
    s.install(fixture());
    desk.setup = Some(s);
    desk.prefs.manual_rtt = true;
    let mut ui = TestUi::new(&graphics, [960, 660], desk).unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.parts().1.set_theme(crate::view::themes().dark).unwrap();
    ui.render().unwrap();
    assert!(ui.element("find-field").unwrap().is_none());
    assert!(!ui.semantics("submit-probe").unwrap().unwrap().disabled);
    for key in ["chip", "open-elf", "submit-probe", "cancel-probe"] {
        let b = ui.element(key).unwrap().unwrap().bounds;
        assert!(
            b.y >= 0. && b.y + b.height <= 660. && b.width > 0.,
            "{key}: {b:?}"
        );
    }
    assert!(ui.element("enable-rtt").unwrap().is_none());
    assert!(ui.click("connection-options").unwrap());
    assert!(ui.click("enable-rtt").unwrap());
    assert!(ui.element("rtt-address").unwrap().is_some());
    assert!(ui.click("connection-options").unwrap());
    assert!(ui.element("rtt-address").unwrap().is_none());
    assert!(!ui.read(|d| d.setup.as_ref().unwrap().rtt));
    assert!(ui.click("connection-options").unwrap());
    assert!(ui.click("debug-mode").unwrap());
    assert_eq!(
        ui.read(|d| d.setup.as_ref().unwrap().mode),
        AttachMode::Debug
    );
    assert!(ui.click("mem-ap").unwrap());
    assert!(ui.element("address").unwrap().is_none());
    assert!(ui.click("cancel-probe").unwrap());
    assert!(ui.read(|d| d.setup.is_none() && d.tabs.is_empty()));
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_connect_loads_sdk_without_a_variable_picker() {
    use rxui::{TestUi, drawing::GraphicsContext};
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut desk = Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap();
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../verlet-firmware/tests/fixtures/swd.elf");
    let mut s = setup();
    s.install(Arc::new(Image::indexed(path).unwrap()));
    desk.setup = Some(s);
    let size = [960, 660];
    let mut ui = TestUi::new(&graphics, size, desk).unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.parts().1.set_theme(crate::view::themes().dark).unwrap();
    crate::tests::frame(&mut ui, "connect-catalog", size);
    assert!(!ui.semantics("submit-probe").unwrap().unwrap().disabled);
    for hidden in [
        "find-field",
        "manual",
        "watch-fields",
        "edit-ram",
        "load-mirrors",
    ] {
        assert!(ui.element(hidden).unwrap().is_none(), "{hidden}");
    }
    let request = ui.read(|d| d.setup.as_ref().unwrap().request(Action::Connect).unwrap());
    assert!(matches!(request.action, Action::Firmware));
    assert!(!request.items.is_empty());
    assert!(ui.click("clear-elf").unwrap());
    assert!(ui.read(|d| d.setup.as_ref().unwrap().image.is_none()));
    assert!(!ui.semantics("submit-probe").unwrap().unwrap().disabled);
}

#[test]
fn connect_first_then_watch_a_symbol_on_the_same_probe() {
    let mut s = setup();
    s.install(fixture());
    assert!(s.request(Action::Watch).is_err());
    let mut desk = attached(s, Action::Connect, "idle-symbols");
    let tab = desk.active();
    let sid = tab.work.id;
    assert!(tab.work.rows.is_empty() && tab.work.charts.list().is_empty());
    assert!(!tab.show_symbols);
    desk.browse_symbols();
    let picker = desk.active().symbols.as_mut().unwrap();
    assert!(picker.request(Action::Connect).is_err());
    select(picker, "motors[0].current");
    let request = picker.request(Action::Watch).unwrap();
    let view = desk.active().work.charts.document.view_id;
    let result = desk.extend_now(sid, request);
    desk.extended(view, result);
    assert!(desk.setup.is_none());
    assert!(
        desk.active()
            .symbols
            .as_ref()
            .unwrap()
            .browser
            .picks
            .is_empty()
    );
    until(&mut desk, |w| w.rows[0].live.total > 0);
    assert_eq!(desk.active().work.id, sid);
}

#[test]
fn private_service_connects_without_an_elf_then_adds_an_address() {
    crate::tests::service::with_service(|_, desktop| {
        let mut s = setup();
        s.probes[0] = "1234:5678:idle-service".parse().unwrap();
        s.service = true;
        let req = s.request(Action::Connect).unwrap();
        assert_eq!(req.layout().unwrap().discovery().count(), 0);
        let pending = wait(
            req.board
                .attach_with(desktop, req.signals().iter().collect(), false),
        )
        .unwrap();
        let mut desk =
            Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap();
        desk.accept_probe(pending, req).unwrap();
        let sid = desk.active().work.id;
        assert!(desk.active().work.rows.is_empty());
        desk.browse_symbols();
        let mut extra = desk.setup.take().unwrap();
        extra.name = "bench.current".into();
        extra.address = "0x24000100".into();
        desk.extend_now(sid, extra.request(Action::Plot(None)).unwrap())
            .unwrap();
        until(&mut desk, |w| w.rows[0].live.total > 0);
        assert_eq!(desk.active().work.id, sid);
    });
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
    let req = s.request(Action::Plot(None)).unwrap();
    let runtime = Arc::new(Runtime::new());
    let id = runtime
        .attach_mock_probe(
            req.layout().unwrap(),
            req.board.selector.clone(),
            req.board.speed,
            req.board.mode,
        )
        .unwrap();
    drop(Pending::local(runtime.clone(), id).unwrap());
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
        image: Some(Arc::new(Image::indexed(elf.into()).unwrap())),
        manual: false,
        ..Default::default()
    };
    s.refresh(vec![probe]);
    exercise_session(s, "verlet.bench.heartbeat", "verlet.bench.wave", false);
}

fn exercise_session(mut s: Setup, first: &str, second: &str, simulated: bool) {
    select(&mut s, first);
    let mut desk = Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap();
    let req = s.request(Action::Plot(None)).unwrap();
    let (pending, req) = if simulated {
        let id = desk
            .runtime
            .attach_mock_probe(
                req.layout().unwrap(),
                req.board.selector.clone(),
                req.board.speed,
                req.board.mode,
            )
            .unwrap();
        (Pending::local(desk.runtime.clone(), id).unwrap(), req)
    } else {
        wait(req.connect(desk.runtime.clone())).unwrap()
    };
    let session = pending.session();
    session.local().read(&req.items[0].id).unwrap();
    let sid = session.id().unwrap();
    println!("Driver reports {} kHz", session.probe_speed_khz().unwrap());
    desk.accept_probe(pending, req).unwrap();
    until(&mut desk, |w| w.rows[0].live.total >= 5);
    let old = desk.active().work.rows[0].live.clone();
    let original = desk.active().work.session.clone();
    assert_eq!(original.discovery().count(), 1);
    desk.add_signal();
    let mut s = desk.setup.take().unwrap();
    select(&mut s, second);
    let physical = s.browser.picks[0].field.full.to_lowercase();
    desk.extend_now(sid, s.request(Action::Plot(None)).unwrap())
        .unwrap();
    until(&mut desk, |w| {
        w.rows.len() == 2 && w.rows[1].live.total >= 10
    });
    let w = &desk.tabs[0].work;
    assert_eq!(w.id, sid);
    assert_eq!(original.discovery().count(), 1);
    assert_eq!(w.session.local().capabilities().count(), 2);
    let ids: Vec<_> = w
        .session
        .local()
        .capabilities()
        .map(|cap| cap.id.clone())
        .collect();
    let readings = w.session.local().read_many(&ids).unwrap();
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
    job.wait_for_samples(20);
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

fn select(s: &mut Setup, query: &str) {
    let results = s.image.as_ref().unwrap().members(None, query).unwrap();
    let i = results
        .rows
        .iter()
        .position(|n| n.field.is_some())
        .unwrap_or_else(|| panic!("no readable {query}"));
    s.browser.reset_page(results);
    s.click_symbol(i, false);
}

#[test]
fn roots_expand_only_the_requested_level_and_preserve_physical_selections() {
    let mut s = setup();
    let image = fixture();
    s.install(image.clone());
    assert!(s.browser.page.rows.iter().all(|r| r.path.is_empty()));
    s.browser.reset_page(image.roots("gimbal", 0).unwrap());
    let root = s
        .browser
        .page
        .rows
        .iter()
        .position(|n| n.label == "GIMBAL")
        .unwrap();
    s.click_symbol(root, false);
    assert!(s.browser.picks.is_empty());
    let array = s
        .browser
        .page
        .rows
        .iter()
        .position(|n| n.label == "motors")
        .unwrap();
    assert_eq!(s.browser.page.rows[array].range, Some((0, 2)));
    assert!(s.browser.page.rows.iter().all(|n| n.depth <= 1));
    s.browser.expand(&image, array, Some(1)).unwrap();
    assert_eq!(
        s.browser.page.rows[array + 1].path.last(),
        Some(&Selector::Index(1))
    );
    assert!(s.browser.expand(&image, array, Some(2)).is_err());
    s.click_symbol(array + 1, false);
    let current = s
        .browser
        .page
        .rows
        .iter()
        .position(|n| n.label == "current")
        .unwrap();
    s.click_symbol(current, false);
    s.click_symbol(root, false);
    assert_eq!(s.browser.picks[0].field.read.address, 0x2400000c);
    let id = s.browser.page.rows[root].id;
    s.browser
        .reset_page(image.members(Some(id), "CURRENT").unwrap());
    assert_eq!(s.browser.page.rows.len(), 2);
    assert!(
        s.browser
            .page
            .rows
            .iter()
            .any(|r| s.browser.index(r.field.as_ref().unwrap()).is_some())
    );
    s.click_symbol(0, false);
    assert_eq!(s.browser.picks.len(), 2);
    s.install(image);
    assert!(s.browser.picks.is_empty());
}

#[test]
fn checked_ranges_skip_unreadable_nodes_and_rebinding_chooses_one() {
    let image = fixture();
    let mut s = setup();
    s.install(image.clone());
    s.browser.reset_page(image.members(None, "GIMBAL").unwrap());
    s.click_symbol(0, true);
    s.click_symbol(3, true);
    assert_eq!(s.browser.picks.len(), 4);
    s.browser.reset_page(image.roots("GIMBAL", 0).unwrap());
    s.click_symbol(0, false);
    let pointer = s
        .browser
        .page
        .rows
        .iter()
        .position(|n| n.label == "ptr")
        .unwrap();
    s.click_symbol(pointer, false);
    assert!(s.browser.page.rows[pointer].detail.contains("unsupported"));
    assert_eq!(s.browser.picks.len(), 4);
    s.rebind = Some(0);
    s.install(image.clone());
    s.browser.reset_page(image.members(None, "GIMBAL").unwrap());
    s.click_symbol(0, false);
    s.click_symbol(3, true);
    assert_eq!(s.browser.picks.len(), 1);
    assert_eq!(s.browser.picks[0].field.read.address, 0x2400000c);
}

#[test]
fn guarded_payloads_preserve_checks_through_selection_workspace_and_recording() {
    let image = Image::indexed(fixture().path.with_file_name("enums").join("enums.elf")).unwrap();
    let page = image.members(None, "SETPOINT").unwrap();
    assert!(
        page.rows
            .iter()
            .any(|r| r.field.as_ref().is_some_and(|f| f.full.ends_with("@tag")))
    );
    assert!(
        page.rows
            .iter()
            .any(|r| r.field.is_some() && r.detail.contains("best effort"))
    );
    let mut s = setup();
    let image = Arc::new(image);
    s.install(image.clone());
    select(&mut s, "SETPOINT.Some.__0");
    assert!(s.request(Action::EditRam).is_err());
    let req = s.request(Action::Watch).unwrap();
    req.layout().unwrap();
    let origin = &req.items[0].origin;
    let saved = toml::to_string(&origin.memory).unwrap();
    let Memory::Elf(symbol) = toml::from_str(&saved).unwrap() else {
        panic!()
    };
    symbol.validate().unwrap();
    let restored = image.resolve(&symbol).unwrap();
    assert!(origin.same_read(&restored));
    let metadata = restored.recording(None);
    assert_eq!(metadata["guard_mode"], "best_effort");
    assert_eq!(metadata["guards"][0]["tag"], 1);
    assert_eq!(metadata["guards"][0]["name"], "Some");
    let Memory::Elf(changed) = toml::from_str(&saved.replace("tag = 1", "tag = 0")).unwrap() else {
        panic!()
    };
    assert!(!symbol.same_interpretation(&changed));
}

pub(super) fn attached(mut s: Setup, action: Action, serial: &str) -> Desk {
    s.probes = vec![format!("1234:5678:{serial}").parse().unwrap()];
    let req = s.request(action).unwrap();
    let mut desk = Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap();
    let id = desk
        .runtime
        .attach_mock_probe(
            req.layout().unwrap(),
            req.board.selector.clone(),
            req.board.speed,
            req.board.mode,
        )
        .unwrap();
    let pending = Pending::local(desk.runtime.clone(), id).unwrap();
    desk.accept_probe(pending, req).unwrap();
    desk
}

pub(super) fn currents() -> Setup {
    let mut s = setup();
    s.install(fixture());
    select(&mut s, "motors[0].current");
    select(&mut s, "motors[1].current");
    for p in &mut s.browser.picks {
        p.unit = "A".into();
    }
    s.browser.picks[1].name = "right.current".into();
    s.browser.picks[1].rate = "100".into();
    s
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn probe_diagnostics_toggle_keeps_the_watches_running() {
    use rxui::{TestUi, drawing::GraphicsContext};
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut desk = attached(currents(), Action::Plot(None), "diagnostics");
    until(&mut desk, |w| w.rows.iter().all(|r| r.live.total >= 2));
    let mut ui = TestUi::new(&graphics, [960, 660], desk).unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.parts().1.set_theme(crate::view::themes().dark).unwrap();
    ui.render().unwrap();
    assert!(ui.element("probe-details").unwrap().is_none());
    assert!(ui.click("probe-diagnostics").unwrap());
    let bounds = ui.element("probe-details").unwrap().unwrap().bounds;
    assert!(
        bounds.height > 70. && bounds.y + bounds.height <= 660.,
        "{bounds:?}"
    );
    assert!(ui.click("probe-diagnostics").unwrap());
    assert!(ui.element("probe-details").unwrap().is_none());
    assert!(ui.read(|d| d.tabs[0].work.rows.iter().all(|r| r.running())));
}

#[test]
fn bulk_plot_groups_units_and_reuses_rows_without_interrupting_recording() {
    let mut desk = attached(currents(), Action::Plot(None), "bulk");
    until(&mut desk, |w| w.rows.iter().all(|r| r.live.total >= 2));
    let w = &desk.tabs[0].work;
    let sid = w.id;
    let first = w.rows[1].live.generation.clone();
    assert_eq!(w.charts.list().len(), 1);
    assert_eq!(w.charts.list()[0].traces.len(), 2);
    assert_eq!(w.rows[1].options.rate_hz, 100);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bulk.mcap");
    let mut job = Job::start(&desk.tabs[0], path.clone()).unwrap();
    desk.add_signal();
    let mut s = desk.setup.take().unwrap();
    select(&mut s, "motors[1].current");
    assert_eq!(s.browser.picks[0].name, "right.current");
    s.browser.picks[0].unit = "V".into();
    let error = desk
        .extend_now(sid, s.request(Action::Watch).unwrap())
        .unwrap_err();
    assert!(error.contains("right.current already uses A"), "{error}");
    s.browser.picks[0].unit = "A".into();
    select(&mut s, "motors[0].flags");
    select(&mut s, "motors[1].flags");
    let req = s.request(Action::Plot(None)).unwrap();
    desk.extend_now(sid, req).unwrap();
    until(&mut desk, |w| {
        w.rows.len() == 4 && w.rows[3].live.total >= 5
    });
    let w = &mut desk.tabs[0].work;
    assert!(Arc::ptr_eq(&first, &w.rows[1].live.generation));
    assert_eq!(w.charts.list().len(), 4);
    w.charts.undo();
    assert_eq!(w.charts.list().len(), 1);
    job.stop();
    job.join().unwrap();
    assert_eq!(Playback::open(&path).unwrap().tracks.len(), 2);
    desk.runtime.shutdown().unwrap();
}

#[test]
fn proposed_ids_avoid_paths_owned_by_other_fields() {
    let mut s = currents();
    s.browser.picks[0].name = "GIMBAL".into();
    let mut desk = attached(s, Action::Watch, "reserved-path");
    desk.add_signal();
    let mut setup = desk.setup.take().unwrap();
    select(&mut setup, "motors[0].flags");
    let pick = &setup.browser.picks[0];
    assert!(pick.field.display.starts_with("GIMBAL."));
    assert!(!paths_conflict("GIMBAL", &pick.name));
    desk.extend_now(desk.tabs[0].work.id, setup.request(Action::Watch).unwrap())
        .unwrap();
    desk.runtime.shutdown().unwrap();
}

#[test]
fn watch_only_and_failed_placement_do_not_partially_edit_the_tab() {
    let mut desk = attached(currents(), Action::Watch, "watch-only");
    let sid = desk.tabs[0].work.id;
    assert_eq!(desk.tabs[0].work.rows.len(), 2);
    assert!(desk.tabs[0].work.charts.list().is_empty());
    desk.add_signal();
    let mut s = desk.setup.take().unwrap();
    select(&mut s, "motors[0].current");
    desk.extend_now(sid, s.request(Action::Plot(None)).unwrap())
        .unwrap();
    let chart = desk.tabs[0].work.charts.list()[0].id;
    s.browser.picks.clear();
    select(&mut s, "motors[0].flags");
    select(&mut s, "motors[1].flags");
    assert!(
        desk.extend_now(sid, s.request(Action::Plot(Some(chart))).unwrap())
            .is_err()
    );
    assert_eq!(desk.tabs[0].work.session.local().capabilities().count(), 2);
    s.browser.picks.pop();
    desk.extend_now(sid, s.request(Action::Plot(Some(chart))).unwrap())
        .unwrap();
    assert_eq!(desk.tabs[0].work.charts.list()[0].traces.len(), 2);
    assert_eq!(desk.tabs[0].work.rows.len(), 3);
    desk.runtime.shutdown().unwrap();
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_a_lost_probe_tab_offers_to_reconnect() {
    let size = [960, 660];
    let mut desk = attached(currents(), Action::Plot(None), "lost");
    until(&mut desk, |w| w.rows.iter().all(|r| r.live.total >= 2));
    let graphics = pollster::block_on(rxui::drawing::GraphicsContext::headless()).unwrap();
    let mut ui = rxui::TestUi::new(&graphics, size, desk).unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.parts().1.set_theme(crate::view::themes().dark).unwrap();
    ui.render().unwrap();
    assert!(ui.element("reconnect").unwrap().is_none());
    let root = ui.entity().clone();
    ui.runtime()
        .update(|cx| root.update(cx, |d, _| d.tabs[0].connected = false));
    ui.render().unwrap();
    crate::tests::frame(&mut ui, "link-lost-probe", size);
    // A click would search USB, so the restore itself has its own tests.
    let button = ui.semantics("reconnect").unwrap().unwrap();
    assert_eq!((button.label, button.disabled), (Some("Reconnect"), false));
    assert!(ui.semantics("record").unwrap().is_none_or(|n| n.disabled));
}

// Exercise AccessKit's actual action translation, including Click on tree items.
fn access_action(
    ui: &mut rxui::TestUi<Desk>,
    label: &str,
    action: rxui::accesskit::Action,
    data: Option<rxui::accesskit::ActionData>,
) -> bool {
    use rxui::accesskit::{ActionRequest, TreeId};
    ui.prepare().unwrap();
    let mut tree = rxui::AccessKitTree::new();
    let snapshot = tree.update(ui.ui(), "Verlet", 1.).unwrap().unwrap();
    let mut matches = snapshot.nodes.iter().filter(|(_, n)| {
        n.supports_action(action) && n.label().is_some_and(|s| s.ends_with(label))
    });
    let target_node = matches
        .next()
        .unwrap_or_else(|| panic!("No {action:?} on {label}"))
        .0;
    assert!(matches.next().is_none(), "Ambiguous control {label}");
    let request = ActionRequest {
        action,
        target_tree: TreeId::ROOT,
        target_node,
        data,
    };
    ui.semantic_action(tree.action(request).unwrap()).unwrap()
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_symbol_sidebar_and_bulk_review() {
    use rxui::{
        Checked, KeyboardKey, SemanticAction, SemanticRole, TestUi, drawing::GraphicsContext,
    };
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let desk = attached(currents(), super::Action::Plot(None), "sidebar");
    let mut ui = TestUi::new(&graphics, [960, 660], desk).unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.runtime()
        .configure_tasks(
            Arc::new(rxui::ThreadPoolExecutor::new(1, 1).unwrap()),
            || {},
        )
        .unwrap();
    ui.parts().1.set_theme(crate::view::themes().dark).unwrap();
    let chart = ui.semantics("chart-1").unwrap().unwrap();
    assert_eq!(chart.role, SemanticRole::Image);
    assert!(chart.description.unwrap().contains("right.current"));
    use rxui::accesskit::{Action, ActionData};
    assert!(access_action(
        &mut ui,
        "Browser filter: All",
        Action::Click,
        None
    ));
    assert!(access_action(
        &mut ui,
        "Symbols from ELF…",
        Action::Click,
        None
    ));
    ui.prepare().unwrap();
    let gimbal = ui
        .ui()
        .semantics()
        .find(|n| n.role == SemanticRole::TreeItem && n.label == Some("GIMBAL"))
        .unwrap();
    assert_eq!(gimbal.expanded, Some(false));
    let root = gimbal.id;
    assert!(access_action(&mut ui, "GIMBAL", Action::Expand, None));
    ui.prepare().unwrap();
    assert_eq!(ui.ui().semantic_node(root).unwrap().expanded, Some(true));
    assert!(!ui.semantic_action(SemanticAction::Expand(root)).unwrap());
    assert!(ui.ui().semantics().any(|n| n.role == SemanticRole::TreeItem
        && n.label == Some("motors")
        && n.level == Some(2)));
    assert!(access_action(&mut ui, "GIMBAL", Action::Collapse, None));
    assert!(access_action(
        &mut ui,
        "Find symbol or field",
        Action::SetValue,
        Some(ActionData::Value("motors".into()))
    ));
    assert!(access_action(&mut ui, "Fields", Action::Click, None));
    let start = web_time::Instant::now();
    while ui.runtime().pending_tasks() > 0 {
        ui.runtime().poll_tasks();
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(
        ui.read(|d| d.tabs[0].symbols.as_ref().unwrap().browser.page.rows.len()),
        4
    );
    let flags = ui.semantics("field-0").unwrap().unwrap();
    assert_eq!(flags.checked, Some(Checked::False));
    assert!(flags.label.unwrap().ends_with("GIMBAL.motors[0].flags"));
    let flags = flags.id;
    assert!(!ui.semantic_action(SemanticAction::Activate(root)).unwrap());
    assert!(access_action(
        &mut ui,
        "GIMBAL.motors[0].flags",
        Action::Click,
        None
    ));
    let tree = ui.semantics("symbol-tree").unwrap().unwrap();
    assert_eq!(tree.active_descendant, Some(flags));
    let tree = tree.id;
    assert_eq!(
        ui.ui().semantic_node(flags).unwrap().checked,
        Some(Checked::True)
    );
    assert!(ui.semantic_action(SemanticAction::Focus(tree)).unwrap());
    let press = |ui: &mut TestUi<Desk>, key| {
        ui.key(rxui::KeyEvent {
            key,
            physical_key: Default::default(),
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        })
        .unwrap()
    };
    press(&mut ui, KeyboardKey::ArrowDown);
    press(&mut ui, KeyboardKey::Space);
    assert_eq!(
        ui.read(|d| d.tabs[0].symbols.as_ref().unwrap().browser.picks.len()),
        2
    );
    assert!(access_action(&mut ui, "Options…", Action::Click, None));
    let rate = ui
        .semantics("pick-Hz-0")
        .unwrap()
        .unwrap()
        .label
        .unwrap()
        .to_owned();
    assert!(rate.ends_with("GIMBAL.motors[0].flags"));
    assert!(access_action(
        &mut ui,
        &rate,
        Action::SetValue,
        Some(ActionData::Value("75".into()))
    ));
    assert!(access_action(&mut ui, "Watch 2", Action::Click, None));
    crate::tests::finish(&mut ui);
    assert_eq!(ui.read(|d| d.tabs[0].work.rows[2].options.rate_hz), 75);
    assert!(ui.read(|d| {
        let s = d.tabs[0].symbols.as_ref().unwrap();
        s.query == "motors" && s.browser.page.members && s.browser.picks.is_empty()
    }));
    assert!(ui.click("field-0").unwrap());
    assert_eq!(
        ui.read(|d| d.tabs[0].symbols.as_ref().unwrap().browser.picks[0]
            .rate
            .clone()),
        "75"
    );
    assert!(ui.read(|d| d.setup.is_none()
        && d.tabs[0].work.rows.len() == 3
        && d.tabs[0].work.charts.list().len() == 1));
    assert!(ui.click("symbols-plot").unwrap());
    crate::tests::finish(&mut ui);
    assert!(ui.read(|d| d.setup.is_none()
        && d.tabs[0].symbols.as_ref().unwrap().browser.picks.is_empty()
        && d.tabs[0].work.rows.len() == 3
        && d.tabs[0].work.charts.list().len() == 2));
}

#[test]
fn member_limit_leaves_paged_arrays_and_scoped_search_available() {
    let image = Image::indexed(fixture().path.with_file_name("paged").join("paged.elf")).unwrap();
    let mut browser = browser::Browser::default();
    browser.reset_page(image.roots("", 0).unwrap());
    assert_eq!(browser.page.rows.len(), 3);
    assert!(matches!(image.members(None,""), Err(e) if e.contains("incomplete")));
    let i = browser
        .page
        .rows
        .iter()
        .position(|r| r.label == "history")
        .unwrap();
    let root = browser
        .page
        .rows
        .iter()
        .find(|r| r.label == "heartbeat")
        .unwrap()
        .id;
    assert_eq!(image.members(Some(root), "").unwrap().rows.len(), 1);
    browser.expand(&image, i, None).unwrap();
    assert_eq!(browser.page.rows.len(), 67);
    assert!(browser.expand(&image, i, Some(5000)).is_err());
    browser.expand(&image, i, Some(4999)).unwrap();
    assert_eq!(browser.page.rows.len(), 4);
    assert_eq!(
        browser.page.rows[i + 1]
            .field
            .as_ref()
            .unwrap()
            .read
            .address,
        0x24000000 + 3 * 64 * 64 * 4 + 4999 * 4
    );
}

#[test]
fn sdk_and_debugger_access_remain_distinct_in_a_live_tab() {
    let mut s = setup();
    s.install(Arc::new(
        Image::indexed(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../verlet-firmware/tests/fixtures/motor.elf"),
        )
        .unwrap(),
    ));
    let mut desk = attached(s, Action::Connect, "sdk");
    let tab = &desk.tabs[0];
    assert!(tab.work.rows.is_empty());
    assert_eq!(tab.work.session.discovery().count(), 3);
    assert_eq!(tab.parameters.rows.len(), 1);
    assert!(tab.parameters.rows[0].spec.info.read_only.is_some());
    assert!(
        tab.work
            .session
            .local()
            .watch(&"motor.kp".parse().unwrap(), 10)
            .is_err()
    );
    let sid = tab.work.id;
    let mut extra = setup();
    extra.name = "bench.gain".into();
    extra.address = "0x24000000".into();
    desk.extend_now(sid, extra.request(Action::EditRam).unwrap())
        .unwrap();
    let tab = &desk.tabs[0];
    assert_eq!(tab.parameters.rows.len(), 2);
    assert!(tab.parameters.rows[0].spec.info.read_only.is_some());
    assert_eq!(
        tab.parameters.rows[1].spec.info.write_binding.as_deref(),
        Some("debug-ram")
    );
    assert!(tab.work.rows.is_empty());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_debug_ram_apply_and_restore_with_a_simulated_probe() {
    use crate::tests::finish;
    use rxui::{
        TestUi,
        TextInputEvent::{Insert, SelectAll},
        drawing::GraphicsContext,
    };
    let mut s = setup();
    s.install(fixture());
    select(&mut s, "GIMBAL.motors[1].current");
    s.browser.picks[0].name = "bench.gain".into();
    let desk = attached(s, Action::EditRam, "edit-ui");
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut ui = TestUi::new(&graphics, [1180, 780], desk).unwrap();
    ui.runtime()
        .configure_tasks(
            Arc::new(rxui::ThreadPoolExecutor::new(1, 1).unwrap()),
            || {},
        )
        .unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.render().unwrap();
    let read = |d: &Desk| {
        d.tabs[0]
            .work
            .session
            .local()
            .read_fresh(&"bench.gain".parse().unwrap())
            .unwrap()
            .value
    };
    // The new parameter is selected. Only Edit reads the RAM.
    assert!(ui.click("param-edit").unwrap());
    finish(&mut ui);
    ui.render().unwrap();
    assert!(ui.click("param-0-0").unwrap());
    ui.text_input(SelectAll).unwrap();
    ui.text_input(Insert("1.75".into())).unwrap();
    assert_eq!(ui.read(read), Value::F32(0.));
    assert!(ui.click("param-apply").unwrap());
    finish(&mut ui);
    assert_eq!(ui.read(read), Value::F32(1.75));
    assert!(ui.click("param-restore").unwrap());
    assert_eq!(ui.read(read), Value::F32(1.75));
    assert!(ui.click("param-apply").unwrap());
    finish(&mut ui);
    assert_eq!(ui.read(read), Value::F32(0.));
}

#[test]
fn sdk_parameters_use_firmware_apply_even_on_a_probe_tab() {
    let mut s = setup();
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../verlet-firmware/tests/fixtures/swd.elf");
    s.install(Arc::new(Image::indexed(path).unwrap()));
    let desk = attached(s, Action::Connect, "swd");
    let tab = &desk.tabs[0];
    use verlet_inspect::snapshot::Scalar;
    assert_eq!(tab.parameters.rows.len(), 2);
    let info = &tab.parameters.rows[0].spec.info;
    assert_eq!(
        info.fields[0].limits,
        Some([Scalar::F32(0.), Scalar::F32(2.)])
    );
    assert_eq!(info.fields[0].choices, None);
    let sign = &tab.parameters.rows[1].spec.info.fields[0];
    assert_eq!(sign.limits, None);
    assert_eq!(sign.choices, Some([Scalar::F32(-1.), Scalar::F32(1.)]));
    assert_eq!(info.write_binding.as_deref(), Some("swd-parameter"));
    assert!(info.read_only.is_none());
    // The generic mock has zeroed RAM and no running consumer.
    let id = "motor.gain".parse().unwrap();
    let session = tab.work.session.local();
    assert!(matches!(
        session.write_checked(&id, &Value::F32(0.0), Value::F32(1.5)),
        Err(verlet_core::Error::Call {
            cause: verlet_core::CallError::Rejected(_),
            ..
        })
    ));
    assert_eq!(session.read(&id).unwrap().value, Value::F32(0.0));
}

/// Selects a parameter's row, then asks for its editor.
fn edit_parameter(ui: &mut rxui::TestUi<Desk>, index: usize) {
    let root = ui.entity().clone();
    ui.runtime().update(|cx| {
        root.update(cx, |desk, _| {
            let tab = desk.active();
            let at = NodeRef::capability(tab.parameters.rows[index].spec.id.clone());
            tab.show(&at);
        })
    });
    crate::tests::panel(ui, crate::docking::Panel::Browser);
    assert!(ui.click("param-edit").unwrap());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_sdk_limits_constrain_drafts_before_apply() {
    use crate::tests::finish;
    use rxui::{
        TestUi,
        TextInputEvent::{Insert, SelectAll},
        drawing::GraphicsContext,
    };
    let mut s = setup();
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../verlet-firmware/tests/fixtures/swd.elf");
    s.install(Arc::new(Image::indexed(path).unwrap()));
    let desk = attached(s, Action::Connect, "sdk-limits");
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut ui = TestUi::new(&graphics, [1180, 780], desk).unwrap();
    ui.runtime()
        .configure_tasks(
            Arc::new(rxui::ThreadPoolExecutor::new(1, 1).unwrap()),
            || {},
        )
        .unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.render().unwrap();
    edit_parameter(&mut ui, 0);
    finish(&mut ui);
    ui.render().unwrap();
    let gain = ui.semantics("param-0-0").unwrap().unwrap();
    assert!(gain.description.unwrap().contains("0 to 2"));
    assert!(ui.click("param-0-0").unwrap());
    for (value, disabled) in [("2.0001", true), ("-1", true), ("2", false)] {
        ui.text_input(SelectAll).unwrap();
        ui.text_input(Insert(value.into())).unwrap();
        assert_eq!(
            ui.semantics("param-apply").unwrap().unwrap().disabled,
            disabled
        );
    }
    edit_parameter(&mut ui, 1);
    finish(&mut ui);
    ui.render().unwrap();
    // A zeroed simulated probe has an invalid direction. Do not coerce it.
    assert!(ui.semantics("param-apply").unwrap().unwrap().disabled);
    for (key, value) in [("param-1-0-0", "-1"), ("param-1-0-1", "1")] {
        assert!(ui.click(key).unwrap());
        let button = ui.semantics(key).unwrap().unwrap();
        assert_eq!(button.checked, Some(rxui::Checked::True));
        assert!(button.description.unwrap().contains("-1 or 1"));
        assert!(!ui.semantics("param-apply").unwrap().unwrap().disabled);
        ui.read(|desk| {
            let row = &desk.tabs[0].parameters.rows[1];
            assert_eq!(row.draft[0], value);
            assert_eq!(row.active(0), "0");
        });
    }
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_legacy_sdk_set_only_stages_a_draft() {
    use crate::{parameters::sets::Document, tests::finish};
    use rxui::{TestUi, drawing::GraphicsContext};

    let mut s = setup();
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../verlet-firmware/tests/fixtures/swd.elf");
    s.install(Arc::new(Image::indexed(path).unwrap()));
    let mut desk = attached(s, Action::Connect, "legacy-set");
    let mut journal = desk.tabs[0].work.session.local().write_journal();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gain.verlet-params.toml");
    std::fs::write(
        &path,
        "version=1\nname='Gain'\n[[parameters]]\nid='motor.gain'\ntype='f32'\nvalue='1.5'\n",
    )
    .unwrap();
    desk.tabs[0]
        .parameters
        .sets
        .choose(Some(Document::open(&path).unwrap()));
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut ui = TestUi::new(&graphics, [1180, 780], desk).unwrap();
    ui.runtime()
        .configure_tasks(
            Arc::new(rxui::ThreadPoolExecutor::new(1, 1).unwrap()),
            || {},
        )
        .unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.render().unwrap();
    crate::tests::panel(&mut ui, crate::docking::Panel::Tuning);
    for key in ["parameter-sets", "set-review"] {
        ui.render().unwrap();
        assert!(ui.click(key).unwrap(), "{key}");
        finish(&mut ui);
    }
    ui.render().unwrap();
    assert!(ui.semantics("set-apply").unwrap().is_none());
    assert!(ui.click("set-stage-0").unwrap());
    ui.render().unwrap();
    ui.read(|desk| {
        let row = &desk.tabs[0].parameters.rows[0];
        assert_eq!(row.active(0), "0");
        assert_eq!(row.draft, ["1.5"]);
        assert!(row.can_apply());
    });
    assert!(journal.drain().is_empty());
}

#[test]
fn sdk_watches_keep_storage_and_paths_through_workspace_and_recording() {
    let mut setup = setup();
    let image = Arc::new(
        Image::indexed(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../verlet-firmware/tests/fixtures/signals.elf"),
        )
        .unwrap(),
    );
    setup.install(image.clone());
    let request = setup.request(Action::Connect).unwrap();
    assert_eq!(request.items.len(), 4);
    request.layout().unwrap();
    for (item, source) in request
        .items
        .iter()
        .zip(["direct", "mirror", "mirror", "mirror"])
    {
        let saved = toml::to_string(&item.origin.memory).unwrap();
        let Memory::Elf(symbol) = toml::from_str(&saved).unwrap() else {
            panic!()
        };
        symbol.validate().unwrap();
        let restored = image.resolve(&symbol).unwrap();
        assert!(item.origin.same_read(&restored));
        let row = restored.recording(None);
        assert_eq!(row["sdk_source"], source);
        assert_eq!(row["sdk_id"], item.id.as_str());
        if source == "direct" {
            assert_eq!(row["display_path"], "COUNTERS[79]");
            let Memory::Elf(changed) = toml::from_str(&saved.replace("direct", "mirror")).unwrap()
            else {
                panic!()
            };
            assert!(image.resolve(&changed).is_err());
        }
    }
}

#[test]
fn a_service_probe_edits_the_ram_it_connected_for() {
    crate::tests::service::with_service(|_, desktop| {
        let mut s = Setup {
            chip: "STM32H723VG".into(),
            address: "0x24000000".into(),
            name: "bench.gain".into(),
            service: true,
            ..Setup::default()
        };
        s.refresh(vec!["1234:5678:service-ram".parse().unwrap()]);
        let req = s.request(Action::EditRam).unwrap();
        let pending = wait(
            req.board
                .attach_with(desktop, req.signals().iter().collect(), false),
        )
        .unwrap();
        let mut desk =
            Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap();
        desk.accept_probe(pending, req).unwrap();
        let info = &desk.active().parameters.rows[0].spec.info;
        assert_eq!(info.write_binding.as_deref(), Some("debug-ram"));
        assert!(info.read_only.is_none());
    });
}

#[test]
fn private_service_probe_adds_reads_and_detaches_on_last_close() {
    crate::tests::service::with_service(|cli, desktop| {
        let mut s = setup();
        s.probes[0] = "1234:5678:desktop-service".parse().unwrap();
        s.service = true;
        s.install(Arc::new(
            Image::indexed(
                PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../verlet-firmware/tests/fixtures/swd.elf"),
            )
            .unwrap(),
        ));
        let req = s.request(Action::Connect).unwrap();
        req.layout().unwrap();
        let admin = desktop.clone();
        let pending = wait(
            req.board
                .attach_with(desktop, req.signals().iter().collect(), true),
        )
        .unwrap();
        let SessionId::Service(id) = pending.session().id().unwrap() else {
            panic!()
        };
        assert!(cli.sessions().unwrap().is_empty());
        assert_eq!(cli.open(id).unwrap_err().code(), "unknown_session");
        let mut desk =
            Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap();
        desk.accept_probe(pending, req).unwrap();
        assert!(
            desk.active()
                .parameters
                .rows
                .iter()
                .any(|r| r.spec.info.write_binding.as_deref() == Some("swd-parameter"))
        );
        desk.add_signal();
        let mut extra = desk.setup.take().unwrap();
        assert!(extra.service);
        extra.manual = true;
        extra.name = "bench.current".into();
        extra.address = "0x24000100".into();
        desk.extend_now(
            SessionId::Service(id),
            extra.request(Action::Plot(None)).unwrap(),
        )
        .unwrap();
        until(&mut desk, |w| w.rows[0].live.total > 1);
        // The owner can also enable an edit after it connected.
        extra.name = "bench.gain".into();
        extra.address = "0x24000200".into();
        desk.extend_now(
            SessionId::Service(id),
            extra.request(Action::EditRam).unwrap(),
        )
        .unwrap();
        let gain = "bench.gain".parse().unwrap();
        let rows = &desk.active().parameters.rows;
        let gain = rows.iter().find(|r| r.spec.id == gain).unwrap();
        assert_eq!(gain.spec.info.write_binding.as_deref(), Some("debug-ram"));
        assert!(gain.spec.info.read_only.is_none());
        assert!(
            admin
                .open(id)
                .unwrap()
                .read(&"bench.current".parse().unwrap())
                .is_ok()
        );
        let mut other = Workspace::empty(desk.active().work.session.clone()).unwrap();
        other.board = desk.active().work.board.clone();
        desk.tabs.push(Tab::from_workspace(other));
        desk.close();
        assert!(admin.open(id).is_ok());
        desk.close();
        // Closing the tab does not wait for the service to release the probe.
        let deadline = web_time::Instant::now() + Duration::from_secs(10);
        let pause = |why: &str| {
            assert!(web_time::Instant::now() < deadline, "{why}");
            std::thread::sleep(Duration::from_millis(5));
        };
        while admin.open(id).is_ok() {
            pause("the session is still open");
        }
        // A different connection can now take the same physical probe.
        while let Err(error) = {
            let request = s.request(Action::Connect).unwrap();
            wait(
                request
                    .board
                    .attach_with(cli.clone(), request.signals().iter().collect(), true),
            )
        } {
            pause(&error);
        }
    });
}

#[path = "../../../verlet-cli/tests/fixtures/rtt/mod.rs"]
mod rtt_fixture;

fn rtt_setup(serial: &str) -> Setup {
    let mut s = setup();
    s.probes[0] = format!("1234:5678:{serial}").parse().unwrap();
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../verlet-cli/tests/fixtures/rtt/rtt.elf");
    s.install(Arc::new(Image::indexed(path).unwrap()));
    s.rtt = true;
    s
}

fn rtt_desk(serial: &str) -> Desk {
    rtt_attach(rtt_setup(serial).request(Action::Connect).unwrap())
}

/// A local probe whose RAM holds the RTT fixture.
fn rtt_attach(req: Request) -> Desk {
    let mut desk = Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap();
    let id = desk
        .runtime
        .attach_mock_probe(
            req.layout().unwrap().with_mock_ram(rtt_fixture::words()),
            req.board.selector.clone(),
            req.board.speed,
            req.board.mode,
        )
        .unwrap();
    desk.accept_probe(Pending::local(desk.runtime.clone(), id).unwrap(), req)
        .unwrap();
    desk
}

fn wait_console(desk: &mut Desk, done: impl Fn(&crate::console::Console) -> bool) {
    let start = web_time::Instant::now();
    loop {
        desk.sync_console();
        let c = desk.active().console.as_ref().unwrap();
        if done(c) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "Console error: {:?}",
            c.error
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn rtt_address_requires_opt_in_and_matches_the_selected_image() {
    let mut s = setup();
    s.request(Action::Connect).unwrap().layout().unwrap();
    s.rtt = true;
    assert!(s.request(Action::Connect).is_err());
    s.rtt_address = "0x20000000".into();
    assert!(s.request(Action::Connect).is_err());
    s.toggle_options();
    s.request(Action::Connect).unwrap().layout().unwrap();
    s.toggle_options();
    assert!(s.rtt_address.is_empty());
    assert_eq!(s.console_address().unwrap(), None);
    s.toggle_options();
    s.rtt = true;
    s.rtt_address = "0x20000000".into();
    s.install(fixture());
    assert!(s.rtt_address.is_empty());
    assert_eq!(s.console_address().unwrap(), None);
    let mut s = rtt_setup("rtt-preflight");
    assert_eq!(s.console_address().unwrap(), Some(0x20000000));
    s.toggle_options();
    s.rtt_address = "0x20000100".into();
    assert!(s.request(Action::Connect).is_err());
    s.rtt = false;
    assert_eq!(s.console_address().unwrap(), None);
}

#[test]
fn rtt_local_console_decodes_defmt_and_replays_hex_on_restart() {
    let mut desk = rtt_desk("rtt-direct");
    let id = desk.active().work.id;
    let c = desk.active().console.as_mut().unwrap();
    assert!(!c.running());
    c.channel = "32".into();
    desk.toggle_console();
    let c = desk.active().console.as_mut().unwrap();
    assert!(!c.running() && c.error.is_some());
    c.channel = "0".into();
    desk.toggle_console();
    wait_console(&mut desk, |c| c.bytes == 4);
    assert_eq!(
        desk.active().console.as_ref().unwrap().copy_text(),
        "INFO speed=42\n"
    );
    desk.toggle_console();
    wait_console(&mut desk, |c| !c.running());
    desk.active().console.as_mut().unwrap().format = crate::console::Format::Hex;
    desk.toggle_console();
    wait_console(&mut desk, |c| c.bytes == 4);
    desk.disconnect(id);
    wait_console(&mut desk, |c| !c.running());
    assert_eq!(
        desk.active().console.as_ref().unwrap().copy_text(),
        "00000000  00 2a 7b 00\n"
    );
}

const CONSOLE: NodeRef = NodeRef::Action(ActionKey::RttUp { channel: None });

fn console_row(desk: &mut Desk) -> String {
    let tab = desk.active();
    let actions = tab.work.session.actions();
    tab.session_summary(Entry::Console, &actions).text
}

#[cfg(unix)]
fn with_serial_console(test: impl FnOnce(Desk, verlet_daemon::Session, &mut serialport::TTYPort)) {
    use serialport::SerialPort as _;
    crate::tests::service::with_service(|cli, desktop| {
        let (mut cable, host) = serialport::TTYPort::pair().unwrap();
        let path = host.name().unwrap();
        drop(host);
        let attached = cli
            .attach(
                verlet_daemon::Attach::SerialConsole {
                    target: "bench".parse().unwrap(),
                    path,
                    baud: 115200,
                },
                verlet_daemon::Access::User,
                true,
            )
            .unwrap();
        let session =
            verlet_client::wait(crate::session::Remote::open(desktop, attached.id, false)).unwrap();
        let mut desk =
            Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap();
        desk.accept_service(session).unwrap();
        test(desk, cli.open(attached.id).unwrap(), &mut cable);
        cli.detach(attached.id).unwrap();
    });
}

#[cfg(unix)]
#[test]
fn serial_console_joins_a_running_capture_and_stop_only_stops_the_view() {
    use std::io::Write as _;
    with_serial_console(|mut desk, peer, cable| {
        assert_eq!(console_row(&mut desk), "ready");
        assert!(desk.active().work.nodes.is_empty());
        // A console-only session opens on its console and starts nothing.
        let serial = NodeRef::Action(ActionKey::Serial);
        assert_eq!(desk.active().browse.selected(), Some(&serial));
        assert!(!desk.active().console.as_ref().unwrap().running());
        for filter in [Filter::Signals, Filter::Parameters] {
            desk.active().narrow(String::new(), filter);
            assert!(desk.active().browse.state.rows().is_empty());
        }
        for filter in [Filter::Session, Filter::All] {
            desk.active().narrow(String::new(), filter);
            assert_eq!(desk.active().browse.selected(), Some(&serial));
        }
        assert_eq!(peer.trace().err().unwrap().code(), "trace_unsupported");
        cable.write_all(b"hello\n").unwrap();
        desk.toggle_console();
        wait_console(&mut desk, |c| c.bytes == 6);
        assert_eq!(
            desk.active().console.as_ref().unwrap().copy_text(),
            "hello\n"
        );
        desk.toggle_console();
        wait_console(&mut desk, |c| !c.running());
        cable.write_all(&[0xff]).unwrap();
        desk.active().console.as_mut().unwrap().format = crate::console::Format::Hex;
        desk.toggle_console();
        wait_console(&mut desk, |c| c.bytes == 7);
        assert!(
            desk.active()
                .console
                .as_ref()
                .unwrap()
                .copy_text()
                .contains("ff")
        );
        assert_eq!(peer.read_serial(0).unwrap().bytes, b"hello\n\xff");
        desk.toggle_console();
        wait_console(&mut desk, |c| !c.running());
    });
}

#[cfg(unix)]
#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_raw_serial_console() {
    use rxui::{TestUi, drawing::GraphicsContext};
    use std::io::Write as _;
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    with_serial_console(|desk, _, cable| {
        let size = [1180, 780];
        let mut ui = TestUi::new(&graphics, size, desk).unwrap();
        ui.painter_mut().fonts_mut().load_system_fonts();
        ui.parts().1.set_theme(crate::view::themes().dark).unwrap();
        ui.render().unwrap();
        // The console is the only thing here, so it starts selected.
        let serial = NodeRef::Action(ActionKey::Serial);
        assert!(ui.read(|d| d.tabs[0].browse.selected() == Some(&serial)));
        assert!(ui.element("rtt-channel").unwrap().is_none());
        let bytes = b"boot complete\r\nready\r\n";
        cable.write_all(bytes).unwrap();
        assert!(ui.click("rtt-start").unwrap());
        let root = ui.entity().clone();
        ui.runtime().update(|cx| {
            root.update(cx, |desk, _| {
                wait_console(desk, |c| c.bytes == bytes.len() as u64)
            })
        });
        ui.render().unwrap();
        crate::tests::frame(&mut ui, "serial-console", size);
        assert!(ui.click("rtt-start").unwrap());
    });
}

#[test]
fn session_map_reads_no_ram_and_reader_state_survives_a_refresh() {
    use crate::{actions::Control, docking::Panel};
    use verlet_core::Availability;
    // Plot the read offset of up channel 0. A drain would move it.
    let mut s = rtt_setup("rtt-map");
    s.manual = true;
    s.address = "0x20000028".into();
    s.ty = MemoryType::U32;
    s.name = "cursor".into();
    let mut desk = rtt_attach(s.request(Action::Plot(None)).unwrap());
    until(&mut desk, |w| w.rows[0].live.total > 0);
    let offsets = |desk: &mut Desk| -> Vec<Value> {
        let events = &desk.active().work.rows[0].live.events;
        let samples = events.iter().filter_map(|e| match e {
            WatchEvent::Sample(s) => Some(s.value.clone()),
            _ => None,
        });
        samples.collect()
    };

    for _ in 0..50 {
        let tab = desk.active();
        let actions = tab.work.session.actions();
        for action in tab.work.tree_index().actions().to_vec() {
            let key = ActionKey::of(&action);
            tab.show(&NodeRef::Action(key));
            tab.session_summary(key.into(), &actions);
            tab.session_detail(key.into(), &actions);
        }
        let access = actions.rtt().unwrap();
        // Any look at the control block would have recorded its header.
        assert_eq!(access.up_count(), None);
        assert_eq!(access.channels().count(), 0);
        let console = tab.console.as_ref().unwrap();
        assert_eq!(console.readiness(&actions), Availability::Unknown);
        assert_eq!(console.control(true, &actions), Control::Start);
    }
    assert_eq!(console_row(&mut desk), "unchecked");
    let seen = desk.active().work.rows[0].live.total;
    until(&mut desk, |w| w.rows[0].live.total >= seen + 3);
    assert!(offsets(&mut desk).iter().all(|v| *v == Value::U32(0)));

    // An explicit read checks its own channel and reports the count.
    desk.toggle_console();
    wait_console(&mut desk, |c| c.bytes == 4);
    until(
        &mut desk,
        |w| matches!(w.rows[0].live.events.last(), Some(WatchEvent::Sample(s)) if s.value == Value::U32(4)),
    );
    let actions = desk.active().work.session.actions();
    let access = actions.rtt().unwrap();
    assert_eq!(access.up_count(), Some(2));
    assert_eq!(access.channel_availability(0), Availability::Available);
    assert_eq!(access.channel_availability(1), Availability::Unknown);
    assert_eq!(console_row(&mut desk), "reading");

    // A refresh and a change of filter leave the reader alone.
    desk.refresh();
    let tab = desk.active();
    tab.narrow(String::new(), Filter::Session);
    tab.open_entry(Entry::Console);
    tab.narrow(String::new(), Filter::Signals);
    assert!(tab.work.charts.document.dock.visible(Panel::Console));
    let console = tab.console.as_ref().unwrap();
    assert!(console.running());
    assert_eq!((console.bytes, console.channel.as_str()), (4, "0"));
    assert_eq!(console.control(true, &actions), Control::Stop);
    assert_eq!(console.copy_text(), "INFO speed=42\n");

    // The observed count refuses an index that the host itself accepts.
    desk.toggle_console();
    wait_console(&mut desk, |c| !c.running());
    desk.active().console.as_mut().unwrap().channel = "2".into();
    assert_eq!(console_row(&mut desk), "blocked");
    desk.toggle_console();
    let console = desk.active().console.as_mut().unwrap();
    assert!(!console.running());
    assert_eq!(
        console.error.as_deref(),
        Some("The firmware has RTT up channels 0 to 1")
    );
    console.channel = "1".into();
    assert_eq!(console_row(&mut desk), "unchecked");
}

#[test]
fn rtt_joined_tab_learns_checked_channels_from_the_owner() {
    use verlet_core::Availability;
    use verlet_daemon::{Access, Attach};
    crate::tests::service::with_probe_ram(rtt_fixture::words(), |cli, desktop| {
        let req = rtt_setup("rtt-observed").request(Action::Connect).unwrap();
        let target = Attach::Swd(req.board.swd(vec![]).unwrap());
        let attached = cli
            .attach_rtt(target, Access::User, true, req.board.rtt.unwrap())
            .unwrap();
        let session =
            verlet_client::wait(crate::session::Remote::open(desktop, attached.id, false)).unwrap();
        let mut desk =
            Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap();
        desk.accept_service(session).unwrap();
        // A console-only session opens its Browser on the console.
        assert_eq!(desk.active().browse.selected(), Some(&CONSOLE));
        assert_eq!(console_row(&mut desk), "unchecked");
        let actions = desk.active().work.session.actions();
        assert_eq!(actions.rtt().unwrap().up_count(), None);
        assert!(actions.has(Entry::Probe) && !actions.has(Entry::Tasks));

        // Another client reads channel 1. The health monitor brings the news.
        let other = cli.open(attached.id).unwrap();
        assert_eq!(other.read_rtt(1, 0).unwrap().bytes, b"ok\n");
        let start = web_time::Instant::now();
        let access = loop {
            let actions = desk.active().work.session.actions();
            let access = actions.rtt().unwrap().clone();
            if access.up_count().is_some() {
                break access;
            }
            assert!(start.elapsed() < Duration::from_secs(3), "status timeout");
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(access.up_count(), Some(2));
        assert_eq!(access.channel_availability(1), Availability::Available);
        assert_eq!(access.channel_availability(0), Availability::Unknown);
        // The desktop's own reader was never started and holds no cursor.
        let console = desk.active().console.as_ref().unwrap();
        assert!(!console.running() && console.bytes == 0);
        desk.disconnect(SessionId::Service(attached.id));
        assert_eq!(console_row(&mut desk), "blocked");
    });
}

#[test]
fn rtt_joined_console_and_cli_reader_share_the_same_bytes() {
    use verlet_daemon::{Access, Attach};
    crate::tests::service::with_probe_ram(rtt_fixture::words(), |cli, desktop| {
        let req = rtt_setup("rtt-joined").request(Action::Connect).unwrap();
        let target = Attach::Swd(req.board.swd(vec![]).unwrap());
        let attached = cli
            .attach_rtt(target, Access::User, true, req.board.rtt.unwrap())
            .unwrap();
        let session =
            verlet_client::wait(crate::session::Remote::open(desktop, attached.id, false)).unwrap();
        let mut desk =
            Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap();
        desk.accept_service(session).unwrap();
        let c = desk.active().console.as_mut().unwrap();
        c.channel = "1".into();
        desk.toggle_console();
        wait_console(&mut desk, |c| c.bytes == 3);
        assert_eq!(desk.active().console.as_ref().unwrap().copy_text(), "ok\n");
        desk.disconnect(SessionId::Service(attached.id));
        wait_console(&mut desk, |c| !c.running());
        let other = cli.open(attached.id).unwrap();
        assert_eq!(other.read_rtt(1, 0).unwrap().bytes, b"ok\n");
    });
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_rtt_without_a_symbol_requires_explicit_advanced_options() {
    let desk = attached(currents(), Action::Plot(None), "manual-rtt-ui");
    let mut ui = crate::tests::picker::open(desk, [960, 660]);
    assert!(ui.click("reconnect-rtt").unwrap());
    assert!(ui.element("rtt-address").unwrap().is_none());
    assert!(ui.semantics("confirm-rtt").unwrap().unwrap().disabled);
    assert!(ui.element("rtt-advanced").unwrap().is_none());
    assert!(ui.click("cancel-rtt").unwrap());
    crate::tests::open_more(&mut ui, "settings");
    assert!(ui.click("manual-rtt").unwrap());
    assert!(ui.click("cancel-workspace").unwrap());
    assert!(ui.click("reconnect-rtt").unwrap());
    assert!(ui.click("rtt-advanced").unwrap());
    assert!(ui.click("rtt-address").unwrap());
    ui.text_input(rxui::TextInputEvent::Insert("0x20000000".into()))
        .unwrap();
    assert!(!ui.semantics("confirm-rtt").unwrap().unwrap().disabled);
    assert!(ui.click("rtt-advanced").unwrap());
    assert!(ui.element("rtt-address").unwrap().is_none());
    assert!(ui.semantics("confirm-rtt").unwrap().unwrap().disabled);
    assert!(ui.click("cancel-rtt").unwrap());
    assert!(ui.read(|d| d.tabs[0].connected));
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_rtt_off_and_states_guide_the_first_connection() {
    use rxui::{TestUi, drawing::GraphicsContext};
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut s = rtt_setup("rtt-off-ui");
    s.rtt = false;
    let desk = attached(s, Action::Connect, "rtt-off-ui");
    let size = [1040, 680];
    let mut ui = TestUi::new(&graphics, size, desk).unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.parts().1.set_theme(crate::view::themes().dark).unwrap();
    crate::tests::frame(&mut ui, "rtt-off", size);
    assert!(ui.element(crate::browse::key(&CONSOLE)).unwrap().is_none());
    assert!(ui.element("rtt-off").unwrap().is_some());
    assert!(ui.click("charts-symbols").unwrap());
    assert!(ui.element("find-field").unwrap().is_some());
    assert!(ui.click("show-capabilities").unwrap());
    assert!(ui.click("reconnect-rtt").unwrap());
    crate::tests::frame(&mut ui, "rtt-reconnect", size);
    assert!(ui.read(|d| d.setup.as_ref().unwrap().console_address() == Ok(Some(0x20000000))));
    assert!(ui.click("cancel-rtt").unwrap());
    assert!(ui.read(|d| d.setup.is_none() && d.tabs[0].connected));
    assert!(ui.click("page-states").unwrap());
    crate::tests::frame(&mut ui, "states-first", size);
    assert!(ui.click("states-symbols").unwrap());
    assert!(ui.element("find-field").unwrap().is_some());
    assert!(ui.element("symbols-watch").unwrap().is_some());
    assert!(ui.element("symbols-plot").unwrap().is_some());
    crate::tests::frame(&mut ui, "symbols-first", size);
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_rtt_console() {
    use rxui::{TestUi, drawing::GraphicsContext};
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let size = [1180, 780];
    let mut desk = rtt_desk("rtt-render");
    let mut setup = rtt_setup("rtt-controls");
    setup.rtt = false;
    desk.setup = Some(setup);
    let mut ui = TestUi::new(&graphics, size, desk).unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.parts().1.set_theme(crate::view::themes().dark).unwrap();
    ui.render().unwrap();
    assert!(ui.click("connection-options").unwrap());
    assert!(ui.click("enable-rtt").unwrap());
    crate::tests::frame(&mut ui, "rtt-setup", size);
    assert!(!ui.semantics("submit-probe").unwrap().unwrap().disabled);
    assert!(ui.click("cancel-probe").unwrap());
    assert!(ui.click("rtt-start").unwrap());
    let root = ui.entity().clone();
    ui.runtime()
        .update(|cx| root.update(cx, |desk, _| wait_console(desk, |c| c.bytes == 4)));
    crate::tests::frame(&mut ui, "rtt", size);
    assert!(ui.click("rtt-freeze").unwrap());
    assert!(ui.read(|d| d.tabs[0].console.as_ref().unwrap().frozen));
    assert!(ui.click("rtt-clear").unwrap());
    assert!(ui.read(|d| d.tabs[0].console.as_ref().unwrap().copy_text().is_empty()));
    assert!(ui.click("rtt-start").unwrap());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_narrow_console_moves_secondary_actions_into_a_menu() {
    use crate::tests::{key, menu_items, press_item, press_tool, tool};
    use rxui::{Checked, KeyboardKey};
    const BAR: &str = "console-tools";
    let mut ui = crate::tests::picker::open(rtt_desk("rtt-narrow"), [1440, 900]);
    // A wide dock shows every action and no menu.
    for name in ["Text", "Hex", "defmt", "Freeze", "Copy", "Clear"] {
        assert!(tool(&mut ui, BAR, name).is_some(), "{name}");
    }
    assert!(tool(&mut ui, BAR, "More").is_none());

    let size = [560, 660];
    ui.resize(size);
    crate::tests::frame(&mut ui, "rtt-narrow", size);
    let more = tool(&mut ui, BAR, "More").unwrap();
    assert!(more.x + more.width <= 560., "{more:?}");
    // Start and the channel never leave the bar.
    for key in ["rtt-start", "rtt-channel"] {
        let b = ui.element(key).unwrap().unwrap().bounds;
        assert!(b.width > 0. && b.x + b.width <= more.x, "{key}: {b:?}");
    }
    for name in ["Freeze", "Copy", "Clear"] {
        assert!(tool(&mut ui, BAR, name).is_none(), "{name}");
    }
    assert!(ui.click("rtt-start").unwrap());
    let root = ui.entity().clone();
    ui.runtime()
        .update(|cx| root.update(cx, |desk, _| wait_console(desk, |c| c.bytes == 4)));
    press_tool(&mut ui, BAR, "More");
    let items = menu_items(&mut ui);
    let last: Vec<_> = items[items.len() - 3..].to_vec();
    assert_eq!(
        last,
        [
            ("Freeze".into(), Some(Checked::False)),
            ("Copy".into(), None),
            ("Clear".into(), None)
        ]
    );
    press_item(&mut ui, "Freeze");
    assert!(ui.read(|d| d.tabs[0].console.as_ref().unwrap().frozen));
    press_tool(&mut ui, BAR, "More");
    assert!(menu_items(&mut ui).contains(&("Freeze".into(), Some(Checked::True))));
    key(&mut ui, KeyboardKey::Escape);
    assert!(menu_items(&mut ui).is_empty());
    press_tool(&mut ui, BAR, "More");
    press_item(&mut ui, "Clear");
    assert!(ui.read(|d| d.tabs[0].console.as_ref().unwrap().copy_text().is_empty()));
    assert!(ui.click("rtt-start").unwrap());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_symbol_actions_stay_inside_their_pane() {
    use crate::tests::{menu_items, press_item, press_tool, tool};
    const BAR: &str = "symbol-actions";
    let mut desk = attached(currents(), Action::Plot(None), "symbol-actions");
    desk.browse_symbols();
    let setup = desk.active().symbols.as_mut().unwrap();
    select(setup, "motors[0].flags");
    let mut ui = crate::tests::picker::open(desk, [960, 660]);
    for size in [[960, 660], [560, 660], [420, 660]] {
        ui.resize(size);
        crate::tests::frame(&mut ui, "symbol-actions", size);
        let bar = ui.element(BAR).unwrap().unwrap().bounds;
        let plot = ui.element("symbols-plot-to").unwrap().unwrap().bounds;
        assert!(plot.x + plot.width <= bar.x + bar.width, "{size:?}");
        if tool(&mut ui, BAR, "Options…").is_none() {
            assert!(tool(&mut ui, BAR, "More").is_some(), "{size:?}");
        }
    }
    assert!(tool(&mut ui, BAR, "Options…").is_none());
    press_tool(&mut ui, BAR, "More");
    assert!(menu_items(&mut ui).iter().any(|i| i.0 == "Options…"));
    press_item(&mut ui, "Options…");
    assert!(ui.read(|d| d.setup.is_some()));
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_session_map() {
    use crate::docking::Panel;
    use rxui::{TestUi, drawing::GraphicsContext};
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let size = [1180, 780];
    let mut ui = TestUi::new(&graphics, size, rtt_desk("rtt-map-render")).unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.parts().1.set_theme(crate::view::themes().dark).unwrap();
    ui.render().unwrap();
    let console = crate::browse::key(&CONSOLE);
    let probe = crate::browse::key(&NodeRef::Action(ActionKey::Probe));
    // What a screen reader finds inside a row: its title, then its state.
    let texts = |ui: &mut TestUi<Desk>, key: &rxui::Key| {
        let row = ui.semantics(key.clone()).unwrap().unwrap().id;
        crate::tests::row_texts(ui, row)
    };

    // No signal is declared, so the Browser opens on the console.
    assert_eq!(texts(&mut ui, &console), ["RTT console", "unchecked"]);
    assert_eq!(texts(&mut ui, &probe)[0], "Probe");
    // An SWD attachment has no serial task reader and no link.
    ui.read(|d| {
        let keys: Vec<_> = d.tabs[0]
            .work
            .tree_index()
            .actions()
            .iter()
            .map(ActionKey::of)
            .collect();
        assert!(!keys.contains(&ActionKey::TaskTrace) && !keys.contains(&ActionKey::Link));
        assert_eq!(d.tabs[0].browse.selected(), Some(&CONSOLE));
        // Closed Peripherals of the H723, then Session and its actions.
        assert_eq!(d.tabs[0].browse.state.rows().len(), 2 + keys.len());
    });
    assert!(ui.element("tasks-toggle").unwrap().is_none());
    crate::tests::frame(&mut ui, "session-map", size);
    let row = ui.element(console.clone()).unwrap().unwrap().bounds;
    let detail = ui.element("details").unwrap().unwrap().bounds;
    assert!(row.height <= 25. && row.y + row.height <= detail.y);
    assert!(ui.element("session-map-reason").unwrap().is_none());
    // The console already has the pane. The row offers it once it is hidden.
    assert!(ui.element("session-map-open").unwrap().is_none());
    let root = ui.entity().clone();
    ui.runtime().update(|cx| {
        root.update(cx, |desk, _| {
            desk.active()
                .work
                .charts
                .document
                .dock
                .show(Panel::Analysis)
        })
    });
    assert!(ui.click("session-map-open").unwrap());
    assert!(ui.read(|d| d.tabs[0].work.charts.document.dock.visible(Panel::Console)));
    assert!(!ui.semantics("rtt-start").unwrap().unwrap().disabled);
    assert!(ui.click("rtt-start").unwrap());
    ui.runtime()
        .update(|cx| root.update(cx, |desk, _| wait_console(desk, |c| c.bytes == 4)));
    ui.render().unwrap();
    assert_eq!(texts(&mut ui, &console), ["RTT console", "reading"]);
    crate::tests::frame(&mut ui, "session-map-reading", size);

    // The first read saw two channels. Index 2 now explains itself.
    assert!(ui.click("rtt-start").unwrap());
    ui.runtime().update(|cx| {
        root.update(cx, |desk, _| {
            wait_console(desk, |c| !c.running());
            desk.active().console.as_mut().unwrap().channel = "2".into();
        })
    });
    crate::tests::frame(&mut ui, "session-map-blocked", size);
    let reason = "The firmware has RTT up channels 0 to 1";
    let start = ui.semantics("rtt-start").unwrap().unwrap();
    assert!(start.disabled);
    assert_eq!(start.description, Some(reason));
    assert_eq!(texts(&mut ui, &console), ["RTT console", "blocked"]);
    assert!(ui.element("session-map-reason").unwrap().is_some());
    ui.parts().1.set_theme(crate::view::themes().light).unwrap();
    crate::tests::frame(&mut ui, "session-map-light", size);
    ui.parts().1.set_theme(crate::view::themes().dark).unwrap();
    ui.click("rtt-start").unwrap();
    assert!(ui.read(|d| !d.tabs[0].console.as_ref().unwrap().running()));

    // The probe row leads to the transfer counters.
    assert!(ui.click(probe).unwrap());
    assert!(ui.element("probe-details").unwrap().is_none());
    assert!(ui.click("session-map-open").unwrap());
    assert!(ui.element("probe-details").unwrap().is_some());
    crate::tests::frame(&mut ui, "session-map-probe", size);
    assert!(ui.click("probe-diagnostics").unwrap());
    assert!(ui.element("probe-details").unwrap().is_none());
}

#[test]
fn rtt_private_service_keeps_a_ram_plot_running_as_it_advances_the_cursor() {
    crate::tests::service::with_probe_ram(rtt_fixture::words(), |cli, desktop| {
        let mut s = rtt_setup("rtt-private");
        s.service = true;
        s.manual = true;
        s.address = "0x20000028".into();
        s.ty = MemoryType::U32;
        s.name = "cursor".into();
        let req = s.request(Action::Plot(None)).unwrap();
        let pending = wait(
            req.board
                .attach_with(desktop, req.signals().iter().collect(), false),
        )
        .unwrap();
        let mut desk =
            Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap();
        desk.accept_probe(pending, req).unwrap();
        assert!(cli.sessions().unwrap().is_empty());
        assert!(
            desk.active()
                .work
                .charts
                .document
                .dock
                .visible(crate::docking::Panel::Watches)
        );
        until(&mut desk, |w| w.rows[0].live.total > 0);
        desk.toggle_console();
        wait_console(&mut desk, |c| c.bytes == 4);
        until(&mut desk, |w| {
            w.rows[0]
                .live
                .events
                .iter()
                .any(|e| matches!(e, WatchEvent::Sample(s) if s.value == Value::U32(4)))
        });
        desk.toggle_console();
        wait_console(&mut desk, |c| !c.running());
        assert_eq!(
            desk.active().console.as_ref().unwrap().copy_text(),
            "INFO speed=42\n"
        );
    });
}

/// A board whose RAM holds 32 recorded frames.
fn can_board() -> (Setup, Vec<(u64, u32)>) {
    use verlet_firmware::can::{CanObserver, Fd, Frame, Id};
    let mut s = setup();
    s.probes[0] = format!("1234:5678:can-{}", verlet_daemon::Uuid::new_v4())
        .parse()
        .unwrap();
    let image = Arc::new(
        Image::indexed(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../verlet-firmware/tests/fixtures/can.elf"),
        )
        .unwrap(),
    );
    let base = image
        .index
        .can()
        .get(&"chassis.can".parse().unwrap())
        .unwrap()
        .address;
    let ring = CanObserver::<64, 8>::new();
    for n in 0..32u8 {
        let id = Id::Standard(0x201 + u16::from(n % 4));
        let data = [n, 22, 0x89, 0x03, 0x19, n / 8, 0x62, 0x01, 0, 1, 2, 3];
        let f = if n % 4 == 3 {
            Frame::fd(
                id,
                &data,
                Fd {
                    brs: true,
                    esi: None,
                },
            )
        } else {
            Frame::classic(id, &data[..8])
        }
        .unwrap();
        ring.record(1_000_000 + u64::from(n) * 250, &f);
    }
    let words = ring
        .simulated_words()
        .iter()
        .enumerate()
        .map(|(i, w)| {
            (
                base + i as u64 * 4,
                w.load(std::sync::atomic::Ordering::Relaxed),
            )
        })
        .collect();
    s.install(image);
    (s, words)
}

fn can_desk() -> Desk {
    let (s, words) = can_board();
    let req = s.request(Action::Connect).unwrap();
    let mut desk = Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap();
    let id = desk
        .runtime
        .attach_mock_probe(
            req.layout().unwrap().with_mock_ram(words),
            req.board.selector.clone(),
            req.board.speed,
            req.board.mode,
        )
        .unwrap();
    desk.accept_probe(Pending::local(desk.runtime.clone(), id).unwrap(), req)
        .unwrap();
    let tab = desk.active();
    assert!(tab.work.session.actions().has(Entry::Can));
    tab.open_entry(Entry::Can);
    tab.can.select(1);
    assert!(!tab.can.running());
    assert_eq!(tab.can.sources[1].id.as_str(), "chassis.can");
    desk
}

fn sync_can(desk: &mut Desk, running: bool) {
    let start = web_time::Instant::now();
    loop {
        let can = &mut desk.active().can;
        can.sync(true);
        assert_eq!(can.error, None);
        if can.window.items.len() == 32 && can.running() == running {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(4));
        std::thread::sleep(Duration::from_millis(3));
    }
}

#[test]
fn can_inspection_keeps_the_recording_independent_of_filters() {
    let mut desk = can_desk();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("can.mcap");
    let tab = desk.active();
    tab.can.options.filter = "201".into();
    tab.can.start(
        tab.work.session.clone(),
        Some(Record::New(path.clone())),
        None,
    );
    sync_can(&mut desk, true);
    desk.toggle_can();
    sync_can(&mut desk, false);
    let playback = Playback::open(&path).unwrap();
    let log = playback.recording.observer().unwrap();
    assert_eq!(log.id.as_str(), "chassis.can");
    let w = crate::can::Window::at(log, playback.end);
    assert_eq!(w.items.len(), 32);
    assert_eq!(w.stats.unwrap().frames, 32);
}

#[test]
fn the_service_writes_can_recordings_and_a_later_view_continues_them() {
    use verlet_client::RecordingState;

    let (mut s, words) = can_board();
    s.service = true;
    crate::tests::service::with_probe_ram(words, |_, desktop| {
        let admin = desktop.clone();
        let req = s.request(Action::Connect).unwrap();
        let pending = wait(
            req.board
                .attach_with(desktop, req.signals().iter().collect(), true),
        )
        .unwrap();
        let mut desk =
            Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap();
        desk.accept_probe(pending, req).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let session = desk.active().work.session.clone();
        let crate::Session::Service(remote) = session.clone() else {
            panic!()
        };
        let service = admin.open(remote.handle.id()).unwrap();
        let can: verlet_core::CapabilityId = "chassis.can".parse().unwrap();
        desk.active().can.select(1);

        let path = dir.path().join("own.mcap");
        let record = Some(Record::New(path.clone()));
        desk.active().can.start(session.clone(), record, None);
        sync_can(&mut desk, true);
        let jobs = service.recordings().unwrap();
        assert_eq!(jobs[0].observer.as_ref(), Some(&can));
        assert_eq!(jobs[0].state, RecordingState::Running);
        desk.toggle_can();
        sync_can(&mut desk, false);
        let job = service.recording(jobs[0].id).unwrap();
        assert_eq!(
            (job.state, job.stats.samples),
            (RecordingState::Complete, 32)
        );
        assert!(
            Playback::open(&path)
                .unwrap()
                .recording
                .observer()
                .is_some()
        );

        // An existing file is refused and stays as it was.
        let before = std::fs::read(&path).unwrap();
        let record = Some(Record::New(path.clone()));
        desk.active().can.start(session.clone(), record, None);
        let start = web_time::Instant::now();
        while desk.active().can.running() {
            desk.active().can.sync(true);
            assert!(start.elapsed() < Duration::from_secs(4));
        }
        assert!(desk.active().can.error.is_some());
        assert_eq!(std::fs::read(&path).unwrap(), before);

        // A later view shows the CAN recording on its page and not as signals.
        let path = dir.path().join("kept.mcap");
        let kept = service.start_can_recording(&path, &can).unwrap();
        desk.active().can.select(0);
        let sid = desk.active().work.id;
        let jobs = service.recordings().unwrap();
        assert!(!desk.adopt_recordings(sid, remote, jobs));
        assert!(desk.media.job.is_none());
        assert_eq!(desk.active().can.selected, 1);
        assert!(desk.active().can.recording());
        sync_can(&mut desk, true);

        // Another client can stop it. The page then stops too.
        service.stop_recording(kept.id).unwrap();
        sync_can(&mut desk, false);
        assert!(Playback::open(&path).is_ok());
    });
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_can_inspector() {
    use rxui::{TestUi, drawing::GraphicsContext};
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let size = [1180, 780];
    let mut ui = TestUi::new(&graphics, size, can_desk()).unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.parts().1.set_theme(crate::view::themes().dark).unwrap();
    ui.render().unwrap();
    assert!(ui.click("can-start").unwrap());
    let root = ui.entity().clone();
    ui.runtime()
        .update(|cx| root.update(cx, |desk, _| sync_can(desk, true)));
    crate::tests::frame(&mut ui, "can", size);
    assert!(ui.click("can-group").unwrap());
    crate::tests::frame(&mut ui, "can-by-id", size);
    assert!(ui.click("can-start").unwrap());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("demo.mcap");
    ui.runtime().update(|cx| {
        root.update(cx, |desk, _| {
            sync_can(desk, false);
            let t = desk.active();
            t.can.start(
                t.work.session.clone(),
                Some(Record::New(path.clone())),
                None,
            );
            sync_can(desk, true);
            desk.toggle_can();
            sync_can(desk, false);
            let mut playback = Playback::open(&path).unwrap();
            playback.seek(playback.end);
            desk.media.files.push(playback);
            desk.media.selected = Some(0);
        })
    });
    crate::tests::frame(&mut ui, "can-replay", size);
    assert!(ui.click("can-group").unwrap());
    assert!(ui.read(|d| d.media.files[0].can.grouped));
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_symbols_choose_one_chart_for_every_checked_field() {
    let mut desk = attached(currents(), Action::Plot(None), "destinations");
    until(&mut desk, |w| w.rows.iter().all(|r| r.live.total >= 2));
    desk.browse_symbols();
    let setup = desk.active().symbols.as_mut().unwrap();
    select(setup, "motors[0].flags");
    select(setup, "motors[1].flags");
    let mut ui = crate::tests::picker::open(desk, [760, 560]);
    let state = |ui: &mut rxui::TestUi<Desk>, key: &'static str| {
        let node = ui.semantics(key).unwrap().unwrap();
        (node.label.unwrap().to_owned(), node.disabled)
    };
    // Two unknown units need two scales, and the chart has one left.
    assert!(ui.click("symbols-plot-to").unwrap());
    let (label, disabled) = state(&mut ui, "plot-on-1");
    assert!(label.contains("Both axes in use: "), "{label}");
    assert!(disabled);
    assert_eq!(state(&mut ui, "plot-new"), ("New charts".into(), false));
    crate::tests::frame(&mut ui, "picker-symbols", [760, 560]);
    crate::tests::key(&mut ui, rxui::KeyboardKey::Escape);
    let root = ui.entity().clone();
    ui.runtime().update(|cx| {
        root.update(cx, |d, _| {
            let setup = d.active().symbols.as_mut().unwrap();
            for p in &mut setup.browser.picks {
                p.unit = "V".into();
            }
        })
    });
    ui.render().unwrap();
    assert!(ui.element("plot-destinations").unwrap().is_none());
    assert!(ui.click("symbols-plot-to").unwrap());
    let scale = state(&mut ui, "plot-on-1");
    assert_eq!(scale, ("Chart 1, Right scale".into(), false));
    assert!(ui.click("plot-on-1").unwrap());
    crate::tests::finish(&mut ui);
    ui.read(|d| {
        let w = &d.tabs[0].work;
        assert_eq!((w.rows.len(), w.charts.list().len()), (4, 1));
        assert_eq!(w.charts.list()[0].traces.len(), 4);
        let setup = d.tabs[0].symbols.as_ref().unwrap();
        assert!(setup.browser.picks.is_empty() && setup.error.is_none());
    });
}

#[test]
fn sdk_enum_labels_reach_the_probe_watch_and_desktop_slot() {
    let mut setup = setup();
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../verlet-firmware/tests/fixtures/variants.elf");
    setup.install(Arc::new(Image::indexed(path).unwrap()));
    let mut desk = attached(setup, Action::Connect, "enum");
    let work = &mut desk.tabs[0].work;
    let slot = work.slot_by_path("motor.mode").unwrap();
    let signal = work.nodes[slot].signal.as_ref().unwrap();
    let watch = work.session.local().watch(&signal.id, 10).unwrap();
    assert_eq!(watch.descriptor(), &signal.descriptor);
    assert_eq!(
        signal.descriptor.display_value(&Value::I8(-1)),
        "Reverse (-1)"
    );
    assert!(crate::states::is_state(&signal.descriptor));
    assert!(verlet_ui::chart::step(&signal.descriptor));
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_table_direct_ram_uses_checked_extension() {
    let mut s = setup();
    s.install(fixture());
    edit_table_ram(attached(s, Action::Connect, "table-ram"));
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_table_edits_the_ram_of_its_own_service_session() {
    crate::tests::service::with_service(|_, desktop| {
        let mut s = setup();
        s.install(fixture());
        s.service = true;
        s.probes[0] = "1234:5678:table-service".parse().unwrap();
        let req = s.request(Action::Connect).unwrap();
        let entries = req.signals();
        let attach = req
            .board
            .attach_with(desktop, entries.iter().collect(), false);
        let pending = wait(attach).unwrap();
        let mut desk =
            Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap();
        desk.accept_probe(pending, req).unwrap();
        edit_table_ram(desk);
    });
}

fn edit_table_ram(desk: Desk) {
    use crate::tests::{finish, key, panel};
    use rxui::{KeyboardKey, TestUi, TextInputEvent::Insert, drawing::GraphicsContext};
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut ui = TestUi::new(&graphics, [1000, 660], desk).unwrap();
    ui.runtime()
        .configure_tasks(
            Arc::new(rxui::ThreadPoolExecutor::new(1, 1).unwrap()),
            || {},
        )
        .unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    panel(&mut ui, crate::docking::Panel::Table);
    assert!(ui.click("table-add").unwrap());
    ui.text_input(Insert("GIMBAL.motors[1].current".into()))
        .unwrap();
    key(&mut ui, KeyboardKey::Enter);
    finish(&mut ui);
    ui.read(|d| assert_eq!(d.tabs[0].work.rows.len(), 1, "{:?}", d.tabs[0].sheet.error));
    assert!(ui.click("table-allow").unwrap());
    let i = ui.read(|d| d.tabs[0].work.rows[0].node);
    assert!(ui.click(format!("table-value-{i}")).unwrap());
    ui.text_input(Insert("1.75".into())).unwrap();
    key(&mut ui, KeyboardKey::Enter);
    finish(&mut ui);
    ui.read(|d| {
        let t = &d.tabs[0];
        assert_eq!(t.sheet.results[&i].message, "Verified");
        let id = &t.work.nodes[i].signal.as_ref().unwrap().id;
        let value = match &t.work.session {
            crate::Session::Local(s) => s.read_fresh(id).unwrap().value,
            crate::Session::Service(s) => s.handle.read(id).unwrap().reading().value.clone(),
        };
        assert_eq!(value, Value::F32(1.75));
    });
}

#[test]
fn table_completes_elf_members_and_checks_sdk_choices() {
    let mut desk = attached(currents(), Action::Watch, "table-completion");
    let tab = desk.active();
    tab.complete_table("GIMBAL.motors".into());
    assert!(matches!(tab.sheet.choices.first(),Some(table::Choice::Elf(n)) if n.branch));
    tab.complete_table("GIMBAL.motors[1].current".into());
    assert!(!tab.sheet.choices.is_empty());
    let mut s = setup();
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../verlet-firmware/tests/fixtures/swd.elf");
    s.install(Arc::new(Image::indexed(path).unwrap()));
    let mut desk = attached(s, Action::Connect, "table-sdk");
    let tab = desk.active();
    tab.complete_table("motor.gain".into());
    assert_eq!(tab.sheet.choices[0].name(), "motor.gain");
    for (row, invalid) in tab.parameters.rows.iter().zip(["2.1", "0"]) {
        let at = NodeRef::capability(row.spec.id.clone());
        let i = tab.work.ensure_signal(&at).unwrap();
        let spec = tab.destination(i).unwrap().unwrap();
        assert_eq!(spec.info.write_binding.as_deref(), Some("swd-parameter"));
        assert!(spec.table_input(None, invalid).is_err());
        assert_eq!(spec.table_input(None, "1"), Ok(Value::F32(1.)));
    }
}
