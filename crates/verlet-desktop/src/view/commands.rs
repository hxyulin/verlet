use super::{Desk, Panel, Panels};
use crate::{hardware::ConnectionPage, shell, workspace::Page};
use rxui::{Command, Cx, Key};
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Home,
    Open,
    Connect,
    Save,
    Close,
    Settings,
    Updates,
    Guide,
    Docs,
    Reset,
    Show(Panel),
    Find,
}
use Action::*;
pub(crate) struct Commands(pub(super) Vec<(Action, Command)>);
impl Commands {
    pub(crate) fn new() -> Self {
        let mut entries = vec![];
        for (action, name, key) in [
            (Home, "Home", None),
            (Open, "Open file…", Some('o')),
            (Connect, "Connect…", None),
            (Save, "Save workspace…", Some('s')),
            (Close, "Close tab", Some('w')),
            (Settings, "Settings…", Some(',')),
            (Updates, "Check for updates…", None),
            (Guide, "Welcome to Verlet", None),
            (Docs, "Documentation", None),
            (Reset, "Reset panels", None),
            (Find, "Find", Some('f')),
        ] {
            let mut c = Command::new(name);
            if let Some(k) = key {
                c = c.with_shortcut(Key::Char(k).with_command());
            }
            entries.push((action, c));
        }
        entries.extend(Panel::EACH.map(|p| (Show(p), Command::new(p.title()))));
        Self(entries)
    }
    pub(super) fn get(&self, a: Action) -> &Command {
        &self.0.iter().find(|(id, _)| *id == a).unwrap().1
    }
    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn menus(&self) -> rxui::MenuBar {
        use rxui::{Menu, MenuBar, MenuItem};
        let menu = |name, items: &[Action]| {
            items.iter().fold(Menu::new(name), |menu, a| {
                menu.item(MenuItem::command(self.get(*a)))
            })
        };
        let file = menu("File", &[Home, Open, Connect])
            .separator()
            .item(MenuItem::command(self.get(Save)))
            .item(MenuItem::command(self.get(Close)));
        let edit = Menu::edit()
            .separator()
            .item(MenuItem::command(self.get(Find)));
        let view = menu(
            "View",
            &[
                Show(Panel::Browser),
                Show(Panel::Analysis),
                Show(Panel::Watches),
                Show(Panel::Table),
                Show(Panel::Tuning),
                Show(Panel::Console),
                Show(Panel::Can),
            ],
        )
        .separator()
        .item(MenuItem::command(self.get(Reset)));
        let help = menu("Help", &[Guide, Docs]);
        let bar = MenuBar::new();
        #[cfg(target_os = "macos")]
        let bar = bar
            .app_item(MenuItem::command(self.get(Updates)))
            .app_item(MenuItem::command(self.get(Settings)));
        #[cfg(windows)]
        let edit = edit.separator().item(MenuItem::command(self.get(Settings)));
        #[cfg(windows)]
        let help = help.separator().item(MenuItem::command(self.get(Updates)));
        bar.menu(file).menu(edit).menu(view).menu(help)
    }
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

    pub(super) fn enabled(&self, action: Action) -> bool {
        if self.control_dialog_open() || self.menu.is_some() {
            return false;
        }
        let tab = self.intro.is_none() && !self.on_home();
        match action {
            Home => self.intro.is_some() || tab,
            Connect => self.can_connect(),
            Save => tab,
            Close => tab && self.can_close_tab(),
            Reset => tab && self.board().is_some(),
            Show(p) => {
                tab && self
                    .board()
                    .is_some_and(|b| b.charts().document.dock.available(p))
            }
            Find => tab && self.bench().is_none() && self.media.selected.is_none(),
            Updates => cfg!(feature = "native"),
            _ => true,
        }
    }
    pub(super) fn execute(&mut self, action: Action, cx: &mut Cx<'_, Self>) {
        if !self.enabled(action) {
            return;
        }
        match action {
            Home => self.show_home(),
            Open => self.pick_file(cx),
            Connect => self.open_connect(ConnectionPage::Swd, cx),
            Save => {
                let app = self;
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
            }
            Close => self.close_tab(),
            Settings => self.show_page(Page::Settings),
            Updates => {
                self.show_page(Page::Settings);
                self.dashboard.tools.check(cx);
            }
            Guide => self.open_welcome(cx),
            Docs => {
                if let Err(e) = shell::open_url(
                    cx,
                    "https://hxyulin.github.io/verlet/docs/guide.html".into(),
                    |app, result, cx| {
                        if let Err(e) = result {
                            app.error = Some(e.to_string());
                            cx.notify();
                        }
                    },
                )
                .map(|task| task.detach())
                {
                    self.error = Some(e.to_string());
                }
            }
            Reset => self.change_panels(Panels::reset),
            Show(p) => self.change_panels(|dock| dock.show(p)),
            Find => {
                self.change_panels(|dock| dock.show(Panel::Browser));
                cx.focus(&self.search_focus);
            }
        }
        cx.notify();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        preferences::Kind,
        tests::{finish, frame},
    };
    use rxui::TestUi;
    use std::{path::Path, sync::Arc};
    #[derive(Debug, PartialEq)]
    enum CommandStatus {
        Disabled,
        Handled,
    }
    fn dispatch(
        ui: &mut TestUi<Desk, impl rxui::render::text::TextEngine>,
        action: Action,
    ) -> CommandStatus {
        let command = ui.read(|d| d.commands.get(action).clone());
        let ran = ui.window().run_command(&command);
        ui.settle();
        if ran {
            CommandStatus::Handled
        } else {
            CommandStatus::Disabled
        }
    }
    #[test]
    fn welcome_and_the_guide_limit_the_commands() {
        let mut desk = crate::tests::demo_desk();
        desk.prefs.guided = true;
        let view = desk.selected_view_id().unwrap();
        let mut ui = TestUi::new(desk, [960., 660.]);
        macro_rules! check {
            ($status:ident: $(  $command:expr),*) => {
                $(assert_eq!(
                    dispatch(&mut ui,$command),
                    CommandStatus::$status,
                    stringify!($command)
                );)*
            };
        }
        check!(Handled: Guide);
        // Welcome covers the tab, so nothing may act on it. Home stays in reach.
        check!(Disabled: Save, Close, Reset, Show(Panel::Browser), Show(Panel::Watches));
        ui.click(rxui::Find::key("start-guide"));
        check!(Disabled: Home, Open, Connect, Save, Close, Settings, Updates, Guide, Docs, Reset, Show(Panel::Browser), Show(Panel::Analysis), Show(Panel::Watches), Show(Panel::Table), Show(Panel::Tuning), Show(Panel::Console), Show(Panel::Can));

        ui.update(|d, cx| {
            cx.notify();
            let share = "f09179fd-3d9d-44fb-86aa-957f89e30c7a".parse().unwrap();
            let command = verlet_inspect::Command::Select {};
            let refused = d.control(view, share, command).unwrap_err();
            assert_eq!(refused.code, verlet_inspect::Code::Busy);
            assert!(d.drop_target().is_none());
        });
        ui.click(rxui::Find::key("end-guide"));
        check!(Handled: Guide, Home);
        assert!(ui.read(|d| d.intro.is_none() && d.on_home() && d.tabs[0].connected));
    }

    #[test]
    #[ignore = "requires a GPU adapter and system fonts"]
    fn native_home_settings_and_scoped_menu_actions() {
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
        let mut ui = crate::tests::rendered(desk, size.map(|n| n as f32));

        ui.window().set_theme(crate::view::themes().dark().clone());
        ui.settle();
        frame(&mut ui, "home", size);
        ui.click(rxui::Find::key("open-welcome"));

        ui.update(|d, cx| {
            cx.notify();
            d.prefs.recent.clear();
            d.prefs.record(&example, Kind::Recording);
            d.prefs
                .record(&missing.path().join("chassis.verlet.toml"), Kind::Workspace);
        });
        ui.click(rxui::Find::key("intro-command"));
        finish(&mut ui);
        assert!(ui.has(rxui::Find::key("desktop-tools")));
        ui.click(rxui::Find::key("tools-back"));
        ui.click(rxui::Find::key("cancel-workspace"));
        assert_eq!(dispatch(&mut ui, Save), CommandStatus::Disabled);
        assert_eq!(dispatch(&mut ui, Close), CommandStatus::Disabled);
        crate::tests::key(&mut ui, Key::Escape);
        assert!(ui.read(|d| d.intro.is_none()));
        ui.click(rxui::Find::key("recent-0"));
        assert!(ui.read(|d| d.error.is_some()));
        ui.click(rxui::Find::key("remove-recent-0"));
        ui.click(rxui::Find::key("recent-0"));
        finish(&mut ui);
        assert!(ui.read(|d| !d.on_home() && d.prefs.guided && d.media.selected == Some(0)));
        assert_eq!(dispatch(&mut ui, Home), CommandStatus::Handled);
        ui.click(rxui::Find::key("file-0"));
        assert_eq!(dispatch(&mut ui, Close), CommandStatus::Handled);
        assert!(ui.read(|d| d.on_home()));
        assert_eq!(dispatch(&mut ui, Guide), CommandStatus::Handled);
        ui.click(rxui::Find::key("intro-skip"));
        ui.update(|d, cx| {
            cx.notify();
            d.prefs.recent.clear();
            d.prefs
                .record(&sample.join("Gimbal step response.mcap"), Kind::Recording);
            d.prefs
                .record(&sample.join("Chassis.verlet.toml"), Kind::Workspace);
        });
        frame(&mut ui, "returning", size);
        ui.key(Key::Char(',').with_command());
        frame(&mut ui, "settings", size);
        ui.click(rxui::Find::key("remember-files"));
        assert!(ui.read(|d| d.prefs.recent.is_empty()));
        ui.update(|d, cx| {
            cx.notify();
            d.prefs.checked(Some(&semver::Version::new(1, 2, 3)))
        });
        assert!(ui.has(rxui::Find::key("open-releases")));
        if crate::updates::Package::current().is_some() {
            // Test preferences have no backing path, so no network job can start.
            ui.click(rxui::Find::key("update-Auto download"));
            assert_eq!(
                ui.read(|d| d.prefs.policy()),
                crate::preferences::Policy::AutoDownload
            );
            ui.update(|app, cx| {
                cx.notify();
                app.download =
                    crate::updates::Download::Failed("The release signature is invalid.".into());
            });
            frame(&mut ui, "download-error", size);
            assert!(ui.has(rxui::Find::key("retry-update")));
            ui.update(|app, cx| {
                cx.notify();
                app.download = crate::updates::Download::Ready("Verlet.dmg".into());
            });
            frame(&mut ui, "download-ready", size);
            assert!(ui.has(rxui::Find::key("reveal-update")));
        }
        ui.click(rxui::Find::key("update-Off"));
        assert!(!ui.has(rxui::Find::key("reveal-update")));
        assert!(!ui.has(rxui::Find::key("open-releases")));
        ui.click(rxui::Find::key("manual-rtt"));
        assert!(
            ui.read(|d| d.prefs.manual_rtt && d.prefs.policy() == crate::preferences::Policy::Off)
        );
        crate::tests::key(&mut ui, Key::Escape);
        assert!(!ui.has(rxui::Find::key("dashboard")));
        ui.click(rxui::Find::key("welcome-demo"));
        finish(&mut ui);
        assert_eq!(
            dispatch(&mut ui, Show(Panel::Browser)),
            CommandStatus::Handled
        );
        assert_eq!(dispatch(&mut ui, Home), CommandStatus::Handled);
        assert_eq!(
            dispatch(&mut ui, Show(Panel::Browser)),
            CommandStatus::Disabled
        );
        assert!(ui.read(|d| d.tabs.len() == 1 && d.tabs[0].connected));
        ui.click(rxui::Find::key("live-0"));
        assert_eq!(dispatch(&mut ui, Settings), CommandStatus::Handled);
        ui.click(rxui::Find::key("cancel-workspace"));
        assert_eq!(dispatch(&mut ui, Close), CommandStatus::Handled);
        assert!(ui.read(|d| d.on_home()));
    }
}
