//! The native window and the process arguments.
use crate::*;
use rxui::{App, Entity, Rendering, SendError, WindowOptions};
use std::sync::OnceLock;
/// Runs the desktop with the process arguments until its window closes.
///
/// # Errors
/// Reports invalid arguments, a session that cannot be joined and a window
/// that cannot open.
pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let arg = args.next();
    #[cfg(all(windows, verlet_bundled_cli))]
    if arg.as_deref() == Some(std::ffi::OsStr::new("--bundled-cli-sha256")) {
        println!("{}", install::bundled_digest()?);
        return Ok(());
    }
    if arg.as_deref() == Some(std::ffi::OsStr::new("--daemon")) {
        return Ok(verlet_daemon::serve(
            &verlet_daemon::Endpoint::from_env(),
            Default::default(),
            &Default::default(),
        )?);
    }
    if arg
        .as_ref()
        .is_some_and(|arg| arg == "--version" || arg == "-V")
    {
        println!("verlet-desktop {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let (file, joined) = if arg.as_deref() == Some(std::ffi::OsStr::new("--session")) {
        let id = args
            .next()
            .and_then(|s| s.into_string().ok())
            .ok_or("Expected --session SESSION")?
            .parse()?;
        (None, Some(verlet_client::wait(Session::join(id))?))
    } else {
        (arg.map(std::path::PathBuf::from), None)
    };
    let runtime = Arc::new(Runtime::new());
    #[cfg(feature = "mock")]
    let smoke = std::env::var_os("VERLET_MOCK_LAYOUT");
    #[cfg(not(feature = "mock"))]
    let smoke = None::<std::ffi::OsString>;
    let prefs = if smoke.is_some() {
        preferences::Preferences::default()
    } else {
        preferences::Preferences::load()
    };

    let channel = Arc::new(OnceLock::<rxui::Sender<()>>::new());
    let tx = channel.clone();
    let pump = Pump::new(move || {
        tx.get()
            .is_none_or(|wake| !matches!(wake.send(()), Err(SendError::Closed(()))))
    })?;
    let mut desk = Desk::new(runtime.clone(), pump, None)?;
    desk.prefs = prefs;
    #[cfg(feature = "mock")]
    if let Some(path) = &smoke {
        let data = std::fs::read_to_string(path)?.parse::<toml::Table>()?;
        // Separate entities keep the test window out of the native event loop.
        let check = mock_desk(&runtime, &data)?;
        check_shell(check);
        install_mocks(&mut desk, &data)?;
    }
    let check = desk.prefs.guided;
    let resume = file.is_none() && joined.is_none();
    if let Some(joined) = joined {
        desk.accept_service(joined)?;
    }
    let pixels: &[u8; 64 * 64 * 4] = include_bytes!("../icons/verlet.rgba");
    let rendering = if std::env::var_os("VERLET_CPU").is_some() {
        Rendering::Cpu
    } else {
        Rendering::Gpu
    };
    let app = App::new("verlet-desktop")
        .icon(rxui::Image::from_rgba([64, 64], pixels.to_vec())?)
        .themes(view::themes())
        .theme_mode(
            desk.prefs
                .appearance
                .mode()
                .unwrap_or(rxui::ThemeMode::HighContrast),
        )
        .rendering(rendering);
    let result = app.run(move |cx| {
        let root = Entity::new(desk);
        root.update(|desk, cx| {
            let wake = cx.sender(|desk, (), cx| desk.woken(cx));
            let _ = channel.set(wake.clone());
            desk.inspect_wake = Some(desk.pump.worker_wake(move || {
                let _ = wake.send(());
            }));
            cx.on_close_request(|d, _, cx| {
                if matches!(d.prepare_close(), shell::CloseResponse::KeepOpen) {
                    cx.prevent_default();
                    cx.notify();
                }
            });
            #[cfg(any(target_os = "macos", windows))]
            cx.set_menus(desk.commands.menus());
            if smoke.is_some() {
                cx.after(std::time::Duration::from_secs(2), |desk, cx| {
                    assert_eq!(desk.tabs.len(), 2);
                    eprintln!("Rendered mock workbench, closing");
                    cx.quit();
                })
                .detach();
                return;
            }
            desk.schedule_layout_save(cx);
            if resume {
                desk.resume_last(cx);
                desk.greet();
            }
            if check {
                desk.startup_check(cx);
            }
            if let Some(path) = file {
                desk.open_path(path, cx);
            }
            if desk.pump.pending() {
                desk.woken(cx);
            }
        });
        cx.open_window(
            WindowOptions::new("Verlet")
                .size([1280., 820.])
                .min_size([960., 660.]),
            &root,
        );
    });
    runtime.shutdown()?;
    result?;
    Ok(())
}

#[cfg(feature = "mock")]
fn mock_desk(runtime: &Arc<Runtime>, data: &toml::Table) -> Result<Desk, String> {
    let mut desk = Desk::new(
        runtime.clone(),
        Pump::new(|| true).map_err(|e| e.to_string())?,
        None,
    )?;
    install_mocks(&mut desk, data)?;
    Ok(desk)
}

#[cfg(feature = "mock")]
fn install_mocks(desk: &mut Desk, data: &toml::Table) -> Result<(), String> {
    use crate::docking::{Mode, Panels};
    for _ in 0..2 {
        let mut tab = Tab::new(open_demo(&desk.runtime)?, &desk.pump)?;
        tab.work.charts.document.dock = Panels::load(Mode::Live, data);
        let mut saved = toml::Table::new();
        tab.work.charts.document.dock.save(&mut saved)?;
        let key = "verlet_live_dock_v1";
        if !data.contains_key(key) || saved.get(key) != data.get(key) {
            return Err("The mock layout did not round-trip".into());
        }
        desk.tabs.push(tab);
    }
    Ok(())
}

#[cfg(feature = "mock")]
fn check_shell(desk: Desk) {
    use rxui::{Find, Key, Role, TestUi};
    let mut ui = TestUi::new(desk, [1280., 820.]);
    assert!(ui.has((Role::Tab, "Analysis")));
    ui.click(Find::key("live-1"));
    assert_eq!(ui.read(|d| d.current), 1);
    ui.resize([1040., 740.]);
    ui.click(Find::key("live-0"));
    assert_eq!(ui.read(|d| d.current), 0);
    ui.key(Key::Char(',').with_command());
    assert!(ui.read(|d| d.dashboard.open));
    ui.key(Key::Escape);
    assert!(!ui.read(|d| d.dashboard.open));
    ui.click(Find::key("panels-menu"));
    ui.click(Find::key("panel-browser"));
    assert!(ui.has((Role::Tab, "Browser")));
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
    eprintln!("Mock layout, sessions, resize, shortcut and dialog passed");
}
