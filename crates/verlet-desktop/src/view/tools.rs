//! Local user actions, kept out of workspace files and shared desktop commands.
use super::{C, Desk, Ui, dialog_header, heading, line, mono, quiet, small, spacer};
use crate::shell;
use crate::{
    install::{self, Action, Plan, Scan},
    updates,
};
use rxui::{ButtonVariant, Context, Element, IntoElement, Overlay, Task, button, column, modal};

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

pub(super) fn actions(cx: Ui<'_, '_>) -> Element {
    line()
        .fill_width()
        .border_top(1.)
        .border_color(C::Border)
        .padding_y(5.)
        .child(small(format!("Verlet {}", updates::CURRENT)))
        .child(spacer())
        .children(command_button(cx).map(|b| b.key("command-line")))
        .child(
            crate::view::flush_end(quiet("Check for updates…"), crate::view::QUIET_INSET)
                .key("check-updates")
                .on_click(cx.listener(|app, _, cx| {
                    app.dashboard.tools.check(cx);
                })),
        )
}

pub(super) fn command_button(cx: Ui<'_, '_>) -> Option<Element> {
    let button = quiet("Command line…").on_click(cx.listener(|app, _, cx| {
        app.show_page(crate::workspace::Page::Settings);
        app.dashboard.tools.load_cli(cx, None);
    }));
    Some(button)
}

impl Tools {
    fn back(&mut self) {
        if self.confirm.take().is_none() {
            *self = Self::default();
        }
    }

    pub(super) fn check(&mut self, cx: &mut Context<'_, Desk>) {
        self.page = Some(Page::Checking);
        self.message = None;
        self.task = Some(cx.spawn_blocking(updates::check, |app, result, cx| {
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

    fn load_cli(&mut self, cx: &mut Context<'_, Desk>, change: Option<(Plan, Action)>) {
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
            move |app, result, _| {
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

    pub(super) fn dialog(&self, cx: Ui<'_, '_>) -> Option<Overlay> {
        let page = self.page.as_ref()?;
        let title = match page {
            Page::Updates(_) => "Updates",
            Page::Checking => "Checking GitHub releases…",
            Page::Working(label) => label,
            Page::Command(_) if matches!(self.confirm, Some(Action::Remove)) => "Remove command?",
            Page::Command(_) if self.confirm.is_some() => "Replace existing command?",
            Page::Command(_) => "Command line",
        };
        let busy = matches!(page, Page::Working(_));
        let mut body = column().fill_width().padding(14.).gap(12.).child(
            dialog_header().child(heading(title)).child(spacer()).child(
                crate::view::flush_end(
                    quiet(if self.confirm.is_some() {
                        "Cancel"
                    } else {
                        "Back"
                    }),
                    crate::view::QUIET_INSET,
                )
                .key("tools-back")
                .disabled(busy)
                .on_click(cx.listener(|app, _, _| app.dashboard.tools.back())),
            ),
        );
        body = match page {
            Page::Checking | Page::Working(_) => body,
            Page::Command(Err(e)) | Page::Updates(Err(e)) => {
                let updates = matches!(page, Page::Updates(_));
                body.child(small(e).color(C::Danger).selectable(true))
                    .child(line().child(spacer()).child(
                        button("Try again").key("tools-retry").on_click(cx.listener(
                            move |app, _, cx| {
                                if updates {
                                    app.dashboard.tools.check(cx)
                                } else {
                                    app.dashboard.tools.load_cli(cx, None)
                                }
                            },
                        )),
                    ))
            }
            Page::Updates(Ok(version)) => {
                let current = updates::CURRENT;
                let (status, label, url) = match version {
                    Some(v) => (
                        format!("Verlet {v} is available. You have {current}."),
                        "View release",
                        format!("{}/tag/v{v}", updates::RELEASES),
                    ),
                    None => (
                        format!("Verlet {current} is up to date."),
                        "All releases",
                        updates::RELEASES.to_owned(),
                    ),
                };
                body.child(heading(status))
                    .child(open_release(cx, label, url))
            }
            Page::Command(Ok(scan)) => self.command(cx, body, scan),
        };
        if let Some(message) = &self.message {
            body = body.child(small(message).selectable(true));
        }
        Some(
            modal(body)
                .key("desktop-tools")
                .width(540.)
                .accessibility_label(title)
                .on_dismiss(cx.listener(move |app, _, _| {
                    if !busy {
                        app.dashboard.tools.back()
                    }
                })),
        )
    }

    fn command(&self, cx: Ui<'_, '_>, mut body: Element, scan: &Scan) -> Element {
        let plan = match scan {
            Scan::Adjacent(path) => {
                let test = if cfg!(windows) {
                    r".\verlet.exe --version"
                } else {
                    "./verlet --version"
                };
                return body
                    .child(heading("CLI found beside the desktop app"))
                    .child(copy_row(cx, path.display().to_string(), "Copy path"))
                    .child(small(
                        "Open a terminal in that folder and check the version.",
                    ))
                    .child(copy_row(cx, test.into(), "Copy test command"))
                    .child(small(
                        "To run verlet from anywhere, add that folder to PATH.",
                    ));
            }
            Scan::Unbundled => {
                body = body.child(small("This build does not include the CLI."));
                if !updates::host().is_empty() {
                    let zip = format!("verlet-{}-{}.zip", updates::CURRENT, updates::host());
                    body = body
                        .child(small(
                            "For a matching release, extract the CLI from this ZIP.",
                        ))
                        .child(copy_row(cx, zip, "Copy filename"));
                }
                return body.child(open_release(
                    cx,
                    "Open downloads",
                    updates::RELEASES.to_owned(),
                ));
            }
            #[cfg(unix)]
            Scan::MoveApp => {
                return body.child(small(
                    "Move Verlet.app to /Applications or ~/Applications and reopen it to install the command.",
                ));
            }
            Scan::Conflict(path) => {
                return body
                    .child(heading("Another command already exists"))
                    .child(copy_row(cx, path.display().to_string(), "Copy path"))
                    .child(small("Move this item or change your PATH, then try again."));
            }
            Scan::Ready(plan) => plan,
        };
        let label = if plan.backup().is_some() {
            "Existing command"
        } else if plan.current() {
            "Installed"
        } else if !plan.present {
            "Not installed"
        } else if cfg!(windows) {
            "Different build"
        } else {
            "Link moved"
        };
        body = body
            .child(
                line()
                    .fill_width()
                    .child(heading("verlet"))
                    .child(small(updates::CURRENT))
                    .child(spacer())
                    .child(small(label).color(if plan.current() {
                        C::Success
                    } else {
                        C::TextMuted
                    })),
            )
            .child(path_row("Location", plan.destination()));
        if matches!(self.confirm, Some(Action::Remove)) {
            if plan.added_path() {
                body = body.child(small(
                    "Verlet will also remove its unchanged entry from your user PATH.",
                ));
            }
            return body
                .child(small("Your desktop app and workspaces stay in place."))
                .child(line().child(spacer()).child(apply_button(
                    cx,
                    plan,
                    Action::Remove,
                    "Remove command",
                )));
        }
        #[cfg(unix)]
        {
            body = body.child(path_row("Target", plan.helper()));
        }
        let remove = quiet("Remove command…")
            .key("cli-remove")
            .color(C::Danger)
            .on_click(cx.listener(|app, _, _| {
                app.dashboard.tools.confirm = Some(Action::Remove);
                app.dashboard.tools.message = None;
            }));
        if plan.current() {
            if !plan.on_path {
                #[cfg(unix)]
                {
                    body = body
                        .child(small(
                            "If your terminal cannot find verlet, run this first.",
                        ))
                        .child(copy_row(
                            cx,
                            r#"export PATH="$HOME/.local/bin:$PATH""#.into(),
                            "Copy",
                        ));
                }
                #[cfg(windows)]
                {
                    body = body.child(apply_button(
                        cx,
                        plan,
                        Action::Install { add_path: true },
                        "Add to user PATH",
                    ));
                }
            }
            return body
                .child(small(if cfg!(windows) {
                    "Check the version in a new terminal."
                } else {
                    "Check the version in your terminal."
                }))
                .child(copy_row(cx, "verlet --version".into(), "Copy test command"))
                .child(
                    line().fill_width().child(remove).child(spacer()).child(
                        button("Done")
                            .key("cli-done")
                            .on_click(cx.listener(|app, _, _| app.dashboard.tools.back())),
                    ),
                );
        }
        if let (Some(backup), Some(action @ Action::Replace { .. })) = (plan.backup(), self.confirm)
        {
            return body
                .child(path_row("Backup", backup))
                .child(small(
                    "Verlet will save the existing command here and install the bundled CLI.",
                ))
                .child(line().child(spacer()).child(apply_button(
                    cx,
                    plan,
                    action,
                    "Replace command",
                )));
        }
        #[cfg(windows)]
        if !plan.on_path {
            body = body.child(
                rxui::checkbox(self.add_path, "Add this folder to my user PATH")
                    .key("cli-path")
                    .on_change(cx.listener(|app, _, _| {
                        app.dashboard.tools.add_path = !app.dashboard.tools.add_path;
                    }))
                    .into_element(),
            );
        }
        #[cfg(unix)]
        {
            body = body.child(small(
                "Replacing Verlet.app at the same location also updates the command.",
            ));
        }
        let add_path = cfg!(windows) && self.add_path && !plan.on_path;
        if plan.backup().is_some() {
            return body
                .child(small(
                    "This command is not managed by Verlet. You can keep it or replace it.",
                ))
                .child(
                    line().child(spacer()).child(
                        button("Replace command…")
                            .key("cli-replace")
                            .on_click(cx.listener(move |app, _, _| {
                                app.dashboard.tools.confirm = Some(Action::Replace { add_path });
                                app.dashboard.tools.message = None;
                            })),
                    ),
                );
        }
        let action = Action::Install { add_path };
        let label = if !plan.present {
            "Install command"
        } else if cfg!(windows) {
            "Update command"
        } else {
            "Repair link"
        };
        let mut row = line().fill_width();
        if plan.managed() {
            row = row.child(remove);
        }
        body.child(
            row.child(spacer())
                .child(apply_button(cx, plan, action, label)),
        )
    }
}

fn path_row(label: &str, path: &std::path::Path) -> Element {
    line()
        .fill_width()
        .child(small(label).width(76.))
        .child(super::grow(
            mono(path.display().to_string()).selectable(true),
        ))
}

fn apply_button(cx: Ui<'_, '_>, plan: &Plan, action: Action, label: &str) -> Element {
    let plan = plan.clone();
    button(label.to_owned())
        .key("cli-confirm")
        .variant(
            if matches!(action, Action::Remove | Action::Replace { .. }) {
                ButtonVariant::Danger
            } else {
                ButtonVariant::Primary
            },
        )
        .on_click(cx.listener(move |app, _, cx| {
            app.dashboard
                .tools
                .load_cli(cx, Some((plan.clone(), action)))
        }))
}

fn copy_row(cx: Ui<'_, '_>, text: String, label: &str) -> Element {
    line()
        .fill_width()
        .child(super::grow(mono(text.clone()).selectable(true)))
        .child(
            quiet(label)
                .key(format!("copy-{label}"))
                .on_click(cx.listener(move |app, _, cx| {
                    app.dashboard.tools.message = Some(match cx.write_clipboard_text(&text) {
                        Ok(()) => "Copied.".into(),
                        Err(e) => e.to_string(),
                    });
                })),
        )
}

pub(super) fn open_release(cx: Ui<'_, '_>, label: &str, url: String) -> Element {
    line()
        .child(spacer())
        .child(
            button(label.to_owned())
                .key("open-releases")
                .on_click(cx.listener(move |app, _, cx| {
                    match shell::open_url(cx, url.clone(), |app, result, _| {
                        app.dashboard.tools.task = None;
                        app.dashboard.tools.message = result.err().map(|e| e.to_string());
                    }) {
                        Ok(task) => app.dashboard.tools.task = Some(task),
                        Err(e) => app.dashboard.tools.message = Some(e.to_string()),
                    }
                })),
        )
}

#[cfg(all(test, unix))]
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
