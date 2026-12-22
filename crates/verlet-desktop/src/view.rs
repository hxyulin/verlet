mod review;
pub(crate) use review::Review;
mod style;
pub(crate) use style::themes;
use style::{ink, trace_ink};
mod charts;
mod console;
mod hardware;
mod map;
mod symbols;
mod tasks;
pub(crate) use charts::{Editor, Inspection};
mod bench;
mod parameters;
mod playback;
mod workspace;
use crate::{
    Desk, Tab,
    actions::{Actions, Entry, Tone},
    charts::{Edit, SignalId},
    docking::{Panel, Panels},
    model::{Index, Row},
    plot::Color,
};
use rxui::{
    ButtonVariant, ChoiceEvent, DockEvent, Element, FontWeight, Icon, IntoElement, Key, KeyInput,
    KeyboardKey, TabContentPolicy, TextAlign, TextChangeEvent, TextOverflow, ThemeColor as C,
    TreeProposal, View, ViewContext, button, choice, column, dock, dock_panel, icon, icon_button,
    label, row, select_keyed,
    taffy::prelude::{AlignItems, JustifyContent},
    text_input, virtual_list, virtual_tree,
};
use verlet_core::{Limits, WatchEvent};
use verlet_ui::style::{grow, heading, line, mono, panel, quiet, rule, small, spacer, toggle};

type Ui<'a, 'b> = &'a ViewContext<'b, Desk>;

fn dialog_header() -> Element {
    line()
        .fill_width()
        .height(36.)
        .border_bottom(1.)
        .border_color(C::Border)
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

fn state_cell(r: &Row) -> Element {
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
            Some(_) => cell
                .child(dot(C::Success))
                .child(small("Live").color(C::Text)),
            None => cell.child(small("Waiting")),
        }
    }
}

fn probe_diagnostics(cx: Ui<'_, '_>, stats: verlet_core::probe::ProbeDiagnostics) -> Element {
    use verlet_core::probe::SwdSpeed;
    cx.request_wakeup_at(cx.frame_time() + std::time::Duration::from_secs(1));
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

fn firmware_status(cx: Ui<'_, '_>, tab: &Tab, actions: &Actions) -> Element {
    // The owner offers the inspection only for a monitored build identity.
    let Some(firmware) = tab.firmware().filter(|_| actions.has(Entry::Firmware)) else {
        return rxui::tooltip(
            cx,
            small("Firmware unverified").color(C::Warning),
            "This attachment has no running build ID. Verify the selected image before editing.",
        );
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
            WatchAction::Record => self.save_dialog("capture.mcap", cx),
            WatchAction::Remove(i) => self.active().work.remove(i),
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

#[cfg(any(feature = "mock", test))]
impl Desk {
    fn demo_buttons(&self, cx: Ui<'_, '_>, container: Element) -> Element {
        let busy = self.opening.is_some();
        container
            .child(
                quiet("Demo")
                    .key("new")
                    .accessibility_label("New demo session")
                    .text_align(TextAlign::Left)
                    .disabled(busy)
                    .on_click(cx.listener(|app, _, cx| {
                        app.demos = false;
                        app.open(false, cx)
                    })),
            )
            .child(
                quiet("PI tuning demo")
                    .key("new-tuning")
                    .accessibility_label("New PI tuning demo")
                    .text_align(TextAlign::Left)
                    .disabled(busy)
                    .on_click(cx.listener(|app, _, cx| {
                        app.demos = false;
                        app.open(true, cx)
                    })),
            )
    }
}

impl Desk {
    fn change_panels(&mut self, change: impl FnOnce(&mut Panels)) {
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
    dock(&tree, |key| {
        let panel = Panel::from_key(key);
        // The resolver runs for every tab. Only build plots, trees and watch rows for visible panes.
        let content = if panels.visible(panel) {
            let content = build(panel);
            // A short pane still needs room to reach the inspector or chart toolbar.
            match panel {
                Panel::Browser => column()
                    .fill_width()
                    .fill_height()
                    .scroll_y()
                    .child(content.min_height(340.)),
                Panel::Analysis => column()
                    .fill_width()
                    .fill_height()
                    .scroll_y()
                    .child(content.min_height(265.)),
                Panel::Watches | Panel::Console => content,
            }
        } else {
            column()
        };
        dock_panel(panel.title(), content)
    })
    .key("workspace-dock")
    .content_policy(TabContentPolicy::MountSelected)
    .divider_size(5.)
    .min_pane_size(212., 125.)
    .on_event(cx.listener(|app, event: &DockEvent, _| {
        app.change_panels(|dock| dock.apply(event));
    }))
    .into_element()
}

fn browser_button(cx: Ui<'_, '_>) -> Element {
    icon_button(Icon::PANEL_LEFT)
        .accessibility_label("Toggle browser")
        .key("toggle-browser")
        .on_click(cx.listener(|app, _, _| {
            app.change_panels(Panels::toggle_browser);
        }))
}

impl View for Desk {
    fn view(&self, cx: &mut ViewContext<'_, Self>) -> impl IntoElement {
        self.sync_parameter_access();
        let mut top = line()
            .fill_width()
            .height(48.)
            .gap(5.)
            .padding_x(10.)
            .background(C::Surface)
            .border_bottom(1.)
            .border_color(C::Divider)
            .child(icon(style::MARK.clone()).size(25., 25.))
            .child(label("Verlet").font_weight(FontWeight::BOLD).font_size(17.))
            .child(label("/").color(C::Border).font_size(19.));
        if self.board().is_some_and(|b| {
            !b.charts().document.dock.visible(Panel::Browser) || self.media.selected.is_some()
        }) {
            top = top.child(browser_button(cx));
        }
        let mut tabs = grow(line().scroll_x()).key("session-tabs");
        let tab_name = |tab: &'_ Tab| -> String {
            let work = &tab.work;
            let target = work.session.target().id.as_str();
            work.charts.document.name().unwrap_or(target).to_owned()
        };
        for (i, tab) in self.tabs.iter().enumerate() {
            let name = tab_name(tab);
            // The session ID only tells apart tabs that share a name or a session.
            let title = if self.tabs.iter().filter(|t| tab_name(t) == name).count() > 1 {
                format!("{name}   ·   {}", tab.work.id)
            } else {
                name
            };
            let mut item = button(
                line()
                    .child(dot(if tab.connected {
                        C::Success
                    } else {
                        C::TextMuted
                    }))
                    .child(
                        label(title.clone())
                            .font_size(13.)
                            .font_weight(FontWeight::MEDIUM),
                    ),
            )
            .accessibility_label(title)
            .key(format!("live-{i}"))
            .variant(ButtonVariant::Quiet)
            .flex_shrink(0.)
            .on_click(cx.listener(move |app, _, _| {
                app.dashboard.offline = None;
                app.media.selected = None;
                app.current = i;
                app.refresh();
            }));
            if self.dashboard.offline.is_none()
                && self.media.selected.is_none()
                && i == self.current
            {
                item = item.background(C::RowSelectedInactive).color(C::Text);
            }
            tabs = tabs.child(item);
        }
        for (i, b) in self.dashboard.benches.iter().enumerate() {
            let mut item = quiet(format!(
                "{}{}   ·   Offline",
                b.loaded.file.name,
                if b.dirty { " *" } else { "" }
            ))
            .key(format!("bench-{i}"))
            .flex_shrink(0.)
            .on_click(cx.listener(move |app, _, _| {
                app.media.selected = None;
                app.dashboard.offline = Some(i);
            }));
            if self.dashboard.offline == Some(i) {
                item = item.background(C::RowSelectedInactive).color(C::Text);
            }
            tabs = tabs.child(item);
        }
        for (i, file) in self.media.files.iter().enumerate() {
            let mut item = quiet(format!(
                "▷  {}",
                file.charts.document.name().unwrap_or(&file.name)
            ))
            .key(format!("file-{i}"))
            .flex_shrink(0.)
            .on_click(cx.listener(move |app, _, _| {
                app.dashboard.offline = None;
                app.media.selected = Some(i)
            }));
            if self.media.selected == Some(i) {
                item = item.background(C::RowSelectedInactive).color(C::Text);
            }
            tabs = tabs.child(item);
        }
        top = top
            .child(tabs)
            .child(
                quiet("Connect")
                    .key("open-probe")
                    .disabled(
                        self.opening.is_some()
                            || self
                                .bench()
                                .is_some_and(|b| b.count() == 0 || b.editing.is_some()),
                    )
                    .on_click(cx.listener(|app, _, cx| {
                        if app.bench().is_some() {
                            app.choose_bench_probe(cx);
                            return;
                        }
                        app.setup = Some(Default::default());
                        app.scan_probes(cx);
                    })),
            )
            .child(
                quiet(if self.inspection.is_some() {
                    "Workspace · Sharing"
                } else {
                    "Workspace"
                })
                .leading_icon(Icon::SETTINGS)
                .key("workspace")
                .disabled(self.opening.is_some())
                .on_click(cx.listener(|app, _, _| app.dashboard.open = true)),
            )
            .child(
                quiet(if self.opening.is_some() {
                    "Opening…"
                } else {
                    "Open…"
                })
                .leading_icon(Icon::FOLDER_OPEN)
                .key("open-file")
                .accessibility_description(
                    "Open a recording, workspace, experiment, parameter set or firmware ELF",
                )
                .disabled(self.opening.is_some())
                .on_click(cx.listener(|app, _, cx| app.pick_file(cx))),
            );
        let mut root = panel()
            .background(C::Background)
            .on_key_down_capture(cx.listener(|app, e: &KeyInput, cx| {
                if app.control_dialog_open() || !e.event.modifiers.primary() {
                    return;
                }
                if let KeyboardKey::Character(c) = &e.event.key {
                    if c.eq_ignore_ascii_case("o") {
                        if !e.event.repeat {
                            app.pick_file(cx);
                        }
                    } else if c.eq_ignore_ascii_case("f")
                        && app.bench().is_none()
                        && app.media.selected.is_none()
                        && !app.tabs.is_empty()
                    {
                        app.change_panels(|dock| dock.show(Panel::Browser));
                        let _ = app.search_focus.focus(cx);
                    } else {
                        return;
                    }
                    e.prevent_default();
                    e.stop_propagation();
                }
            }));
        // An empty window offers the demos itself. Otherwise they sit in a menu.
        #[cfg(any(feature = "mock", test))]
        if !self.tabs.is_empty() || self.bench().is_some() || self.media.selected.is_some() {
            let anchor = rxui::AnchorHandle::new();
            top = top.child(
                icon_button(Icon::PLUS)
                    .key("demos")
                    .accessibility_label("Demo sessions")
                    .accessibility_expanded(self.demos)
                    .anchor_handle(anchor.clone())
                    .on_click(cx.listener(|app, _, _| app.demos = !app.demos)),
            );
            if self.demos {
                root = root.child(
                    rxui::popover(anchor, self.demo_buttons(cx, column().fill_width().gap(1.)))
                        .key("demo-menu")
                        .width(190.)
                        .placement(rxui::PopoverPlacement::BottomEnd)
                        .on_dismiss(cx.listener(|app, _, _| app.demos = false)),
                );
            }
        }
        if let Some(job) = &self.media.job {
            top = top.child(
                button(line().child(dot(C::Danger)).child(label(if job.stopping() {
                    "Saving…".into()
                } else {
                    format!("Stop   {} s", job.start.elapsed().as_secs())
                })))
                .key("stop-record")
                .disabled(job.stopping())
                .on_click(cx.listener(|app, _, _| {
                    if let Some(job) = &app.media.job {
                        job.stop();
                    }
                })),
            );
        }
        if self.bench().is_some() || self.media.selected.is_some() || self.tabs.is_empty() {
            let anchor = rxui::AnchorHandle::new();
            top = top.child(
                quiet("Compare")
                    .trailing_icon(Icon::CHEVRON_DOWN)
                    .key("compare")
                    .accessibility_expanded(self.compare_menu)
                    .anchor_handle(anchor.clone())
                    .on_click(cx.listener(|app, _, _| app.compare_menu = !app.compare_menu)),
            );
            if self.compare_menu {
                let menu = column()
                    .fill_width()
                    .gap(1.)
                    .child(
                        quiet("Recorded runs…")
                            .key("compare-runs")
                            .fill_width()
                            .on_click(cx.listener(|app, _, cx| {
                                app.compare_menu = false;
                                app.compare_runs(None, cx);
                            })),
                    )
                    .child(
                        quiet("Parameter sets…")
                            .key("offline-sets")
                            .fill_width()
                            .on_click(cx.listener(|app, _, _| {
                                app.compare_menu = false;
                                app.offline_sets.show = true;
                            })),
                    );
                root = root.child(
                    rxui::popover(anchor, menu)
                        .key("compare-menu")
                        .width(180.)
                        .placement(rxui::PopoverPlacement::BottomEnd)
                        .on_dismiss(cx.listener(|app, _, _| app.compare_menu = false)),
                );
            }
        }
        if self.offline_sets.show {
            root = root.child(self.offline_sets_dialog(cx));
        }
        if self.experiment.show {
            root = root.child(self.experiment_dialog(cx));
        }
        if let Some(setup) = &self.setup {
            root = root.child(setup.dialog(cx));
        }
        if let Some(review) = &self.review {
            root = root.child(review.dialog(cx));
        }
        if let Some(warning) = &self.watch_warning {
            root = root.child(warning.dialog(cx));
        }
        if let Some(editor) = &self.formula {
            root = root.child(editor.dialog(cx));
        }
        if let Some(analysis) = &self.analysis {
            root = root.child(analysis.dialog(cx));
        }
        if self.dashboard.open {
            root = root.child(self.workspace_dialog(cx));
        }
        if let Some(b) = self.bench() {
            top = top.child(
                icon_button(Icon::X)
                    .key("close-bench")
                    .accessibility_label("Close offline workspace")
                    .on_click(cx.listener(|app, _, _| {
                        if let Some(i) = app.dashboard.offline.take() {
                            app.dashboard.benches.remove(i);
                            app.dashboard.offline = app
                                .dashboard
                                .benches
                                .len()
                                .checked_sub(1)
                                .map(|last| i.min(last));
                        }
                    })),
            );
            return root.child(top).child(self.offline_view(b, cx));
        }
        if let Some(i) = self.media.selected {
            let file = &self.media.files[i];
            top = top.child(
                icon_button(Icon::X)
                    .accessibility_label("Close recording")
                    .key("close-file")
                    .on_click(cx.listener(move |app, _, _| {
                        app.media.files.remove(i);
                        app.media.selected =
                            app.media.files.len().checked_sub(1).map(|last| i.min(last));
                        app.refresh();
                    })),
            );
            return root.child(top).child(grow(file.view(
                cx,
                self.error.as_deref(),
                &self.changes,
            )));
        }
        if let Some(tab) = self.tabs.get(self.current) {
            let sid = tab.work.id;
            let shared = self.tabs.iter().filter(|t| t.work.id == sid).count() > 1;
            let capturing = self.media.job.as_ref().is_some_and(|j| j.session == sid);
            // Cached owner facts. Building them asks neither the target nor the daemon.
            let actions = &tab.work.session.actions();
            if tab.tasks.is_some() || crate::tasks::available(&tab.work.session, actions) {
                top = top.child(
                    toggle("Tasks", tab.tasks.is_some())
                        .key("tasks-toggle")
                        .accessibility_label("Task timeline")
                        .on_click(cx.listener(|app, _, _| app.toggle_tasks())),
                );
            }
            if self.media.job.is_none() {
                top = top.child(
                    button(
                        line()
                            .gap(6.)
                            .child(row().size(10., 10.).radius(5.).border(1.5, C::Text))
                            .child(label("Record")),
                    )
                    .key("record")
                    .disabled(!tab.connected || !tab.work.rows.iter().any(Row::running))
                    .on_click(
                        cx.listener(|app, _, cx| app.request_watch_action(WatchAction::Record, cx)),
                    ),
                );
            }
            top = top
                .child(
                    if !tab.connected
                        && tab.work.board.is_some()
                        && tab.work.charts.document.loaded.is_some()
                    {
                        quiet("Reconnect…")
                            .key("reconnect")
                            .on_click(cx.listener(|app, _, cx| app.review_workspace(cx)))
                    } else {
                        quiet("Disconnect")
                            .key("disconnect")
                            .disabled(!tab.connected || capturing)
                            .on_click(cx.listener(move |app, _, _| {
                                if shared {
                                    app.dashboard.open = true;
                                    app.dashboard.disconnect = Some(sid);
                                } else {
                                    app.disconnect(sid);
                                }
                            }))
                    },
                )
                .child(
                    icon_button(Icon::X)
                        .key("close")
                        .disabled(capturing && !shared)
                        .accessibility_label("Close workspace")
                        .on_click(cx.listener(|app, _, _| app.close())),
                );
            let dock = docked(cx, &tab.work.charts.document.dock, |panel| match panel {
                Panel::Browser => {
                    if let Some(s) = &tab.symbols
                        && tab.show_symbols
                        && tab.connected
                    {
                        s.symbol_panel(cx, tab.modes(cx, Mode::Symbols), self.search_focus.clone())
                    } else if tab.map.show && !tab.parameters.show {
                        tab.session_browser(cx, actions)
                    } else {
                        tab.browser(cx, self.search_focus.clone())
                    }
                }
                Panel::Analysis => tab.plots(cx, &self.changes),
                Panel::Watches => tab.table(cx),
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
            let active = tab.work.rows.iter().filter(|r| r.running()).count();
            let mut bottom = line()
                .height(26.)
                .fill_width()
                .padding_x(12.)
                .background(C::Surface)
                .border_top(1.)
                .border_color(C::Divider);
            // The tab names the target. Only repeat a state the tab cannot show.
            if !tab.connected {
                bottom = bottom
                    .child(small("Disconnected").color(C::Warning))
                    .child(rule());
            }
            bottom = bottom.child(small(format!("{active} active")));
            if let crate::Session::Service(s) = &tab.work.session {
                let mut detail = format!("Session {}", s.handle.id());
                if actions.has(Entry::Link)
                    && let Some(link) = &s.status().link
                {
                    for text in crate::actions::link_lines(link) {
                        detail.push('\n');
                        detail.push_str(&text);
                    }
                }
                bottom = bottom.child(rule()).child(rxui::tooltip(
                    cx,
                    small(if s.owner() {
                        "Private service"
                    } else {
                        "Joined service"
                    }),
                    detail,
                ));
            }
            if let Some(mode) = tab
                .work
                .board
                .as_ref()
                .map(|b| b.mode)
                .or_else(|| tab.work.session.attachment_mode())
            {
                let speed = tab.work.session.probe_speed_khz().unwrap_or_default();
                let mode = crate::actions::mode(mode);
                // The mode stays readable. The pane needs the owner's counters.
                let inspect = tab.connected && actions.has(Entry::Probe);
                bottom = bottom
                    .child(rule())
                    .child(rxui::tooltip(
                        cx,
                        toggle(
                            format!("{mode}  ·  {speed} kHz"),
                            tab.show_diagnostics && inspect,
                        )
                        .key("probe-diagnostics")
                        .accessibility_label(format!("Probe diagnostics, {mode}, {speed} kHz"))
                        .disabled(!inspect)
                        .on_click(cx.listener(|app, _, _| app.active().open_entry(Entry::Probe))),
                        if actions.has(Entry::Probe) {
                            "Probe diagnostics · driver, throughput and sample rates"
                        } else {
                            "This session reports no probe diagnostics."
                        },
                    ))
                    .child(firmware_status(cx, tab, actions));
            }
            let failed = tab.work.rows.iter().filter(|r| r.failure.is_some()).count();
            let missing = tab
                .work
                .rows
                .iter()
                .fold(0u64, |n, row| n.saturating_add(row.missing));
            if missing > 0 {
                bottom = bottom
                    .child(icon(Icon::TRIANGLE_ALERT).size(13., 13.).color(C::Warning))
                    .child(small(format!("{missing} missed")).color(C::Warning));
            }
            if failed > 0 {
                bottom = bottom
                    .child(icon(Icon::CIRCLE_X).size(13., 13.).color(C::Danger))
                    .child(small(format!("{failed} failed")).color(C::Danger));
            }
            if let Some(error) = self.error.as_ref().or(tab.error.as_ref()) {
                bottom = bottom.child(grow(label(error.clone()).font_size(12.).color(C::Danger)));
            } else if let Some(job) = self.media.job.as_ref().filter(|j| j.session == sid) {
                bottom = bottom.child(grow(
                    small(format!("Recording   ·   {}", job.path.display()))
                        .text_overflow(TextOverflow::Ellipsis),
                ));
            } else if let Some(message) = &self.media.saved {
                bottom = bottom.child(grow(
                    small(message.clone()).text_overflow(TextOverflow::Ellipsis),
                ));
            } else {
                bottom = bottom.child(spacer());
                if tab.work.frozen {
                    bottom = bottom
                        .child(icon(Icon::PAUSE).size(13., 13.).color(C::Focus))
                        .child(small("Frozen").color(C::Focus))
                        .child(small("Latest values continue updating"));
                } else {
                    bottom = bottom.child(small(
                        if tab.work.charts.page == crate::charts::Page::Model {
                            "Scroll to zoom   ·   Drag to orbit   ·   Space to freeze"
                        } else {
                            "Scroll to zoom   ·   Drag to pan   ·   Space to freeze"
                        },
                    ));
                }
            }
            root = root.child(top).child(body);
            if tab.connected
                && tab.show_diagnostics
                && actions.has(Entry::Probe)
                && let Some(stats) = tab.work.session.probe_diagnostics()
            {
                root = root.child(probe_diagnostics(cx, stats));
            }
            root = root.child(bottom);
        } else {
            let empty = grow(
                panel()
                    .gap(10.)
                    .align_items(AlignItems::CENTER)
                    .justify_content(JustifyContent::CENTER),
            )
            .child(heading("No open sessions"))
            .child(
                match &self.error {
                    Some(error) => small(error.clone()).color(C::Danger),
                    None => small("Connect a device or open a file."),
                }
                .selectable(true),
            );
            #[cfg(any(feature = "mock", test))]
            let empty = empty.child(self.demo_buttons(cx, line().gap(4.)));
            root = root.child(top).child(empty);
        }
        root
    }
}

/// What the browser pane lists. Every mode shows the same switch in the same place.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Mode {
    Signals,
    Parameters,
    Symbols,
    Session,
}

impl Tab {
    pub(super) fn modes(&self, cx: Ui<'_, '_>, current: Mode) -> Element {
        let parameters = !self.parameters.rows.is_empty();
        let symbols = self.work.board.is_some() && self.connected;
        let mut modes = line().fill_width().gap(2.);
        // One icon keeps the map a click away without widening a narrow pane.
        let mut map = icon_button(Icon::INFO)
            .key("session-map")
            .accessibility_label("Session map")
            .accessibility_checked(current == Mode::Session)
            .on_click(cx.listener(move |app, _, _| {
                let tab = app.active();
                tab.map.show = current != Mode::Session;
                tab.show_symbols = false;
                tab.parameters.show = false;
            }));
        if current == Mode::Session {
            map = map.background(C::RowSelected).color(C::Text);
        }
        let map = rxui::tooltip(cx, map, "Session map · console, tasks and diagnostics");
        if !parameters && !symbols {
            return modes
                .child(heading(if current == Mode::Session {
                    "Session"
                } else {
                    "Signals"
                }))
                .child(spacer())
                .child(map)
                .child(browser_button(cx));
        }
        modes = modes.child(
            toggle("Signals", current == Mode::Signals)
                // Existing automation names the way back by the pane it leaves.
                .key(match current {
                    Mode::Signals | Mode::Session => "signals",
                    Mode::Parameters => "param-signals",
                    Mode::Symbols => "show-capabilities",
                })
                .on_click(cx.listener(|app, _, _| {
                    let tab = app.active();
                    tab.show_symbols = false;
                    tab.parameters.show = false;
                    tab.map.show = false;
                })),
        );
        if parameters {
            modes = modes.child(
                toggle("Parameters", current == Mode::Parameters)
                    .key("parameters")
                    .on_click(cx.listener(|app, _, cx| {
                        let tab = app.active();
                        tab.show_symbols = false;
                        tab.map.show = false;
                        let p = &mut tab.parameters;
                        p.show = true;
                        if p.expanded.is_none() && p.rows.len() == 1 {
                            app.read_parameter(0, cx);
                        }
                    })),
            );
        }
        if symbols {
            modes = modes.child(
                toggle("Symbols", current == Mode::Symbols)
                    .key("add-memory")
                    .on_click(cx.listener(|app, _, _| {
                        app.active().show_symbols = true;
                        app.active().map.show = false;
                        if app.active().symbols.is_some() {
                            return;
                        }
                        app.add_signal();
                        if app.setup.as_ref().is_some_and(|s| s.image.is_some()) {
                            let setup = app.setup.take();
                            app.active().symbols = setup;
                        }
                    })),
            );
        }
        modes.child(spacer()).child(map).child(browser_button(cx))
    }

    const SIGNAL_HEIGHT: f32 = 24.;

    fn reveal_signal(&self, cx: &mut rxui::Context<'_, Desk>) {
        if let Some(key) = self.browse.state.active() {
            let _ = self
                .browse
                .state
                .reveal(key, &self.scroll, Self::SIGNAL_HEIGHT, cx);
        }
    }

    fn browser(&self, cx: Ui<'_, '_>, focus: rxui::FocusHandle) -> Element {
        if self.parameters.show {
            return self.parameter_browser(cx, focus);
        }
        let height = Self::SIGNAL_HEIGHT;
        let change = cx.listener(move |app, proposal: &TreeProposal, cx| {
            let tab = app.active();
            if proposal
                .accept(&mut tab.browse.state, &tab.scroll, height, cx)
                .unwrap_or(false)
            {
                tab.settle_tree();
                // A page request replaces the active row. Keep the new one in view.
                tab.reveal_signal(cx);
            }
        });
        let tree = virtual_tree(
            &self.browse.state,
            height,
            &self.scroll,
            cx,
            change,
            |_, node, _| {
                let name = label(node.label.clone())
                    .font_size(13.)
                    .text_overflow(TextOverflow::Ellipsis);
                let (at, ty, hint) = match self.browse.item(&node.key) {
                    Some(crate::browse::Item::Node { at, ty, hint }) => (at, ty, hint),
                    Some(crate::browse::Item::More { .. }) => {
                        return line().child(small(node.label.clone()).color(C::Accent));
                    }
                    None => return small(node.label.clone()),
                };
                let Some(ty) = ty else {
                    let mut item = line()
                        .fill_width()
                        .gap(5.)
                        .padding_right(19.)
                        .child(icon(Icon::FOLDER).size(14., 14.).color(C::TextMuted))
                        .child(grow(name.font_weight(FontWeight::SEMIBOLD)));
                    if let Some(hint) = hint {
                        item = item.child(mono(hint.clone()).font_size(11.).color(C::TextMuted));
                    }
                    return item;
                };
                let mut item = line().fill_width().gap(6.).padding_right(19.);
                if let Some(r) = self.work.signal_slot(at).and_then(|i| self.work.row(i)) {
                    item = item.child(watch_icon(r));
                }
                item.child(grow(name))
                    .child(mono(ty.clone()).font_size(11.).color(C::TextMuted))
            },
        )
        .fill_width()
        .fill_height()
        .accessibility_label("Signals");
        let mut area = grow(column().fill_width().padding_x(6.));
        area = if self.browse.state.rows().is_empty() {
            area.child(small("No matching signals").padding(10.))
        } else {
            area.child(tree)
        };
        panel()
            .background(C::Surface)
            .child(
                column()
                    .padding(10.)
                    .gap(6.)
                    .fill_width()
                    .child(self.modes(cx, Mode::Signals))
                    .child(
                        text_input(self.search.clone())
                            .key("search")
                            .placeholder("Find signal")
                            .accessibility_label("Search signals")
                            .focus_handle(focus)
                            .fill_width()
                            .on_change(cx.listener(|app, e: &TextChangeEvent, cx| {
                                let tab = app.active();
                                tab.filter(e.value.clone());
                                let _ = tab.scroll.scroll_to(cx, [0., 0.]);
                            })),
                    ),
            )
            .child(area)
            .child(self.inspector(cx))
    }

    fn inspector(&self, cx: Ui<'_, '_>) -> Element {
        let mut pane = column()
            .fill_width()
            .gap(8.)
            .padding(12.)
            .border_top(1.)
            .border_color(C::Divider);
        let Some(index) = self.selected else {
            let path = self
                .browse
                .selected()
                .and_then(|at| self.work.tree_index().path(at));
            return match path {
                Some(path) => pane
                    .child(heading(path).selectable(true))
                    .child(small("Expand to select a field.")),
                None => pane.child(small("Select a signal to inspect it.")),
            };
        };
        let node = &self.work.nodes[index];
        let name = heading(node.path.clone()).selectable(true);
        let Some(signal) = &node.signal else {
            return pane.child(name).child(small("Expand to select a field."));
        };
        let unit = signal
            .descriptor
            .unit
            .as_ref()
            .map(|u| format!(" · {u}"))
            .unwrap_or_default();
        let meta = format!("{}{unit}", signal.descriptor.ty);
        let mut summary = line()
            .fill_width()
            .gap(4.)
            .child(
                small("Inspector")
                    .font_size(11.)
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(spacer())
            .child(mono(meta).font_size(11.).color(C::TextMuted));
        if signal.readable {
            summary = summary.child(
                quiet("Read once")
                    .padding_x(1.)
                    .font_size(11.)
                    .key("read")
                    .disabled(!self.connected || self.read_task.is_some())
                    .on_click(cx.listener(move |app, _, cx| app.read(index, cx))),
            );
        }
        pane = pane.child(summary).child(name);
        // Two signals can display one path. The ID and selectors name this one.
        if self.work.signals_at(&node.path).len() > 1 {
            let mut reference = signal.id.to_string();
            for (i, step) in signal.selection.iter().enumerate() {
                if i == 0 {
                    reference.push_str(" --select ");
                } else if matches!(step, verlet_core::Selector::Field(_)) {
                    reference.push('.');
                }
                reference.push_str(&step.to_string());
            }
            pane = pane.child(mono(reference).selectable(true));
        }
        if let Some(reason) = &node.stale {
            return pane.child(small(reason.clone()).color(C::Danger));
        }
        if let Some(origin) = self
            .work
            .board
            .as_ref()
            .and_then(|b| b.origins.get(&signal.id))
        {
            let address = format!("{:#x}", origin.read.address);
            let label = origin
                .sdk_label()
                .map_or_else(|| address.clone(), |source| format!("{address} · {source}"));
            pane = pane.child(mono(label).selectable(true));
            if let Some(details) = &origin.details {
                let full = &details.full;
                pane = pane.child(rxui::tooltip(
                    cx,
                    small(full.to_owned())
                        .text_overflow(TextOverflow::Ellipsis)
                        .selectable(true),
                    full.to_owned(),
                ));
            }
        }
        if let Some(limits) = signal.descriptor.limits {
            pane = pane.child(small(match limits {
                Limits::F32Either(a, b) => format!("Choices   {a} or {b}"),
                Limits::F32(min, max) => format!("Range   {min} to {max}"),
                Limits::U64(min, max) => format!("Range   {min} to {max}"),
            }));
        }
        if let Some(result) = &self.reading {
            pane = pane.child(mono(result.clone()).selectable(true));
        }
        if signal.routes.is_empty() {
            return pane.child(small("Read only"));
        }
        let binding = select_keyed(cx, ("route", index))
            .accessibility_label("Binding")
            .option(choice(0usize, "Automatic"))
            .options(
                signal
                    .routes
                    .iter()
                    .enumerate()
                    .map(|(i, r)| choice(i + 1, r.to_string())),
            )
            .selected(
                signal
                    .routes
                    .iter()
                    .position(|r| Some(r) == self.route.as_ref())
                    .map_or(0, |i| i + 1),
            )
            .on_change(cx.listener(move |app, e: &ChoiceEvent, _| {
                if let Key::Integer(i) = e.key {
                    let tab = app.active();
                    tab.route = tab.work.nodes[index]
                        .signal
                        .as_ref()
                        .and_then(|s| (i as usize).checked_sub(1).and_then(|n| s.routes.get(n)))
                        .cloned();
                }
            }));
        // One route leaves nothing to choose. Automatic already resolves to it.
        let binding = match signal.routes.as_slice() {
            [only] => small(only.to_string())
                .text_overflow(TextOverflow::Ellipsis)
                .accessibility_label(format!("Binding {only}")),
            _ => binding.into_element(),
        };
        pane = pane.child(
            line()
                .fill_width()
                .gap(5.)
                .child(grow(binding))
                .child(
                    text_input(self.rate.clone())
                        .key("rate")
                        .accessibility_label("Rate in hertz")
                        .width(60.)
                        .on_change(cx.listener(|app, e: &TextChangeEvent, _| {
                            app.active().rate = e.value.clone()
                        })),
                )
                .child(small("Hz")),
        );
        if let Some(row) = self.work.row(index) {
            let route = if self.route.as_ref() == Some(&row.binding) {
                String::new()
            } else {
                format!("{}  ·  ", row.binding)
            };
            pane = pane.child(small(format!(
                "{route}{}  ·  {} clock",
                row.acquisition, row.clock
            )));
            if let Some(error) = &row.failure {
                pane = pane.child(
                    line()
                        .gap(4.)
                        .child(watch_icon(row))
                        .child(grow(small(error.clone()).color(C::Danger))),
                );
            }
        }
        let action = match self.work.row(index) {
            Some(r) if r.running() => "Apply",
            Some(_) => "Restart",
            None => "Watch",
        };
        pane.child(
            line()
                .fill_width()
                .child(
                    grow(button(action))
                        .key("watch")
                        .disabled(!self.connected)
                        .on_click(cx.listener(move |app, _, _| app.watch(index, false))),
                )
                .child(
                    grow(button("Plot").leading_icon(style::CHART.clone()))
                        .key("plot")
                        .variant(ButtonVariant::Primary)
                        .disabled(!self.connected)
                        .on_click(cx.listener(move |app, _, _| app.watch(index, true))),
                ),
        )
    }
}

impl Tab {
    fn table(&self, cx: Ui<'_, '_>) -> Element {
        let header = line()
            .gap(6.)
            .fill_width()
            .height(34.)
            .padding_left(10.)
            .padding_right(22.)
            .child(small("Signal"))
            .child(
                small(self.work.rows.len().to_string())
                    .padding_x(5.)
                    .background(C::RowSelectedInactive)
                    .radius(4.),
            )
            .child(spacer())
            .child(rxui::tooltip(
                cx,
                small("Trend").width_percent(0.08).max_width(84.),
                "Latest samples over the plot time span. Each watch has its own scale.",
            ))
            .child(
                small("Latest")
                    .width(132.)
                    .padding_right(8.)
                    .text_align(TextAlign::Right),
            )
            .child(small("State").width(76.))
            .child(row().width(74.));
        let table = virtual_list(self.work.rows.len(), 28., &self.table, cx, |i| {
            let r = &self.work.rows[i];
            let idx = r.node;
            let visible = self.work.charts.visible(SignalId::Raw(idx));
            let node = &self.work.nodes[idx];
            let signal = node.signal.as_ref().expect("watched scalar");
            let desc = &signal.descriptor;
            let value = match r.live.events.last() {
                Some(WatchEvent::Sample(s)) => match &desc.unit {
                    Some(unit) => format!("{} {unit}", s.value),
                    None => s.value.to_string(),
                },
                _ => "—".into(),
            };
            let mut item = line()
                .gap(6.)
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
            item.child(grow(
                line()
                    .gap(5.)
                    .child(
                        icon(style::SIGNAL.clone())
                            .size(14., 14.)
                            .color(C::TextMuted),
                    )
                    .child(rxui::tooltip(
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
                                tab.parameters.show = false;
                                tab.map.show = false;
                                if !tab.search.is_empty() {
                                    tab.filter(String::new());
                                }
                                tab.select(idx);
                                tab.reveal_signal(cx);
                            })),
                        // Type, binding and rate rarely change. The inspector edits them.
                        format!(
                            "{}\n{} · {} · {} Hz · {}",
                            node.path, desc.ty, r.binding, r.options.rate_hz, r.acquisition
                        ),
                    )),
            ))
            .child(
                crate::plot::trend(
                    &r.live,
                    self.work.span,
                    cx.theme().color(C::TextMuted),
                    cx.theme().color(C::Warning),
                )
                .width_percent(0.08)
                .max_width(84.),
            )
            .child(
                mono(value)
                    .accessibility_label(format!("Latest value for {}", node.path))
                    .width(132.)
                    .text_overflow(TextOverflow::Ellipsis)
                    .padding_right(8.)
                    .text_align(TextAlign::Right)
                    .selectable(true),
            )
            .child(rxui::tooltip(
                cx,
                state_cell(r).key(format!("state-{idx}")),
                r.failure.clone().unwrap_or_else(|| status(r)),
            ))
            .child(
                line()
                    .width(74.)
                    .gap(1.)
                    .child(
                        icon_button(if visible { Icon::EYE } else { Icon::EYE_OFF })
                            .size(24., 24.)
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
                        .size(24., 24.)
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
                            .size(24., 24.)
                            .key(format!("remove-{idx}"))
                            .accessibility_label(format!("Remove watch for {}", node.path))
                            .on_click(cx.listener(move |app, _, cx| {
                                app.request_watch_action(WatchAction::Remove(idx), cx)
                            })),
                    ),
            )
        });
        let mut panel = panel().background(C::Surface).child(header);
        if self.work.rows.is_empty() {
            panel = panel.child(small("Select a signal and choose Watch or Plot.").padding(16.));
        }
        row()
            .fill_width()
            .fill_height()
            .scroll_x()
            .child(panel.min_width(440.).child(table))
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
        let toolbar = line()
            .gap(3.)
            .flex_shrink(0.)
            .child(range.width(96.).selected(work.span).on_change(cx.listener(
                |app, e: &ChoiceEvent, _| {
                    if let Key::Integer(span) = e.key {
                        let w = &mut app.active().work;
                        w.span = span as u64;
                        w.host_offset = 0;
                        w.target_offset = 0;
                    }
                },
            )))
            .child(
                button(
                    line()
                        .gap(5.)
                        .child(icon(if work.frozen { Icon::PLAY } else { Icon::PAUSE }))
                        .child(label(if work.frozen { "Live" } else { "Freeze" })),
                )
                .padding_x(7.)
                .key("freeze")
                .variant(if work.frozen {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Quiet
                })
                .on_click(cx.listener(|app, _, _| app.active().work.toggle_freeze())),
            );
        charts::Board::Live(work).view(cx, toolbar, changes)
    }
}
