//! The header of a live task trace above the shared timeline.
use super::{C, Ui, grow, heading, line, small, spacer};
use crate::{Desk, tasks::Trace};
use rxui::{ButtonVariant, Element, Icon, IntoElement, TextOverflow, button, column, icon_button};
use verlet_ui::style::count;

impl Trace {
    pub(super) fn view(&self, cx: Ui<'_, '_>, connected: bool) -> Element {
        let running = self.running();
        let control = if running {
            button("Stop")
                .key("task-stop")
                .accessibility_label("Stop the task trace")
                .on_click(cx.listener(|app, _, _| app.stop_tasks()))
        } else {
            button("Start")
                .key("task-start")
                .variant(ButtonVariant::Primary)
                .accessibility_label("Start the task trace")
                .disabled(!connected)
                .on_click(cx.listener(|app, _, _| app.start_tasks()))
        };
        let shown = self.records - self.dropped;
        let status = match &self.error {
            Some(error) => small(error.clone()).color(C::Danger).selectable(true),
            None if running || self.records > 0 => {
                let state = if running { "Capturing" } else { "Stopped" };
                let mut text = format!("{state}   ·   {}", count(self.records, "record"));
                if self.dropped > 0 {
                    text.push_str(&format!("   ·   showing the newest {shown}"));
                }
                small(text)
            }
            None if !connected => small("Disconnected").color(C::Warning),
            None => small("Start reads this session's scheduler events. Watches keep running."),
        };
        let header = line()
            .fill_width()
            .height(36.)
            .flex_shrink(0.)
            .padding_x(12.)
            .background(C::Surface)
            .border_top(1.)
            .border_color(C::Divider)
            .key("task-trace")
            .child(heading("Tasks"))
            .child(control.height(25.).flex_shrink(0.))
            .child(grow(
                status
                    .key("task-status")
                    .text_overflow(TextOverflow::Ellipsis),
            ))
            .child(spacer())
            .child(
                icon_button(Icon::X)
                    .key("task-close")
                    .accessibility_label("Close the task timeline")
                    .on_click(cx.listener(|app, _, _| app.toggle_tasks())),
            );
        grow(column().fill_width())
            .min_height(190.)
            .child(header)
            .child(grow(column().fill_width()).child(self.panel.view(cx, Desk::task_panel)))
    }
}
