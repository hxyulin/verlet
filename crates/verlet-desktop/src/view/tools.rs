use super::Desk;
use crate::shell;
use crate::{
    install::{self, Action, Plan, Scan},
    updates,
};
use rxui::{Cx, Task};

#[derive(Default)]
pub(crate) struct Tools {
    page: Option<Page>,
    task: Option<Task>,
    pub(super) message: Option<String>,
    confirm: Option<Action>,
    add_path: bool,
}

enum Page {
    Command(Result<Scan, String>),
    Updates(Result<Option<semver::Version>, String>),
    Checking,
    Working(&'static str),
}

impl Tools {
    fn back(&mut self) {
        if self.confirm.take().is_none() {
            *self = Self::default();
        }
    }

    pub(super) fn check(&mut self, cx: &mut Cx<'_, Desk>) {
        self.page = Some(Page::Checking);
        self.message = None;
        self.task = Some(cx.spawn_blocking(updates::check, |app, result, cx| {
            cx.notify();
            app.dashboard.tools.task = None;
            let result = result.map_err(|e| e.to_string()).flatten();
            if let Ok(v) = &result {
                app.update_check = None;
                app.checked_release(v.as_ref(), cx);
                if v.is_some() && app.prefs.policy() == crate::preferences::Policy::AutoDownload {
                    // Reveal the progress and cancellation controls in Settings.
                    app.dashboard.tools.page = None;
                    return;
                }
            }
            app.dashboard.tools.page = Some(Page::Updates(result));
        }));
    }

    fn load_cli(&mut self, cx: &mut Cx<'_, Desk>, change: Option<(Plan, Action)>) {
        self.confirm = None;
        self.message = None;
        let (label, success) = match &change {
            None => ("Looking for the command…", None),
            Some((_, Action::Remove)) => ("Removing command…", Some("Command removed.".into())),
            Some((plan, Action::Replace { .. })) => (
                "Replacing command…",
                plan.backup()
                    .map(|path| format!("Previous command saved at {}", path.display())),
            ),
            Some(_) => ("Installing command…", Some("Command installed.".into())),
        };
        self.page = Some(Page::Working(label));
        self.task = Some(cx.spawn_blocking(
            move || match change {
                Some((plan, action)) => plan.apply(action),
                None => install::scan(),
            },
            move |app, result, cx| {
                cx.notify();
                let tools = &mut app.dashboard.tools;
                tools.task = None;
                let scan = result
                    .map_err(|e| e.to_string())
                    .and_then(|s| s.map_err(|e| e.to_string()));
                if scan.is_ok() {
                    tools.message = success;
                }
                tools.add_path = true;
                tools.page = Some(Page::Command(scan));
            },
        ));
    }
}
#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_command_line_dialog() {
    use rxui::{TestUi, drawing::GraphicsContext};
    use std::sync::Arc;
    use web_time::{Duration, Instant};

    let temp = tempfile::tempdir().unwrap();
    let plan = install::test_plan(temp.path());
    let dest = plan.destination().to_owned();
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut ui = TestUi::new(&graphics, [960, 660], crate::tests::demo_desk()).unwrap();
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
    crate::tests::open_more(&mut ui, "settings");
    assert!(ui.element("check-updates").unwrap().is_some());
    assert!(ui.click("command-line").unwrap());
    finish(&mut ui);
    assert!(
        ui.element("open-releases").unwrap().is_some()
            || ui.element("copy-Copy path").unwrap().is_some()
    );
    ui.runtime().update(|cx| {
        root.update(cx, |app, _| {
            app.dashboard.tools.page = Some(Page::Command(Ok(Scan::Adjacent(
                temp.path().join("Tools with spaces/verlet"),
            ))));
        })
    });
    assert!(ui.element("copy-Copy path").unwrap().is_some());
    assert!(ui.element("copy-Copy test command").unwrap().is_some());
    for key in ["cli-confirm", "cli-remove", "open-releases"] {
        assert!(ui.element(key).unwrap().is_none(), "{key}");
    }
    ui.runtime().update(|cx| {
        root.update(cx, |app, _| {
            app.dashboard.tools.page = Some(Page::Command(Ok(Scan::Ready(plan))));
        })
    });
    assert!(ui.click("cli-confirm").unwrap());
    finish(&mut ui);
    assert!(dest.is_symlink());
    assert!(ui.click("cli-remove").unwrap());
    assert!(ui.click("tools-back").unwrap());
    assert!(dest.is_symlink());
    assert!(ui.click("cli-remove").unwrap());
    assert!(ui.click("cli-confirm").unwrap());
    finish(&mut ui);
    assert!(!dest.is_symlink());
    std::fs::write(&dest, "old CLI").unwrap();
    let replacement = install::test_plan(temp.path());
    let backup = replacement.backup().unwrap().to_owned();
    ui.runtime().update(|cx| {
        root.update(cx, |app, _| {
            app.dashboard.tools.page = Some(Page::Command(Ok(Scan::Ready(replacement))));
        })
    });
    assert!(ui.element("cli-confirm").unwrap().is_none());
    assert!(ui.element("cli-remove").unwrap().is_none());
    assert!(ui.click("cli-replace").unwrap());
    assert!(ui.click("tools-back").unwrap());
    assert_eq!(std::fs::read(&dest).unwrap(), b"old CLI");
    assert!(!backup.exists());
    assert!(ui.click("cli-replace").unwrap());
    assert!(ui.click("cli-confirm").unwrap());
    finish(&mut ui);
    assert!(dest.is_symlink());
    assert_eq!(std::fs::read(backup).unwrap(), b"old CLI");
    assert!(ui.click("tools-back").unwrap());
    assert!(ui.read(|d| d.inspection.is_none()));
    ui.runtime().update(|cx| {
        root.update(cx, |app, _| {
            app.dashboard.tools.page = Some(Page::Updates(Ok(Some(semver::Version::new(1, 2, 3)))));
        })
    });
    assert!(ui.element("open-releases").unwrap().is_some());
    assert!(ui.click("tools-back").unwrap());
    assert!(ui.click("cancel-workspace").unwrap());
}

// RXUI03-STUB C page_tools
impl crate::Desk {
    pub(crate) fn page_tools(&self, ui: &mut rxui::Ui<'_, Self>) {
        ui.label("Tools · unavailable during migration");
    }
}
