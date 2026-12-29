mod review;
pub(crate) use review::Review;
mod style;
pub(crate) use style::themes;
use style::{ink, trace_ink};
mod can;
mod charts;
mod console;
mod hardware;
mod map;
mod onboarding;
#[cfg(any(feature = "mock", test))]
pub(crate) use onboarding::pointer::Pointer;
mod symbols;
mod tasks;
pub(crate) use charts::{Editor, Inspection};
mod bench;
mod browser;
mod parameters;
mod picker;
mod table;
pub(crate) use picker::Picker;
mod commands;
pub(crate) use commands::keymap;
mod playback;
mod session;
mod startup;
#[cfg(any(target_os = "macos", windows))]
pub(crate) use commands::native_menu;
pub(crate) use session::Menu;
#[cfg(feature = "native")]
mod tools;
#[cfg(not(feature = "native"))]
#[path = "portable/tools.rs"]
mod tools;
mod workspace;
use crate::{
    Desk, Tab,
    actions::{Actions, Entry, Tone},
    charts::{Edit, SignalId},
    docking::{DIVIDER, PANE, Panel, Panels},
    model::{Index, Row},
    onboarding::Control,
    plot::Color,
};
use rxui::{
    ButtonVariant, ChoiceEvent, DockEvent, Element, FontWeight, Icon, IntoElement, Key, KeyInput,
    KeyboardKey, TabContentPolicy, TextAlign, TextChangeEvent, TextOverflow, ThemeColor as C, View,
    ViewContext, button, choice, column, dock, dock_panel, icon, icon_button, label, row,
    select_keyed,
    taffy::prelude::{AlignItems, JustifyContent},
    text_input, virtual_list,
};
pub(crate) use tools::Tools;
use verlet_core::{Limits, WatchEvent};
use verlet_ui::style::{grow, heading, line, mono, panel, quiet, small, spacer, toggle};

// These popovers have keyed rows with extra content (axis, refusal or
// shortcut). RXUI's MenuItem only takes a caption and standard marks.
fn action_list() -> Element {
    column()
        .gap(1.)
        .roving_focus(rxui::Axis::Vertical)
        .accessibility_role(rxui::SemanticRole::Menu)
}

fn action_row(title: &str, detail: Option<Element>) -> Element {
    button(
        row()
            .fill_width()
            .gap(6.)
            .align_items(AlignItems::CENTER)
            .child(
                label(title)
                    .flex_grow(1.)
                    .min_width(0.)
                    .text_overflow(TextOverflow::Ellipsis),
            )
            .children(detail),
    )
    .list_row(false)
    .fill_width()
    .accessibility_label(title)
    .accessibility_role(rxui::SemanticRole::MenuItem)
}

/// Characters that fit the Latest column of the Watches table.
const LATEST: usize = 17;
/// One line holds every column from this row width. A narrower row takes two,
/// so that no value or button ends up outside the pane.
const WATCH_LINE: f32 = 428.;

type Ui<'a, 'b> = &'a ViewContext<'b, Desk>;

/// Padding and border of a quiet button, which has no visible edge at rest.
const QUIET_INSET: f32 = 13.;

/// Starts the caption of a quiet button on the edge of its column. Only the
/// hover shape reaches past it.
fn flush_start(button: Element, inset: f32) -> Element {
    button.margin_left(-inset)
}

/// Ends the caption of a quiet button on the edge of its column.
fn flush_end(button: Element, inset: f32) -> Element {
    button.margin_right(-inset)
}

fn dialog_header() -> Element {
    line()
        .fill_width()
        .height(36.)
        .border_bottom(1.)
        .border_color(C::Border)
}

/// A pane that scrolls as a whole when it is shorter than its content needs.
fn short_pane(content: Element, height: f32) -> Element {
    column()
        .fill_width()
        .fill_height()
        .scroll_y()
        .child(content.min_height(height))
}

/// Lets an identifier wrap after a separator. It has no other place to break.
/// Give the element the plain name as its accessible label.
fn breakable(name: &str) -> String {
    name.replace('.', ".\u{200b}").replace('_', "_\u{200b}")
}

/// A value in a narrow cell. Selectable text clips without an ellipsis, and a
/// clipped number reads as a different number. `fits` counts characters.
fn reading(cx: Ui<'_, '_>, cell: impl Fn(&str) -> Element, value: &str, fits: usize) -> Element {
    if value.chars().count() > fits {
        shortened(cx, cell(value), value)
    } else {
        cell(value).selectable(true)
    }
}

/// A cell that does not show all of `exact`. The tooltip does.
fn shortened(cx: Ui<'_, '_>, cell: Element, exact: &str) -> Element {
    rxui::tooltip(cx, cell.text_overflow(TextOverflow::Ellipsis), exact)
}

/// A float with its unit for a cell of `fits` characters. One that is too long
/// loses digits, because the start of `0.0000000000000029` reads as zero. If
/// that is not enough, the ellipsis falls on the unit. Integers stay whole.
pub(crate) fn rounded(value: &verlet_core::Value, unit: &str, fits: usize) -> Option<String> {
    let verlet_core::Value::F32(n) = value else {
        return None;
    };
    let size = f64::from(n.abs());
    let number = |fits: usize| {
        (1..=6)
            .rev()
            .map(|digits| {
                // Too few decimals would also print a small value as zero.
                let least = 0.1f64.powi(digits as i32).max(1e-3);
                if size != 0. && !(least..1e6).contains(&size) {
                    format!("{n:.digits$e}")
                } else {
                    format!("{n:.digits$}")
                }
            })
            .find(|text| text.len() <= fits)
    };
    fits.checked_sub(unit.chars().count())
        .and_then(number)
        .or_else(|| number(fits.checked_sub(1)?))
        .map(|text| text + unit)
}

/// A name followed by what describes it. The description moves to its own line
/// when both do not fit, and a long name wraps instead of losing its end.
fn caption(name: Element) -> Element {
    line()
        .fill_width()
        .gap(6.)
        .wrap()
        .child(name.flex_shrink(1.).min_width(0.))
}

/// One line for the session bar. The tooltip holds the full message.
fn failure(cx: Ui<'_, '_>, message: &str) -> Element {
    grow(rxui::tooltip(
        cx,
        small(message)
            .key("error")
            .color(C::Danger)
            .min_width(0.)
            .text_overflow(TextOverflow::Ellipsis)
            .accessibility_live(rxui::LivePoliteness::Polite),
        message,
    ))
}

fn dismiss_error(cx: Ui<'_, '_>) -> Element {
    icon_button(Icon::X)
        .size(22., 22.)
        .key("dismiss-error")
        .accessibility_label("Dismiss error")
        .on_click(cx.listener(|app, _, _| app.dismiss_error()))
}

fn dot(color: impl Into<rxui::StyleColor>) -> Element {
    row()
        .size(8., 8.)
        .radius(4.)
        .background(color)
        .flex_shrink(0.)
}
fn watch_icon(r: &Row) -> Element {
    let (mark, color) = if r.failure.is_some() {
        (Icon::CIRCLE_X, C::Danger)
    } else if !r.running() {
        (Icon::SQUARE, C::TextMuted)
    } else if matches!(r.live.events.last(), Some(WatchEvent::Gap { .. })) {
        (Icon::TRIANGLE_ALERT, C::Warning)
    } else {
        (style::SIGNAL.clone(), C::TextMuted)
    };
    icon(mark).color(color).size(14., 14.)
}

fn state_cell(r: &Row, connected: bool) -> Element {
    let cell = line().width(76.).gap(5.);
    if r.failure.is_some() {
        cell.child(watch_icon(r))
            .child(small("Failed").color(C::Danger))
    } else if !r.running() {
        cell.child(watch_icon(r)).child(small("Stopped"))
    } else {
        match r.live.events.last() {
            Some(WatchEvent::Gap { count, .. }) => cell.child(watch_icon(r)).child(grow(
                small(format!("Gap ×{count}"))
                    .color(C::Warning)
                    .text_overflow(TextOverflow::Ellipsis),
            )),
            // The last value stays on screen, but nothing feeds it.
            Some(_) if !connected => cell.child(dot(C::TextMuted)).child(small("No link")),
            Some(_) => cell.child(
                dot(C::Success)
                    .accessibility_role(rxui::SemanticRole::Image)
                    .accessibility_label("Live"),
            ),
            None => cell.child(dot(C::TextMuted)).child(small("Waiting")),
        }
    }
}

fn probe_diagnostics(cx: Ui<'_, '_>, stats: verlet_core::probe::ProbeDiagnostics) -> Element {
    use verlet_core::probe::SwdSpeed;
    cx.request_wakeup_at(cx.frame_time() + web_time::Duration::from_secs(1));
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
    let mut pane = column()
        .key("probe-details")
        .fill_width()
        .flex_shrink(0.)
        .padding_x(12.)
        .padding_y(6.)
        .gap(4.)
        .background(C::Surface)
        .border_top(1.)
        .border_color(C::Divider)
        .child(
            line()
                .fill_width()
                .child(heading("Probe"))
                .child(grow(
                    small(format!(
                        "{}   ·   probe-rs {} ({build})   ·   CMSIS-DAP batching {batch}",
                        stats.backend, stats.driver.version
                    ))
                    .text_overflow(TextOverflow::Ellipsis),
                ))
                .child(small(format!("SWD {request} → {} kHz", stats.speed_khz))),
        )
        .child(line().fill_width().child(mono(throughput)).child(
            small(format!("{} read errors", stats.read_errors)).color(if stats.read_errors == 0 {
                C::TextMuted
            } else {
                C::Warning
            }),
        ));
    if !stats.sources.is_empty() {
        let mut list = column().fill_width().max_height(88.).scroll_y();
        for s in stats.sources {
            let hz = s.effective_hz.map_or_else(|| "…".into(), |n| n.to_string());
            list = list.child(
                line()
                    .fill_width()
                    .height(22.)
                    .flex_shrink(0.)
                    .child(grow(rxui::tooltip(
                        cx,
                        mono(s.capability.to_string()).text_overflow(TextOverflow::Ellipsis),
                        s.capability.to_string(),
                    )))
                    .child(mono(format!("{hz}/{} Hz", s.requested_hz)))
                    .child(
                        small(format!("{} samples", s.samples))
                            .width(135.)
                            .text_align(TextAlign::Right),
                    )
                    .child(
                        small(format!("{} missed", s.missed))
                            .width(120.)
                            .text_align(TextAlign::Right)
                            .color(if s.missed == 0 {
                                C::TextMuted
                            } else {
                                C::Warning
                            }),
                    ),
            );
        }
        pane = pane.child(list);
    }
    pane
}

fn no_build_id(cx: Ui<'_, '_>) -> Element {
    rxui::tooltip(
        cx,
        small("No build ID").color(C::TextMuted),
        "Verlet cannot match this ELF to the running firmware. If the builds differ, addresses and types may be wrong. Use the ELF you flashed.",
    )
}

fn firmware_status(cx: Ui<'_, '_>, tab: &Tab, actions: &Actions) -> Element {
    // The owner offers the inspection only for a monitored build identity.
    let Some(firmware) = tab.firmware().filter(|_| actions.has(Entry::Firmware)) else {
        return if tab.work.board.as_ref().is_some_and(|b| b.image.is_none()) {
            rxui::tooltip(
                cx,
                small("No ELF").color(C::TextMuted),
                "This session opened without a firmware image. Open Symbols to add an ELF or a RAM address.",
            )
        } else {
            no_build_id(cx)
        };
    };
    let color = match firmware.tone {
        Tone::Good => C::Success,
        Tone::Bad => C::Danger,
        Tone::Warn | Tone::Plain => C::Warning,
    };
    rxui::tooltip(cx, small(firmware.label).color(color), firmware.detail)
}

fn status(row: &Row) -> String {
    if row.failure.is_some() {
        return "Failed".into();
    }
    if !row.running() {
        return "Stopped".into();
    }
    match row.live.events.last() {
        None => "Waiting".into(),
        Some(WatchEvent::Gap { reason, count, .. }) => format!("Gap ×{count} · {reason}"),
        Some(_) => "Live".into(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WatchAction {
    Stop(Index),
    Remove(Index),
    Record,
}

pub(crate) struct WatchWarning {
    action: WatchAction,
    affected: Vec<String>,
}

impl Desk {
    fn affected_formulas(&self, action: WatchAction) -> Vec<String> {
        let work = &self.tabs[self.current].work;
        match action {
            WatchAction::Record => work
                .charts
                .dependencies()
                .filter(|(id, _)| !id.raw().and_then(|i| work.row(i)).is_some_and(Row::running))
                .map(|(_, key)| key.to_owned())
                .collect(),
            WatchAction::Stop(i) | WatchAction::Remove(i) => work
                .charts
                .definitions()
                .filter(|d| {
                    work.charts
                        .depends_on(d.id, crate::charts::SignalId::Raw(i))
                })
                .map(|d| d.key.clone())
                .collect(),
        }
    }

    fn request_watch_action(&mut self, action: WatchAction, cx: &mut rxui::Context<'_, Self>) {
        let affected = self.affected_formulas(action);
        if affected.is_empty() {
            self.run_watch_action(action, cx);
        } else {
            self.watch_warning = Some(WatchWarning { action, affected });
        }
    }

    fn run_watch_action(&mut self, action: WatchAction, cx: &mut rxui::Context<'_, Self>) {
        match action {
            WatchAction::Record => self.record(cx),
            WatchAction::Remove(i) => {
                let t = self.active();
                t.sheet.blur(i);
                t.sheet.results.remove(&i);
                t.work.remove(i)
            }
            WatchAction::Stop(i) => {
                if let Some(row) = self.active().work.rows.iter_mut().find(|r| r.node == i) {
                    row.stop();
                }
            }
        }
    }
}

impl WatchWarning {
    fn dialog(&self, cx: Ui<'_, '_>) -> rxui::Overlay {
        let (title, apply) = match self.action {
            WatchAction::Stop(_) => ("These formulas will stop updating", "Stop watch"),
            WatchAction::Remove(_) => (
                "Removing this watch also deletes these formulas",
                "Remove watch",
            ),
            WatchAction::Record => (
                "This recording will omit these formula inputs",
                "Record anyway",
            ),
        };
        let body = column()
            .fill_width()
            .padding(16.)
            .gap(12.)
            .child(heading(title))
            .child(
                column()
                    .fill_width()
                    .max_height(180.)
                    .scroll_y()
                    .child(small(self.affected.join(", "))),
            )
            .child(
                line()
                    .fill_width()
                    .child(spacer())
                    .child(
                        quiet("Cancel")
                            .key("cancel-watch-action")
                            .on_click(cx.listener(|app, _, _| app.watch_warning = None)),
                    )
                    .child(
                        button(apply)
                            .key("confirm-watch-action")
                            .on_click(cx.listener(|app, _, cx| {
                                if let Some(warning) = app.watch_warning.take() {
                                    app.run_watch_action(warning.action, cx);
                                }
                            })),
                    ),
            );
        rxui::modal(body)
            .accessibility_label(title)
            .width(460.)
            .key("watch-warning")
            .on_dismiss(cx.listener(|app, _, _| app.watch_warning = None))
    }
}

impl Desk {
    fn recovery_button(&self, cx: Ui<'_, '_>, error: &str) -> Option<Element> {
        let (message, _) = self.media.interrupted.as_ref()?;
        (message == error).then(|| {
            quiet("Recover copy…")
                .key("recover-copy")
                .disabled(self.opening.is_some() || self.media.save_dialog.is_some())
                .on_click(cx.listener(|app, _, cx| app.recover_recording(cx)))
        })
    }

    /// Drops the error in the session bar. A tab error hidden behind it shows next.
    pub(crate) fn dismiss_error(&mut self) {
        self.media.interrupted = None;
        if self.error.take().is_none()
            && let Some(tab) = self.tabs.get_mut(self.current)
        {
            tab.error = None;
        }
    }

    pub(crate) fn change_panels(&mut self, change: impl FnOnce(&mut Panels)) {
        let charts = self.charts();
        let was_visible = charts.document.dock.visible(Panel::Analysis);
        change(&mut charts.document.dock);
        if was_visible && !charts.document.dock.visible(Panel::Analysis) {
            charts.cursor = None;
            charts.menu = None;
            charts.rig.drag = None;
            // Hidden formulas stop evaluating. A later freeze must use fresh input.
            charts.invalidate();
        }
    }
}

fn docked(cx: Ui<'_, '_>, panels: &Panels, build: impl Fn(Panel) -> Element) -> Element {
    let tree = panels.displayed();
    let scroll = cx.use_state(|_| rxui::ScrollHandle::new()).read(cx).clone();
    if let Some(state) = scroll.state(cx) {
        panels.fit_viewport(state.viewport[0]);
    }
    // The headers have the height of the chart strip, which shares one of them.
    let base = cx.theme();
    let headers = base.clone().metrics(|m| m.button_padding_y = 5.4);
    dock(&tree, |key| {
        let panel = Panel::from_key(key);
        // The resolver runs for every tab. Only build plots, trees and watch rows for visible panes.
        let content = if panels.visible(panel) {
            let content = build(panel);
            match panel {
                // Tuning sets its own minimum. A plain list needs none.
                Panel::Tuning => column()
                    .fill_width()
                    .fill_height()
                    .scroll_y()
                    .child(content),
                _ => content,
            }
        } else {
            column()
        };
        dock_panel(panel.title(), content.theme(base.clone()))
    })
    .key("workspace-dock")
    .scroll_handle(scroll)
    .content_policy(TabContentPolicy::MountSelected)
    .divider_size(DIVIDER)
    .min_pane_size(PANE[0], PANE[1])
    .on_event(cx.listener(|app, event: &DockEvent, _| {
        app.change_panels(|dock| dock.apply(event));
    }))
    .into_element()
    .theme(headers)
}

fn file_hint(text: &'static str) -> Element {
    line()
        .absolute()
        .inset(0.)
        .key("file-drop-hint")
        .pointer_events(rxui::PointerEvents::None)
        .border(1., C::Focus)
        .radius(6.)
        .justify_content(rxui::taffy::prelude::JustifyContent::CENTER)
        .child(heading(text).padding(8.).background(C::Raised).radius(6.))
}

impl View for Desk {
    fn view(&self, cx: &mut ViewContext<'_, Self>) -> impl IntoElement {
        #[cfg(any(feature = "mock", test))]
        if let Some(tab) = self.tabs.get(self.current)
            && tab.work.lesson.is_some()
        {
            return self.lesson_view(cx, tab);
        }
        self.sync_parameter_access();
        // The dock picks its default by the width of the window.
        if let Some(board) = self.board() {
            board.charts().document.dock.fit(cx.window_size()[0]);
        }
        let anchors = session::Anchors::default();
        let (mut top, second) = self.chrome(cx, &anchors);
        if self.file_hover && self.drop_target() == Some(crate::files::Target::Replay) {
            top = top.child(file_hint("Drop an MCAP to open a recording"));
        }
        let mut root = panel()
            .background(C::Background)
            .on_key_down_capture(cx.listener(|app, e: &KeyInput, cx| {
                if app.control_dialog_open() || app.intro.is_some() || !e.event.modifiers.primary()
                {
                    return;
                }
                if let KeyboardKey::Character(c) = &e.event.key {
                    if c.eq_ignore_ascii_case("f")
                        && !app.on_home()
                        && app.bench().is_none()
                        && app.media.selected.is_none()
                        && !app.tabs.is_empty()
                    {
                        app.change_panels(|dock| dock.show(Panel::Browser));
                        // RXUI resolves the handle after mounting the Browser.
                        let _ = app.search_focus.focus(cx);
                    } else {
                        return;
                    }
                    e.prevent_default();
                    e.stop_propagation();
                }
            }));
        root = self.bind_commands(cx, root);
        root = root.child(
            row()
                .size(1., 1.)
                .absolute()
                .key("landing")
                .focus_handle(self.landing.clone())
                .focusable(true)
                .tab_stop(false)
                .accessibility_label("Opening panel")
                .on_focus_change(cx.listener(|app, e: &rxui::FocusEvent, cx| {
                    if e.focused && !app.tabs.is_empty() {
                        app.land(cx);
                    }
                })),
        );
        root = root.children(self.open_menu(cx, &anchors).map(IntoElement::into_element));
        if self.offline_sets.show {
            root = root.child(style::dialog(self.offline_sets_dialog(cx), &cx.theme()));
        }
        if self.experiment.show {
            root = root.child(style::dialog(self.experiment_dialog(cx), &cx.theme()));
        }
        if let Some(setup) = &self.setup {
            let elf = self.file_hover && self.drop_target() == Some(crate::files::Target::Firmware);
            root = root.child(style::dialog(
                setup.dialog(cx, elf, self.prefs.manual_rtt, self.offers_flash_shortcut()),
                &cx.theme(),
            ));
        }
        if let Some(review) = &self.review {
            root = root.child(style::dialog(review.dialog(cx), &cx.theme()));
        }
        if let Some(warning) = &self.watch_warning {
            root = root.child(style::dialog(warning.dialog(cx), &cx.theme()));
        }
        if let Some(editor) = &self.formula {
            root = root.child(style::dialog(editor.dialog(cx), &cx.theme()));
        }
        if let Some(analysis) = &self.analysis {
            root = root.child(style::dialog(analysis.dialog(cx), &cx.theme()));
        }
        if self.dashboard.open {
            root = root.child(style::dialog(self.workspace_dialog(cx), &cx.theme()));
        }
        if let Some(intro) = &self.intro {
            root = root
                .on_key_down(cx.listener(|app, e: &KeyInput, cx| {
                    if e.event.key == KeyboardKey::Escape && app.escape_intro(cx) {
                        e.prevent_default();
                        e.stop_propagation();
                    }
                }))
                .child(self.intro_view(cx, intro));
            if !intro.reopened {
                return root;
            }
        }
        // The view below Welcome keeps its place and its focus.
        let below = panel()
            .key("below")
            .inert(self.intro.is_some())
            .focus_handle(self.below.handle.clone())
            .on_focus_change(cx.listener(|app, e: &rxui::FocusEvent, cx| {
                app.below.focused = e.focused;
                cx.unchanged();
            }))
            .child(top);
        if self.on_home() {
            return root.child(below.child(self.home_view(cx)));
        }
        if let Some(active) = self.board() {
            let charts = active.charts();
            root = root
                .children(charts.trace_drag.cursor())
                .children(charts.moving.and_then(|m| m.cursor(charts.list())));
        }
        if let Some(b) = self.bench() {
            return root.child(below.child(self.offline_view(b, cx)));
        }
        if let Some(i) = self.media.selected {
            let file = &self.media.files[i];
            return root.child(below.children(second).child(grow(file.view(
                cx,
                &self.changes,
                &self.replay_can,
                &self.replay_captures,
            ))));
        }
        if let Some(tab) = self.tabs.get(self.current) {
            // Cached owner facts. Building them asks neither the target nor the daemon.
            let actions = &tab.work.session.actions();
            let dock = docked(cx, &tab.work.charts.document.dock, |panel| match panel {
                Panel::Browser => {
                    let pane = if let Some(s) = &tab.symbols
                        && tab.show_symbols
                        && tab.connected
                    {
                        let list = s.symbol_panel(
                            cx,
                            tab,
                            tab.symbols_header(cx),
                            self.search_focus.clone(),
                        );
                        short_pane(list, browser::HEIGHT)
                    } else {
                        let list = tab.browser(
                            cx,
                            self.search_focus.clone(),
                            actions,
                            (self.menu == Some(Menu::Filter), &anchors.filter),
                        );
                        short_pane(list, tab.browser_height(cx))
                    };
                    pane.scroll_handle(tab.pane.clone())
                }
                Panel::Analysis => tab.plots(cx, &self.changes),
                Panel::Watches => tab
                    .work
                    .charts
                    .trace_drag
                    .watches(cx, tab.table(cx, self.media.job.as_ref()).key("watch-drop")),
                Panel::Tuning => tab.tuning(cx),
                Panel::Table => self.symbol_table(cx),
                Panel::Can => tab.can_view(cx, actions),
                Panel::Console => tab.console_view(cx, actions),
            });
            let mut body = grow(column().fill_width()).key(format!("workspace-{}", self.current));
            body = match &tab.tasks {
                // The timeline takes the lower half.
                Some(trace) => body
                    .child(grow(column().fill_width()).child(dock))
                    .child(trace.view(cx, tab.trace_control(actions))),
                None => body.child(dock),
            };
            let mut below = below.children(second).child(body);
            if tab.connected
                && tab.show_diagnostics
                && actions.has(Entry::Probe)
                && let Some(stats) = tab.work.session.probe_diagnostics()
            {
                below = below.child(probe_diagnostics(cx, stats));
            }
            root = root.child(below);
            let sets = &tab.parameters.sets;
            if sets.modal() {
                root = root.child(style::dialog(sets.review_dialog(cx, tab), &cx.theme()));
            }
        }
        root
    }
}

impl Tab {
    fn table(&self, cx: Ui<'_, '_>, job: Option<&crate::media::Job>) -> Element {
        let width = self.table.state(cx).map(|s| s.viewport[0]);
        let narrow = width.filter(|w| *w < WATCH_LINE);
        // A share of the row, the same for the heading and every trend.
        let trend = width.map_or(84., |w| ((w - 20.) * 0.08).clamp(0., 84.));
        let mut header = line()
            .gap(6.)
            .fill_width()
            .height(26.)
            .flex_shrink(0.)
            .padding_left(10.)
            .padding_right(22.)
            .child(small("Signal"))
            .child(
                small(self.work.rows.len().to_string())
                    .padding_x(5.)
                    .background(C::RowSelectedInactive)
                    .radius(4.),
            )
            .child(spacer());
        header = if narrow.is_some() {
            header.child(small("Latest"))
        } else {
            header
                .child(rxui::tooltip(
                    cx,
                    small("Trend").width(trend),
                    "Latest samples over the plot time span. Each watch has its own scale.",
                ))
                .child(
                    small("Latest")
                        .width(132.)
                        .padding_right(8.)
                        .text_align(TextAlign::Right),
                )
                .child(small("State").width(76.))
                .child(row().width(74.))
        };
        let height = if narrow.is_some() { 50. } else { 26. };
        let table = virtual_list(self.work.rows.len(), height, &self.table, cx, |i| {
            let r = &self.work.rows[i];
            let idx = r.node;
            let visible = self.work.charts.visible(SignalId::Raw(idx));
            let node = &self.work.nodes[idx];
            let signal = node.signal.as_ref().expect("watched scalar");
            let desc = &signal.descriptor;
            let sample = match r.live.events.last() {
                Some(WatchEvent::Sample(s)) => Some(&s.value),
                _ => None,
            };
            let value = sample.map_or_else(|| "—".into(), |v| desc.display_value(v));
            let reading = |cell: &dyn Fn(&str) -> Element, fits: usize| {
                if value.chars().count() <= fits {
                    return cell(&value).selectable(true);
                }
                let unit = desc
                    .unit
                    .as_ref()
                    .map_or_else(String::new, |u| format!(" {u}"));
                let short = sample.and_then(|v| rounded(v, &unit, fits));
                shortened(cx, cell(short.as_deref().unwrap_or(&value)), &value)
            };
            let mut item = if narrow.is_some() {
                column().justify_content(JustifyContent::CENTER)
            } else {
                line().gap(6.)
            }
            .fill_width()
            .padding_x(10.)
            .accessibility_role(rxui::SemanticRole::Group)
            .accessibility_label(format!("Watch {}", node.path))
            .key(idx)
            .border_top(1.)
            .border_color(C::Divider);
            if self.selected == Some(idx) {
                item = item.background(C::RowSelectedInactive).radius(4.);
            }
            let latest = |value: &str| {
                mono(value)
                    .key(format!("latest-{idx}"))
                    .accessibility_label(format!("Latest value for {}", node.path))
                    .text_align(TextAlign::Right)
            };
            let mark = if job.is_some_and(|j| j.holds(&self.work, r)) {
                rxui::tooltip(
                    cx,
                    line()
                        .size(14., 14.)
                        .flex_shrink(0.)
                        .justify_content(JustifyContent::CENTER)
                        .child(dot(C::Danger))
                        .key(format!("recorded-{idx}"))
                        .accessibility_role(rxui::SemanticRole::Image)
                        .accessibility_label("In the recording"),
                    "In the recording",
                )
            } else {
                icon(style::SIGNAL.clone())
                    .size(14., 14.)
                    .color(C::TextMuted)
            };
            let name = grow(
                line().gap(5.).child(mark).child(rxui::tooltip(
                    cx,
                    verlet_ui::drag::draggable(
                        cx,
                        grow(style::name_button(signal.label.clone()).color(C::Text))
                            .key(format!("inspect-{idx}"))
                            .accessibility_label(format!("Inspect {}", node.path))
                            .accessibility_description(format!(
                                "{} · {} · {} Hz",
                                desc.ty, r.binding, r.options.rate_hz
                            ))
                            .on_click(cx.listener(move |app, _, cx| {
                                app.change_panels(|dock| dock.show(Panel::Browser));
                                let tab = app.active();
                                tab.show_symbols = false;
                                tab.select(idx);
                                tab.reveal_row(cx);
                            })),
                        &signal.label,
                        verlet_ui::drag::Origin::Row,
                        move |app| app.active().signal_source(idx).map(|(_, source)| source),
                    ),
                    // Type, binding and rate rarely change. The inspector edits them.
                    format!(
                        "{}\n{} · {} · {} Hz · {}",
                        node.path, desc.ty, r.binding, r.options.rate_hz, r.acquisition
                    ),
                )),
            );
            let mut state = state_cell(r, self.connected).key(format!("state-{idx}"));
            if narrow.is_some() {
                state = state.width_auto();
            }
            let state = rxui::tooltip(cx, state, r.failure.clone().unwrap_or_else(|| status(r)));
            let buttons = line()
                .width(74.)
                .gap(1.)
                .child(
                    icon_button(if visible { Icon::EYE } else { Icon::EYE_OFF })
                        .size(22., 22.)
                        .key(format!("visible-{idx}"))
                        .accessibility_label(format!(
                            "{} plot for {}",
                            if visible { "Hide" } else { "Show" },
                            node.path
                        ))
                        .on_click(cx.listener(move |app, _, _| {
                            let w = &app.active().work;
                            if let Some(r) = w.row(idx) {
                                let source = w.source(r);
                                app.edit_chart(Edit::ToggleSignal(source));
                            }
                        })),
                )
                .child(
                    icon_button(if r.running() {
                        Icon::SQUARE
                    } else {
                        Icon::PLAY
                    })
                    .size(22., 22.)
                    .key(format!("stop-{idx}"))
                    .accessibility_label(format!(
                        "{} watch for {}",
                        if r.running() { "Stop" } else { "Restart" },
                        node.path
                    ))
                    .disabled(!self.connected)
                    .on_click(cx.listener(move |app, _, cx| {
                        if app.active().work.row(idx).is_some_and(Row::running) {
                            app.request_watch_action(WatchAction::Stop(idx), cx);
                        } else {
                            app.active().select(idx);
                            app.watch(idx, false);
                        }
                    })),
                )
                .child(
                    icon_button(Icon::X)
                        .size(22., 22.)
                        .key(format!("remove-{idx}"))
                        .accessibility_label(format!("Remove watch for {}", node.path))
                        .on_click(cx.listener(move |app, _, cx| {
                            app.request_watch_action(WatchAction::Remove(idx), cx)
                        })),
                );
            if let Some(width) = narrow {
                // The padding, the longest state and the gap. A digit is 7.3
                // wide. A short state leaves more room.
                let fits = ((width - 20. - 76. - 6.) / 7.3) as usize;
                let latest = |value: &str| grow(latest(value));
                return item
                    .child(line().fill_width().gap(6.).child(name).child(buttons))
                    .child(
                        line()
                            .fill_width()
                            .gap(6.)
                            .child(state)
                            .child(reading(&latest, fits)),
                    );
            }
            let latest = |value: &str| latest(value).width(132.).padding_right(8.);
            item.child(name)
                .child(
                    crate::plot::trend(
                        &r.live,
                        self.work.span,
                        cx.theme().color(C::TextMuted),
                        cx.theme().color(C::Warning),
                    )
                    .width(trend),
                )
                .child(reading(&latest, LATEST))
                .child(state)
                .child(buttons)
        });
        let panel = panel().background(C::Surface);
        if self.work.rows.is_empty() {
            // The empty list still measures the pane for the first watch.
            return panel
                .child(
                    small("Drag a signal here or choose Watch in the Browser.")
                        .padding_x(10.)
                        .padding_y(8.),
                )
                .child(table.scrollbars(false));
        }
        panel.child(header).child(table)
    }

    fn plots(&self, cx: Ui<'_, '_>, changes: &rxui::ScrollHandle) -> Element {
        let work = &self.work;
        let presets = [1_000_000u64, 2_000_000, 5_000_000, 10_000_000];
        let mut range = select_keyed(cx, "time-window")
            .accessibility_label("Time window")
            .options(presets.map(|span| choice(span, format!("{} s", span / 1_000_000))));
        if !presets.contains(&work.span) {
            range = range.option(choice(
                work.span,
                crate::view::charts::span_label(work.span),
            ));
        }
        let compact = charts::Board::Live(work).tools_width() < charts::FREEZE;
        let action = if work.frozen { "Live" } else { "Freeze" };
        let glyph = if work.frozen { Icon::PLAY } else { Icon::PAUSE };
        let freeze = if compact {
            icon_button(glyph).accessibility_label(action)
        } else {
            button(line().gap(5.).child(icon(glyph)).child(label(action)))
                .padding_x(7.)
                .height(26.)
                .padding_y(0.)
                .justify_content(JustifyContent::CENTER)
        }
        .key("freeze")
        .variant(if work.frozen {
            ButtonVariant::Primary
        } else {
            ButtonVariant::Quiet
        })
        .on_click(cx.listener(|app, _, _| app.toggle_freeze()));
        let freeze = match &work.lesson {
            Some(lesson) => freeze.focus_handle(lesson.freeze.clone()),
            None => freeze,
        };
        let freeze = if compact {
            rxui::tooltip(cx, freeze, action)
        } else {
            freeze
        };
        let freeze = match &work.lesson {
            // The guide points here. The button can have an anchor of its own.
            Some(lesson) => work.gate(
                Control::Freeze,
                row()
                    .child(freeze)
                    .anchor_handle(lesson.anchors.freeze.clone()),
            ),
            None => freeze,
        };
        let toolbar = line()
            .gap(3.)
            .flex_shrink(0.)
            .child(
                work.gate(
                    Control::Other,
                    range
                        .width(76.)
                        .selected(work.span)
                        .on_change(cx.listener(|app, e: &ChoiceEvent, _| {
                            if let Key::Integer(span) = e.key {
                                let w = &mut app.active().work;
                                w.span = span as u64;
                                w.host_offset = 0;
                                w.target_offset = 0;
                            }
                        }))
                        .into_element(),
                ),
            )
            .child(freeze);
        charts::Board::Live(work).view(cx, toolbar, changes)
    }
}
