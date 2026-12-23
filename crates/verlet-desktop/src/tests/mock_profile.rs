//! Mock profiles from the demo menu.
use super::*;
use verlet_core::tree::NodeRef;

fn example(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/examples/mock")
        .join(name)
}

fn window(graphics: &GraphicsContext, desk: Desk, size: [u32; 2]) -> TestUi<Desk> {
    let mut ui = TestUi::new(graphics, size, desk).unwrap();
    ui.runtime()
        .configure_tasks(
            Arc::new(rxui::ThreadPoolExecutor::new(1, 1).unwrap()),
            || {},
        )
        .unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.parts().1.set_theme(crate::view::themes().dark).unwrap();
    ui
}

fn open(ui: &mut TestUi<Desk>, name: &str) {
    let desk = ui.entity().clone();
    ui.runtime()
        .update(|cx| desk.update(cx, |app, cx| app.open_profile(example(name), cx)));
    finish(ui);
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_profiles_open_beside_the_demo_and_show_their_peripherals() {
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let size = [1180, 780];
    let mut ui = window(&graphics, demo_desk(), size);
    ui.render().unwrap();
    assert!(ui.click("open-menu").unwrap());
    frame(&mut ui, "profile-menu", size);
    assert!(ui.element("new-profile").unwrap().is_some());

    open(&mut ui, "h723.toml");
    frame(&mut ui, "profile-h723", size);
    ui.read(|d| {
        assert_eq!(d.error, None);
        assert_eq!((d.tabs.len(), d.current), (2, 1));
        let work = &d.tabs[1].work;
        assert!(work.rows.is_empty());
        let peripherals = work.peripherals.as_ref().unwrap();
        assert_eq!(peripherals.chip(), "STM32H723VG");
        let stm32 = work.session.stm32().unwrap();
        assert_eq!(stm32.instance("USART1").unwrap().metrics.len(), 3);
        assert!(stm32.problems().is_empty());
    });

    // A second profile has no chip, so it has no Peripherals branch.
    open(&mut ui, "rig.toml");
    frame(&mut ui, "profile-rig", size);
    ui.read(|d| {
        assert_eq!((d.tabs.len(), d.current), (3, 2));
        assert!(d.tabs[2].work.peripherals.is_none());
    });

    // A refused profile leaves the tabs alone and names the file.
    open(&mut ui, "../tracking.verlet.toml");
    ui.read(|d| {
        assert_eq!(d.tabs.len(), 3);
        let error = d.error.as_deref().unwrap();
        assert!(error.contains("tracking.verlet.toml"), "{error}");
        assert!(error.contains("invalid mock profile"), "{error}");
        assert!(d.opening.is_none());
    });
}

#[test]
fn a_profile_plots_and_writes_like_the_demo() {
    let runtime = Arc::new(Runtime::new());
    let pump = Pump::new(|| true).unwrap();
    let mut desk = Desk::new(runtime.clone(), pump, None).unwrap();
    let work = crate::mock_profile::attach(&runtime, &example("h723.toml")).unwrap();
    desk.add_tab(Tab::from_workspace(work));
    let speed = NodeRef::capability("motor.speed".parse().unwrap());
    desk.active().show(&speed);
    let index = desk.active().selected.unwrap();
    desk.watch(index, true);
    assert_eq!(desk.active().error, None);
    until(&mut desk, |w| {
        w.rows[0].live.events.iter().any(|e| {
            matches!(e, WatchEvent::Sample(s) if matches!(s.value, Value::F32(v) if v.abs() > 90.))
        })
    });
    let session = &desk.active().work.session;
    let kp = "motor.kp".parse().unwrap();
    let write = session
        .local()
        .write_checked(&kp, &Value::F32(1.5), Value::F32(2.));
    write.unwrap();
    assert_eq!(session.local().read(&kp).unwrap().value, Value::F32(2.));
}
