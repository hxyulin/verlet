//! Header of the live task timeline.
use super::{Desk, Ui};
use crate::actions::Control;
use rxui::{Icon, theme as C};
use verlet_ui::style::PrimaryUnless as _;
use verlet_ui::style::{count, heading, line, small};

impl Desk {
    pub(crate) fn page_tasks(&self, ui: &mut Ui<'_, Self>) {
        let Some(tab) = self.tabs.get(self.current) else {
            return;
        };
        let Some(trace) = &tab.tasks else { return };
        let control = tab.trace_control(&tab.work.session.actions());
        let running = control == Control::Stop;
        ui.column().fill().min_height(190.).show(|ui| {
            ui.divider();
            line(ui)
                .fill_width()
                .height(36.)
                .padding_x(12.)
                .background(C::SURFACE)
                .key("task-trace")
                .show(|ui| {
                    heading(ui, "Tasks");
                    if running {
                        ui.button("Stop")
                            .height(25.)
                            .key("task-stop")
                            .accessibility_label("Stop the task trace")
                            .on_click(|d, cx| {
                                d.stop_tasks();
                                cx.notify();
                            });
                    } else {
                        let start = ui
                            .button("Start")
                            .height(25.)
                            .key("task-start")
                            .accessibility_label("Start the task trace")
                            .primary_unless(control.blocked().is_some())
                            .on_click(|d, cx| {
                                d.start_tasks();
                                cx.notify();
                            });
                        if let Some(reason) = control.blocked() {
                            start.accessibility_description(reason.to_owned());
                        }
                    }
                    let status = match (&trace.error, control.blocked()) {
                        (Some(error), _) => small(ui, error.clone())
                            .wrap()
                            .color(C::DANGER)
                            .selectable(),
                        (None, blocked) if running || trace.records > 0 => {
                            let state = if running { "Capturing" } else { "Stopped" };
                            let mut text =
                                format!("{state}   ·   {}", count(trace.records, "record"));
                            if trace.dropped > 0 {
                                text.push_str(&format!(
                                    "   ·   showing the newest {}",
                                    trace.records - trace.dropped
                                ));
                            }
                            match blocked {
                                Some(reason) => {
                                    small(ui, format!("{text}   ·   {reason}")).color(C::WARNING)
                                }
                                None => small(ui, text),
                            }
                        }
                        (None, Some(reason)) => small(ui, reason.to_owned())
                            .wrap()
                            .color(C::WARNING)
                            .selectable(),
                        (None, None) => small(
                            ui,
                            "Start reads this session's scheduler events. Watches keep running.",
                        )
                        .wrap(),
                    };
                    status
                        .key("task-status")
                        .fill_width()
                        .ellipsis(rxui::Ellipsis::End);
                    ui.icon_button(Icon::X, "Close the task timeline")
                        .key("task-close")
                        .on_click(|d, cx| {
                            d.toggle_tasks();
                            cx.notify();
                        });
                });
            trace.panel.view(ui, Desk::task_panel);
        });
    }
}
