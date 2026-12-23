//! The two bars above the dock and their menus. The first bar holds files and
//! the app. The second one states the session and holds what acts on it.
use super::*;
use crate::{
    hardware::{ConnectionPage, tools::Tool},
    media::Playback,
    workspace::Page,
};
use rxui::{
    AnchorHandle, Command, Context, Overlay, Shortcut, menu, menu_item, menu_separator, popover,
};
use verlet_ui::style::{compact_button, count};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Menu {
    /// Starts or opens something.
    Open,
    /// Acts on the attached board.
    Board,
    Panels,
}

/// Where the open menu hangs.
#[derive(Default)]
pub(super) struct Anchors {
    open: AnchorHandle,
    board: AnchorHandle,
    panels: AnchorHandle,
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

    fn color(self) -> C {
        match self {
            Self::Live => C::Success,
            Self::Frozen => C::Focus,
            Self::LinkLost => C::Danger,
            Self::Disconnected => C::TextMuted,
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

struct Choose;
impl Command for Choose {}

/// A menu row. Choosing it closes the menu first.
fn item(
    cx: Ui<'_, '_>,
    key: &'static str,
    title: &str,
    enabled: bool,
    run: impl Fn(&mut Desk, &mut Context<'_, Desk>) + 'static,
) -> Element {
    menu_item(
        &cx.command(Choose, move |app: &mut Desk, _, cx| {
            app.menu = None;
            run(app, cx);
        })
        .label(title)
        .enabled(enabled),
    )
    .into_element()
    .key(key)
}

fn section(title: &str) -> Element {
    small(title)
        .font_size(11.)
        .padding_x(8.)
        .layout(|s| s.padding.top = rxui::taffy::prelude::length(6.))
}

fn state_mark(title: &str, color: C) -> Element {
    line()
        .flex_shrink(0.)
        .layout(|s| s.margin.right = rxui::taffy::prelude::length(4.))
        .key("session-state")
        .accessibility_role(rxui::SemanticRole::Status)
        .accessibility_label(title)
        .accessibility_live(rxui::LivePoliteness::Polite)
        .child(dot(color))
        .child(
            label(title)
                .font_weight(FontWeight::SEMIBOLD)
                .font_size(13.),
        )
}

fn bar() -> Element {
    line()
        .fill_width()
        .height(36.)
        .gap(4.)
        .padding_left(12.)
        .padding_right(10.)
        .flex_shrink(0.)
        .background(C::Surface)
        .border_bottom(1.)
        .border_color(C::Divider)
        .key("session-bar")
}

fn menu_button(
    cx: Ui<'_, '_>,
    title: &str,
    key: &'static str,
    which: Menu,
    open: Option<Menu>,
    anchor: &AnchorHandle,
) -> Element {
    quiet(title)
        .trailing_icon(Icon::CHEVRON_DOWN)
        .key(key)
        .flex_shrink(0.)
        .accessibility_expanded(open == Some(which))
        .anchor_handle(anchor.clone())
        .on_click(cx.listener(move |app, _, _| app.toggle_menu(which)))
}

impl Desk {
    fn toggle_menu(&mut self, menu: Menu) {
        self.menu = (self.menu != Some(menu)).then_some(menu);
    }

    fn open_connect(&mut self, page: ConnectionPage, cx: &mut Context<'_, Self>) {
        if self.bench().is_some() && page == ConnectionPage::Swd {
            self.choose_bench_probe(cx);
            return;
        }
        self.setup = Some(crate::hardware::Setup::for_connection(page));
        match page {
            ConnectionPage::Join => self.list_sessions(cx),
            _ => self.scan_probes(cx),
        }
    }

    fn can_connect(&self) -> bool {
        self.opening.is_none()
            && self
                .bench()
                .is_none_or(|b| b.count() > 0 && b.editing.is_none())
    }

    pub(super) fn top_bar(&self, cx: Ui<'_, '_>, anchors: &Anchors) -> Element {
        let busy = self.opening.is_some();
        let mut tabs = line().gap(2.).scroll_x().min_width(0.).key("session-tabs");
        let tab_name = |tab: &'_ Tab| -> String {
            let work = &tab.work;
            let target = work.session.target().id.as_str();
            work.charts.document.name().unwrap_or(target).to_owned()
        };
        let close = |key: &'static str, title: &str| {
            icon_button(Icon::X)
                .size(22., 22.)
                .key(key)
                .accessibility_label(title)
        };
        // A tab in front carries its own close button.
        let entry = |button: Element, front: bool, close: Option<Element>| {
            let mut item = line().gap(0.).flex_shrink(0.).radius(7.).child(button);
            if front {
                item = item
                    .background(C::RowSelectedInactive)
                    .padding_right(3.)
                    .children(close);
            }
            item
        };
        for (i, tab) in self.tabs.iter().enumerate() {
            let name = tab_name(tab);
            // The session ID only tells apart tabs that share a name or a session.
            let title = if self.tabs.iter().filter(|t| tab_name(t) == name).count() > 1 {
                format!("{name}   ·   {}", tab.work.id)
            } else {
                name
            };
            let front = self.dashboard.offline.is_none()
                && self.media.selected.is_none()
                && i == self.current;
            let sid = tab.work.id;
            let shared = self.tabs.iter().filter(|t| t.work.id == sid).count() > 1;
            let capturing = self.media.job.as_ref().is_some_and(|j| j.session == sid);
            let button = button(
                line().child(dot(tab.state().color())).child(
                    label(title.clone())
                        .font_size(13.)
                        .font_weight(FontWeight::MEDIUM),
                ),
            )
            .height(28.)
            .padding_y(0.)
            .justify_content(JustifyContent::CENTER)
            .accessibility_label(title)
            .key(format!("live-{i}"))
            .variant(ButtonVariant::Quiet)
            .color(if front { C::Text } else { C::TextMuted })
            .on_click(cx.listener(move |app, _, _| {
                app.dashboard.offline = None;
                app.media.selected = None;
                app.current = i;
                app.refresh();
            }));
            let close = close("close", "Close workspace")
                .disabled(capturing && !shared)
                .on_click(cx.listener(|app, _, _| app.close()));
            tabs = tabs.child(entry(button, front, Some(close)));
        }
        for (i, b) in self.dashboard.benches.iter().enumerate() {
            let front = self.dashboard.offline == Some(i);
            let button = quiet(format!(
                "{}{}   ·   Offline",
                b.loaded.file.name,
                if b.dirty { " *" } else { "" }
            ))
            .key(format!("bench-{i}"))
            .color(if front { C::Text } else { C::TextMuted })
            .on_click(cx.listener(move |app, _, _| {
                app.media.selected = None;
                app.dashboard.offline = Some(i);
            }));
            let close = close("close-bench", "Close offline workspace").on_click(cx.listener(
                |app, _, _| {
                    if let Some(i) = app.dashboard.offline.take() {
                        app.dashboard.benches.remove(i);
                        app.dashboard.offline = app
                            .dashboard
                            .benches
                            .len()
                            .checked_sub(1)
                            .map(|last| i.min(last));
                    }
                },
            ));
            tabs = tabs.child(entry(button, front, Some(close)));
        }
        for (i, file) in self.media.files.iter().enumerate() {
            let front = self.media.selected == Some(i);
            let button = quiet(file.charts.document.name().unwrap_or(&file.name).to_owned())
                .leading_icon(Icon::PLAY)
                .key(format!("file-{i}"))
                .color(if front { C::Text } else { C::TextMuted })
                .on_click(cx.listener(move |app, _, _| {
                    app.dashboard.offline = None;
                    app.media.selected = Some(i)
                }));
            let close =
                close("close-file", "Close recording").on_click(cx.listener(move |app, _, _| {
                    app.media.files.remove(i);
                    app.media.selected =
                        app.media.files.len().checked_sub(1).map(|last| i.min(last));
                    app.refresh();
                }));
            tabs = tabs.child(entry(button, front, Some(close)));
        }
        let shared = self.inspection.is_some();
        let share = quiet(if shared { "Sharing" } else { "Share" })
            .key("share")
            .flex_shrink(0.)
            .on_click(cx.listener(|app, _, _| app.show_page(Page::Share)));
        line()
            .fill_width()
            .height(40.)
            .gap(6.)
            .padding_x(10.)
            .flex_shrink(0.)
            .background(C::Surface)
            .child(icon(style::MARK.clone()).size(22., 22.))
            .child(
                label("Verlet")
                    .font_weight(FontWeight::BOLD)
                    .font_size(15.)
                    .layout(|s| s.margin.right = rxui::taffy::prelude::length(8.))
                    .flex_shrink(0.),
            )
            .child(tabs)
            .child(
                icon_button(Icon::PLUS)
                    .size(26., 26.)
                    .key("open-menu")
                    .accessibility_label("New session or file")
                    .accessibility_expanded(self.menu == Some(Menu::Open))
                    .anchor_handle(anchors.open.clone())
                    .on_click(cx.listener(|app, _, _| app.toggle_menu(Menu::Open))),
            )
            .children(busy.then(|| small("Opening…").key("opening")))
            .child(spacer())
            .child(
                quiet("Workspace")
                    .key("workspace")
                    .flex_shrink(0.)
                    .disabled(busy)
                    .on_click(cx.listener(|app, _, _| app.show_page(Page::Workspace))),
            )
            .child(rxui::tooltip(
                cx,
                if shared {
                    share.color(C::Warning)
                } else {
                    share
                },
                if shared {
                    "Apps running as you can write parameters on every connected target."
                } else {
                    "Let other apps on this computer use these tabs"
                },
            ))
            .child(
                icon_button(Icon::SETTINGS)
                    .size(26., 26.)
                    .key("settings")
                    .accessibility_label("Settings")
                    .on_click(cx.listener(|app, _, _| app.show_page(Page::Settings))),
            )
    }

    /// The end of a session bar: the running capture, or the button for one.
    fn capture(&self, cx: Ui<'_, '_>) -> Option<Element> {
        if let Some(job) = &self.media.job {
            let seconds = job.start.elapsed().as_secs();
            let title = if job.stopping() {
                "Saving…".into()
            } else {
                format!("{}:{:02}   Stop", seconds / 60, seconds % 60)
            };
            return Some(
                button(
                    line()
                        .gap(7.)
                        .child(dot(C::Danger))
                        .child(mono(title).font_size(12.)),
                )
                .key("stop-record")
                .height(26.)
                .padding_y(0.)
                .justify_content(JustifyContent::CENTER)
                .flex_shrink(0.)
                .border(1., C::Danger)
                .accessibility_label("Stop recording")
                .accessibility_description(format!("Recording to {}", job.path.display()))
                .disabled(job.stopping())
                .on_click(cx.listener(|app, _, _| {
                    if let Some(job) = &app.media.job {
                        job.stop();
                    }
                })),
            );
        }
        let tab = self.tabs.get(self.current)?;
        (tab.connected && self.board_is_live()).then(|| {
            compact_button("Record")
                .key("record")
                .flex_shrink(0.)
                .disabled(!tab.work.rows.iter().any(Row::running))
                .on_click(
                    cx.listener(|app, _, cx| app.request_watch_action(WatchAction::Record, cx)),
                )
        })
    }

    /// What just happened, or what is going on. An error always wins.
    fn message(&self, cx: Ui<'_, '_>, error: Option<&str>, idle: Element) -> Element {
        if let Some(error) = error {
            return grow(line())
                .gap(2.)
                .child(failure(cx, error))
                .child(dismiss_error(cx));
        }
        let text = |text: String| {
            grow(rxui::tooltip(
                cx,
                small(text.clone()).text_overflow(TextOverflow::Ellipsis),
                text,
            ))
        };
        if let Some(job) = &self.media.job {
            let name = job.path.file_name().unwrap_or_default().to_string_lossy();
            return text(format!("Recording {name}"));
        }
        if let Some(message) = &self.media.saved {
            let mut row = grow(line()).gap(2.).child(text(message.clone()));
            if let Some(path) = self.media.recorded.clone() {
                row = row.child(
                    quiet("Open replay")
                        .key("open-recorded")
                        .flex_shrink(0.)
                        .disabled(self.opening.is_some())
                        .on_click(cx.listener(move |app, _, cx| app.open_path(path.clone(), cx))),
                );
            }
            return row;
        }
        grow(idle)
    }

    pub(super) fn session_bar(
        &self,
        cx: Ui<'_, '_>,
        tab: &Tab,
        actions: &Actions,
        anchors: &Anchors,
    ) -> Element {
        let work = &tab.work;
        let session = &work.session;
        let state = tab.state();
        let mut bar = bar().child(state_mark(state.title(), state.color()));
        let fact = |text: String| small(text).padding_x(6.).flex_shrink(0.);
        if let Some(chip) = session
            .chip()
            .or_else(|| work.board.as_ref().map(|b| b.chip.as_str()))
        {
            bar = bar.child(fact(chip.to_owned()));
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
            let mut speed_button = toggle(
                if debug {
                    format!("Debug · {speed} kHz")
                } else {
                    format!("SWD {speed} kHz")
                },
                tab.show_diagnostics && inspect,
            )
            .key("probe-diagnostics")
            .padding_x(6.)
            .flex_shrink(0.)
            .accessibility_label(format!("Probe diagnostics, {mode}, {speed} kHz"))
            .disabled(!inspect)
            .on_click(cx.listener(|app, _, _| app.active().open_entry(Entry::Probe)));
            if debug {
                speed_button = speed_button.color(C::Warning);
            }
            bar = bar
                .child(rxui::tooltip(
                    cx,
                    speed_button,
                    match (actions.has(Entry::Probe), debug) {
                        (false, _) => "This session reports no probe diagnostics.",
                        (_, true) => "Debug attachment. It can halt the core.",
                        _ => "Probe driver, throughput and sample rates",
                    },
                ))
                .child(
                    firmware_status(cx, tab, actions)
                        .padding_x(6.)
                        .flex_shrink(0.),
                );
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
            bar = bar.child(rxui::tooltip(
                cx,
                fact(
                    if s.owner() {
                        "Private service"
                    } else {
                        "Joined service"
                    }
                    .into(),
                ),
                detail,
            ));
        }
        let missing = work
            .rows
            .iter()
            .fold(0u64, |n, row| n.saturating_add(row.missing));
        if missing > 0 {
            bar = bar.child(fact(format!("{missing} missed")).color(C::Warning));
        }
        let failed = work.rows.iter().filter(|r| r.failure.is_some()).count();
        if failed > 0 {
            bar = bar.child(fact(format!("{failed} failed")).color(C::Danger));
        }
        let idle = match state {
            State::Frozen => small("Values keep updating"),
            State::LinkLost => small("Charts and drafts stay here."),
            State::Live | State::Disconnected => row(),
        };
        let error = self.error.as_deref().or(tab.error.as_deref());
        bar = bar.child(self.message(cx, error, idle.text_overflow(TextOverflow::Ellipsis)));
        if !tab.connected {
            bar = bar.children(self.recovery(cx, tab));
        }
        bar.child(menu_button(
            cx,
            "Board",
            "board-menu",
            Menu::Board,
            self.menu,
            &anchors.board,
        ))
        .child(menu_button(
            cx,
            "Panels",
            "panels-menu",
            Menu::Panels,
            self.menu,
            &anchors.panels,
        ))
        .children(self.capture(cx))
    }

    /// The way back from a lost session, which depends on who owns it.
    fn recovery(&self, cx: Ui<'_, '_>, tab: &Tab) -> Option<Element> {
        let session = &tab.work.session;
        let busy = self.opening.is_some();
        if session.remote().is_some_and(|remote| !remote.owner()) {
            // Another client owns the probe. This desktop can only look for it.
            return Some(
                compact_button("Rejoin…")
                    .key("rejoin")
                    .flex_shrink(0.)
                    .disabled(busy)
                    .on_click(cx.listener(|app, _, cx| app.open_connect(ConnectionPage::Join, cx))),
            );
        }
        tab.work.board.as_ref()?;
        let saved = tab.work.charts.document.loaded.is_some();
        Some(
            compact_button(match (busy, saved) {
                (true, _) => "Reconnecting…",
                (false, true) => "Reconnect…",
                (false, false) => "Reconnect",
            })
            .key("reconnect")
            .flex_shrink(0.)
            .variant(ButtonVariant::Primary)
            .disabled(busy)
            .on_click(cx.listener(move |app, _, cx| {
                if saved {
                    app.review_workspace(cx);
                } else {
                    app.reconnect(cx);
                }
            })),
        )
    }

    pub(super) fn replay_bar(&self, cx: Ui<'_, '_>, file: &Playback, anchors: &Anchors) -> Element {
        let recording = &file.recording;
        let mut facts = Vec::new();
        if !recording.streams().is_empty() {
            facts.push(count(recording.streams().len() as u64, "stream"));
        }
        let writes = recording
            .changes()
            .iter()
            .filter(|c| matches!(c.kind, verlet_recording::ChangeKind::Write(_)))
            .count();
        if writes > 0 {
            facts.push(count(writes as u64, "write"));
        }
        if let Some(trace) = recording.trace() {
            facts.push(format!(
                "{} from {}",
                count(trace.records().len() as u64, "task record"),
                trace.target()
            ));
        }
        let mut bar = bar().child(state_mark("Replay", C::Focus));
        for fact in facts {
            bar = bar.child(small(fact).padding_x(6.).flex_shrink(0.));
        }
        let ended = file.diagnostic();
        let idle = match &ended {
            Some(text) => failure(cx, text),
            None => small("Read only"),
        };
        bar.child(self.message(cx, self.error.as_deref(), idle))
            .children((!file.tracks.is_empty()).then(|| {
                menu_button(
                    cx,
                    "Panels",
                    "panels-menu",
                    Menu::Panels,
                    self.menu,
                    &anchors.panels,
                )
            }))
            .children(self.media.job.as_ref().and_then(|_| self.capture(cx)))
    }

    /// The open menu, below the button that opened it.
    pub(super) fn open_menu(&self, cx: Ui<'_, '_>, anchors: &Anchors) -> Option<Overlay> {
        let which = self.menu?;
        let live = self.board_is_live().then(|| &self.tabs[self.current]);
        let (anchor, width, content) = match which {
            Menu::Open => (&anchors.open, 226., self.open_items(cx)),
            Menu::Board => (&anchors.board, 212., self.board_items(cx, live?)),
            Menu::Panels => (&anchors.panels, 186., self.panel_items(cx)?),
        };
        Some(
            popover(anchor.clone(), content.fill_width())
                .key("menu")
                .width(width)
                .placement(match which {
                    Menu::Open => rxui::PopoverPlacement::BottomStart,
                    _ => rxui::PopoverPlacement::BottomEnd,
                })
                .on_dismiss(cx.listener(|app, _, _| app.menu = None)),
        )
    }

    fn open_items(&self, cx: Ui<'_, '_>) -> Element {
        let ready = self.opening.is_none();
        let file = menu_item(
            &cx.command(Choose, |app: &mut Desk, _, cx| {
                app.menu = None;
                app.pick_file(cx);
            })
            .label("Open file…")
            .shortcut(Shortcut::primary("o"))
            .enabled(ready),
        )
        .into_element()
        .accessibility_description(
            "Open a recording, workspace, experiment, parameter set or firmware ELF",
        )
        .key("open-file");
        let list = menu()
            .child(item(
                cx,
                "open-probe",
                "Connect a board…",
                self.can_connect(),
                |app, cx| app.open_connect(ConnectionPage::Swd, cx),
            ))
            .child(item(
                cx,
                "join-session",
                "Join a session…",
                ready,
                |app, cx| app.open_connect(ConnectionPage::Join, cx),
            ))
            .child(menu_separator())
            .child(file)
            .child(item(
                cx,
                "compare-runs",
                "Compare recorded runs…",
                ready,
                |app, cx| app.compare_runs(None, cx),
            ))
            .child(item(
                cx,
                "offline-sets",
                "Compare parameter sets…",
                true,
                |app, _| app.offline_sets.show = true,
            ));
        // An empty window offers the demos itself.
        #[cfg(any(feature = "mock", test))]
        let list = if self.tabs.is_empty() && self.board().is_none() && self.bench().is_none() {
            list
        } else {
            list.child(menu_separator())
                .child(item(cx, "new", "Demo", ready, |app, cx| {
                    app.open(false, cx)
                }))
                .child(item(
                    cx,
                    "new-tuning",
                    "PI tuning demo",
                    ready,
                    |app, cx| app.open(true, cx),
                ))
                .child(item(
                    cx,
                    "new-mock-board",
                    "Mock board",
                    ready,
                    |app, cx| app.open_mock_board(cx),
                ))
                .child(item(
                    cx,
                    "new-profile",
                    "Mock profile…",
                    ready,
                    |app, cx| app.pick_profile(cx),
                ))
        };
        list
    }

    fn board_items(&self, cx: Ui<'_, '_>, tab: &Tab) -> Element {
        let session = &tab.work.session;
        let mut list = menu();
        if session.supports_board_tools() {
            let on = tab.connected;
            let tool = |key: &'static str, tool: Tool| {
                let title = match tool {
                    Tool::Verify => "Verify flash…".to_owned(),
                    tool => format!("{}…", tool.label()),
                };
                item(cx, key, &title, on, move |app, cx| {
                    if app.setup.is_some() {
                        return;
                    }
                    app.open_session_board(Some(tool));
                    if tool.no_inputs() {
                        app.review_board(cx);
                    }
                })
            };
            list = list
                .child(section("Core keeps running"))
                .child(tool("board-memory", Tool::Memory))
                .child(tool("board-read-register", Tool::Register))
                .child(tool("board-faults", Tool::Faults))
                .child(tool("board-verify", Tool::Verify))
                .child(menu_separator())
                .child(section("Can halt the core"))
                .child(tool("board-inspect", Tool::Inspect))
                .child(tool("board-backtrace", Tool::Backtrace))
                .child(menu_separator())
                .child(section("Changes the board"))
                .child(tool("board-run", Tool::Run))
                .child(tool("board-reset", Tool::Reset))
                .child(tool("board-reset-halt", Tool::ResetHalt))
                .child(tool("board-flash", Tool::Flash))
                .child(menu_separator())
                .child(item(
                    cx,
                    "board-build",
                    "Build firmware…",
                    on,
                    |app, _| {
                        app.open_session_board(Some(Tool::Flash));
                        app.open_build();
                    },
                ));
        }
        if tab.work.board.is_some() {
            list = list.child(item(
                cx,
                "add-memory",
                "Add symbols or address…",
                tab.connected,
                |app, _| app.browse_symbols(),
            ));
        }
        let sid = tab.work.id;
        let shared = self.tabs.iter().filter(|t| t.work.id == sid).count() > 1;
        let capturing = self.media.job.as_ref().is_some_and(|j| j.session == sid);
        list.child(item(
            cx,
            "disconnect",
            if shared {
                "Disconnect…"
            } else {
                "Disconnect"
            },
            tab.connected && !capturing,
            move |app, _| {
                if shared {
                    app.show_page(Page::Workspace);
                    app.dashboard.disconnect = Some(sid);
                } else {
                    app.disconnect(sid);
                }
            },
        ))
    }

    fn panel_items(&self, cx: Ui<'_, '_>) -> Option<Element> {
        let board = self.board()?;
        let dock = &board.charts().document.dock;
        let check = |mut row: rxui::MenuItem, on: bool| {
            if on {
                row = row.icon(Icon::CHECK);
            }
            row.into_element().accessibility_checked(on)
        };
        let mut list = menu();
        for panel in Panel::EACH.into_iter().filter(|p| dock.has(*p)) {
            let action = cx
                .command(Choose, move |app: &mut Desk, _, _| {
                    app.menu = None;
                    app.change_panels(|dock| dock.toggle(panel));
                })
                .label(panel.title());
            list = list.child(
                check(menu_item(&action), dock.visible(panel))
                    .key(format!("panel-{}", panel.title().to_lowercase())),
            );
        }
        if let crate::workspace::Active::Live(work) = board {
            let tab = &self.tabs[self.current];
            let on = tab.tasks.is_some();
            if on || crate::tasks::available(&work.session, &work.session.actions()) {
                let action = cx
                    .command(Choose, |app: &mut Desk, _, _| {
                        app.menu = None;
                        app.toggle_tasks();
                    })
                    .label("Tasks");
                list = list.child(check(menu_item(&action), on).key("tasks-toggle"));
            }
        }
        Some(list.child(menu_separator()).child(item(
            cx,
            "reset-panels",
            "Reset panels",
            true,
            |app, _| app.change_panels(Panels::reset),
        )))
    }

    /// What an empty window offers.
    pub(super) fn welcome(&self, cx: Ui<'_, '_>) -> Element {
        let ready = self.opening.is_none();
        let empty = grow(
            panel()
                .gap(12.)
                .align_items(AlignItems::CENTER)
                .justify_content(JustifyContent::CENTER),
        )
        .child(heading("No open sessions"))
        .children(
            self.error
                .as_ref()
                .map(|e| small(e.clone()).color(C::Danger).selectable(true)),
        )
        .child(
            line()
                .child(
                    button("Connect a board…")
                        .key("welcome-connect")
                        .variant(ButtonVariant::Primary)
                        .disabled(!ready)
                        .on_click(
                            cx.listener(|app, _, cx| app.open_connect(ConnectionPage::Swd, cx)),
                        ),
                )
                .child(
                    button("Open file…")
                        .key("welcome-open")
                        .disabled(!ready)
                        .on_click(cx.listener(|app, _, cx| app.pick_file(cx))),
                ),
        );
        #[cfg(any(feature = "mock", test))]
        let empty = {
            let demo = |key: &'static str, title: &str| quiet(title).key(key).disabled(!ready);
            empty.child(
                line()
                    .gap(4.)
                    .child(
                        demo("new", "Demo").on_click(cx.listener(|app, _, cx| app.open(false, cx))),
                    )
                    .child(
                        demo("new-tuning", "PI tuning demo")
                            .on_click(cx.listener(|app, _, cx| app.open(true, cx))),
                    )
                    .child(
                        demo("new-mock-board", "Mock board")
                            .on_click(cx.listener(|app, _, cx| app.open_mock_board(cx))),
                    )
                    .child(
                        demo("new-profile", "Mock profile…")
                            .on_click(cx.listener(|app, _, cx| app.pick_profile(cx))),
                    ),
            )
        };
        empty
    }
}
