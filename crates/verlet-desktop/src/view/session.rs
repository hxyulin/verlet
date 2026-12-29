use super::commands::Action::*;
use super::*;
use crate::hardware::ConnectionPage;
use verlet_ui::style::{line, quiet};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Menu {
    /// Starts or opens something.
    Open,
    /// Acts on the attached board.
    Board,
    Panels,
    /// The rows that the Browser lists.
    Filter,
    /// Workspace, sharing and settings, in a narrow window.
    More,
}
/// What a session does now, in one or two words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Live,
    Frozen,
    /// Nobody asked for the end of this session.
    LinkLost,
    Disconnected,
}

impl State {
    fn title(self) -> &'static str {
        match self {
            Self::Live => "Live",
            Self::Frozen => "Frozen",
            Self::LinkLost => "Link lost",
            Self::Disconnected => "Disconnected",
        }
    }
}

impl Tab {
    pub(crate) fn state(&self) -> State {
        match (self.connected, self.stopped, self.work.frozen) {
            (true, _, false) => State::Live,
            (true, _, true) => State::Frozen,
            (false, true, _) => State::Disconnected,
            (false, false, _) => State::LinkLost,
        }
    }
}

impl Desk {
    pub(super) fn toggle_menu(&mut self, menu: Menu) {
        self.menu = (self.menu != Some(menu)).then_some(menu);
    }

    pub(super) fn open_connect(&mut self, page: ConnectionPage, cx: &mut Cx<'_, Self>) {
        if crate::shell::opens_ports() {
            self.setup = Some(crate::hardware::Setup::for_connection(
                ConnectionPage::Serial,
            ));
            return;
        }
        let bench = self.intro.is_none() && !self.on_home() && self.bench().is_some();
        if bench && page == ConnectionPage::Swd {
            self.choose_bench_probe(cx);
            return;
        }
        self.setup = Some(crate::hardware::Setup::for_connection(page));
        match page {
            ConnectionPage::Join => self.list_sessions(cx),
            _ => self.scan_probes(cx),
        }
    }

    pub(super) fn can_connect(&self) -> bool {
        self.opening.is_none()
            && (self.intro.is_some()
                || self.on_home()
                || self
                    .bench()
                    .is_none_or(|b| b.count() > 0 && b.editing.is_none()))
    }

    pub(super) fn chrome(&self, ui: &mut Ui<'_, Self>) {
        line(ui).fill_width().show(|ui| {
            for a in [Home, Open, Connect] {
                let command = self.commands.get(a);
                quiet(ui, command.name()).command(command);
            }
            #[cfg(feature = "mock")]
            ui.button("Demo")
                .disabled(self.opening.is_some() || self.control_dialog_open())
                .on_click(|d, cx| {
                    d.open(false, cx);
                    cx.notify();
                });
            for a in [Settings, Close] {
                let command = self.commands.get(a);
                quiet(ui, command.name()).command(command);
            }
            if self.board().is_some() && !self.on_home() {
                ui.button("Panels").key("panels-menu").on_click(|d, cx| {
                    d.toggle_menu(Menu::Panels);
                    cx.notify();
                });
            }
        });
        if self.menu == Some(Menu::Panels) {
            line(ui).show(|ui| {
                for p in Panel::EACH {
                    if self
                        .board()
                        .is_some_and(|b| b.charts().document.dock.available(p))
                    {
                        ui.button(p.title())
                            .key(format!("panel-{}", p.key()))
                            .on_click(move |d, cx| {
                                d.menu = None;
                                d.change_panels(|dock| dock.toggle(p));
                                cx.notify();
                            });
                    }
                }
                ui.button("Reset panels")
                    .key("reset-panels")
                    .on_click(|d, cx| {
                        d.menu = None;
                        d.change_panels(Panels::reset);
                        cx.notify();
                    });
            });
        }
        line(ui).key("session-tabs").fill_width().show(|ui| {
            let tab_name = |tab: &'_ Tab| -> String {
                let work = &tab.work;
                let target = work.session.target().id.as_str();
                work.charts.document.name().unwrap_or(target).to_owned()
            };

            for (i, tab) in self.tabs.iter().enumerate() {
                let name = tab_name(tab);
                let title = if self.tabs.iter().filter(|t| tab_name(t) == name).count() > 1 {
                    format!("{name}   ·   {}", tab.work.id)
                } else {
                    name
                };
                let id = tab.work.charts.document.view_id;
                ui.button(title)
                    .key(format!("live-{i}"))
                    .on_click(move |d, cx| d.switch_view(id, cx));
                if !self.on_home()
                    && self.media.selected.is_none()
                    && self.bench().is_none()
                    && self.current == i
                {
                    ui.label(tab.state().title());
                }
            }
            for (i, b) in self.dashboard.benches.iter().enumerate() {
                let id = b.view_id;
                ui.button(format!("{} · Offline", b.loaded.file.name))
                    .key(format!("bench-{i}"))
                    .on_click(move |d, cx| d.switch_view(id, cx));
            }
            for (i, p) in self.media.files.iter().enumerate() {
                let id = p.charts.document.view_id;
                ui.button(p.charts.document.name().unwrap_or(&p.name).to_owned())
                    .key(format!("file-{i}"))
                    .on_click(move |d, cx| d.switch_view(id, cx));
            }
        });
        if let Some(msg) = self
            .error
            .as_ref()
            .or_else(|| self.tabs.get(self.current)?.error.as_ref())
        {
            line(ui).show(|ui| {
                ui.label(msg.clone());
                ui.button("Dismiss").on_click(|d, cx| {
                    d.dismiss_error();
                    cx.notify();
                });
            });
        }
    }
    fn switch_view(&mut self, id: verlet_inspect::snapshot::ViewId, cx: &mut Cx<'_, Self>) {
        if self.control_dialog_open() {
            return;
        }
        self.menu = None;
        if let Err(e) = self.select_view(id) {
            self.error = Some(e.to_string());
        }
        cx.notify();
    }
}
