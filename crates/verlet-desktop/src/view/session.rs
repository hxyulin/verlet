//! The bar above the dock and its menus. It holds the open files, the app and
//! what acts on the session in front. A second row takes what does not fit.
use super::*;
use crate::{
    actions::{Entry, Tone},
    hardware::{ConnectionPage, tools::Tool},
    media::Playback,
    workspace::{Active, Page},
};
use rxui::{Align, Color, Icon, Live, Role, theme as C};
use verlet_ui::style::{compact_button, count, dot, heading, line, mono, quiet, small, toggle};
#[derive(Hash, Clone, Copy, Debug, PartialEq, Eq)]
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
#[derive(Hash, Clone, Copy, Debug, PartialEq, Eq)]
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
impl State {
    fn color(self) -> Color {
        match self {
            Self::Live => C::SUCCESS,
            Self::Frozen => C::FOCUS,
            Self::LinkLost => C::DANGER,
            Self::Disconnected => C::TEXT_MUTED,
        }
    }
}
/// Height of the bar.
const BAR: f32 = 40.;
/// From this width Workspace, Share and Settings have buttons of their own.
/// It has to exceed the least window width, which is 960.
const ROOMY: f32 = 1024.;
/// An error with less room than this gets a row of its own.
const NOTICE: f32 = 320.;

/// Estimated width of a small caption. It only decides where a part goes.
fn width_of(text: &str) -> f32 {
    text.chars().count() as f32 * 6.8
}

/// A short list for a tooltip.
fn listed<'a>(title: &str, paths: impl Iterator<Item = &'a str>) -> String {
    const SHOWN: usize = 8;
    let paths: Vec<_> = paths.collect();
    let mut text = format!("{title} {}", paths.len());
    for path in paths.iter().take(SHOWN) {
        text.push_str("\n· ");
        text.push_str(path);
    }
    if paths.len() > SHOWN {
        text.push_str(&format!("\n· {} more", paths.len() - SHOWN));
    }
    text
}

/// Arrow keys visit enabled actions in display order, including checks.
#[derive(Default)]
struct MenuRows(std::rc::Rc<std::cell::RefCell<Vec<rxui::ElementRef>>>);
impl MenuRows {
    fn row<'a, 'u>(
        &self,
        ui: &'a mut Ui<'u, Desk>,
        title: impl Into<rxui::Text>,
        enabled: bool,
    ) -> rxui::Element<'a, Ui<'u, Desk>, rxui::kinds::Button> {
        let index = self.0.borrow().len();
        let row = rxui::ElementRef::new();
        if enabled {
            if index == 0 {
                let first = row.clone();
                ui.on_mount(move |_, cx| cx.focus(&first));
            }
            self.0.borrow_mut().push(row.clone());
        }
        let up = self.0.clone();
        let down = up.clone();
        quiet(ui, title)
            .height(25.)
            .font_size(13.)
            .color(C::TEXT)
            .fill_width()
            .text_align(Align::Start)
            .accessibility_role(Role::MenuItem)
            .disabled(!enabled)
            .reference(&row)
            .tab_stop(index == 0)
            .on_shortcut(rxui::Key::Up, move |_, cx| {
                let rows = up.borrow();
                if !rows.is_empty() {
                    cx.focus(&rows[(index + rows.len() - 1) % rows.len()]);
                }
            })
            .on_shortcut(rxui::Key::Down, move |_, cx| {
                let rows = down.borrow();
                if !rows.is_empty() {
                    cx.focus(&rows[(index + 1) % rows.len()]);
                }
            })
    }
    fn item(
        &self,
        ui: &mut Ui<'_, Desk>,
        key: &'static str,
        title: &str,
        enabled: bool,
        run: impl Fn(&mut Desk, &mut Cx<'_, Desk>) + 'static,
    ) {
        self.row(ui, title.to_owned(), enabled)
            .key(key)
            .on_click(move |d, cx| {
                d.menu = None;
                run(d, cx);
                cx.notify();
            });
    }
    fn check(
        &self,
        ui: &mut Ui<'_, Desk>,
        key: String,
        title: &str,
        on: bool,
        run: impl Fn(&mut Desk) + 'static,
    ) {
        let b = self
            .row(ui, title.to_owned(), true)
            .key(key)
            .accessibility_checked(on);
        let b = if on { b.trailing_icon(Icon::CHECK) } else { b };
        b.on_click(move |d, cx| {
            d.menu = None;
            run(d);
            cx.notify();
        });
    }
}
impl Desk {
    fn open_menu(&self, ui: &mut Ui<'_, Self>, which: Menu) {
        if self.menu != Some(which) {
            return;
        }
        let open = ui.keep(("menu", which), || Value::new(true));
        ui.popup(&open, move |d, ui| {
            let width = match which {
                Menu::Open => 226.,
                Menu::Board => 212.,
                _ => 186.,
            };
            ui.column()
                .raised()
                .padding(6.)
                .radius(12.)
                .key("menu")
                .width(width)
                .accessibility_role(Role::Menu)
                .show(|ui| match which {
                    Menu::Open => d.open_items(ui),
                    Menu::More => d.more_items(ui),
                    Menu::Panels => d.panel_items(ui),
                    Menu::Board if d.board_is_live() => d.board_items(ui, &d.tabs[d.current]),
                    // The Browser mounts its own popup beside the filter button.
                    _ => {}
                });
        })
        .align(if which == Menu::Open {
            Align::Start
        } else {
            Align::End
        })
        .on_close_request(|d, cx| {
            cx.prevent_default();
            d.menu = None;
            cx.notify();
        });
    }
    fn open_items(&self, ui: &mut Ui<'_, Self>) {
        let rows = MenuRows::default();
        let ready = self.opening.is_none();
        if !self.on_home() {
            rows.item(ui, "home", "Home", ready, |d, _| d.show_home());
        }
        rows.item(
            ui,
            "open-probe",
            "Connect a board…",
            self.can_connect(),
            |d, cx| d.open_connect(ConnectionPage::Swd, cx),
        );
        if !crate::shell::opens_ports() {
            rows.item(ui, "join-session", "Join a session…", ready, |d, cx| {
                d.open_connect(ConnectionPage::Join, cx)
            });
        }
        ui.divider().margin_y(4.);
        let open = self.commands.get(commands::Action::Open);
        ui.stack().fill_width().show(|ui| {
            rows.row(ui, open.name().to_owned(), ready)
                .accessibility_label("Open file…")
                .accessibility_description(
                    "Open a recording, workspace, experiment, parameter set or firmware ELF",
                )
                .key("open-file")
                .on_click(|d, cx| {
                    d.menu = None;
                    d.pick_file(cx);
                    cx.notify();
                });

            if let Some(key) = open.shortcut() {
                small(ui, key.to_string())
                    .font_size(11.)
                    .padding_x(5.)
                    .padding_y(2.)
                    .margin_right(10.)
                    .border(1.)
                    .border_color(C::BORDER)
                    .radius(4.)
                    .accessibility_hidden(true)
                    .pointer_events(false)
                    .align_self(Align::End, Align::Center);
            }
        });
        rows.item(
            ui,
            "compare-runs",
            "Compare recorded runs…",
            ready,
            |d, cx| d.compare_runs(None, cx),
        );
        rows.item(
            ui,
            "offline-sets",
            "Compare parameter sets…",
            true,
            |d, _| d.offline_sets.show = true,
        );
        #[cfg(any(feature = "mock", test))]
        {
            ui.divider().margin_y(4.);
            rows.item(ui, "new", "Demo", ready, |d, cx| d.open(false, cx));
            rows.item(ui, "new-tuning", "PI tuning demo", ready, |d, cx| {
                d.open(true, cx)
            });
            #[cfg(feature = "native")]
            rows.item(ui, "new-mock-board", "Mock board", ready, |d, cx| {
                d.open_mock_board(cx)
            });
            rows.item(ui, "new-profile", "Mock profile…", ready, |d, cx| {
                d.pick_profile(cx)
            });
        }
    }
    fn board_items(&self, ui: &mut Ui<'_, Self>, tab: &Tab) {
        let rows = MenuRows::default();
        if tab.work.session.supports_board_tools() {
            for (section, items) in [
                (
                    "Core keeps running",
                    &[
                        ("board-memory", Tool::Memory),
                        ("board-read-register", Tool::Register),
                        ("board-faults", Tool::Faults),
                        ("board-verify", Tool::Verify),
                    ][..],
                ),
                (
                    "Can halt the core",
                    &[
                        ("board-inspect", Tool::Inspect),
                        ("board-backtrace", Tool::Backtrace),
                    ][..],
                ),
                (
                    "Changes the board",
                    &[
                        ("board-run", Tool::Run),
                        ("board-reset", Tool::Reset),
                        ("board-reset-halt", Tool::ResetHalt),
                        ("board-flash", Tool::Flash),
                    ][..],
                ),
            ] {
                small(ui, section)
                    .font_size(11.)
                    .padding_x(8.)
                    .padding_top(6.);
                for &(key, tool) in items {
                    let title = match tool {
                        Tool::Verify => "Verify flash…".to_owned(),
                        tool => format!("{}…", tool.label()),
                    };
                    rows.item(ui, key, &title, tab.connected, move |d, cx| {
                        if d.setup.is_some() {
                            return;
                        }
                        d.open_session_board(Some(tool));
                        if tool.no_inputs() {
                            d.review_board(cx);
                        }
                    });
                }
                ui.divider().margin_y(4.);
            }
            if crate::shell::builds() {
                rows.item(
                    ui,
                    "board-build",
                    "Build firmware…",
                    tab.connected,
                    |d, _| {
                        d.open_session_board(Some(Tool::Flash));
                        d.open_build();
                    },
                );
            }
        }
        if tab.work.board.is_some() {
            rows.item(
                ui,
                "add-memory",
                "Add symbols or address…",
                tab.connected,
                |d, _| d.browse_symbols(),
            );
        }
        let sid = tab.work.id;
        let shared = self.tabs.iter().filter(|t| t.work.id == sid).count() > 1;
        let capturing = self.media.job.as_ref().is_some_and(|j| j.session == sid);
        rows.item(
            ui,
            "disconnect",
            if shared {
                "Disconnect…"
            } else {
                "Disconnect"
            },
            tab.connected && !capturing,
            move |d, _| {
                if shared {
                    d.show_page(Page::Workspace);
                    d.dashboard.disconnect = Some(sid);
                } else {
                    d.disconnect(sid);
                }
            },
        );
    }
    fn more_items(&self, ui: &mut Ui<'_, Self>) {
        let rows = MenuRows::default();
        rows.item(
            ui,
            "workspace",
            "Workspace…",
            self.opening.is_none(),
            |d, _| d.show_page(Page::Workspace),
        );
        if self.inspection.is_none() {
            rows.item(ui, "share", "Share…", true, |d, _| {
                d.show_page(Page::Share)
            });
        }
        rows.item(ui, "settings", "Settings…", true, |d, _| {
            d.show_page(Page::Settings)
        });
    }
    fn panel_items(&self, ui: &mut Ui<'_, Self>) {
        let rows = MenuRows::default();
        let Some(board) = self.board() else {
            return;
        };
        let dock = &board.charts().document.dock;
        dock.fit(ui.window_size()[0]);
        for p in Panel::EACH.into_iter().filter(|p| dock.available(*p)) {
            rows.check(
                ui,
                format!("panel-{}", p.title().to_lowercase()),
                p.title(),
                dock.visible(p),
                move |d| d.change_panels(|dock| dock.toggle(p)),
            );
        }
        if let Active::Live(work) = board {
            let on = self.tabs[self.current].tasks.is_some();
            if on || crate::tasks::available(&work.session, &work.session.actions()) {
                rows.check(ui, "tasks-toggle".into(), "Tasks", on, Desk::toggle_tasks);
            }
        }
        ui.divider().margin_y(4.);
        rows.item(ui, "reset-panels", "Reset panels", true, |d, _| {
            d.change_panels(Panels::reset);
            if d.board_is_live() {
                d.active().details_open = None;
            }
        });
    }
}
type Paint<'a> = Box<dyn Fn(&mut Ui<'_, Desk>) + 'a>;
#[derive(Default)]
struct Strip<'a> {
    facts: Vec<(f32, bool, Paint<'a>)>,
    actions: Vec<(f32, Paint<'a>)>,
    notice: Option<(f32, Paint<'a>)>,
}
impl<'a> Strip<'a> {
    fn fact(&mut self, width: f32, optional: bool, draw: impl Fn(&mut Ui<'_, Desk>) + 'a) {
        self.facts.push((width + 16., optional, Box::new(draw)));
    }
    fn text(&mut self, text: String, tooltip: String, color: Color, optional: bool) {
        let most = if optional { 200. } else { f32::MAX };
        self.fact(width_of(&text).min(most), optional, move |ui| {
            small(ui, text.clone())
                .color(color)
                .max_width(most)
                .tooltip(tooltip.clone());
        });
    }
    fn width(&self) -> f32 {
        self.facts.iter().filter(|f| !f.1).map(|f| f.0).sum::<f32>()
            + self.actions.iter().map(|a| a.0 + 4.).sum::<f32>()
    }
    fn changes(&mut self, job: &crate::media::Job, work: &crate::Workspace) {
        let changes = job.changes(work);
        let unsaved = changes.missing.len() + changes.changed.len();
        let (text, color) = if unsaved > 0 {
            (format!("{unsaved} not recorded"), C::WARNING)
        } else if !changes.extra.is_empty() {
            let extra = changes.extra.len();
            (format!("{extra} still recorded"), C::TEXT_MUTED)
        } else {
            return;
        };
        let detail = [
            ("Not in this recording", &changes.missing),
            ("Recorded at the earlier rate or source", &changes.changed),
            ("Still recorded without a running watch", &changes.extra),
        ]
        .into_iter()
        .filter(|(_, paths)| !paths.is_empty())
        .map(|(title, paths)| listed(title, paths.iter().map(String::as_str)))
        .chain(["Stop and record again to use the present watches.".into()])
        .collect::<Vec<_>>()
        .join("\n");
        let width = width_of(&text);
        self.fact(width, false, move |ui| {
            small(ui, text.clone())
                .key("recording-changes")
                .color(color)
                .accessibility_description(detail.clone())
                .tooltip(detail.clone());
        });
    }
    fn menu(&mut self, d: &'a Desk, title: &'static str, key: &'static str, which: Menu) {
        self.actions.push((
            width_of(title) + 38.,
            Box::new(move |ui| {
                quiet(ui, title)
                    .trailing_icon(Icon::CHEVRON_DOWN)
                    .key(key)
                    .accessibility_expanded(d.menu == Some(which))
                    .on_click(move |d, cx| {
                        d.toggle_menu(which);
                        cx.notify();
                    });
                d.open_menu(ui, which);
            }),
        ));
    }
    fn draw(&self, ui: &mut Ui<'_, Desk>, mut room: f32, notice: bool) {
        for (width, opt, f) in &self.facts {
            if *opt {
                if room < *width {
                    continue;
                }
                room -= *width;
            }
            line(ui).padding_x(5.).shrink_width().show(|ui| f(ui));
        }
        if let Some((_, paint)) = self.notice.as_ref().filter(|_| notice) {
            paint(ui);
        } else {
            ui.spacer();
        }
    }
    fn buttons(&self, ui: &mut Ui<'_, Desk>) {
        for (_, draw) in &self.actions {
            draw(ui);
        }
    }
}
/// The timer belongs to the mounted control. A hidden pane stops ticking.
pub(super) fn second_clock(ui: &mut Ui<'_, Desk>) -> u64 {
    fn tick(_clock: &mut Value<u64>, cx: &mut Cx<'_, Value<u64>>) {
        cx.after(web_time::Duration::from_secs(1), |clock, cx| {
            clock.set(clock.get().wrapping_add(1));
            tick(clock, cx);
        })
        .detach();
    }
    let clock = ui.keep("clock", || Value::new(0_u64));
    ui.control(clock.clone(), |_, ui| ui.on_mount(tick));
    clock.get()
}
impl Desk {
    fn capture_status(&self, ui: &mut Ui<'_, Desk>) {
        let Some(job) = &self.media.job else {
            return;
        };
        let second = second_clock(ui);
        // The recording worker keeps counting while RXUI verifies a retained
        // part. Use one coherent snapshot for this tick and its checks.
        let (title, detail) = ui.keep(
            (
                second,
                std::sync::Arc::as_ptr(&job.progress),
                job.stopping(),
            ),
            || {
                let missing = job
                    .progress
                    .missing
                    .load(std::sync::atomic::Ordering::Relaxed);
                let samples = job
                    .progress
                    .samples
                    .load(std::sync::atomic::Ordering::Relaxed);
                let detail = format!(
                    "{samples} samples, {missing} missed\n{}\n{}",
                    job.path.display(),
                    listed("Records", job.paths())
                );
                let title = if job.stopping() {
                    "Saving…".into()
                } else if job.adopted() {
                    "Stop recording".into()
                } else if let Some(start) = job.started.get() {
                    let seconds = start.elapsed().as_secs();
                    if missing > 0 {
                        "Gaps · Stop".into()
                    } else {
                        format!("{}:{:02}   Stop", seconds / 60, seconds % 60)
                    }
                } else {
                    "Starting…".into()
                };
                (title, detail)
            },
        );
        ui.stack().show(|ui| {
            compact_button(ui, title)
                .padding_left(27.)
                .font_family(verlet_ui::style::MONO)
                .key("stop-record")
                .border(1.)
                .border_color(C::DANGER)
                .accessibility_label("Stop recording")
                .accessibility_description(detail.clone())
                .tooltip(detail)
                .disabled(job.stopping())
                .on_click(|d, cx| {
                    if let Some(job) = &d.media.job {
                        job.stop();
                        cx.notify();
                    }
                });
            dot(ui, C::DANGER)
                .align_self(Align::Start, Align::Center)
                .margin_left(12.)
                .pointer_events(false)
                .accessibility_hidden(true);
        });
    }
    fn capture(&self) -> Option<(f32, Paint<'_>)> {
        if self.media.job.is_some() {
            return Some((
                130.,
                Box::new(|ui| {
                    ui.part(Desk::capture_status);
                }),
            ));
        }
        let tab = self.tabs.get(self.current)?;
        if !tab.connected || !self.board_is_live() || tab.work.session.viewer() {
            return None;
        }
        Some((
            68.,
            Box::new(move |ui| {
                compact_button(ui, "Record")
                    .key("record")
                    .disabled(!tab.work.rows.iter().any(Row::running))
                    .on_click(|d, cx| {
                        d.request_watch_action(WatchAction::Record, cx);
                        cx.notify();
                    });
            }),
        ))
    }
    fn recovery<'a>(&'a self, tab: &'a Tab) -> Option<(f32, Paint<'a>)> {
        let session = &tab.work.session;
        let sid = tab.work.id;
        if self.relink.progress(sid).is_some() {
            return Some((
                60.,
                Box::new(move |ui| {
                    compact_button(ui, "Stop")
                        .key("stop-reconnect")
                        .accessibility_label("Stop reconnecting")
                        .on_click(move |d, cx| {
                            d.stop_link(sid);
                            cx.notify();
                        });
                }),
            ));
        }
        let busy = self.opening.is_some();
        #[cfg(target_family = "wasm")]
        if session.viewer() {
            return Some((
                100.,
                Box::new(move |ui| {
                    compact_button(ui, if busy { "Rejoining…" } else { "Rejoin" })
                        .key("rejoin")
                        .disabled(busy)
                        .on_click(|d, cx| {
                            d.rejoin_served(cx);
                            cx.notify();
                        });
                }),
            ));
        }
        if session.remote().is_some_and(|remote| !remote.owner()) {
            return Some((
                100.,
                Box::new(move |ui| {
                    compact_button(ui, "Rejoin…")
                        .key("rejoin")
                        .disabled(busy)
                        .on_click(|d, cx| {
                            d.open_connect(ConnectionPage::Join, cx);
                            cx.notify();
                        });
                }),
            ));
        }
        let board = tab.work.board.as_ref()?;
        let direct = tab.reopens_directly();
        let debug = board.mode == verlet_core::probe::AttachMode::Debug;
        // The review of a saved workspace asks for the access mode again.
        let title = match (busy, direct, debug) {
            (true, ..) => "Reconnecting…",
            (_, false, _) => "Reconnect…",
            (_, true, true) => "Reconnect in Debug",
            (_, true, false) => "Reconnect",
        };
        Some((
            width_of(title).max(76.) + 24.,
            Box::new(move |ui| {
                let b = compact_button(ui, title)
                    .key("reconnect")
                    .primary()
                    .disabled(busy);
                let b = if direct && debug {
                    b.tooltip("Debug attachment. It can halt the core.")
                } else {
                    b
                };
                b.on_click(move |d, cx| {
                    if direct {
                        d.reconnect(cx);
                    } else {
                        d.review_workspace(cx);
                    }
                    cx.notify();
                });
            }),
        ))
    }
    fn notice<'a>(&'a self, error: Option<&'a str>) -> Option<(f32, Paint<'a>)> {
        if let Some(msg) = error {
            return Some((
                NOTICE,
                Box::new(move |ui| {
                    line(ui).fill_width().gap(2.).show(|ui| {
                        failure(ui, msg);
                        if self
                            .media
                            .interrupted
                            .as_ref()
                            .is_some_and(|(m, _)| m == msg)
                        {
                            quiet(ui, "Recover copy…")
                                .key("recover-copy")
                                .disabled(
                                    self.opening.is_some() || self.media.save_dialog.is_some(),
                                )
                                .on_click(|d, cx| {
                                    d.recover_recording(cx);
                                    cx.notify();
                                });
                        }
                        ui.icon_button(Icon::X, "Dismiss error")
                            .width(22.)
                            .height(22.)
                            .key("dismiss-error")
                            .on_click(|d, cx| {
                                d.dismiss_error();
                                cx.notify();
                            });
                    });
                }),
            ));
        }
        if self.media.job.is_some() {
            return None;
        }
        let message = self.media.saved.as_ref()?;
        let width = width_of(message).min(240.)
            + if self.media.recorded.is_some() {
                96.
            } else {
                0.
            };
        Some((
            width,
            Box::new(move |ui| {
                line(ui).fill_width().gap(2.).show(|ui| {
                    small(ui, message.clone())
                        .fill_width()
                        .tooltip(message.clone());
                    if let Some(path) = self.media.recorded.clone() {
                        quiet(ui, "Open replay")
                            .key("open-recorded")
                            .disabled(self.opening.is_some())
                            .on_click(move |d, cx| {
                                d.open_path(path.clone(), cx);
                                cx.notify();
                            });
                    }
                });
            }),
        ))
    }
    fn strip(&self) -> Option<Strip<'_>> {
        let mut strip = match self.board()? {
            Active::Live(_) => self.live_strip(&self.tabs[self.current]),
            Active::Replay(file) => self.replay_strip(file),
        };
        if let Some(job) = &self.media.job {
            if let Some(Active::Live(work)) = self.board() {
                strip.changes(job, work);
            }
            let text = format!(
                "Recording {}",
                job.path.file_name().unwrap_or_default().to_string_lossy()
            );
            strip.text(text.clone(), text, C::TEXT_MUTED, true);
        }
        Some(strip)
    }
    fn replay_strip<'a>(&'a self, file: &'a Playback) -> Strip<'a> {
        let recording = &file.recording;
        let mut strip = Strip::default();
        let mut fact = |text: String| strip.text(text.clone(), text, C::TEXT_MUTED, true);
        if !recording.streams().is_empty() {
            fact(count(recording.streams().len() as u64, "stream"));
        }
        let writes = recording
            .changes()
            .iter()
            .filter(|c| matches!(c.kind, verlet_recording::ChangeKind::Write(_)))
            .count();
        if writes > 0 {
            fact(count(writes as u64, "write"));
        }
        if let Some(trace) = recording.trace() {
            fact(format!(
                "{} from {}",
                count(trace.records().len() as u64, "task record"),
                trace.target()
            ));
        }
        strip.notice = self.notice(self.error.as_deref()).or_else(|| {
            let ended = recording
                .streams()
                .iter()
                .find_map(|s| {
                    let (_, e) = s.failure.as_ref()?;
                    Some(format!("{} ended with {e}", s.id))
                })
                .or_else(|| {
                    let (_, message) = recording.trace()?.failure()?;
                    Some(format!("Task trace ended with {message}"))
                })?;
            let paint: Paint<'_> = Box::new(move |ui| failure(ui, &ended));
            Some((NOTICE, paint))
        });
        if !file.tracks.is_empty() {
            strip.menu(self, "Panels", "panels-menu", Menu::Panels);
        }
        if self.media.job.is_some() {
            strip.actions.extend(self.capture());
        }
        strip
    }
    fn live_strip<'a>(&'a self, tab: &'a Tab) -> Strip<'a> {
        let work = &tab.work;
        let session = &work.session;
        let actions = &session.actions();
        let mut strip = Strip::default();
        // The revision follows gap counts without refreshing every dock panel.
        self.missed.get();
        let missing = work
            .rows
            .iter()
            .fold(0u64, |n, row| n.saturating_add(row.missing));
        if missing > 0 {
            let text = format!("{missing} missed");
            strip.text(text.clone(), text, C::WARNING, false);
        }
        let failed = work.rows.iter().filter(|r| r.failure.is_some()).count();
        if failed > 0 {
            let text = format!("{failed} failed");
            strip.text(text.clone(), text, C::DANGER, false);
        }
        if let Some(mode) = work
            .board
            .as_ref()
            .map(|b| b.mode)
            .or_else(|| session.attachment_mode())
        {
            let speed = session.probe_speed_khz().unwrap_or_default();
            let debug = mode == verlet_core::probe::AttachMode::Debug;
            let mode = crate::actions::mode(mode);
            // The clock stays readable. The pane needs the owner's counters.
            let inspect = tab.connected && actions.has(Entry::Probe);
            let title = if debug {
                format!("Debug · {speed} kHz")
            } else {
                format!("SWD {speed} kHz")
            };
            let width = width_of(&title);
            let tip = match (actions.has(Entry::Probe), debug) {
                (false, _) => "This session reports no probe diagnostics.",
                (_, true) => "Debug attachment. It can halt the core.",
                _ => "Probe driver, throughput and sample rates",
            };
            strip.fact(width, false, move |ui| {
                let b = toggle(ui, title.clone(), tab.show_diagnostics && inspect)
                    .key("probe-diagnostics")
                    .accessibility_label(format!("Probe diagnostics, {mode}, {speed} kHz"))
                    .disabled(!inspect)
                    .padding_x(6.)
                    .tooltip(tip);
                let b = if debug { b.color(C::WARNING) } else { b };
                b.on_click(|d, cx| {
                    d.active().open_entry(Entry::Probe);
                    cx.notify();
                });
            });
            if let Some(f) = tab.firmware().filter(|_| actions.has(Entry::Firmware)) {
                let color = match f.tone {
                    Tone::Good => C::SUCCESS,
                    Tone::Bad => C::DANGER,
                    Tone::Warn | Tone::Plain => C::WARNING,
                };
                strip.text(f.label.into(), f.detail, color, false);
            } else if work.board.as_ref().is_some_and(|b| b.image.is_none()) {
                strip.text("No ELF".into(),"This session opened without a firmware image. Open Symbols to add an ELF or a RAM address.".into(),C::TEXT_MUTED,false);
            } else {
                strip.text("No build ID".into(),"Verlet cannot match this ELF to the running firmware. If the builds differ, addresses and types may be wrong. Use the ELF you flashed.".into(),C::TEXT_MUTED,false);
            }
        }
        if let Some(chip) = session
            .chip()
            .or_else(|| work.board.as_ref().map(|b| b.chip.as_str()))
        {
            strip.text(chip.into(), chip.into(), C::TEXT_MUTED, true);
        }
        if let crate::Session::Service(s) = session {
            let mut detail = format!("Session {}", s.handle.id());
            if actions.has(Entry::Link)
                && let Some(link) = &s.status().link
            {
                for text in crate::actions::link_lines(link) {
                    detail.push('\n');
                    detail.push_str(&text);
                }
            }
            let title = if s.owner() {
                "Private service"
            } else {
                "Joined service"
            };
            strip.text(title.into(), detail, C::TEXT_MUTED, true);
        }
        let idle = match tab.state() {
            State::Frozen => "Values keep updating",
            State::LinkLost => "Charts and drafts stay here.",
            State::Live | State::Disconnected => "",
        };
        if let Some((number, limit)) = self.relink.progress(work.id) {
            let text = format!("Reconnecting {number} of {limit}");
            let width = width_of(&text);
            let detail = "Verlet opens the same probe again and checks the build ID. New histories replace the charts. Choose Freeze or Stop to keep them.";
            strip.fact(width, false, move |ui| {
                small(ui, text.clone())
                    .key("reconnect-progress")
                    .accessibility_role(Role::Status)
                    .tooltip(detail);
            });
        } else if tab.connected && self.relink.resumed(work.id) {
            let probe = work
                .board
                .as_ref()
                .map_or_else(String::new, |b| b.selector.to_string());
            let detail = format!(
                "The link broke and Verlet opened {probe} again. The build ID matches. Histories start at the reconnect. Recordings, consoles and RAM edits did not restart."
            );
            strip.text("Reconnected".into(), detail, C::TEXT_MUTED, true);
        } else if !idle.is_empty() {
            strip.text(idle.into(), idle.into(), C::TEXT_MUTED, true);
        }
        strip.notice = self.notice(self.error.as_deref().or(tab.error.as_deref()));
        strip.menu(self, "Board", "board-menu", Menu::Board);
        strip.menu(self, "Panels", "panels-menu", Menu::Panels);
        if !tab.connected {
            strip.actions.extend(self.recovery(tab));
        }
        strip.actions.extend(self.capture());
        strip
    }
}
fn failure(ui: &mut Ui<'_, Desk>, message: &str) {
    small(ui, message.to_owned())
        .key("error")
        .color(C::DANGER)
        .fill_width()
        .accessibility_live(Live::Polite)
        .tooltip(message.to_owned());
}
impl Desk {
    pub(super) fn chrome(&self, ui: &mut Ui<'_, Self>) {
        let home = self.on_home();
        let window = ui.window_size()[0];
        let roomy = home || window >= ROOMY;
        let busy = self.opening.is_some();
        let shared = self.inspection.is_some();
        let browser = self.board().filter(|_| !home).map(|b| {
            // Chrome can run before workspace_body on mount or resize.
            let dock = &b.charts().document.dock;
            dock.fit(window);
            dock.visible(Panel::Browser)
        });
        let strip = self.strip().filter(|_| !home);
        let state = match self.board().filter(|_| !home) {
            Some(Active::Replay(_)) => Some(("Replay", C::TEXT_MUTED)),
            Some(Active::Live(_)) => {
                let s = self.tabs[self.current].state();
                Some((
                    s.title(),
                    if s == State::Live {
                        C::TEXT_MUTED
                    } else {
                        s.color()
                    },
                ))
            }
            None => None,
        };
        let update = self.prefs.update().map(|v| format!("Update {v}"));
        let mut used = 122. + update.as_ref().map_or(0., |s| width_of(s) + 30.);
        if roomy && !home {
            used += 90.;
        }
        if roomy || shared {
            used += 70.;
        }
        if busy {
            used += 66.;
        }
        if browser.is_some() {
            used += 32.;
        }
        let tab_name = |tab: &Tab| {
            tab.work
                .charts
                .document
                .name()
                .unwrap_or(tab.work.session.target().id.as_str())
                .to_owned()
        };
        let mut tabs = Vec::new();
        for (i, t) in self.tabs.iter().enumerate() {
            let name = tab_name(t);
            let title = if self.tabs.iter().filter(|t| tab_name(t) == name).count() > 1 {
                format!("{name}   ·   {}", t.work.id)
            } else {
                name
            };
            tabs.push((
                format!("live-{i}"),
                title,
                t.work.charts.document.view_id,
                !home
                    && self.dashboard.offline.is_none()
                    && self.media.selected.is_none()
                    && i == self.current,
                Some(t.state().color()),
                "close",
                "Close workspace",
            ));
        }
        for (i, b) in self.dashboard.benches.iter().enumerate() {
            tabs.push((
                format!("bench-{i}"),
                format!(
                    "{}{}   ·   Offline",
                    b.loaded.file.name,
                    if b.dirty { " *" } else { "" }
                ),
                b.view_id,
                !home && self.dashboard.offline == Some(i),
                None,
                "close-bench",
                "Close offline workspace",
            ));
        }
        for (i, f) in self.media.files.iter().enumerate() {
            tabs.push((
                format!("file-{i}"),
                f.charts.document.name().unwrap_or(&f.name).to_owned(),
                f.charts.document.view_id,
                !home && self.media.selected == Some(i),
                None,
                "close-file",
                "Close recording",
            ));
        }
        let tabs_width = tabs
            .iter()
            .map(|(_, title, _, front, ..)| {
                let w = title.chars().count() as f32 * 7.2 + 36.;
                if *front {
                    w + 28. + state.map_or(0., |(s, _)| width_of(s) + 8.)
                } else {
                    w.min(120.)
                }
            })
            .sum::<f32>();
        let room = window - used - tabs_width - strip.as_ref().map_or(0., Strip::width);
        let second = room < 0.;
        // Reserve the state and close button once, and a dot and gap per tab.
        // Scroll only once a readable start of each name no longer fits.
        let count = tabs.len().max(1) as f32;
        let names = window - used - 40. - state.map_or(0., |(s, _)| width_of(s) + 8.);
        let compact =
            (tabs_width > window - used).then(|| (names / count - 20.).floor().clamp(70., 120.));
        let front = tabs.iter().position(|t| t.3).unwrap_or_default();
        let scroll = ui.keep(
            ("tab-scroll", front, tabs.len(), compact == Some(70.)),
            || {
                let handle = rxui::ScrollHandle::new();
                if compact == Some(70.) {
                    let before = tabs
                        .iter()
                        .take(front)
                        .map(|t| if t.4.is_some() { 90. } else { 76. })
                        .sum::<f64>();
                    handle.set_offset([before, 0.]);
                }
                handle
            },
        );
        let least = strip
            .as_ref()
            .and_then(|s| s.notice.as_ref())
            .map_or(0., |n| n.0);
        let inline = room >= least;
        line(ui)
            .key("session-bar")
            .height(BAR)
            .border_bottom(1.)
            .border_color(C::DIVIDER)
            .fill_width()
            .gap(6.)
            .padding_x(10.)
            .background(C::SURFACE)
            .show(|ui| {
                ui.label("")
                    .leading_icon(*style::MARK)
                    .icon_size(22.)
                    .width(22.)
                    .height(22.)
                    .accessibility_hidden(true);
                if home {
                    ui.label("Verlet")
                        .font_size(15.)
                        .font_weight(700)
                        .margin_right(8.);
                } else if let Some(on) = browser {
                    ui.icon_button(Icon::PANEL_LEFT, "Toggle browser")
                        .width(26.)
                        .height(26.)
                        .key("toggle-browser")
                        .accessibility_checked(on)
                        .tooltip(if on {
                            "Hide the Browser"
                        } else {
                            "Show the Browser"
                        })
                        .color(if on { C::TEXT } else { C::TEXT_MUTED })
                        .on_click(|d, cx| {
                            d.change_panels(Panels::toggle_browser);
                            cx.notify();
                        });
                }
                ui.scroll()
                    .axes(rxui::ScrollAxes::Horizontal)
                    .key("session-tabs")
                    .scroll_handle(&scroll)
                    .shrink_width()
                    .height(32.)
                    .show(|ui| {
                        line(ui).height(32.).gap(2.).show(|ui| {
                            for (key, title, id, front, color, close, name) in tabs {
                                let row = line(ui).gap(0.).radius(7.);
                                let row = if front {
                                    row.background(C::ROW_SELECTED_INACTIVE).padding_right(3.)
                                } else {
                                    row
                                };
                                row.show(|ui| {
                                    if let Some(c) = color {
                                        dot(ui, c).margin_left(6.);
                                    }
                                    let b = quiet(ui, title.clone())
                                        .key(key)
                                        .height(28.)
                                        .font_size(13.)
                                        .font_weight(500)
                                        .accessibility_label(title.clone());
                                    let b = if close == "close-file" {
                                        b.leading_icon(Icon::PLAY)
                                    } else {
                                        b
                                    };
                                    let b = if let Some(width) = compact {
                                        b.width(width).tooltip(title)
                                    } else if front {
                                        b
                                    } else {
                                        b.max_width(120.).tooltip(title)
                                    };
                                    let b = b.color(if front { C::TEXT } else { C::TEXT_MUTED });
                                    b.on_click(move |d, cx| d.switch_view(id, cx));
                                    if front {
                                        if let Some((title, color)) = state {
                                            small(ui, title)
                                                .key("session-state")
                                                .padding_x(4.)
                                                .accessibility_role(Role::Status)
                                                .accessibility_label(title)
                                                .accessibility_live(Live::Polite)
                                                .color(color);
                                        }
                                        ui.icon_button(Icon::X, name)
                                            .width(22.)
                                            .height(22.)
                                            .key(close)
                                            .disabled(!self.can_close_tab())
                                            .on_click(|d, cx| {
                                                d.close_tab();
                                                cx.notify();
                                            });
                                    }
                                });
                            }
                        });
                    });
                ui.icon_button(Icon::PLUS, "New session or file")
                    .width(26.)
                    .height(26.)
                    .key("open-menu")
                    .accessibility_expanded(self.menu == Some(Menu::Open))
                    .on_click(|d, cx| {
                        d.toggle_menu(Menu::Open);
                        cx.notify();
                    });
                self.open_menu(ui, Menu::Open);
                if busy {
                    small(ui, "Opening…").key("opening");
                }
                if let Some(s) = strip.as_ref().filter(|_| !second) {
                    s.draw(ui, if inline { room - least } else { room }, inline);
                } else {
                    ui.spacer();
                }
                if roomy && !home {
                    quiet(ui, "Workspace")
                        .key("workspace")
                        .disabled(busy)
                        .on_click(|d, cx| {
                            d.show_page(Page::Workspace);
                            cx.notify();
                        });
                }
                if roomy || shared {
                    let b = quiet(ui, if shared { "Sharing" } else { "Share" }).key("share");
                    let b = if shared {
                        b.color(C::WARNING).tooltip(
                            "Apps running as you can write parameters on every connected target.",
                        )
                    } else {
                        b.tooltip("Let other apps on this computer use these tabs")
                    };
                    b.on_click(|d, cx| {
                        d.show_page(Page::Share);
                        cx.notify();
                    });
                }
                if let Some(title) = update {
                    quiet(ui, title).color(C::FOCUS).on_click(|d, cx| {
                        d.show_page(Page::Settings);
                        cx.notify();
                    });
                }
                if roomy {
                    ui.icon_button(Icon::SETTINGS, "Settings")
                        .width(26.)
                        .height(26.)
                        .key("settings")
                        .on_click(|d, cx| {
                            d.show_page(Page::Settings);
                            cx.notify();
                        });
                } else {
                    ui.on_unmount(|d, cx| {
                        if d.menu == Some(Menu::More) {
                            d.menu = None;
                            cx.notify();
                        }
                    });
                    ui.icon_button(Icon::ELLIPSIS, "Workspace, sharing and settings")
                        .width(26.)
                        .height(26.)
                        .key("more-menu")
                        .accessibility_expanded(self.menu == Some(Menu::More))
                        .on_click(|d, cx| {
                            d.toggle_menu(Menu::More);
                            cx.notify();
                        });
                    self.open_menu(ui, Menu::More);
                }
                if let Some(s) = strip.as_ref().filter(|_| !second) {
                    s.buttons(ui);
                }
            });
        if let Some(s) = strip.filter(|_| !inline) {
            line(ui)
                .key("session-row")
                .height(36.)
                .border_bottom(1.)
                .border_color(C::DIVIDER)
                .fill_width()
                .gap(4.)
                .padding_left(12.)
                .padding_right(10.)
                .background(C::SURFACE)
                .show(|ui| {
                    if second {
                        s.draw(ui, f32::INFINITY, true);
                        s.buttons(ui);
                    } else if let Some((_, draw)) = s.notice {
                        draw(ui);
                    }
                });
        }
    }
}
impl Desk {
    pub(super) fn diagnostics(&self, ui: &mut Ui<'_, Desk>) {
        let Some(tab) = self.tabs.get(self.current) else {
            return;
        };
        if !tab.connected || !tab.show_diagnostics || !tab.work.session.actions().has(Entry::Probe)
        {
            return;
        }
        let second = second_clock(ui);
        let Some(stats) = ui.keep((second, tab.work.id), || {
            tab.work.session.probe_diagnostics()
        }) else {
            return;
        };
        use verlet_core::probe::SwdSpeed;
        let request = match stats.requested {
            SwdSpeed::Auto => "auto".to_string(),
            SwdSpeed::Khz(n) => format!("{n} kHz"),
        };
        let build = if stats.driver.patched {
            "Verlet patch"
        } else {
            "upstream"
        };
        let batch = if stats.batch_active {
            "active"
        } else if stats.driver.batch_enabled {
            "inactive"
        } else {
            "unavailable"
        };
        let throughput = match stats.reads {
            Some(r) => format!(
                "{} B/s payload   ·   {:.1}% read busy",
                r.bytes,
                r.busy_us as f64 / 10_000.
            ),
            None => "Waiting for the first full second".into(),
        };
        ui.divider();
        ui.column()
            .key("probe-details")
            .fill_width()
            .padding_x(12.)
            .padding_y(6.)
            .gap(4.)
            .background(C::SURFACE)
            .show(|ui| {
                line(ui).fill_width().show(|ui| {
                    heading(ui, "Probe");
                    small(
                        ui,
                        format!(
                            "{}   ·   probe-rs {} ({build})   ·   CMSIS-DAP batching {batch}",
                            stats.backend, stats.driver.version
                        ),
                    )
                    .fill_width();
                    small(ui, format!("SWD {request} → {} kHz", stats.speed_khz));
                });
                line(ui).fill_width().show(|ui| {
                    mono(ui, throughput);
                    small(ui, format!("{} read errors", stats.read_errors)).color(
                        if stats.read_errors == 0 {
                            C::TEXT_MUTED
                        } else {
                            C::WARNING
                        },
                    );
                });
                if !stats.sources.is_empty() {
                    ui.scroll().fill_width().max_height(88.).show(|ui| {
                        for s in stats.sources {
                            let hz = s.effective_hz.map_or_else(|| "…".into(), |n| n.to_string());
                            line(ui).height(22.).fill_width().show(|ui| {
                                mono(ui, s.capability.to_string())
                                    .fill_width()
                                    .tooltip(s.capability.to_string());
                                mono(ui, format!("{hz}/{} Hz", s.requested_hz));
                                small(ui, format!("{} samples", s.samples))
                                    .width(135.)
                                    .text_align(Align::End);
                                small(ui, format!("{} missed", s.missed))
                                    .width(120.)
                                    .text_align(Align::End)
                                    .color(if s.missed == 0 {
                                        C::TEXT_MUTED
                                    } else {
                                        C::WARNING
                                    });
                            });
                        }
                    });
                }
            });
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{demo_desk, frame};
    use rxui::{Find, Key, TestUi};
    #[test]
    fn session_actions_stay_visible_and_menus_dismiss() {
        for (theme_name, theme) in [
            ("light", themes().light().clone()),
            ("dark", themes().dark().clone()),
        ] {
            let mut ui = crate::tests::rendered(demo_desk(), [760., 560.]);
            ui.window().set_theme(theme);
            ui.settle();
            for size in [[760, 560], [960, 660], [1280, 820]] {
                ui.resize(size.map(|n| n as f32));
                ui.settle();
                for key in [
                    "live-0",
                    "session-state",
                    "open-menu",
                    "board-menu",
                    "panels-menu",
                    "record",
                    if size[0] < 1024 {
                        "more-menu"
                    } else {
                        "settings"
                    },
                ] {
                    let b = ui.find(Find::key(key));
                    assert!(
                        b.visible[2] > 0. && b.rect[0] + b.rect[2] <= size[0] as f32,
                        "{size:?} {key} {:?} {:?}",
                        b.rect,
                        b.visible
                    );
                }
                frame(&mut ui, &format!("bar-{theme_name}"), size);
                ui.click(Find::key("open-menu"));
                for key in [
                    "open-file",
                    "open-probe",
                    "new",
                    "new-tuning",
                    "offline-sets",
                    "compare-runs",
                    "new-profile",
                ] {
                    assert!(ui.has(Find::key(key)), "{key}");
                }
                frame(&mut ui, &format!("demo-menu-{theme_name}"), size);
                ui.key(Key::Down);
                assert!(ui.find(Find::key("open-probe")).has_focus);
                ui.key(Key::Up);
                assert!(ui.find(Find::key("home")).has_focus);
                ui.key(Key::Escape);
                assert!(!ui.has(Find::key("open-file")));
                ui.click(Find::key("board-menu"));
                assert!(ui.has(Find::key("disconnect")));
                ui.key(Key::Escape);
                ui.click(Find::key("panels-menu"));
                ui.click(Find::key("reset-panels"));
                assert!(!ui.has(Find::key("reset-panels")));
                assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
            }
        }
    }
    #[test]
    fn warning_requires_consent_and_error_dismissal_reveals_the_next_error() {
        let mut desk = demo_desk();
        let node = desk.tabs[0].work.rows[0].node;
        desk.error = Some("first".into());
        desk.tabs[0].error = Some("second".into());
        let mut ui = TestUi::new(desk, [960., 660.]);
        for error in ["first", "second"] {
            assert_eq!(ui.find(Find::key("error")).text, error);
            ui.click(Find::key("dismiss-error"));
        }
        for key in ["cancel-watch-action", "confirm-watch-action"] {
            ui.update(|d, cx| {
                d.watch_warning = Some(WatchWarning {
                    action: WatchAction::Stop(node),
                    affected: vec!["derived".into()],
                });
                deliver_worker(d, cx);
            });
            assert!(ui.has(Find::key("watch-warning")));
            ui.click(Find::key(key));
            assert!(!ui.has(Find::key("watch-warning")));
            assert_eq!(
                ui.read(|d| d.tabs[0].work.rows[0].running()),
                key == "cancel-watch-action"
            );
        }
        assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
    }

    #[test]
    fn a_capture_guards_close_and_disconnect_until_the_job_ends() {
        let dir = tempfile::tempdir().unwrap();
        let mut desk = demo_desk();
        let job = crate::media::Job::start(desk.active(), dir.path().join("set.mcap")).unwrap();
        job.wait_for_samples(4);
        desk.media.job = Some(job);
        desk.tabs[0].work.rows[1].options.rate_hz += 1;
        let mut ui = crate::tests::rendered(desk, [960., 660.]);
        for (name, theme) in [
            ("light", themes().light().clone()),
            ("dark", themes().dark().clone()),
        ] {
            ui.window().set_theme(theme);
            ui.settle();
            assert!(ui.find(Find::key("close")).is_disabled);
            assert!(ui.has(Find::key("recording-changes")));
            assert!(ui.has(Find::key("stop-record")));
            frame(&mut ui, &format!("capture-changes-{name}"), [960, 660]);
            ui.click(Find::key("board-menu"));
            assert!(ui.find(Find::key("disconnect")).is_disabled);
            ui.key(Key::Escape);
        }
        let count = |ui: &TestUi<Desk, rxui::render::engine::Engine>| {
            ui.find(Find::key("stop-record"))
                .description
                .split_whitespace()
                .next()
                .unwrap()
                .parse::<u64>()
                .unwrap()
        };
        let before = count(&ui);
        ui.read(|d| d.media.job.as_ref().unwrap().wait_for_samples(before + 1));
        ui.advance(web_time::Duration::from_secs(1));
        assert!(count(&ui) > before);
        ui.click(Find::key("stop-record"));
        assert_eq!(ui.find(Find::key("stop-record")).text, "Saving…");
        let mut job = ui.update(|d, cx| {
            let job = d.media.job.take().unwrap();
            deliver_worker(d, cx);
            job
        });
        job.join().unwrap();
        assert!(!ui.find(Find::key("close")).is_disabled);
        assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
    }
    #[test]
    fn narrow_menu_switches_workspace_and_disconnect_preserves_the_tab() {
        let mut ui = TestUi::new(demo_desk(), [760., 560.]);
        ui.click(Find::key("more-menu"));
        for key in ["settings", "workspace", "share"] {
            assert!(ui.has(Find::key(key)));
        }
        ui.key(Key::Escape);
        ui.click(Find::key("open-menu"));
        ui.click(Find::key("new-tuning"));
        ui.finish_tasks();
        assert_eq!(ui.read(|d| d.current), 1);
        ui.click(Find::key("live-0"));
        assert_eq!(ui.read(|d| d.current), 0);
        ui.click(Find::key("board-menu"));
        ui.click(Find::key("disconnect"));
        assert_eq!(ui.find(Find::key("session-state")).text, "Disconnected");
        assert!(!ui.has(Find::key("record")));
        ui.click(Find::key("close"));
        assert_eq!(ui.read(|d| d.tabs.len()), 1);
        assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
    }

    #[test]
    fn samples_in_a_background_tab_leave_the_session_bar_intact() {
        let mut desk = demo_desk();
        crate::tests::until(&mut desk, |w| {
            w.rows.iter().all(|r| !r.live.events.is_empty())
        });
        desk.home = true;
        let entity = rxui::Entity::new(desk);
        let mut ui = TestUi::of(&entity, [960., 660.]);
        ui.settle();
        assert!(ui.has(Find::key("session-bar")));
        assert!(ui.has(Find::key("live-0")));
        let start = web_time::Instant::now();
        while !entity.read(|d| d.pump.pending()) {
            assert!(
                start.elapsed() < web_time::Duration::from_secs(3),
                "reader timeout"
            );
            std::thread::sleep(web_time::Duration::from_millis(2));
        }
        entity.update(Desk::woken);
        assert_eq!(ui.frame().parts, 0);
        assert_eq!(entity.read(|d| d.readings.get()), 1);
        assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
    }

    // A worker has published its result. Deliver exactly one queued wake.
    fn deliver_worker(d: &mut Desk, cx: &mut Cx<'_, Desk>) {
        let wake = d.pump.worker_wake(|| {});
        wake();
        d.woken(cx);
    }

    #[test]
    fn worker_results_update_errors_permissions_and_session_state_immediately() {
        let mut ui = TestUi::new(demo_desk(), [960., 660.]);
        ui.update(|d, cx| {
            d.departures
                .lock()
                .unwrap()
                .push((d.tabs[0].work.id, "failed to disconnect".into()));
            deliver_worker(d, cx);
        });
        assert_eq!(ui.find(Find::key("error")).text, "failed to disconnect");
        ui.update(|d, cx| {
            d.active().error = None;
            d.active().connected = false;
            d.active().stopped = false;
            deliver_worker(d, cx);
        });
        assert!(!ui.has(Find::key("error")));
        assert!(!ui.has(Find::key("record")));
        assert_eq!(ui.find(Find::key("session-state")).text, "Link lost");
        ui.click(Find::key("board-menu"));
        assert!(ui.find(Find::key("disconnect")).is_disabled);
        ui.key(Key::Escape);
        ui.update(|d, cx| {
            d.active().connected = true;
            deliver_worker(d, cx);
        });
        assert_eq!(ui.find(Find::key("session-state")).text, "Live");
        assert!(ui.has(Find::key("record")));
        assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
    }

    #[test]
    fn a_gap_then_terminal_readers_update_the_strip_without_another_event() {
        let mut ui = TestUi::new(demo_desk(), [960., 660.]);
        let deliver = |ui: &mut TestUi<Desk>| {
            let start = web_time::Instant::now();
            while !ui.read(|d| d.pump.pending()) {
                assert!(
                    start.elapsed() < web_time::Duration::from_secs(3),
                    "reader timeout"
                );
                std::thread::sleep(web_time::Duration::from_millis(2));
            }
            ui.update(Desk::woken);
        };
        ui.read(|d| {
            d.tabs[0].work.rows[0]
                .buffer()
                .unwrap()
                .lock()
                .unwrap()
                .missing = 17
        });
        deliver(&mut ui);
        assert!(ui.has("17 missed"));
        ui.read(|d| {
            for row in &d.tabs[0].work.rows {
                row.buffer().unwrap().lock().unwrap().end =
                    Some(Err(verlet_core::Error::InvalidMetadata("reader failed")));
            }
        });
        deliver(&mut ui);
        assert!(ui.has("2 failed"));
        assert!(ui.find(Find::key("record")).is_disabled);
        assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
    }

    #[test]
    fn browser_controls_follow_the_current_layout_on_mount_and_resize() {
        let mut desk = demo_desk();
        desk.change_panels(|panels| {
            panels.set_tuning(true);
            panels.show(Panel::Tuning);
        });
        let mut ui = TestUi::new(desk, [960., 660.]);
        for (width, browser) in [(960., false), (1280., true), (960., false)] {
            ui.resize([width, 660.]);
            ui.settle();
            assert_eq!(
                ui.find(Find::key("toggle-browser")).checked,
                Some(browser.into())
            );
            ui.click(Find::key("panels-menu"));
            assert_eq!(
                ui.find(Find::key("panel-browser")).checked,
                Some(browser.into())
            );
            assert_eq!(
                ui.find(Find::key("panel-tuning")).checked,
                Some(true.into())
            );
            ui.key(Key::Escape);
        }
        assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
    }

    #[test]
    fn a_single_session_bar_ends_where_the_dock_starts() {
        let mut ui = crate::tests::rendered(demo_desk(), [760., 560.]);
        for width in [760., 960., 1440.] {
            ui.resize([width, 560.]);
            ui.settle();
            // On Windows, the menu bar is above it.
            let [x, top, w, h] = ui.find(Find::key("session-bar")).rect;
            assert_eq!([x, w, h], [0., width, BAR]);
            assert!(!ui.has(Find::key("session-row")));
            assert_eq!(ui.find((Role::Tab, "Analysis")).rect[1], top + BAR);
        }
        assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
    }

    #[test]
    fn widening_the_window_closes_more_and_restores_the_buttons() {
        let mut ui = TestUi::new(demo_desk(), [960., 660.]);
        ui.click(Find::key("more-menu"));
        assert!(ui.has(Find::key("menu")));
        ui.resize([1440., 900.]);
        ui.settle();
        assert!(!ui.has(Find::key("more-menu")));
        assert!(!ui.has(Find::key("menu")));
        assert!(ui.read(|d| d.menu.is_none()));
        for key in ["workspace", "share", "settings"] {
            assert!(ui.has(Find::key(key)));
        }
        ui.resize([960., 660.]);
        ui.settle();
        assert!(!ui.has(Find::key("menu")));
        ui.click(Find::key("more-menu"));
        assert!(ui.has(Find::key("menu")));
        assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
    }
}
