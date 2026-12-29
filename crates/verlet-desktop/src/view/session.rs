//! The bar above the dock and its menus. It holds the open files, the app and
//! what acts on the session in front. A second row takes what does not fit.
use super::*;
use crate::{
    browse::Filter,
    hardware::{ConnectionPage, tools::Tool},
    media::Playback,
    workspace::Page,
};
use rxui::{AnchorHandle, Context, Overlay, popover};
use verlet_ui::style::{compact_button, count};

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

/// Where the open menu hangs.
#[derive(Default)]
pub(super) struct Anchors {
    open: AnchorHandle,
    board: AnchorHandle,
    panels: AnchorHandle,
    pub(super) filter: AnchorHandle,
    more: AnchorHandle,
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

fn menu_separator() -> rxui::Separator {
    rxui::separator().horizontal().margin_y(4.)
}

fn item(
    cx: Ui<'_, '_>,
    key: impl Into<Key>,
    title: &str,
    enabled: bool,
    run: impl Fn(&mut Desk, &mut Context<'_, Desk>) + 'static,
) -> Element {
    action_row(title, None)
        .key(key)
        .disabled(!enabled)
        .on_click(cx.listener(move |app, _, cx| {
            app.menu = None;
            run(app, cx);
        }))
}

fn check(
    cx: Ui<'_, '_>,
    title: &str,
    on: bool,
    run: impl Fn(&mut Desk, &mut Context<'_, Desk>) + 'static,
) -> Element {
    action_row(title, on.then(|| icon(Icon::CHECK)))
        .accessibility_role(rxui::SemanticRole::MenuItemCheckBox)
        .accessibility_checked(on)
        .on_click(cx.listener(move |app, _, cx| {
            app.menu = None;
            run(app, cx);
        }))
}

fn section(title: &str) -> Element {
    small(title).font_size(11.).padding_x(8.).padding_top(6.)
}

/// The state of the session in front. A live one needs no emphasis.
fn state_mark(title: &str, color: C) -> Element {
    small(title)
        .flex_shrink(0.)
        .padding_x(4.)
        .key("session-state")
        .accessibility_role(rxui::SemanticRole::Status)
        .accessibility_label(title)
        .accessibility_live(rxui::LivePoliteness::Polite)
        .color(color)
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

/// Something the bar says about the session.
struct Fact {
    element: Element,
    width: f32,
    /// Leaves the bar when there is no room. The second row still shows it.
    optional: bool,
}

/// What a session adds to the bar.
#[derive(Default)]
struct Strip {
    facts: Vec<Fact>,
    /// Takes the free space, with the least width it can use.
    notice: Option<(Element, f32)>,
    /// Menus and buttons, with their width.
    actions: Vec<(Element, f32)>,
}

impl Strip {
    fn fact(&mut self, element: Element, width: f32, optional: bool) {
        let element = element
            .padding_x(6.)
            .flex_shrink(if optional { 1. } else { 0. });
        self.facts.push(Fact {
            element,
            width: width + 16.,
            optional,
        });
    }

    /// Says when the watches no longer match the running capture.
    fn changes(&mut self, cx: Ui<'_, '_>, job: &crate::media::Job, work: &crate::Workspace) {
        let changes = job.changes(work);
        let unsaved = changes.missing.len() + changes.changed.len();
        let (text, color) = if unsaved > 0 {
            (format!("{unsaved} not recorded"), C::Warning)
        } else if !changes.extra.is_empty() {
            let extra = changes.extra.len();
            (format!("{extra} still recorded"), C::TextMuted)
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
        let fact = small(text)
            .key("recording-changes")
            .color(color)
            .accessibility_description(detail.clone());
        self.fact(rxui::tooltip(cx, fact, detail), width, false);
    }

    /// The width of everything that has to stay in view.
    fn width(&self) -> f32 {
        let facts = self.facts.iter().filter(|f| !f.optional);
        facts.map(|f| f.width).sum::<f32>() + self.actions.iter().map(|a| a.1 + 4.).sum::<f32>()
    }
}

fn second_row() -> Element {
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
        .key("session-row")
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
    pub(super) fn toggle_menu(&mut self, menu: Menu) {
        self.menu = (self.menu != Some(menu)).then_some(menu);
    }

    pub(super) fn open_connect(&mut self, page: ConnectionPage, cx: &mut Context<'_, Self>) {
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

    /// The bar, and the row below it when the session needs one.
    pub(super) fn chrome(&self, cx: Ui<'_, '_>, anchors: &Anchors) -> (Element, Option<Element>) {
        let busy = self.opening.is_some();
        let window = cx.window_size()[0];
        let home = self.on_home();
        let state = match self.board().filter(|_| !home) {
            Some(crate::workspace::Active::Replay(_)) => Some(("Replay", C::TextMuted)),
            Some(crate::workspace::Active::Live(_)) => {
                let state = self.tabs[self.current].state();
                Some((
                    state.title(),
                    match state {
                        State::Live => C::TextMuted,
                        state => state.color(),
                    },
                ))
            }
            None => None,
        };
        // The mark, the button for a new tab and the padding.
        let mut used = 90.;
        // Many tabs give way first. Nothing else in the bar may leave the window.
        let mut tabs = line()
            .gap(2.)
            .scroll_x()
            .flex_shrink(1.)
            .min_width(0.)
            .key("session-tabs");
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
        // A tab in front keeps its whole name and carries its own close button.
        // The others share what is left before the strip scrolls.
        let mut entry = |button: Element, front: bool, close: Option<Element>, title: String| {
            let item = line().gap(0.).radius(7.);
            let name = title.chars().count() as f32 * 7.2 + 36.;
            used += if front { name + 28. } else { name.min(120.) };
            if front {
                used += state.map_or(0., |(title, _)| width_of(title) + 8.);
                return item
                    .background(C::RowSelectedInactive)
                    .padding_right(3.)
                    .child(button)
                    .children(state.map(|(title, color)| state_mark(title, color)))
                    .children(close);
            }
            item.flex_shrink(1.).min_width(72.).child(rxui::tooltip(
                cx,
                button.flex_shrink(1.).min_width(0.),
                title,
            ))
        };
        for (i, tab) in self.tabs.iter().enumerate() {
            let name = tab_name(tab);
            // The session ID only tells apart tabs that share a name or a session.
            let title = if self.tabs.iter().filter(|t| tab_name(t) == name).count() > 1 {
                format!("{name}   ·   {}", tab.work.id)
            } else {
                name
            };
            let front = !self.on_home()
                && self.dashboard.offline.is_none()
                && self.media.selected.is_none()
                && i == self.current;

            let button = button(
                line()
                    .min_width(0.)
                    .flex_shrink(1.)
                    .child(dot(tab.state().color()))
                    .child(
                        label(title.clone())
                            .font_size(13.)
                            .font_weight(FontWeight::MEDIUM)
                            .flex_shrink(1.)
                            .min_width(0.)
                            .text_overflow(TextOverflow::Ellipsis),
                    ),
            )
            .height(28.)
            .padding_y(0.)
            .justify_content(JustifyContent::CENTER)
            .accessibility_label(title.clone())
            .key(format!("live-{i}"))
            .variant(ButtonVariant::Quiet)
            .color(if front { C::Text } else { C::TextMuted })
            .on_click(cx.listener(move |app, _, _| {
                app.home = false;
                app.dashboard.offline = None;
                app.media.selected = None;
                app.current = i;
                app.refresh();
            }));
            let close = close("close", "Close workspace")
                .disabled(!self.can_close_tab())
                .on_click(cx.listener(|app, _, _| app.close_tab()));
            tabs = tabs.child(entry(button, front, Some(close), title));
        }
        for (i, b) in self.dashboard.benches.iter().enumerate() {
            let front = !self.on_home() && self.dashboard.offline == Some(i);
            let title = format!(
                "{}{}   ·   Offline",
                b.loaded.file.name,
                if b.dirty { " *" } else { "" }
            );
            let button = quiet(title.clone())
                .key(format!("bench-{i}"))
                .color(if front { C::Text } else { C::TextMuted })
                .on_click(cx.listener(move |app, _, _| {
                    app.media.selected = None;
                    app.home = false;
                    app.dashboard.offline = Some(i);
                }));
            let close = close("close-bench", "Close offline workspace")
                .on_click(cx.listener(|app, _, _| app.close_tab()));
            tabs = tabs.child(entry(button, front, Some(close), title));
        }
        for (i, file) in self.media.files.iter().enumerate() {
            let front = !self.on_home() && self.media.selected == Some(i);
            let title = file.charts.document.name().unwrap_or(&file.name).to_owned();
            let button = quiet(title.clone())
                .leading_icon(Icon::PLAY)
                .key(format!("file-{i}"))
                .color(if front { C::Text } else { C::TextMuted })
                .on_click(cx.listener(move |app, _, _| {
                    app.home = false;
                    app.dashboard.offline = None;
                    app.media.selected = Some(i)
                }));
            let close = close("close-file", "Close recording")
                .on_click(cx.listener(|app, _, _| app.close_tab()));
            tabs = tabs.child(entry(button, front, Some(close), title));
        }
        let shared = self.inspection.is_some();
        let roomy = home || window >= ROOMY;
        let mut app = Vec::new();
        if roomy && !home {
            app.push(
                quiet("Workspace")
                    .key("workspace")
                    .flex_shrink(0.)
                    .disabled(busy)
                    .on_click(cx.listener(|app, _, _| app.show_page(Page::Workspace))),
            );
            used += 90.;
        }
        // Sharing gives other apps access, so it never hides in a menu.
        if roomy || shared {
            let share = quiet(if shared { "Sharing" } else { "Share" })
                .key("share")
                .flex_shrink(0.)
                .on_click(cx.listener(|app, _, _| app.show_page(Page::Share)));
            app.push(rxui::tooltip(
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
            ));
            used += 70.;
        }
        if let Some(version) = self.prefs.update() {
            let title = format!("Update {version}");
            used += width_of(&title) + 30.;
            app.push(
                quiet(title)
                    .color(C::Focus)
                    .flex_shrink(0.)
                    .on_click(cx.listener(|app, _, _| app.show_page(Page::Settings))),
            );
        }
        app.push(if roomy {
            icon_button(Icon::SETTINGS)
                .size(26., 26.)
                .key("settings")
                .accessibility_label("Settings")
                .on_click(cx.listener(|app, _, _| app.show_page(Page::Settings)))
        } else {
            icon_button(Icon::ELLIPSIS)
                .size(26., 26.)
                .key("more-menu")
                .accessibility_label("Workspace, sharing and settings")
                .accessibility_expanded(self.menu == Some(Menu::More))
                .anchor_handle(anchors.more.clone())
                .on_click(cx.listener(|app, _, _| app.toggle_menu(Menu::More)))
        });
        used += 32.;
        let mut bar = line()
            .fill_width()
            .height(BAR)
            .gap(6.)
            .padding_x(10.)
            .flex_shrink(0.)
            .background(C::Surface)
            .border_bottom(1.)
            .border_color(C::Divider)
            .key("session-bar")
            .child(icon(style::MARK.clone()).size(22., 22.).flex_shrink(0.));
        if home {
            bar = bar.child(
                label("Verlet")
                    .font_weight(FontWeight::BOLD)
                    .font_size(15.)
                    .margin_right(8.)
                    .flex_shrink(0.),
            );
        } else if let Some(board) = self.board() {
            let on = board.charts().document.dock.visible(Panel::Browser);
            bar = bar.child(rxui::tooltip(
                cx,
                icon_button(Icon::PANEL_LEFT)
                    .size(26., 26.)
                    .flex_shrink(0.)
                    .key("toggle-browser")
                    .accessibility_label("Toggle browser")
                    .accessibility_checked(on)
                    .color(if on { C::Text } else { C::TextMuted })
                    .on_click(cx.listener(|app, _, _| app.change_panels(Panels::toggle_browser))),
                if on {
                    "Hide the Browser"
                } else {
                    "Show the Browser"
                },
            ));
            used += 32.;
        }
        bar = bar
            .child(tabs)
            .child(
                icon_button(Icon::PLUS)
                    .size(26., 26.)
                    .flex_shrink(0.)
                    .key("open-menu")
                    .accessibility_label("New session or file")
                    .accessibility_expanded(self.menu == Some(Menu::Open))
                    .anchor_handle(anchors.open.clone())
                    .on_click(cx.listener(|app, _, _| app.toggle_menu(Menu::Open))),
            )
            .children(busy.then(|| small("Opening…").flex_shrink(0.).key("opening")));
        if busy {
            used += 66.;
        }
        let Some(strip) = self.strip(cx, anchors).filter(|_| !home) else {
            return (bar.child(spacer()).children(app), None);
        };
        let mut room = window - used - strip.width();
        if room < 0. {
            let (message, actions) = (strip.notice.map(|n| n.0), strip.actions);
            let row = second_row()
                .children(strip.facts.into_iter().map(|f| f.element))
                .child(message.unwrap_or_else(spacer))
                .children(actions.into_iter().map(|a| a.0));
            return (bar.child(spacer()).children(app), Some(row));
        }
        // A notice without room moves down. Nothing in this bar moves with it.
        let (inline, below) = match strip.notice {
            Some((notice, least)) if room >= least => {
                room -= least;
                (Some(notice), None)
            }
            Some((notice, _)) => (None, Some(second_row().child(notice))),
            None => (None, None),
        };
        for fact in strip.facts {
            if fact.optional {
                if room < fact.width {
                    continue;
                }
                room -= fact.width;
            }
            bar = bar.child(fact.element);
        }
        bar = bar
            .child(inline.unwrap_or_else(spacer))
            .children(app)
            .children(strip.actions.into_iter().map(|a| a.0));
        (bar, below)
    }

    /// The end of the bar: the running capture, or the button for one.
    fn capture(&self, cx: Ui<'_, '_>) -> Option<(Element, f32)> {
        if let Some(job) = &self.media.job {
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
            return Some((
                rxui::tooltip(
                    cx,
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
                    .accessibility_description(detail.clone())
                    .disabled(job.stopping())
                    .on_click(cx.listener(|app, _, _| {
                        if let Some(job) = &app.media.job {
                            job.stop();
                        }
                    })),
                    detail,
                ),
                130.,
            ));
        }
        let tab = self.tabs.get(self.current)?;
        let offered = tab.connected && self.board_is_live() && !tab.work.session.viewer();
        offered.then(|| {
            let record = compact_button("Record")
                .key("record")
                .flex_shrink(0.)
                .disabled(!tab.work.rows.iter().any(Row::running))
                .on_click(
                    cx.listener(|app, _, cx| app.request_watch_action(WatchAction::Record, cx)),
                );
            (record, 68.)
        })
    }

    /// What just happened. An error always wins.
    fn notice(&self, cx: Ui<'_, '_>, error: Option<&str>) -> Option<(Element, f32)> {
        if let Some(error) = error {
            let row = grow(line())
                .min_width(160.)
                .gap(2.)
                .child(failure(cx, error))
                .children(self.recovery_button(cx, error))
                .child(dismiss_error(cx));
            return Some((row, NOTICE));
        }
        if self.media.job.is_some() {
            return None;
        }
        let message = self.media.saved.as_ref()?;
        let text = small(message.clone()).text_overflow(TextOverflow::Ellipsis);
        let mut row = grow(line())
            .gap(2.)
            .child(grow(rxui::tooltip(cx, text, message.clone())));
        let mut width = width_of(message).min(240.);
        if let Some(path) = self.media.recorded.clone() {
            width += 96.;
            row = row.child(
                quiet("Open replay")
                    .key("open-recorded")
                    .flex_shrink(0.)
                    .disabled(self.opening.is_some())
                    .on_click(cx.listener(move |app, _, cx| app.open_path(path.clone(), cx))),
            );
        }
        Some((row, width))
    }

    fn strip(&self, cx: Ui<'_, '_>, anchors: &Anchors) -> Option<Strip> {
        let mut strip = match self.board()? {
            crate::workspace::Active::Live(_) => {
                self.live_strip(cx, &self.tabs[self.current], anchors)
            }
            crate::workspace::Active::Replay(file) => self.replay_strip(cx, file, anchors),
        };
        if let Some(job) = &self.media.job {
            if let Some(crate::workspace::Active::Live(work)) = self.board() {
                strip.changes(cx, job, work);
            }
            let name = job.path.file_name().unwrap_or_default().to_string_lossy();
            let text = format!("Recording {name}");
            let width = width_of(&text).min(200.);
            strip.fact(
                rxui::tooltip(
                    cx,
                    small(text.clone())
                        .min_width(0.)
                        .text_overflow(TextOverflow::Ellipsis),
                    text,
                ),
                width,
                true,
            );
        }
        Some(strip)
    }

    fn live_strip(&self, cx: Ui<'_, '_>, tab: &Tab, anchors: &Anchors) -> Strip {
        let work = &tab.work;
        let session = &work.session;
        let actions = &session.actions();
        let mut strip = Strip::default();
        // A name that never changes gives way to everything else.
        let name = |text: &str| {
            small(text)
                .min_width(0.)
                .text_overflow(TextOverflow::Ellipsis)
        };
        let warning = |text: String, color: C| (width_of(&text), small(text).color(color));
        let missing = work
            .rows
            .iter()
            .fold(0u64, |n, row| n.saturating_add(row.missing));
        if missing > 0 {
            let (width, fact) = warning(format!("{missing} missed"), C::Warning);
            strip.fact(fact, width, false);
        }
        let failed = work.rows.iter().filter(|r| r.failure.is_some()).count();
        if failed > 0 {
            let (width, fact) = warning(format!("{failed} failed"), C::Danger);
            strip.fact(fact, width, false);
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
            let mut speed_button = toggle(title, tab.show_diagnostics && inspect)
                .key("probe-diagnostics")
                .accessibility_label(format!("Probe diagnostics, {mode}, {speed} kHz"))
                .disabled(!inspect)
                .padding_x(6.)
                .flex_shrink(0.)
                .on_click(cx.listener(|app, _, _| app.active().open_entry(Entry::Probe)));
            if debug {
                speed_button = speed_button.color(C::Warning);
            }
            strip.fact(
                rxui::tooltip(
                    cx,
                    speed_button,
                    match (actions.has(Entry::Probe), debug) {
                        (false, _) => "This session reports no probe diagnostics.",
                        (_, true) => "Debug attachment. It can halt the core.",
                        _ => "Probe driver, throughput and sample rates",
                    },
                ),
                width,
                false,
            );
            let status = tab
                .firmware()
                .filter(|_| actions.has(Entry::Firmware))
                .map_or(76., |f| width_of(f.label));
            strip.fact(firmware_status(cx, tab, actions), status, false);
        }
        if let Some(chip) = session
            .chip()
            .or_else(|| work.board.as_ref().map(|b| b.chip.as_str()))
        {
            strip.fact(rxui::tooltip(cx, name(chip), chip), width_of(chip), true);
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
            strip.fact(
                rxui::tooltip(cx, name(title), detail),
                width_of(title),
                true,
            );
        }
        let idle = match tab.state() {
            State::Frozen => "Values keep updating",
            State::LinkLost => "Charts and drafts stay here.",
            State::Live | State::Disconnected => "",
        };
        if let Some((number, limit)) = self.relink.progress(work.id) {
            let text = format!("Reconnecting {number} of {limit}");
            let width = width_of(&text);
            let fact = small(text)
                .key("reconnect-progress")
                .accessibility_role(rxui::SemanticRole::Status);
            let detail = "Verlet opens the same probe again and checks the build ID. New histories replace the charts. Choose Freeze or Stop to keep them.";
            strip.fact(rxui::tooltip(cx, fact, detail), width, false);
        } else if tab.connected && self.relink.resumed(work.id) {
            let probe = work
                .board
                .as_ref()
                .map_or_else(String::new, |b| b.selector.to_string());
            let detail = format!(
                "The link broke and Verlet opened {probe} again. The build ID matches. Histories start at the reconnect. Recordings, consoles and RAM edits did not restart."
            );
            strip.fact(rxui::tooltip(cx, name("Reconnected"), detail), 76., true);
        } else if !idle.is_empty() {
            strip.fact(name(idle), width_of(idle), true);
        }
        strip.notice = self.notice(cx, self.error.as_deref().or(tab.error.as_deref()));
        for (title, key, which, anchor) in [
            ("Board", "board-menu", Menu::Board, &anchors.board),
            ("Panels", "panels-menu", Menu::Panels, &anchors.panels),
        ] {
            let button = menu_button(cx, title, key, which, self.menu, anchor);
            strip.actions.push((button, width_of(title) + 38.));
        }
        if !tab.connected {
            strip.actions.extend(self.recovery(cx, tab));
        }
        strip.actions.extend(self.capture(cx));
        strip
    }

    /// The way back from a lost session, which depends on who owns it.
    fn recovery(&self, cx: Ui<'_, '_>, tab: &Tab) -> Option<(Element, f32)> {
        let session = &tab.work.session;
        let sid = tab.work.id;
        if self.relink.progress(sid).is_some() {
            let stop = compact_button("Stop")
                .key("stop-reconnect")
                .accessibility_label("Stop reconnecting")
                .flex_shrink(0.)
                .on_click(cx.listener(move |app, _, _| app.stop_link(sid)));
            return Some((stop, 60.));
        }
        let busy = self.opening.is_some();
        #[cfg(target_family = "wasm")]
        if session.viewer() {
            let rejoin = compact_button(if busy { "Rejoining…" } else { "Rejoin" })
                .key("rejoin")
                .flex_shrink(0.)
                .disabled(busy)
                .on_click(cx.listener(|app, _, cx| app.rejoin_served(cx)));
            return Some((rejoin, 100.));
        }
        if session.remote().is_some_and(|remote| !remote.owner()) {
            // Another client owns the probe. This desktop can only look for it.
            return Some((
                compact_button("Rejoin…")
                    .key("rejoin")
                    .flex_shrink(0.)
                    .disabled(busy)
                    .on_click(cx.listener(|app, _, cx| app.open_connect(ConnectionPage::Join, cx))),
                100.,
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
        let button = compact_button(title)
            .key("reconnect")
            .flex_shrink(0.)
            .variant(ButtonVariant::Primary)
            .disabled(busy)
            .on_click(cx.listener(move |app, _, cx| {
                if direct {
                    app.reconnect(cx);
                } else {
                    app.review_workspace(cx);
                }
            }));
        let button = if direct && debug {
            rxui::tooltip(cx, button, "Debug attachment. It can halt the core.")
        } else {
            button
        };
        Some((button, width_of(title).max(76.) + 24.))
    }

    fn replay_strip(&self, cx: Ui<'_, '_>, file: &Playback, anchors: &Anchors) -> Strip {
        let recording = &file.recording;
        let mut strip = Strip::default();
        let mut fact = |text: String| {
            let text_width = width_of(&text);
            strip.fact(small(text), text_width, true);
        };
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
        strip.notice = self.notice(cx, self.error.as_deref()).or_else(|| {
            let ended = file.diagnostic()?;
            Some((failure(cx, &ended), NOTICE))
        });
        if !file.tracks.is_empty() {
            let title = "Panels";
            let anchor = &anchors.panels;
            let button = menu_button(cx, title, "panels-menu", Menu::Panels, self.menu, anchor);
            strip.actions.push((button, width_of(title) + 38.));
        }
        if self.media.job.is_some() {
            strip.actions.extend(self.capture(cx));
        }
        strip
    }

    /// The open menu, below the button that opened it.
    pub(super) fn open_menu(&self, cx: Ui<'_, '_>, anchors: &Anchors) -> Option<Overlay> {
        let which = self.menu?;
        let live = self.board_is_live().then(|| &self.tabs[self.current]);
        let (anchor, width, content) = match which {
            Menu::Open => (&anchors.open, 226., self.open_items(cx)),
            Menu::Board => (&anchors.board, 212., self.board_items(cx, live?)),
            Menu::Panels => (&anchors.panels, 186., self.panel_items(cx)?),
            Menu::More => (&anchors.more, 186., self.more_items(cx)),
            Menu::Filter => (&anchors.filter, 186., self.filter_items(cx, live?)),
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
        let shortcut = commands::open_shortcut();
        let file = action_row(
            "Open file…",
            Some(rxui::kbd(shortcut.clone()).accessibility_hidden(true)),
        )
        .accessibility_shortcut(shortcut.label())
        .disabled(!ready)
        .on_click(cx.listener(|app, _, cx| {
            app.menu = None;
            app.pick_file(cx);
        }))
        .accessibility_description(
            "Open a recording, workspace, experiment, parameter set or firmware ELF",
        )
        .key("open-file");
        let list = action_list()
            .children(
                (!self.on_home())
                    .then(|| item(cx, "home", "Home", ready, |app, _| app.show_home())),
            )
            .child(item(
                cx,
                "open-probe",
                "Connect a board…",
                self.can_connect(),
                |app, cx| app.open_connect(ConnectionPage::Swd, cx),
            ))
            .children((!crate::shell::opens_ports()).then(|| {
                item(cx, "join-session", "Join a session…", ready, |app, cx| {
                    app.open_connect(ConnectionPage::Join, cx)
                })
            }))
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
        #[cfg(any(feature = "mock", test))]
        let list = list
            .child(menu_separator())
            .child(item(cx, "new", "Demo", ready, |app, cx| {
                app.open(false, cx)
            }))
            .child(item(
                cx,
                "new-tuning",
                "PI tuning demo",
                ready,
                |app, cx| app.open(true, cx),
            ));
        #[cfg(all(feature = "native", any(feature = "mock", test)))]
        let list = list.child(item(
            cx,
            "new-mock-board",
            "Mock board",
            ready,
            |app, cx| app.open_mock_board(cx),
        ));
        #[cfg(any(feature = "mock", test))]
        let list = list.child(item(
            cx,
            "new-profile",
            "Mock profile…",
            ready,
            |app, cx| app.pick_profile(cx),
        ));
        list
    }

    fn board_items(&self, cx: Ui<'_, '_>, tab: &Tab) -> Element {
        let session = &tab.work.session;
        let mut list = action_list();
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
                .child(menu_separator());
            if crate::shell::builds() {
                list = list.child(item(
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

    fn more_items(&self, cx: Ui<'_, '_>) -> Element {
        let ready = self.opening.is_none();
        let mut list =
            action_list().child(item(cx, "workspace", "Workspace…", ready, |app, _| {
                app.show_page(Page::Workspace)
            }));
        // While sharing is on, the bar has its button.
        if self.inspection.is_none() {
            list = list.child(item(cx, "share", "Share…", true, |app, _| {
                app.show_page(Page::Share)
            }));
        }
        list.child(item(cx, "settings", "Settings…", true, |app, _| {
            app.show_page(Page::Settings)
        }))
    }

    fn filter_items(&self, cx: Ui<'_, '_>, tab: &Tab) -> Element {
        let mut list = action_list();
        for filter in Filter::EACH {
            list = list.child(
                check(
                    cx,
                    filter.title(),
                    tab.browse.filter() == filter,
                    move |app, cx| {
                        app.active().choose_filter(filter, cx);
                    },
                )
                .key(format!("filter-{}", filter.title().to_lowercase())),
            );
        }
        if tab.work.board.is_none() {
            return list;
        }
        list.child(menu_separator()).child(item(
            cx,
            "show-symbols",
            "Symbols from ELF…",
            tab.connected,
            |app, _| app.browse_symbols(),
        ))
    }

    fn panel_items(&self, cx: Ui<'_, '_>) -> Option<Element> {
        let board = self.board()?;
        let dock = &board.charts().document.dock;
        let mut list = action_list();
        for panel in Panel::EACH.into_iter().filter(|p| dock.available(*p)) {
            list = list.child(
                check(cx, panel.title(), dock.visible(panel), move |app, _| {
                    app.change_panels(|dock| dock.toggle(panel));
                })
                .key(format!("panel-{}", panel.title().to_lowercase())),
            );
        }
        if let crate::workspace::Active::Live(work) = board {
            let tab = &self.tabs[self.current];
            let on = tab.tasks.is_some();
            if on || crate::tasks::available(&work.session, &work.session.actions()) {
                list = list
                    .child(check(cx, "Tasks", on, |app, _| app.toggle_tasks()).key("tasks-toggle"));
            }
        }
        Some(list.child(menu_separator()).child(item(
            cx,
            "reset-panels",
            "Reset panels",
            true,
            |app, _| {
                app.change_panels(Panels::reset);
                if app.board_is_live() {
                    app.active().details_open = None;
                }
            },
        )))
    }
}
