//! The native window and the process arguments.
use crate::*;
use rxui::{Application, ApplicationError, Entity, WindowOptions};
use std::{cell::RefCell, rc::Rc};

fn window_options() -> WindowOptions {
    let pixels: &[u8; 64 * 64 * 4] = include_bytes!("../icons/verlet.rgba");
    let icon = rxui::Image::from_rgba8(64, 64, &pixels[..]).expect("valid Verlet window icon");
    WindowOptions::new()
        .icon(icon)
        .title("Verlet")
        .size(1280., 820.)
        .min_size(960., 660.)
}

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
        (None, Some(Session::join(id)?))
    } else {
        (arg.map(std::path::PathBuf::from), None)
    };
    let runtime = Arc::new(Runtime::new());
    let prefs = preferences::Preferences::load();
    let app = Application::new()
        // Match the desktop entry on Wayland and the WM_CLASS on X11.
        .app_id("verlet-desktop")
        .themes(view::themes());
    let app = match prefs.appearance.mode() {
        Some(mode) => app.theme_mode(mode),
        None => app.theme(rxui::Theme::high_contrast()),
    };
    #[cfg(any(target_os = "macos", windows))]
    let app = app.menu_bar(view::native_menu());
    let model = Rc::new(RefCell::new(None::<Entity<Desk>>));
    let target = model.clone();
    let closing = model.clone();
    let quitting = model.clone();
    let drops = model.clone();
    let app = app
        .file_drop(move |_, event, cx| {
            if let Some(root) = drops.borrow().as_ref() {
                root.update(cx, |desk, cx| desk.file_drop(event, cx));
            }
        })
        .close_requested(move |_, cx| {
            closing
                .borrow()
                .as_ref()
                .map_or(rxui::CloseResponse::Close, |root| {
                    root.update(cx, |desk, _| desk.prepare_close())
                })
        })
        .quit_requested(move |cx| {
            quitting
                .borrow()
                .as_ref()
                .map_or(rxui::CloseResponse::Close, |root| {
                    root.update(cx, |desk, _| desk.prepare_close())
                })
        })
        .woken(move |cx| {
            if let Some(entity) = target.borrow().as_ref() {
                entity.update(cx, |desk, cx| {
                    if desk.pump.pending() {
                        desk.refresh();
                    }
                    desk.follow_links(cx);
                    desk.inspect_requests();
                    desk.sync_parameters();
                    desk.sync_tasks();
                    desk.sync_console();
                    for tab in &mut desk.tabs {
                        tab.can.sync(tab.connected);
                    }
                    #[cfg(any(feature = "mock", test))]
                    desk.refresh_guide(cx);
                });
            }
        })
        .run(|cx| {
            cx.set_keymap(view::keymap());
            let wake = cx.wake_handle()?;
            let pump = Pump::new(move || wake.wake().is_ok())
                .map_err(|e| ApplicationError::Native(Box::new(e)))?;
            let mut desk = Desk::new(runtime.clone(), pump, None)
                .map_err(|e| ApplicationError::Native(e.into()))?;
            desk.prefs = prefs;
            let check = desk.prefs.guided;
            let resume = file.is_none() && joined.is_none();
            if let Some(joined) = joined {
                desk.accept_service(joined)
                    .map_err(|e| ApplicationError::Native(e.into()))?;
            }
            let inspect_wake = cx.wake_handle()?;
            desk.inspect_wake = Some(Arc::new(move || {
                let _ = inspect_wake.wake();
            }));
            let root = cx.new(|_| desk);
            root.update(cx, |desk, cx| {
                desk.schedule_layout_save(cx);
                if resume {
                    desk.resume_last(cx);
                    desk.greet();
                }
            });
            if check {
                root.update(cx, |app, cx| app.startup_check(cx));
            }
            if let Some(path) = file {
                root.update(cx, |app, cx| app.open_path(path, cx));
            }
            *model.borrow_mut() = Some(root.clone());
            cx.open_window(window_options(), root)?;
            Ok(())
        });
    drop(model);
    runtime.shutdown()?;
    app?;
    Ok(())
}
