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
    pub(super) fn is_open(&self) -> bool {
        self.page.is_some()
    }
    pub(super) fn back(&mut self) {
        if matches!(self.page, Some(Page::Working(_))) {
            return;
        }
        if self.confirm.take().is_none() {
            *self = Self::default();
        }
    }

    pub(super) fn check(&mut self, cx: &mut Cx<'_, Desk>) {
        if self.task.is_some() {
            return;
        }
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
        if self.task.is_some() {
            return;
        }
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
use rxui::{Ui, theme as C};
use verlet_ui::style::{heading, line, mono, quiet, small};

pub(super) fn command_button(ui: &mut Ui<'_, Desk>) {
    command(ui, "intro-command");
}
fn command(ui: &mut Ui<'_, Desk>, key: &'static str) {
    quiet(ui, "Command line…").key(key).on_click(|d, cx| {
        d.show_page(crate::workspace::Page::Settings);
        d.dashboard.tools.load_cli(cx, None);
        cx.notify();
    });
}
impl Desk {
    pub(crate) fn page_tools(&self, ui: &mut Ui<'_, Self>) {
        let tools = &self.dashboard.tools;
        let Some(page) = &tools.page else {
            line(ui)
                .fill_width()
                .border_top(1.)
                .border_color(C::BORDER)
                .padding_y(5.)
                .show(|ui| {
                    small(ui, format!("Verlet {}", updates::CURRENT));
                    ui.spacer();
                    command(ui, "command-line");
                    quiet(ui, "Check for updates…")
                        .margin_right(-13.)
                        .key("check-updates")
                        .on_click(|d, cx| {
                            d.dashboard.tools.check(cx);
                            cx.notify();
                        });
                });
            return;
        };
        let title = match page {
            Page::Updates(_) => "Updates",
            Page::Checking => "Checking GitHub releases…",
            Page::Working(label) => label,
            Page::Command(_) if matches!(tools.confirm, Some(Action::Remove)) => "Remove command?",
            Page::Command(_) if tools.confirm.is_some() => "Replace existing command?",
            Page::Command(_) => "Command line",
        };
        let busy = matches!(page, Page::Working(_));
        super::hardware::dialog_panel(ui)
            .gap(12.)
            .width(540.)
            .key("desktop-tools")
            .accessibility_label(title)
            .show(|ui| {
                line(ui)
                    .fill_width()
                    .height(36.)
                    .border_bottom(1.)
                    .border_color(C::BORDER)
                    .show(|ui| {
                        heading(ui, title);
                        ui.spacer();
                        quiet(
                            ui,
                            if tools.confirm.is_some() {
                                "Cancel"
                            } else {
                                "Back"
                            },
                        )
                        .margin_right(-13.)
                        .key("tools-back")
                        .disabled(busy)
                        .on_click(back);
                    });
                match page {
                    Page::Checking | Page::Working(_) => {}
                    Page::Command(Err(e)) | Page::Updates(Err(e)) => {
                        let updates = matches!(page, Page::Updates(_));
                        small(ui, e.clone()).color(C::DANGER).selectable().wrap();
                        line(ui).fill_width().show(|ui| {
                            ui.spacer();
                            ui.button("Try again")
                                .key("tools-retry")
                                .on_click(move |d, cx| {
                                    if updates {
                                        d.dashboard.tools.check(cx);
                                    } else {
                                        d.dashboard.tools.load_cli(cx, None);
                                    }
                                    cx.notify();
                                });
                        });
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
                        heading(ui, status);
                        open_release(ui, label, url);
                    }
                    Page::Command(Ok(scan)) => tools.command(ui, scan),
                }
                if let Some(message) = &tools.message {
                    small(ui, message.clone()).selectable().wrap();
                }
            });
    }
}
fn back(d: &mut Desk, cx: &mut Cx<'_, Desk>) {
    d.dashboard.tools.back();
    cx.notify();
}
impl Tools {
    fn command(&self, ui: &mut Ui<'_, Desk>, scan: &Scan) {
        let plan = match scan {
            Scan::Adjacent(path) => {
                let test = if cfg!(windows) {
                    r".\verlet.exe --version"
                } else {
                    "./verlet --version"
                };
                heading(ui, "CLI found beside the desktop app");
                copy_row(ui, path.display().to_string(), "Copy path");
                small(ui, "Open a terminal in that folder and check the version.").wrap();
                copy_row(ui, test.into(), "Copy test command");
                small(ui, "To run verlet from anywhere, add that folder to PATH.").wrap();
                return;
            }
            Scan::Unbundled => {
                small(ui, "This build does not include the CLI.").wrap();
                if !updates::host().is_empty() {
                    let zip = format!("verlet-{}-{}.zip", updates::CURRENT, updates::host());
                    small(ui, "For a matching release, extract the CLI from this ZIP.").wrap();
                    copy_row(ui, zip, "Copy filename");
                }
                return open_release(ui, "Open downloads", updates::RELEASES.to_owned());
            }
            #[cfg(unix)]
            Scan::MoveApp => {
                small(
                    ui,
                    "Move Verlet.app to /Applications or ~/Applications and reopen it to install the command.",
                ).wrap();
                return;
            }
            Scan::Conflict(path) => {
                heading(ui, "Another command already exists");
                copy_row(ui, path.display().to_string(), "Copy path");
                small(ui, "Move this item or change your PATH, then try again.").wrap();
                return;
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
        line(ui).fill_width().show(|ui| {
            heading(ui, "verlet");
            small(ui, updates::CURRENT);
            ui.spacer();
            small(ui, label).color(if plan.current() {
                C::SUCCESS
            } else {
                C::TEXT_MUTED
            });
        });
        path_row(ui, "Location", plan.destination());
        if matches!(self.confirm, Some(Action::Remove)) {
            if plan.added_path() {
                small(
                    ui,
                    "Verlet will also remove its unchanged entry from your user PATH.",
                )
                .wrap();
            }
            small(ui, "Your desktop app and workspaces stay in place.").wrap();
            line(ui).fill_width().show(|ui| {
                ui.spacer();
                apply_button(ui, plan, Action::Remove, "Remove command");
            });
            return;
        }
        #[cfg(unix)]
        path_row(ui, "Target", plan.helper());
        let remove = |ui: &mut Ui<'_, Desk>| {
            quiet(ui, "Remove command…")
                .key("cli-remove")
                .color(C::DANGER)
                .on_click(|d, cx| {
                    d.dashboard.tools.confirm = Some(Action::Remove);
                    d.dashboard.tools.message = None;
                    cx.notify();
                });
        };
        if plan.current() {
            if !plan.on_path {
                #[cfg(unix)]
                {
                    small(ui, "If your terminal cannot find verlet, run this first.").wrap();
                    copy_row(ui, r#"export PATH="$HOME/.local/bin:$PATH""#.into(), "Copy");
                }
                #[cfg(windows)]
                apply_button(
                    ui,
                    plan,
                    Action::Install { add_path: true },
                    "Add to user PATH",
                );
            }
            small(
                ui,
                if cfg!(windows) {
                    "Check the version in a new terminal."
                } else {
                    "Check the version in your terminal."
                },
            )
            .wrap();
            copy_row(ui, "verlet --version".into(), "Copy test command");
            line(ui).fill_width().show(|ui| {
                remove(ui);
                ui.spacer();
                ui.button("Done").key("cli-done").on_click(back);
            });
            return;
        }
        if let (Some(backup), Some(action @ Action::Replace { .. })) = (plan.backup(), self.confirm)
        {
            path_row(ui, "Backup", backup);
            small(
                ui,
                "Verlet will save the existing command here and install the bundled CLI.",
            )
            .wrap();
            line(ui).fill_width().show(|ui| {
                ui.spacer();
                apply_button(ui, plan, action, "Replace command");
            });
            return;
        }
        #[cfg(windows)]
        if !plan.on_path {
            let add = rxui::controls::checkbox(
                rxui::Value::new(self.add_path),
                "Add this folder to my user PATH",
            )
            .on_propose(ui, |d, v, cx| {
                d.dashboard.tools.add_path = v;
                cx.notify();
            });
            ui.add(add).key("cli-path");
        }
        #[cfg(unix)]
        small(
            ui,
            "Replacing Verlet.app at the same location also updates the command.",
        )
        .wrap();
        let add_path = cfg!(windows) && self.add_path && !plan.on_path;
        if plan.backup().is_some() {
            small(
                ui,
                "This command is not managed by Verlet. You can keep it or replace it.",
            )
            .wrap();
            line(ui).fill_width().show(|ui| {
                ui.spacer();
                ui.button("Replace command…")
                    .key("cli-replace")
                    .on_click(move |d, cx| {
                        d.dashboard.tools.confirm = Some(Action::Replace { add_path });
                        d.dashboard.tools.message = None;
                        cx.notify();
                    });
            });
            return;
        }
        let label = if !plan.present {
            "Install command"
        } else if cfg!(windows) {
            "Update command"
        } else {
            "Repair link"
        };
        line(ui).fill_width().show(|ui| {
            if plan.managed() {
                remove(ui);
            }
            ui.spacer();
            apply_button(ui, plan, Action::Install { add_path }, label);
        });
    }
}
fn path_row(ui: &mut Ui<'_, Desk>, label: &'static str, path: &std::path::Path) {
    line(ui).fill_width().show(|ui| {
        small(ui, label).width(76.);
        mono(ui, path.display().to_string())
            .wrap()
            .selectable()
            .fill_width();
    });
}
fn apply_button(ui: &mut Ui<'_, Desk>, plan: &Plan, action: Action, label: &'static str) {
    let plan = plan.clone();
    let button = ui.button(label).key("cli-confirm");
    let button = if matches!(action, Action::Remove | Action::Replace { .. }) {
        button.danger()
    } else {
        button
    };
    button.on_click(move |d, cx| {
        let t = &mut d.dashboard.tools;
        if !matches!(&t.page,Some(Page::Command(Ok(Scan::Ready(p)))) if *p==plan) {
            return;
        }
        let valid = match (action, t.confirm) {
            (Action::Remove, Some(Action::Remove)) | (Action::Install { .. }, None) => true,
            (Action::Replace { add_path: a }, Some(Action::Replace { add_path: b })) => a == b,
            _ => false,
        };
        if valid {
            t.load_cli(cx, Some((plan.clone(), action)));
            cx.notify();
        }
    });
}
fn copy_row(ui: &mut Ui<'_, Desk>, text: String, label: &'static str) {
    line(ui).fill_width().show(|ui| {
        mono(ui, text.clone()).wrap().selectable().fill_width();
        quiet(ui, label)
            .key(format!("copy-{label}"))
            .on_click(move |d, cx| {
                d.dashboard.tools.message = Some(
                    if cx.write_clipboard(&text) {
                        "Copy requested"
                    } else {
                        "Copy failed"
                    }
                    .into(),
                );
                cx.notify();
            });
    });
}
pub(super) fn open_release(ui: &mut Ui<'_, Desk>, label: &str, url: String) {
    line(ui).fill_width().show(|ui| {
        ui.spacer();
        ui.button(label.to_owned())
            .key("open-releases")
            .on_click(move |d, cx| {
                match shell::open_url(cx, url.clone(), |d, result, _| {
                    d.dashboard.tools.task = None;
                    d.dashboard.tools.message = result.err().map(|e| e.to_string());
                }) {
                    Ok(task) => d.dashboard.tools.task = Some(task),
                    Err(e) => d.dashboard.tools.message = Some(e.to_string()),
                }
                cx.notify();
            });
    });
}
#[cfg(all(test, unix))]
#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_command_line_dialog() {
    let temp = tempfile::tempdir().unwrap();
    let plan = install::test_plan(temp.path());
    let dest = plan.destination().to_owned();
    let mut ui = crate::tests::rendered(crate::tests::demo_desk(), [960, 660].map(|n| n as f32));

    use crate::tests::finish;
    crate::tests::open_more(&mut ui, "settings");
    assert!(ui.has(rxui::Find::key("check-updates")));
    ui.click(rxui::Find::key("command-line"));
    finish(&mut ui);
    assert!(ui.has(rxui::Find::key("open-releases")) || ui.has(rxui::Find::key("copy-Copy path")));
    ui.update(|app, cx| {
        cx.notify();
        app.dashboard.tools.page = Some(Page::Command(Ok(Scan::Adjacent(
            temp.path().join("Tools with spaces/verlet"),
        ))));
    });
    assert!(ui.has(rxui::Find::key("copy-Copy path")));
    assert!(ui.has(rxui::Find::key("copy-Copy test command")));
    for key in ["cli-confirm", "cli-remove", "open-releases"] {
        assert!(!ui.has(rxui::Find::key(key)), "{key}");
    }
    ui.update(|app, cx| {
        cx.notify();
        app.dashboard.tools.page = Some(Page::Command(Ok(Scan::Ready(plan))));
    });
    ui.click(rxui::Find::key("cli-confirm"));
    finish(&mut ui);
    assert!(dest.is_symlink());
    ui.click(rxui::Find::key("cli-remove"));
    ui.click(rxui::Find::key("tools-back"));
    assert!(dest.is_symlink());
    ui.click(rxui::Find::key("cli-remove"));
    ui.click(rxui::Find::key("cli-confirm"));
    finish(&mut ui);
    assert!(!dest.is_symlink());
    std::fs::write(&dest, "old CLI").unwrap();
    let replacement = install::test_plan(temp.path());
    let backup = replacement.backup().unwrap().to_owned();
    ui.update(|app, cx| {
        cx.notify();
        app.dashboard.tools.page = Some(Page::Command(Ok(Scan::Ready(replacement))));
    });
    assert!(!ui.has(rxui::Find::key("cli-confirm")));
    assert!(!ui.has(rxui::Find::key("cli-remove")));
    ui.click(rxui::Find::key("cli-replace"));
    ui.click(rxui::Find::key("tools-back"));
    assert_eq!(std::fs::read(&dest).unwrap(), b"old CLI");
    assert!(!backup.exists());
    ui.click(rxui::Find::key("cli-replace"));
    ui.click(rxui::Find::key("cli-confirm"));
    finish(&mut ui);
    assert!(dest.is_symlink());
    assert_eq!(std::fs::read(backup).unwrap(), b"old CLI");
    ui.click(rxui::Find::key("tools-back"));
    assert!(ui.read(|d| d.inspection.is_none()));
    ui.update(|app, cx| {
        cx.notify();
        app.dashboard.tools.page = Some(Page::Updates(Ok(Some(semver::Version::new(1, 2, 3)))));
    });
    assert!(ui.has(rxui::Find::key("open-releases")));
    ui.click(rxui::Find::key("tools-back"));
    ui.click(rxui::Find::key("cancel-workspace"));
}
