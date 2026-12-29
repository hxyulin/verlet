//! The menu bar resolves actions against the current tab and modal state.
use super::{Desk, Element, Panel, Panels, Ui};
use crate::shell;
use crate::{hardware::ConnectionPage, workspace::Page};
use rxui::{Command, Shortcut};

struct Home;
impl Command for Home {}
struct Open;
impl Command for Open {}
struct Connect;
impl Command for Connect {}
struct Save;
impl Command for Save {}
struct CloseTab;
impl Command for CloseTab {}
struct Settings;
impl Command for Settings {}
struct Updates;
impl Command for Updates {}
struct Guide;
impl Command for Guide {}
struct Docs;
impl Command for Docs {}
struct Reset;
impl Command for Reset {}
struct ShowBrowser;
impl Command for ShowBrowser {}
struct ShowAnalysis;
impl Command for ShowAnalysis {}
struct ShowWatches;
impl Command for ShowWatches {}
struct ShowTable;
impl Command for ShowTable {}
struct ShowTuning;
impl Command for ShowTuning {}
struct ShowConsole;
impl Command for ShowConsole {}
struct ShowCan;
impl Command for ShowCan {}

pub(crate) fn keymap() -> rxui::Keymap {
    rxui::Keymap::new()
        .bind::<Open>(open_shortcut())
        .bind::<Save>(Shortcut::primary("s"))
        .bind::<CloseTab>(Shortcut::primary("w"))
        .bind::<Settings>(Shortcut::primary(","))
}

pub(super) fn open_shortcut() -> Shortcut {
    Shortcut::primary("o")
}

#[cfg(any(target_os = "macos", windows))]
pub(crate) fn native_menu() -> rxui::MenuBar {
    #[cfg(target_os = "macos")]
    use rxui::NativeMenuRole;
    use rxui::{Menu, MenuBar, standard_commands::*};
    let bar = MenuBar::new();
    #[cfg(target_os = "macos")]
    let bar = bar.application_menu(
        Menu::new("Verlet")
            .role(NativeMenuRole::About)
            .command::<Updates>("Check for updates…")
            .separator()
            .command::<Settings>("Settings…")
            .separator()
            .role(NativeMenuRole::Services)
            .separator()
            .role(NativeMenuRole::Hide)
            .role(NativeMenuRole::HideOthers)
            .role(NativeMenuRole::ShowAll)
            .separator()
            .command::<Quit>("Quit Verlet"),
    );
    let file = Menu::new("File")
        .command::<Home>("Home")
        .command::<Open>("Open file…")
        .command::<Connect>("Connect…")
        .separator()
        .command::<Save>("Save workspace…")
        .command::<CloseTab>("Close tab");
    let edit = Menu::new("Edit")
        .command::<Undo>("Undo")
        .command::<Redo>("Redo")
        .separator()
        .command::<Cut>("Cut")
        .command::<Copy>("Copy")
        .command::<Paste>("Paste")
        .command::<SelectAll>("Select all");
    #[cfg(windows)]
    let edit = edit.separator().command::<Settings>("Settings…");
    let view = Menu::new("View")
        .command::<ShowBrowser>("Browser")
        .command::<ShowAnalysis>("Analysis")
        .command::<ShowWatches>("Watches")
        .command::<ShowTable>("Table")
        .command::<ShowTuning>("Tuning")
        .command::<ShowConsole>("Console")
        .command::<ShowCan>("CAN")
        .separator()
        .command::<Reset>("Reset panels");
    let help = Menu::new("Help")
        .command::<Guide>("Welcome to Verlet")
        .command::<Docs>("Documentation");
    #[cfg(windows)]
    let help = help.separator().command::<Updates>("Check for updates…");
    bar.menu(file).menu(edit).menu(view).menu(help)
}

impl Desk {
    pub(super) fn show_home(&mut self) {
        self.remember_layout();
        self.forget_resume();
        self.menu = None;
        if self.intro.take().is_some() {
            self.prefs.skip();
        }
        self.home = true;
        self.error = None;
    }

    pub(super) fn can_close_tab(&self) -> bool {
        if self.on_home() {
            return false;
        }
        if self.bench().is_some() || self.media.selected.is_some() {
            return true;
        }
        let sid = self.tabs[self.current].work.id;
        self.media.job.as_ref().is_none_or(|job| job.session != sid)
            || self.tabs.iter().filter(|t| t.work.id == sid).count() > 1
    }

    pub(super) fn close_tab(&mut self) {
        if !self.can_close_tab() {
            return;
        }
        self.remember_layout();
        self.forget_resume();
        if let Some(i) = self.dashboard.offline.take() {
            self.dashboard.benches.remove(i);
            self.dashboard.offline = self
                .dashboard
                .benches
                .len()
                .checked_sub(1)
                .map(|last| i.min(last));
        } else if let Some(i) = self.media.selected.take() {
            self.media.files.remove(i);
            self.media.selected = self
                .media
                .files
                .len()
                .checked_sub(1)
                .map(|last| i.min(last));
            self.refresh();
        } else {
            self.close();
        }
        if self.on_home() {
            self.media.selected = self.media.files.len().checked_sub(1);
            if self.media.selected.is_none() {
                self.dashboard.offline = self.dashboard.benches.len().checked_sub(1);
            }
        }
    }

    pub(super) fn bind_commands(&self, cx: Ui<'_, '_>, root: Element) -> Element {
        let ready = !self.control_dialog_open() && self.menu.is_none();
        let tab = ready && self.intro.is_none() && !self.on_home();
        let board = self.board();
        let root = root
            .on_command(
                cx.command(Home, |app, _, _| app.show_home())
                    .label("Home")
                    .enabled(ready && (self.intro.is_some() || !self.on_home())),
            )
            .on_command(
                cx.command(Open, |app, _, cx| app.pick_file(cx))
                    .label("Open file…")
                    .enabled(ready),
            )
            .on_command(
                cx.command(Connect, |app, _, cx| {
                    app.open_connect(ConnectionPage::Swd, cx)
                })
                .label("Connect…")
                .enabled(ready && self.can_connect()),
            )
            .on_command(
                cx.command(Save, |app, _, cx| {
                    app.show_page(Page::Workspace);
                    let path = app
                        .bench()
                        .and_then(|b| b.loaded.destination())
                        .or_else(|| {
                            app.board()?
                                .charts()
                                .document
                                .loaded
                                .as_ref()
                                .and_then(|l| l.destination())
                        });
                    if let Some(path) = path {
                        app.save_dashboard(path, cx);
                    } else {
                        app.save_dashboard_as(cx);
                    }
                })
                .label("Save workspace…")
                .enabled(tab),
            )
            .on_command(
                cx.command(CloseTab, |app, _, _| app.close_tab())
                    .label("Close tab")
                    .enabled(tab && self.can_close_tab()),
            )
            .on_command(
                cx.command(Settings, |app, _, _| app.show_page(Page::Settings))
                    .label("Settings…")
                    .enabled(ready),
            )
            .on_command(
                cx.command(Updates, |app, _, cx| {
                    app.show_page(Page::Settings);
                    app.dashboard.tools.check(cx);
                })
                .label("Check for updates…")
                .enabled(ready && cfg!(feature = "native")),
            )
            .on_command(
                cx.command(Guide, |app, _, cx| app.open_welcome(cx))
                    .label("Welcome to Verlet")
                    .enabled(ready),
            )
            .on_command(
                cx.command(Docs, |app, _, cx| {
                    match shell::open_url(
                        cx,
                        "https://hxyulin.github.io/verlet/docs/guide.html".into(),
                        |app, result, _| {
                            if let Err(e) = result {
                                app.error = Some(e.to_string());
                            }
                        },
                    ) {
                        Ok(task) => task.detach(),
                        Err(e) => app.error = Some(e.to_string()),
                    }
                })
                .label("Documentation")
                .enabled(ready),
            )
            .on_command(
                cx.command(Reset, |app, _, _| app.change_panels(Panels::reset))
                    .label("Reset panels")
                    .enabled(tab && board.is_some()),
            );
        fn panel(
            root: Element,
            cx: Ui<'_, '_>,
            available: Option<&Panels>,
            command: impl Command,
            panel: Panel,
        ) -> Element {
            root.on_command(
                cx.command(command, move |app, _, _| {
                    app.change_panels(|dock| dock.show(panel))
                })
                .label(panel.title())
                .enabled(available.is_some_and(|dock| dock.available(panel))),
            )
        }
        let dock = board.filter(|_| tab).map(|b| &b.charts().document.dock);
        let root = panel(root, cx, dock, ShowBrowser, Panel::Browser);
        let root = panel(root, cx, dock, ShowAnalysis, Panel::Analysis);
        let root = panel(root, cx, dock, ShowWatches, Panel::Watches);
        let root = panel(root, cx, dock, ShowTable, Panel::Table);
        let root = panel(root, cx, dock, ShowTuning, Panel::Tuning);
        let root = panel(root, cx, dock, ShowConsole, Panel::Console);
        panel(root, cx, dock, ShowCan, Panel::Can)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        preferences::Kind,
        tests::{finish, frame},
    };
    use rxui::{CommandStatus, TestUi, drawing::GraphicsContext};
    use std::{path::Path, sync::Arc};

    fn dispatch<C: Command, M: rxui::TextMeasure>(ui: &mut TestUi<Desk, M>) -> CommandStatus {
        ui.prepare().unwrap();
        let (runtime, view, _) = ui.parts();
        view.dispatch_command::<C>(runtime).unwrap()
    }

    #[test]
    fn welcome_and_the_guide_limit_the_commands() {
        let mut desk = crate::tests::demo_desk();
        desk.prefs.guided = true;
        let view = desk.selected_view_id().unwrap();
        let mut ui = TestUi::with_measure([960, 660], desk, rxui::FixedMeasure).unwrap();
        macro_rules! check {
            ($status:ident: $($command:ident)*) => {
                $(assert_eq!(
                    dispatch::<$command, _>(&mut ui),
                    CommandStatus::$status,
                    stringify!($command)
                );)*
            };
        }
        check!(Handled: Guide);
        // Welcome covers the tab, so nothing may act on it. Home stays in reach.
        check!(Disabled: Save CloseTab Reset ShowBrowser ShowWatches);
        assert!(ui.click("start-guide").unwrap());
        check!(
            Disabled: Home Open Connect Save CloseTab Settings Updates Guide Docs Reset ShowBrowser
                ShowAnalysis ShowWatches ShowTable ShowTuning ShowConsole ShowCan
        );
        let root = ui.entity().clone();
        ui.runtime().update(|cx| {
            root.update(cx, |d, _| {
                let share = "f09179fd-3d9d-44fb-86aa-957f89e30c7a".parse().unwrap();
                let command = verlet_inspect::Command::Select {};
                let refused = d.control(view, share, command).unwrap_err();
                assert_eq!(refused.code, verlet_inspect::Code::Busy);
                assert!(d.drop_target().is_none());
            })
        });
        assert!(ui.click("end-guide").unwrap());
        check!(Handled: Guide Home);
        assert!(ui.read(|d| d.intro.is_none() && d.on_home() && d.tabs[0].connected));
    }

    #[test]
    #[ignore = "requires a GPU adapter and system fonts"]
    fn native_home_settings_and_scoped_menu_actions() {
        let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
        let mut desk = Desk::new(
            Arc::new(crate::Runtime::new()),
            crate::Pump::new(|| true).unwrap(),
            None,
        )
        .unwrap();
        let example =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/examples/pi-gain-step.mcap");
        let sample = Path::new("/Projects/Tunnel Infantry");
        desk.prefs
            .record(&sample.join("Gimbal step response.mcap"), Kind::Recording);
        desk.prefs
            .record(&sample.join("Chassis.verlet.toml"), Kind::Workspace);
        let missing = tempfile::tempdir().unwrap();

        let size = [960, 660];
        let mut ui = TestUi::new(&graphics, size, desk).unwrap();
        ui.runtime().update(|cx| cx.set_keymap(keymap()));
        ui.runtime()
            .configure_tasks(
                Arc::new(rxui::ThreadPoolExecutor::new(1, 1).unwrap()),
                || {},
            )
            .unwrap();
        ui.painter_mut().fonts_mut().load_system_fonts();
        ui.parts().1.set_theme(crate::view::themes().dark).unwrap();
        frame(&mut ui, "home", size);
        assert!(ui.click("open-welcome").unwrap());
        let root = ui.entity().clone();
        ui.runtime().update(|cx| {
            root.update(cx, |d, _| {
                d.prefs.recent.clear();
                d.prefs.record(&example, Kind::Recording);
                d.prefs
                    .record(&missing.path().join("chassis.verlet.toml"), Kind::Workspace);
            })
        });
        assert!(ui.click("intro-command").unwrap());
        finish(&mut ui);
        assert!(ui.element("desktop-tools").unwrap().is_some());
        assert!(ui.click("tools-back").unwrap());
        assert!(ui.click("cancel-workspace").unwrap());
        assert_eq!(dispatch::<Save, _>(&mut ui), CommandStatus::Disabled);
        assert_eq!(dispatch::<CloseTab, _>(&mut ui), CommandStatus::Disabled);
        crate::tests::key(&mut ui, rxui::KeyboardKey::Escape);
        assert!(ui.read(|d| d.intro.is_none()));
        assert!(ui.click("recent-0").unwrap());
        assert!(ui.read(|d| d.error.is_some()));
        assert!(ui.click("remove-recent-0").unwrap());
        assert!(ui.click("recent-0").unwrap());
        finish(&mut ui);
        assert!(ui.read(|d| !d.on_home() && d.prefs.guided && d.media.selected == Some(0)));
        assert_eq!(dispatch::<Home, _>(&mut ui), CommandStatus::Handled);
        assert!(ui.click("file-0").unwrap());
        assert_eq!(dispatch::<CloseTab, _>(&mut ui), CommandStatus::Handled);
        assert!(ui.read(|d| d.on_home()));
        assert_eq!(dispatch::<Guide, _>(&mut ui), CommandStatus::Handled);
        assert!(ui.click("intro-skip").unwrap());
        ui.runtime().update(|cx| {
            root.update(cx, |d, _| {
                d.prefs.recent.clear();
                d.prefs
                    .record(&sample.join("Gimbal step response.mcap"), Kind::Recording);
                d.prefs
                    .record(&sample.join("Chassis.verlet.toml"), Kind::Workspace);
            })
        });
        frame(&mut ui, "returning", size);
        ui.key(rxui::KeyEvent {
            key: rxui::KeyboardKey::Character(",".into()),
            physical_key: Default::default(),
            pressed: true,
            repeat: false,
            modifiers: Shortcut::primary(",").chords()[0].modifiers,
        })
        .unwrap();
        frame(&mut ui, "settings", size);
        assert!(ui.click("remember-files").unwrap());
        assert!(ui.read(|d| d.prefs.recent.is_empty()));
        ui.runtime().update(|cx| {
            root.update(cx, |d, _| {
                d.prefs.checked(Some(&semver::Version::new(1, 2, 3)))
            })
        });
        assert!(ui.element("open-releases").unwrap().is_some());
        if crate::updates::Package::current().is_some() {
            // Test preferences have no backing path, so no network job can start.
            assert!(ui.click("update-Auto download").unwrap());
            assert_eq!(
                ui.read(|d| d.prefs.policy()),
                crate::preferences::Policy::AutoDownload
            );
            ui.runtime().update(|cx| {
                root.update(cx, |app, _| {
                    app.download = crate::updates::Download::Failed(
                        "The release signature is invalid.".into(),
                    );
                })
            });
            frame(&mut ui, "download-error", size);
            assert!(ui.element("retry-update").unwrap().is_some());
            ui.runtime().update(|cx| {
                root.update(cx, |app, _| {
                    app.download = crate::updates::Download::Ready("Verlet.dmg".into());
                })
            });
            frame(&mut ui, "download-ready", size);
            assert!(ui.element("reveal-update").unwrap().is_some());
        }
        assert!(ui.click("update-Off").unwrap());
        assert!(ui.element("reveal-update").unwrap().is_none());
        assert!(ui.element("open-releases").unwrap().is_none());
        assert!(ui.click("manual-rtt").unwrap());
        assert!(
            ui.read(|d| d.prefs.manual_rtt && d.prefs.policy() == crate::preferences::Policy::Off)
        );
        crate::tests::key(&mut ui, rxui::KeyboardKey::Escape);
        assert!(ui.element("dashboard").unwrap().is_none());
        assert!(ui.click("welcome-demo").unwrap());
        finish(&mut ui);
        assert_eq!(dispatch::<ShowBrowser, _>(&mut ui), CommandStatus::Handled);
        assert_eq!(dispatch::<Home, _>(&mut ui), CommandStatus::Handled);
        assert_eq!(dispatch::<ShowBrowser, _>(&mut ui), CommandStatus::Disabled);
        assert!(ui.read(|d| d.tabs.len() == 1 && d.tabs[0].connected));
        assert!(ui.click("live-0").unwrap());
        assert_eq!(dispatch::<Settings, _>(&mut ui), CommandStatus::Handled);
        assert!(ui.click("cancel-workspace").unwrap());
        assert_eq!(dispatch::<CloseTab, _>(&mut ui), CommandStatus::Handled);
        assert!(ui.read(|d| d.on_home()));
    }
}
