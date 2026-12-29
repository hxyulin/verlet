mod review;
pub(crate) use review::Review;
mod style;
pub(crate) use style::themes;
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
mod playback;
mod session;
mod startup;
pub(crate) use session::Menu;
#[cfg(feature = "native")]
mod tools;
#[cfg(not(feature = "native"))]
#[path = "portable/tools.rs"]
mod tools;
mod workspace;

mod watches;
use crate::shell::FileDropEvent;
use crate::{
    Desk, Tab,
    docking::{PANE, Panel, Panels},
    model::{Index, Row},
};
pub(crate) use commands::Commands;
use rxui::{
    Cx, Entity, Files, Ui, Value, View,
    controls::{DockPanel, DockState, dock},
};
pub(crate) use tools::Tools;
use verlet_core::WatchEvent;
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

    fn request_watch_action(&mut self, action: WatchAction, cx: &mut Cx<'_, Self>) {
        let affected = self.affected_formulas(action);
        if affected.is_empty() {
            self.run_watch_action(action, cx);
        } else {
            self.watch_warning = Some(WatchWarning { action, affected });
        }
    }

    fn run_watch_action(&mut self, action: WatchAction, cx: &mut Cx<'_, Self>) {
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

impl Desk {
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

struct Slot(rxui::Content);
impl View for Slot {
    fn build(&self, ui: &mut Ui<'_, Self>) {
        ui.insert(&self.0);
    }
}
impl Desk {
    fn panel(&self, p: Panel, ui: &mut Ui<'_, Self>) {
        match p {
            Panel::Browser if self.media.selected.is_some() => self.page_replay_browser(ui),
            Panel::Tuning if self.media.selected.is_some() => self.page_replay_writes(ui),
            Panel::Browser => self.page_browser(ui),
            Panel::Watches => self.page_watches(ui),
            Panel::Analysis => self.page_plots(ui),
            Panel::Table => self.page_table(ui),
            Panel::Tuning => self.page_parameters(ui),
            Panel::Console => self.page_console(ui),
            Panel::Can => self.page_can(ui),
        }
    }
    // RXUI03-STUB E lesson_view
    #[cfg(any(feature = "mock", test))]
    fn lesson_view(&self, ui: &mut Ui<'_, Self>) {
        ui.label("Guided workspace");
    }
    // RXUI03-STUB E page_replay_browser
    fn page_replay_browser(&self, ui: &mut Ui<'_, Self>) {
        ui.label("Recorded signals");
    }
    // RXUI03-STUB E page_replay_writes
    fn page_replay_writes(&self, ui: &mut Ui<'_, Self>) {
        ui.label("Recorded writes");
    }
    fn workspace_body(&self, ui: &mut Ui<'_, Self>) {
        if self.on_home() {
            self.page_startup(ui);
            return;
        }
        if self.bench().is_some() {
            self.page_bench(ui);
            return;
        }
        if self.media.selected.is_some() {
            ui.part(Desk::page_playback);
        }
        let Some(board) = self.board() else { return };
        let tasks = self.board_is_live() && self.tabs[self.current].tasks.is_some();
        ui.column()
            .fill()
            .key(format!("workspace-{}", self.current))
            .show(|ui| {
                ui.column()
                    .fill()
                    .show(|ui| self.docked(ui, &board.charts().document.dock));
                if tasks {
                    ui.column().fill().show(|ui| {
                        ui.part(Desk::page_tasks);
                    });
                }
            });
        if self.board_is_live() {
            ui.part(Desk::diagnostics);
        }
    }
    fn docked(&self, ui: &mut Ui<'_, Self>, panels: &Panels) {
        panels.fit(ui.window_size()[0]);
        let id = panels.id();
        let layout = panels.layout();
        let available = Panel::EACH.map(|p| panels.available(p));
        let (state, last) = ui.keep(("dock", id, available), || {
            let state = DockState::new(layout.clone());
            for p in Panel::EACH.into_iter().filter(|p| panels.available(*p)) {
                let slot = ui.content(move |d, ui| {
                    if d.board()
                        .is_some_and(|b| b.charts().document.dock.id() == id)
                    {
                        d.panel(p, ui);
                    }
                });
                state.add(
                    p.key(),
                    DockPanel::new(p.title(), &Entity::new(Slot(slot)))
                        .detachable(false)
                        .keep_hidden(false),
                );
            }
            (
                state,
                std::rc::Rc::new(std::cell::RefCell::new(layout.clone())),
            )
        });
        if *last.borrow() != layout {
            state.set_layout(&layout);
            *last.borrow_mut() = layout;
        }
        ui.add(
            dock(&state)
                .min_size(PANE)
                .on_close(ui, move |d, name, cx| {
                    if let Some(p) = Panel::EACH.into_iter().find(|p| p.key() == name)
                        && d.board()
                            .is_some_and(|b| b.charts().document.dock.id() == id)
                    {
                        d.change_panels(|panels| panels.toggle(p));
                        cx.notify();
                    }
                })
                .on_commit(ui, move |d, layout, cx| {
                    if d.board()
                        .is_some_and(|b| b.charts().document.dock.id() == id)
                    {
                        let mut changed = false;
                        d.change_panels(|panels| changed = panels.commit(id, &layout));
                        *last.borrow_mut() = layout;
                        if changed {
                            cx.notify();
                        }
                    }
                }),
        )
        .fill();
    }
    fn dialog_kind(&self) -> Option<Dialog> {
        if self.watch_warning.is_some() {
            Some(Dialog::Warning)
        } else if self.review.is_some() {
            Some(Dialog::Review)
        } else if self.setup.is_some() {
            Some(Dialog::Setup)
        } else if self.formula.is_some() {
            Some(Dialog::Formula)
        } else if self.analysis.is_some() {
            Some(Dialog::Analysis)
        } else if self.experiment.show {
            Some(Dialog::Experiment)
        } else if self
            .tabs
            .get(self.current)
            .is_some_and(|t| t.parameters.sets.modal())
        {
            Some(Dialog::LiveSets)
        } else if self.offline_sets.show {
            Some(Dialog::Sets)
        } else if self.dashboard.open {
            Some(Dialog::Workspace)
        } else {
            None
        }
    }
    fn cancel_dialog(&mut self, cx: &mut Cx<'_, Self>) {
        match self.dialog_kind() {
            Some(Dialog::Warning) => self.watch_warning = None,
            Some(Dialog::Review) => self.review = None,
            Some(Dialog::Setup) => self.dismiss_picker(),
            Some(Dialog::Formula) => self.formula = None,
            Some(Dialog::Analysis) => self.analysis = None,
            Some(Dialog::Experiment) => self.experiment.show = false,
            Some(Dialog::LiveSets) => {
                let sets = &mut self.active().parameters.sets;
                if !sets.busy() && sets.progress.is_none() {
                    sets.leave_review();
                }
            }
            Some(Dialog::Sets) => self.offline_sets.show = false,
            Some(Dialog::Workspace) => {
                if self.opening.is_some() || self.dashboard.saving.is_some() {
                    return;
                }
                if self.dashboard.tools.is_open() {
                    self.dashboard.tools.back();
                } else {
                    self.close_dashboard();
                }
            }

            None => return,
        }
        cx.notify();
    }
    fn dialogs(&self, ui: &mut Ui<'_, Self>) {
        self.sync_parameter_access();
        let Some(kind) = self.dialog_kind() else {
            return;
        };
        let open = ui.keep(("dialog", kind), || Value::new(Some(kind)));
        let ui_theme = ui.theme();
        ui.dialog(&open, |d, kind, ui| {
            if *kind == Dialog::Setup {
                return d.page_hardware(ui);
            }
            if *kind == Dialog::Warning {
                if let Some(w) = &d.watch_warning {
                    w.dialog(ui);
                }
                return;
            }
            let own_actions = matches!(
                kind,
                Dialog::Review
                    | Dialog::LiveSets
                    | Dialog::Sets
                    | Dialog::Experiment
                    | Dialog::Workspace
            );
            let padding = if own_actions { 0. } else { 18. };
            ui.column().raised().padding(padding).gap(10.).show(|ui| {
                match kind {
                    Dialog::Warning => unreachable!(),
                    Dialog::Review => d.page_review(ui),
                    Dialog::Setup => unreachable!(),
                    Dialog::Formula => d.page_formula(ui),
                    Dialog::Analysis => d.page_analysis(ui),
                    Dialog::Experiment => d.experiment_dialog(ui),
                    Dialog::LiveSets | Dialog::Sets => d.page_sets(ui),
                    Dialog::Workspace => d.page_workspace(ui),
                }
                if !own_actions {
                    ui.button("Cancel").on_click(Desk::cancel_dialog);
                }
            });
        })
        // RXUI blends in linear light. A 50% sRGB backdrop leaves 21.4% linear light.
        .backdrop(if ui_theme.is_dark() {
            style::dialog(&ui_theme)
        } else {
            rxui::Color::rgb(0, 0, 0).with_alpha(0.786)
        })
        .on_close_request(|d, cx| {
            cx.prevent_default();
            d.cancel_dialog(cx);
        });
    }
}
#[derive(Clone, Copy, Hash, PartialEq, Eq)]
enum Dialog {
    Warning,
    Review,
    Setup,
    Formula,
    Analysis,
    Experiment,
    Sets,
    LiveSets,
    Workspace,
}
impl View for Desk {
    fn build(&self, ui: &mut Ui<'_, Self>) {
        #[cfg(any(feature = "mock", test))]
        if self
            .tabs
            .get(self.current)
            .is_some_and(|t| t.work.lesson.is_some())
        {
            self.lesson_view(ui);
            return;
        }
        #[cfg(all(windows, feature = "native"))]
        ui.add(rxui::controls::menu_bar());
        let mut root = ui
            .column()
            .fill()
            .on_drag_over::<Files>(|d, e, cx| {
                if let Some(p) = e.payload.paths.first()
                    && d.drop_target().is_some()
                {
                    if !d.file_hover {
                        d.file_drop(&FileDropEvent::Hovered(p.clone()), cx);
                        cx.notify();
                    }
                } else {
                    cx.prevent_default();
                }
            })
            .on_drag_leave(|d, cx| {
                d.file_drop(&FileDropEvent::Cancelled, cx);
                cx.notify();
            })
            .on_drop::<Files>(|d, e, cx| {
                if let Some(p) = e.payload.paths.first() {
                    d.file_drop(&FileDropEvent::Dropped(p.clone()), cx);
                    cx.notify();
                }
            });
        for (a, cmd) in &self.commands.0 {
            let a = *a;
            root = root.on_command_when(cmd, move |d| d.enabled(a), move |d, cx| d.execute(a, cx));
        }
        root.show(|ui| {
            ui.stack()
                .fill()
                .background(rxui::theme::BACKGROUND)
                .show(|ui| {
                    ui.block()
                        .width(1.)
                        .height(1.)
                        .key("landing")
                        .reference(&self.landing)
                        .focusable(true)
                        .tab_stop(false)
                        .accessibility_label("Opening panel")
                        .on_focus(|d, focused, cx| {
                            if focused && !d.tabs.is_empty() {
                                d.land(cx);
                                cx.notify();
                            }
                        });
                    ui.column()
                        .fill()
                        .key("below")
                        .reference(&self.below.handle)
                        .bind_inert(|d| d.intro.is_some())
                        .on_focus(|d, on, _| d.below.focused = on)
                        .show(|ui| {
                            ui.part(Desk::chrome);
                            ui.part(Desk::workspace_body);
                        });
                    // The welcome page covers the workspace. Dialogs can still open above it.
                    ui.part(|d, ui| {
                        if d.intro.is_some() {
                            ui.column()
                                .fill()
                                .background(rxui::theme::BACKGROUND)
                                .on_shortcut(rxui::Key::Escape, |d, cx| {
                                    if d.escape_intro(cx) {
                                        cx.notify();
                                    }
                                })
                                .show(|ui| d.page_onboarding(ui));
                        }
                    });
                    ui.part(|d, ui| {
                        if d.file_hover && d.drop_target() == Some(crate::files::Target::Replay) {
                            ui.row()
                                .key("file-drop-hint")
                                .fill_width()
                                .height(40.)
                                .align(rxui::Align::Center)
                                .pointer_events(false)
                                .border(1.)
                                .border_color(rxui::theme::FOCUS)
                                .radius(6.)
                                .show(|ui| {
                                    ui.spacer();
                                    verlet_ui::style::heading(
                                        ui,
                                        "Drop an MCAP to open a recording",
                                    )
                                    .padding(8.)
                                    .background(rxui::theme::RAISED)
                                    .radius(6.);
                                    ui.spacer();
                                });
                        }
                    });
                });
            ui.part(Desk::dialogs);
        });
    }
}
impl WatchWarning {
    fn dialog(&self, ui: &mut Ui<'_, Desk>) {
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

        ui.column()
            .raised()
            .width(460.)
            .key("watch-warning")
            .accessibility_label(title)
            .padding(16.)
            .gap(12.)
            .show(|ui| {
                verlet_ui::style::heading(ui, title);
                ui.scroll().fill_width().max_height(180.).show(|ui| {
                    verlet_ui::style::small(ui, self.affected.join(", "));
                });
                verlet_ui::style::line(ui).fill_width().show(|ui| {
                    ui.spacer();
                    verlet_ui::style::quiet(ui, "Cancel")
                        .key("cancel-watch-action")
                        .on_click(Desk::cancel_dialog);
                    ui.button(apply)
                        .key("confirm-watch-action")
                        .on_click(|d, cx| {
                            if let Some(w) = d.watch_warning.take() {
                                d.run_watch_action(w.action, cx);
                                cx.notify();
                            }
                        });
                });
            });
    }
}

#[cfg(test)]
mod dialog_tests {
    use crate::tests::demo_desk;
    use rxui::{Find, Key, TestUi};

    fn cannot_switch(desk: &mut super::Desk) {
        use verlet_inspect::{Code, Command};
        let view = desk.selected_view_id().unwrap();
        let share = "c9315616-9151-4e93-8b57-b34dcbf1bbdb".parse().unwrap();
        assert_eq!(
            desk.control(view, share, Command::Select {})
                .unwrap_err()
                .code,
            Code::Busy
        );
    }

    #[test]
    fn workspace_cannot_be_dismissed_while_opening_or_saving() {
        for saving in [false, true] {
            let mut ui = TestUi::new(demo_desk(), [960., 660.]);
            ui.update(|desk, cx| {
                desk.dashboard.open = true;
                let task = cx.after(std::time::Duration::from_secs(60), |_, _| {});
                if saving {
                    desk.dashboard.saving = Some(task);
                } else {
                    desk.opening = Some(task);
                }
                cx.notify();
            });
            assert!(ui.find(Find::key("cancel-workspace")).is_disabled);
            ui.key(Key::Escape);
            assert!(ui.read(|desk| desk.dashboard.open && desk.control_dialog_open()));
            ui.click_at([2., 2.]);
            assert!(ui.read(|desk| desk.dashboard.open));
            ui.update(|desk, cx| {
                cannot_switch(desk);
                desk.opening = None;
                desk.dashboard.saving = None;
                cx.notify();
            });
            ui.key(Key::Escape);
            assert!(ui.read(|desk| !desk.dashboard.open));
            assert!(ui.warnings().is_empty());
        }
    }

    #[test]
    fn escape_dismisses_comparison_dialogs() {
        let mut ui = TestUi::new(demo_desk(), [960., 660.]);
        for experiment in [true, false] {
            ui.update(|desk, cx| {
                desk.experiment.show = experiment;
                desk.offline_sets.show = !experiment;
                cannot_switch(desk);
                cx.notify();
            });
            assert!(ui.read(|desk| desk.control_dialog_open()));
            ui.key(Key::Escape);
            assert!(ui.read(|desk| !desk.experiment.show && !desk.offline_sets.show));
        }
        assert!(ui.warnings().is_empty());
    }
}
