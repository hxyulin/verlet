//! The bar of the guide, its private workspace and the page at the end.
use super::super::*;
use super::page;
use crate::{
    docking::Panel,
    onboarding::{Guide, Peak, Task},
    plot::{Plot, Series, Window},
};
use std::sync::LazyLock;
use verlet_core::{Sample, Value};
use verlet_ui::{Side, Snapshot, history::History};

/// One decimal, or none for a whole number.
fn speed(value: f64) -> String {
    let text = format!("{value:.1}");
    format!("{} rad/s", text.strip_suffix(".0").unwrap_or(&text))
}

/// The first run of the simulation, as speed and command.
static RUN: LazyLock<Option<[Snapshot; 2]>> = LazyLock::new(|| {
    let target = verlet_core::demo::tuning_target().ok()?;
    let session = target.open().ok()?;
    let state = "motor.state".parse().ok()?;
    let mut events = [Vec::new(), Vec::new()];
    for sequence in 0..110 {
        let Value::Record(fields) = session.read(&state).ok()?.value else {
            return None;
        };
        for (events, field) in events.iter_mut().zip(["speed", "command"]) {
            events.push(WatchEvent::Sample(Sample {
                sequence,
                time_us: sequence * 10_000,
                value: fields.get(field)?.clone(),
            }));
        }
        target.advance_us(10_000).ok()?;
    }
    Some(events.map(|events| Snapshot::new(events.into())))
});

/// The words of a task and what they mean.
fn words(guide: &Guide) -> (String, &'static str) {
    if guide.stalled() {
        return (
            "The simulated motor stopped responding".into(),
            "Restart the guide to try again.",
        );
    }
    let (title, hint) = match (guide.task, guide.peak) {
        (Task::Read, Some(peak)) => {
            return (
                format!(
                    "Speed peaked at {}. You asked for {}.",
                    speed(peak.value),
                    speed(peak.command)
                ),
                "Choose Live to follow the motor again.",
            );
        }
        (Task::Compare, _) => (
            "Drag command onto the chart",
            "It’s the speed the motor was asked for. You can also choose + Trace.",
        ),
        (Task::Wait | Task::Read, _) => (
            "Waiting for the motor to finish one run",
            "Both lines are on the chart.",
        ),
        (Task::Freeze, _) => (
            "Choose Freeze",
            "The picture stops so you can read it. The motor keeps running.",
        ),
    };
    (title.into(), hint)
}

impl Desk {
    /// The way into the guide on Welcome.
    pub(super) fn guide_card(&self, cx: Ui<'_, '_>) -> Element {
        let text = grow(column())
            .gap(6.)
            .align_items(AlignItems::FLEX_START)
            .child(heading("Try a simulated motor").font_size(15.))
            .child(small(
                "Compare the requested speed with the actual speed.\nNo board needed.",
            ))
            .child(
                button("Start guide")
                    .leading_icon(Icon::PLAY)
                    .key("start-guide")
                    .variant(ButtonVariant::Primary)
                    .margin_y(6.)
                    .disabled(self.opening.is_some())
                    .on_click(cx.listener(|app, _, cx| app.start_guide(cx))),
            );
        let response = RUN.as_ref().map(|run| {
            let series = |i: usize| Series {
                data: History::Raw(run[i].clone()),
                ink: style::ink(i, cx),
                side: Side::Left,
                step: false,
            };
            let window = Window::new(1_090_000, 1_090_000, 0);
            let warning = cx.theme().color(C::Warning);
            rxui::custom(Plot::new(
                vec![series(1), series(0)],
                window,
                None,
                warning,
                None,
            ))
            .size(170., 84.)
            .flex_shrink(0.)
            .accessibility_hidden(true)
        });
        line()
            .fill_width()
            .gap(22.)
            .padding(18.)
            .radius(8.)
            .background(C::Surface)
            .border(1., C::Divider)
            .child(text)
            .children(response)
    }

    pub(super) fn guide_page(&self, cx: Ui<'_, '_>, guide: &Guide) -> Element {
        // Samples normally wake the desk. If they stop, this notices.
        cx.request_wakeup_at(cx.frame_time() + std::time::Duration::from_secs(1));
        let stalled = guide.stalled();
        let (title, hint) = words(guide);
        let step = match guide.task {
            Task::Compare => 0,
            Task::Wait | Task::Freeze => 1,
            Task::Read => 2,
        };
        let marks = line().gap(4.).flex_shrink(0.).children((0..3).map(|i| {
            row().size(18., 4.).radius(2.).background(if i < step {
                C::Success
            } else if i == step && guide.task != Task::Wait {
                C::Focus
            } else {
                C::Border
            })
        }));
        let text = grow(column())
            .key("guide-task")
            .gap(2.)
            .focusable(true)
            .tab_stop(false)
            .focus_handle(guide.text.clone())
            .accessibility_role(rxui::SemanticRole::Status)
            .accessibility_label(format!(
                "Step {} of 3. {}. {hint}",
                step + 1,
                title.trim_end_matches('.')
            ))
            .accessibility_live(rxui::LivePoliteness::Polite)
            .child(
                heading(title)
                    .text_overflow(TextOverflow::Ellipsis)
                    .accessibility_hidden(true),
            )
            .child(
                small(hint)
                    .text_overflow(TextOverflow::Ellipsis)
                    .accessibility_hidden(true),
            );
        let again = if stalled {
            button("Restart guide")
                .key("restart-guide")
                .variant(ButtonVariant::Primary)
                .on_click(cx.listener(|app, _, cx| app.start_guide(cx)))
        } else {
            quiet("Show me")
                .key("show-guide")
                .disabled(guide.task == Task::Wait)
                .on_click(cx.listener(|app, _, cx| app.show_guide(cx)))
        };
        let bar = line()
            .key("guide-bar")
            .fill_width()
            .height(56.)
            .flex_shrink(0.)
            .gap(14.)
            .padding_x(14.)
            .background(C::Raised)
            .border_bottom(1.)
            .border_color(C::Divider)
            .child(marks)
            .child(text)
            .child(
                line()
                    .gap(6.)
                    .flex_shrink(0.)
                    .child(again.height(28.).padding_y(0.))
                    .child(
                        button("End guide")
                            .key("end-guide")
                            .height(28.)
                            .padding_y(0.)
                            .on_click(cx.listener(|app, _, cx| app.close_intro(cx))),
                    ),
            );
        let news = self.interruption().map(|text| {
            line()
                .key("guide-news")
                .fill_width()
                .height(28.)
                .flex_shrink(0.)
                .padding_x(14.)
                .background(C::Surface)
                .border_bottom(1.)
                .border_color(C::Divider)
                .accessibility_live(rxui::LivePoliteness::Polite)
                .child(icon(Icon::TRIANGLE_ALERT).size(14., 14.).color(C::Warning))
                .child(grow(
                    small(text)
                        .color(C::Warning)
                        .text_overflow(TextOverflow::Ellipsis),
                ))
        });
        panel()
            .child(bar)
            .children(news)
            .child(
                grow(guide.desk.clone().into_element().fill_width())
                    .key("guide-desk")
                    .on_pointer_down(cx.listener(|app, e: &rxui::PointerInput, cx| {
                        app.miss_guide(e.position, cx);
                    })),
            )
            .child(
                guide
                    .pointer
                    .clone()
                    .into_element()
                    .absolute()
                    .inset(0.)
                    .pointer_events(rxui::PointerEvents::None),
            )
    }

    pub(super) fn done_page(&self, cx: Ui<'_, '_>, peak: Peak) -> Element {
        let busy = self.opening.is_some();
        page(
            column()
                .gap(20.)
                .child(
                    line()
                        .gap(12.)
                        .child(icon(style::MARK.clone()).size(30., 30.))
                        .child(heading("Now try your own").font_size(24.)),
                )
                .child(
                    small(format!(
                        "You compared a motor’s speed with its command and found a peak of {}.",
                        speed(peak.value)
                    ))
                    .key("guide-result")
                    .font_size(13.)
                    .accessibility_live(rxui::LivePoliteness::Polite),
                )
                .child(
                    self.ways_in(cx, true)
                        .child(
                            quiet("Explore the demo")
                                .leading_icon(Icon::PLAY)
                                .key("explore-demo")
                                .disabled(busy)
                                .on_click(cx.listener(|app, _, cx| app.open(true, cx))),
                        )
                        .child(spacer())
                        .child(flush_end(
                            quiet(if self.on_home() { "Home" } else { "Close" })
                                .key("guide-home")
                                .on_click(cx.listener(|app, _, cx| app.close_intro(cx))),
                            QUIET_INSET,
                        )),
                )
                .children(self.intro_news(cx)),
        )
    }

    /// The private workspace: the Browser and one chart, without the rest.
    pub(in crate::view) fn lesson_view(&self, cx: Ui<'_, '_>, tab: &Tab) -> Element {
        let charts = &tab.work.charts;
        let header = |title: &str| {
            line()
                .fill_width()
                .height(charts::STRIP)
                .flex_shrink(0.)
                .padding_x(6.)
                .border_bottom(1.)
                .border_color(C::Divider)
                .child(
                    line()
                        .fill_height()
                        .padding_x(10.)
                        .border_bottom(2.)
                        .border_color(C::Accent)
                        .child(label(title).font_size(13.).font_weight(FontWeight::MEDIUM)),
                )
        };
        let browser = tab.browser(
            cx,
            self.search_focus.clone(),
            &tab.work.session.actions(),
            (false, &rxui::AnchorHandle::new()),
        );
        grow(column().fill_width())
            .child(
                grow(row().fill_width())
                    .child(
                        column()
                            .width(charts.document.dock.width(Panel::Browser).unwrap_or(240.))
                            .flex_shrink(0.)
                            .background(C::Surface)
                            .child(header("Browser").child(spacer()).child(small("Simulated")))
                            .child(grow(row().fill_width()).child(browser)),
                    )
                    .child(row().width(DIVIDER).flex_shrink(0.).background(C::Divider))
                    .child(
                        grow(column())
                            .child(header("Analysis"))
                            // The strip of the charts reaches up into the header.
                            .child(grow(row().fill_width()).child(tab.plots(cx, &self.changes))),
                    ),
            )
            .children(charts.trace_drag.cursor(charts.list()))
    }
}
