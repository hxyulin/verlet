use super::*;
use crate::{
    acquire::Status,
    model::{Index, Workspace},
    scope::Draft,
    trigger::Slope,
};

impl Desk {
    pub(super) fn edit_trigger(&mut self, node: Index) {
        self.charts().menu = None;
        let scope = &mut self.active().work.trigger;
        let last = scope.last.clone().filter(|d| d.node == node);
        scope.draft = Some(last.unwrap_or_else(|| Draft::new(node)));
    }
    fn arm_trigger(&mut self) {
        let tab = &mut self.tabs[self.current];
        let scope = &tab.work.trigger;
        let Some(draft) = scope.draft.clone().or_else(|| scope.last.clone()) else {
            return;
        };
        if let Err(error) = tab.work.arm(draft.clone(), &self.pump) {
            tab.work.trigger.draft = Some(Draft {
                error: Some(error),
                ..draft
            });
        }
    }
}
fn label(w: &Workspace, node: Index) -> &str {
    w.nodes[node].signal.as_ref().map_or("", |s| &s.label)
}
fn summary(w: &Workspace, draft: &Draft) -> String {
    let arrow = match draft.slope {
        Slope::Rising => '↑',
        Slope::Falling => '↓',
    };
    let mut text = format!("{} {arrow}", label(w, draft.node));
    if !w.digital(draft.node) {
        text.push_str(&format!(" {}", draft.fields[0].trim()));
        if let Some(unit) = w.nodes[draft.node]
            .signal
            .as_ref()
            .and_then(|s| s.descriptor.unit.as_ref())
        {
            text.push_str(&format!(" {unit}"));
        }
    }
    text
}
impl Board<'_> {
    pub(super) fn trigger_strip(self, ui: &mut Ui<'_, Desk>, status: Option<&Status>) {
        let Self::Live(w) = self else {
            return;
        };
        let scope = &w.trigger;
        if scope.draft.is_none()
            && status.is_none()
            && scope.capture.is_none()
            && scope.note.is_none()
        {
            return;
        }
        line(ui)
            .key("trigger-strip")
            .fill_width()
            .min_height(34.)
            .padding_x(12.)
            .gap(6.)
            .show(|ui| {
                if let Some(draft) = &scope.draft {
                    small(ui, format!("Trigger {}", label(w, draft.node))).color(C::TEXT);
                    for (name, slope) in [("Rising", Slope::Rising), ("Falling", Slope::Falling)] {
                        toggle(ui, name, draft.slope == slope)
                            .key(format!("trigger-{}", name.to_lowercase()))
                            .on_click(move |app, cx| {
                                if let Some(d) = &mut app.active().work.trigger.draft {
                                    d.slope = slope;
                                    cx.notify();
                                }
                            });
                    }
                    let unit = w.nodes[draft.node]
                        .signal
                        .as_ref()
                        .and_then(|s| s.descriptor.unit.as_ref())
                        .map(|unit| format!(" ({unit})"))
                        .unwrap_or_default();
                    let names = [
                        format!("Level{unit}"),
                        "Hysteresis".into(),
                        "Before (ms)".into(),
                        "After (ms)".into(),
                    ];
                    // A bool has one level.
                    let first = if w.digital(draft.node) { 2 } else { 0 };
                    for (i, name) in names.into_iter().enumerate().skip(first) {
                        let key = format!("trigger-field-{i}");
                        small(ui, name.clone());
                        let value = ui.keep(&key, || Value::new(draft.fields[i].clone()));
                        ui.text_input(&value)
                            .key(key)
                            .width(56.)
                            .accessibility_label(name)
                            .placeholder(if i == 1 { "0" } else { "" })
                            .on_propose(move |app, text, _| {
                                if let Some(d) = &mut app.active().work.trigger.draft {
                                    value.set(text.clone());
                                    d.fields[i] = text;
                                }
                            });
                    }
                    ui.spacer();
                    ui.button("Arm").key("arm-trigger").on_click(|app, cx| {
                        app.arm_trigger();
                        cx.notify();
                    });
                    quiet(ui, "Cancel")
                        .key("cancel-trigger")
                        .on_click(|app, cx| {
                            app.active().work.trigger.draft = None;
                            cx.notify();
                        });
                    return;
                }
                let condition = scope
                    .last
                    .as_ref()
                    .map(|d| summary(w, d))
                    .unwrap_or_default();
                if let Some(status) = status {
                    style::dot(ui, C::WARNING);
                    let waiting = match status {
                        Status::Armed => {
                            small(ui, "Armed").color(C::TEXT);
                            String::new()
                        }
                        Status::Collecting(waiting) => {
                            small(ui, "Collecting").color(C::TEXT);
                            let names: Vec<_> =
                                waiting.iter().map(|&node| label(w, node)).collect();
                            if names.is_empty() {
                                String::new()
                            } else {
                                format!("Waiting for {}", names.join(", "))
                            }
                        }
                    };
                    mono(ui, condition);
                    small(ui, waiting).fill_width();
                    quiet(ui, "Stop").key("stop-trigger").on_click(|app, cx| {
                        app.active().work.stop_trigger();
                        cx.notify();
                    });
                    return;
                }
                if let Some((hit, capture)) = &scope.capture {
                    let problems: Vec<_> = capture
                        .traces
                        .iter()
                        .filter_map(|t| Some(format!("{} {}", label(w, t.node), t.problem()?)))
                        .collect();
                    style::dot(ui, C::SUCCESS);
                    small(ui, "Triggered").color(C::TEXT);
                    mono(ui, format!("{condition} @ {} µs", hit.sample.time_us));
                    small(ui, problems.join(" · "))
                        .key("trigger-problems")
                        .fill_width()
                        .color(C::WARNING);
                    if !scope.shown {
                        quiet(ui, "Show capture")
                            .key("show-capture")
                            .on_click(|app, cx| {
                                app.active().work.show_capture();
                                cx.notify();
                            });
                    }
                } else if let Some(note) = scope.note {
                    small(ui, note).color(C::WARNING);
                    mono(ui, condition);
                    ui.spacer();
                }
                let node = scope.last.as_ref().map(|d| d.node);
                ui.button("Rearm").key("rearm-trigger").on_click(|app, cx| {
                    app.arm_trigger();
                    cx.notify();
                });
                quiet(ui, "Edit")
                    .key("edit-trigger")
                    .on_click(move |app, cx| {
                        if let Some(node) = node {
                            app.edit_trigger(node);
                            cx.notify();
                        }
                    });
                quiet(ui, "Clear").key("clear-trigger").on_click(|app, cx| {
                    app.active().work.clear_trigger();
                    cx.notify();
                });
            });
        if let Some(error) = scope.draft.as_ref().and_then(|d| d.error.as_ref()) {
            small(ui, error.clone())
                .wrap()
                .key("trigger-error")
                .padding_x(12.)
                .color(C::DANGER);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        Desk,
        acquire::Status,
        tests::{demo_desk, until},
    };
    use rxui::{Find, TestUi};
    use web_time::{Duration, Instant};

    fn refresh(ui: &mut TestUi<Desk, rxui::render::engine::Engine>) {
        ui.update(Desk::woken);
    }

    #[test]
    #[ignore = "requires a GPU adapter and system fonts"]
    fn native_controls_for_triggers() {
        let mut desk = demo_desk();
        until(&mut desk, |w| {
            w.rows.iter().all(|r| r.live.latest().is_some())
        });
        let node = desk.tabs[0].work.rows[0].node;
        let mut ui = crate::tests::rendered(desk, [1180., 780.]);

        ui.frame();
        assert!(ui.find_all(Find::key("trigger-strip")).is_empty());
        ui.click(Find::key(format!("trace-1-{node}")));
        ui.click(Find::key("trigger-trace"));
        assert!(ui.read(|d| d.tabs[0].work.charts.menu.is_none()));

        crate::tests::frame(&mut ui, "trigger", [1180, 780]);
        // A blank level stays in the form with its reason.
        ui.click(Find::key("arm-trigger"));
        assert!(!ui.find_all(Find::key("trigger-error")).is_empty());
        assert!(ui.read(|d| d.tabs[0].work.trigger.status().is_none()));
        ui.click(Find::key("trigger-falling"));
        ui.click(Find::key("trigger-rising"));
        ui.click(Find::key("trigger-field-0"));
        ui.write("10");
        ui.click(Find::key("trigger-field-1"));
        ui.write("0.5");
        ui.click(Find::key("arm-trigger"));
        assert!(ui.read(|d| matches!(d.tabs[0].work.trigger.status(), Some(Status::Armed))));
        assert!(!ui.find_all(Find::key("stop-trigger")).is_empty());
        assert!(ui.read(|d| !d.tabs[0].work.frozen));

        let start = Instant::now();
        while ui.read(|d| d.tabs[0].work.trigger.capture.is_none()) {
            refresh(&mut ui);
            assert!(start.elapsed() < Duration::from_secs(6), "trigger timeout");
            std::thread::sleep(Duration::from_millis(4));
        }
        ui.frame();
        assert!(ui.read(|d| d.tabs[0].work.frozen && d.tabs[0].work.charts.pinned.is_some()));
        assert!(ui.find_all(Find::key("show-capture")).is_empty());

        // The toolbar resumes live data. The strip keeps the capture.
        ui.click(Find::key("freeze"));
        refresh(&mut ui);
        assert!(ui.read(|d| !d.tabs[0].work.frozen && d.tabs[0].work.span == 5_000_000));
        ui.click(Find::key("show-capture"));
        assert!(ui.read(|d| d.tabs[0].work.frozen && d.tabs[0].work.trigger.shown));

        ui.click(Find::key("edit-trigger"));
        assert_eq!(
            ui.read(|d| d.tabs[0].work.trigger.draft.clone().unwrap().fields[0].clone()),
            "10"
        );
        ui.click(Find::key("cancel-trigger"));
        ui.click(Find::key("rearm-trigger"));
        assert!(ui.read(|d| {
            let w = &d.tabs[0].work;
            !w.frozen && w.trigger.capture.is_none() && w.trigger.status().is_some()
        }));
        ui.click(Find::key("stop-trigger"));
        assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
        ui.frame();
        assert!(ui.find_all(Find::key("trigger-strip")).is_empty());
    }
}
