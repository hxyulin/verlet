//! Trigger controls for a live tab. One strip holds the form, the armed
//! state and the last capture.
use super::{Board, C, Desk, SignalId, Ui, grow, line, mono, quiet, small, spacer, toggle};
use crate::{
    acquire::Status,
    model::{Index, Workspace},
    scope::Draft,
    trigger::Slope,
    view::dot,
};
use rxui::{
    ButtonVariant, Element, IntoElement, TextChangeEvent, TextOverflow, column,
    taffy::prelude::FlexWrap, text_input,
};

impl Desk {
    pub(super) fn edit_trigger(&mut self, node: Index) {
        self.charts().menu = None;
        let scope = &mut self.active().work.trigger;
        let last = scope.last.clone().filter(|d| d.node == node);
        scope.draft = Some(last.unwrap_or_else(|| Draft::new(node)));
    }

    /// Arm the open form, or the last settings again when it is closed.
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

/// The armed condition in one line, such as `speed ↑ 10 rad/s`.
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
    /// The trace menu entry. Only a watched live signal can arm a trigger.
    pub(super) fn trigger_item(self, cx: Ui<'_, '_>, signal: SignalId) -> Option<Element> {
        let (Self::Live(w), Some(node)) = (self, signal.raw()) else {
            return None;
        };
        Some(
            verlet_ui::layout::trace::action("Trigger…", rxui::Icon::GIT_BRANCH)
                .key("trigger-trace")
                .disabled(!w.row(node).is_some_and(|r| r.running()))
                .on_click(cx.listener(move |app, _, _| app.edit_trigger(node))),
        )
    }

    pub(super) fn trigger_strip(self, cx: Ui<'_, '_>) -> Option<Element> {
        let Self::Live(w) = self else {
            return None;
        };
        let scope = &w.trigger;
        let strip = line()
            .key("trigger-strip")
            .fill_width()
            .min_height(34.)
            .padding_x(12.)
            .gap(6.)
            .flex_shrink(0.)
            .layout(|style| style.flex_wrap = FlexWrap::Wrap);
        if let Some(draft) = &scope.draft {
            return Some(form(w, draft, strip, cx));
        }
        let stop = quiet("Stop")
            .key("stop-trigger")
            .on_click(cx.listener(|app, _, _| app.active().work.stop_trigger()));
        let again =
            |strip: Element| {
                let node = scope.last.as_ref().map(|d| d.node);
                strip
                    .child(
                        quiet("Rearm")
                            .key("rearm-trigger")
                            .variant(ButtonVariant::Default)
                            .on_click(cx.listener(|app, _, _| app.arm_trigger())),
                    )
                    .child(quiet("Edit").key("edit-trigger").on_click(cx.listener(
                        move |app, _, _| {
                            if let Some(node) = node {
                                app.edit_trigger(node);
                            }
                        },
                    )))
                    .child(
                        quiet("Clear")
                            .key("clear-trigger")
                            .on_click(cx.listener(|app, _, _| app.active().work.clear_trigger())),
                    )
            };
        let condition = scope
            .last
            .as_ref()
            .map(|d| summary(w, d))
            .unwrap_or_default();
        Some(match scope.status() {
            Some(Status::Armed) => strip
                .child(dot(C::Warning))
                .child(small("Armed").color(C::Text))
                .child(mono(condition))
                .child(spacer())
                .child(stop),
            Some(Status::Collecting(waiting)) => {
                let names: Vec<_> = waiting.iter().map(|&node| label(w, node)).collect();
                strip
                    .child(dot(C::Warning))
                    .child(small("Collecting").color(C::Text))
                    .child(mono(condition))
                    .child(grow(
                        small(if names.is_empty() {
                            String::new()
                        } else {
                            format!("Waiting for {}", names.join(", "))
                        })
                        .text_overflow(TextOverflow::Ellipsis),
                    ))
                    .child(stop)
            }
            None => {
                if let Some((hit, capture)) = &scope.capture {
                    let problems: Vec<_> = capture
                        .traces
                        .iter()
                        .filter_map(|t| Some(format!("{} {}", label(w, t.node), t.problem()?)))
                        .collect();
                    let mut strip = strip
                        .child(dot(C::Success))
                        .child(small("Triggered").color(C::Text))
                        .child(mono(format!("{condition} @ {} µs", hit.sample.time_us)))
                        .child(grow(
                            small(problems.join(" · "))
                                .key("trigger-problems")
                                .color(C::Warning)
                                .text_overflow(TextOverflow::Ellipsis),
                        ));
                    if !scope.shown {
                        strip =
                            strip.child(quiet("Show capture").key("show-capture").on_click(
                                cx.listener(|app, _, _| app.active().work.show_capture()),
                            ));
                    }
                    again(strip)
                } else {
                    again(
                        strip
                            .child(small(scope.note?).color(C::Warning))
                            .child(mono(condition))
                            .child(spacer()),
                    )
                }
            }
        })
    }
}

fn form(w: &Workspace, draft: &Draft, strip: Element, cx: Ui<'_, '_>) -> Element {
    let mut strip = strip.child(small(format!("Trigger {}", label(w, draft.node))).color(C::Text));
    for (name, slope) in [("Rising", Slope::Rising), ("Falling", Slope::Falling)] {
        strip = strip.child(
            toggle(name, draft.slope == slope)
                .key(format!("trigger-{}", name.to_lowercase()))
                .on_click(cx.listener(move |app, _, _| {
                    if let Some(draft) = &mut app.active().work.trigger.draft {
                        draft.slope = slope;
                    }
                })),
        );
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
        strip = strip.child(
            line()
                .gap(4.)
                .flex_shrink(0.)
                .child(small(name.clone()))
                .child(
                    text_input(draft.fields[i].clone())
                        .accessibility_label(name)
                        .key(format!("trigger-field-{i}"))
                        .width(64.)
                        .placeholder(if i == 1 { "0" } else { "" })
                        .on_change(cx.listener(move |app, e: &TextChangeEvent, _| {
                            if let Some(draft) = &mut app.active().work.trigger.draft {
                                draft.fields[i] = e.value.clone();
                            }
                        }))
                        .into_element(),
                ),
        );
    }
    let strip = strip
        .child(spacer())
        .child(
            quiet("Arm")
                .key("arm-trigger")
                .variant(ButtonVariant::Default)
                .on_click(cx.listener(|app, _, _| app.arm_trigger())),
        )
        .child(
            quiet("Cancel")
                .key("cancel-trigger")
                .on_click(cx.listener(|app, _, _| app.active().work.trigger.draft = None)),
        );
    let Some(error) = &draft.error else {
        return strip;
    };
    column().fill_width().flex_shrink(0.).child(strip).child(
        small(error.clone())
            .key("trigger-error")
            .padding_x(12.)
            .color(C::Danger),
    )
}

#[cfg(test)]
mod tests {
    use crate::{
        Desk,
        acquire::Status,
        tests::{demo_desk, until},
    };
    use rxui::{TestUi, TextInputEvent::Insert, drawing::GraphicsContext};
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };

    fn refresh(ui: &mut TestUi<Desk>) {
        let root = ui.entity().clone();
        ui.runtime()
            .update(|cx| root.update(cx, |desk, _| desk.refresh()));
    }

    #[test]
    #[ignore = "requires a GPU adapter and system fonts"]
    fn native_controls_for_triggers() {
        let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
        let mut desk = demo_desk();
        until(&mut desk, |w| {
            w.rows.iter().all(|r| r.live.latest().is_some())
        });
        let node = desk.tabs[0].work.rows[0].node;
        let mut ui = TestUi::new(&graphics, [1180, 780], desk).unwrap();
        ui.runtime()
            .configure_tasks(
                Arc::new(rxui::ThreadPoolExecutor::new(1, 1).unwrap()),
                || {},
            )
            .unwrap();
        ui.painter_mut().fonts_mut().load_system_fonts();
        ui.render().unwrap();
        assert!(ui.element("trigger-strip").unwrap().is_none());
        assert!(ui.click(format!("trace-1-{node}")).unwrap());
        assert!(ui.click("trigger-trace").unwrap());
        assert!(ui.read(|d| d.tabs[0].work.charts.menu.is_none()));

        // A blank level stays in the form with its reason.
        assert!(ui.click("arm-trigger").unwrap());
        assert!(ui.element("trigger-error").unwrap().is_some());
        assert!(ui.read(|d| d.tabs[0].work.trigger.status().is_none()));
        assert!(ui.click("trigger-falling").unwrap());
        assert!(ui.click("trigger-rising").unwrap());
        assert!(ui.click("trigger-field-0").unwrap());
        ui.text_input(Insert("10".into())).unwrap();
        assert!(ui.click("trigger-field-1").unwrap());
        ui.text_input(Insert("0.5".into())).unwrap();
        assert!(ui.click("arm-trigger").unwrap());
        assert!(ui.read(|d| matches!(d.tabs[0].work.trigger.status(), Some(Status::Armed))));
        assert!(ui.element("stop-trigger").unwrap().is_some());
        assert!(ui.read(|d| !d.tabs[0].work.frozen));

        let start = Instant::now();
        while ui.read(|d| d.tabs[0].work.trigger.capture.is_none()) {
            refresh(&mut ui);
            assert!(start.elapsed() < Duration::from_secs(6), "trigger timeout");
            std::thread::sleep(Duration::from_millis(4));
        }
        ui.render().unwrap();
        assert!(ui.read(|d| d.tabs[0].work.frozen && d.tabs[0].work.charts.pinned.is_some()));
        assert!(ui.element("show-capture").unwrap().is_none());

        // The toolbar resumes live data. The strip keeps the capture.
        assert!(ui.click("freeze").unwrap());
        refresh(&mut ui);
        assert!(ui.read(|d| !d.tabs[0].work.frozen && d.tabs[0].work.span == 5_000_000));
        assert!(ui.click("show-capture").unwrap());
        assert!(ui.read(|d| d.tabs[0].work.frozen && d.tabs[0].work.trigger.shown));

        assert!(ui.click("edit-trigger").unwrap());
        assert_eq!(
            ui.read(|d| d.tabs[0].work.trigger.draft.clone().unwrap().fields[0].clone()),
            "10"
        );
        assert!(ui.click("cancel-trigger").unwrap());
        assert!(ui.click("rearm-trigger").unwrap());
        assert!(ui.read(|d| {
            let w = &d.tabs[0].work;
            !w.frozen && w.trigger.capture.is_none() && w.trigger.status().is_some()
        }));
        assert!(ui.click("stop-trigger").unwrap());
        ui.render().unwrap();
        assert!(ui.element("trigger-strip").unwrap().is_none());
    }
}
