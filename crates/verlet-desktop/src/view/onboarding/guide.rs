//! The bar of the guide, its private workspace and the page at the end.
use super::*;
use crate::{
    docking::Panel,
    onboarding::{Guide, Peak, Task},
    plot::{Plot, Series, Window},
};
use rxui::Ellipsis;
use std::sync::LazyLock;
use verlet_core::WatchEvent;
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
    pub(super) fn guide_card(&self, ui: &mut Ui<'_, Self>) {
        line(ui)
            .fill_width()
            .gap(22.)
            .padding(18.)
            .radius(8.)
            .background(C::SURFACE)
            .border(1.)
            .border_color(C::DIVIDER)
            .show(|ui| {
                ui.column()
                    .fill_width()
                    .gap(6.)
                    .align(Align::Start)
                    .show(|ui| {
                        heading(ui, "Try a simulated motor").font_size(15.);
                        small(
                            ui,
                            "Compare the requested speed with the actual speed.\nNo board needed.",
                        )
                        .wrap();
                        ui.button("Start guide")
                            .leading_icon(Icon::PLAY)
                            .key("start-guide")
                            .margin_y(6.)
                            .primary()
                            .disabled(self.opening.is_some())
                            .on_click(|d, cx| {
                                d.start_guide(cx);
                                cx.notify();
                            });
                    });
                if let Some(run) = RUN.as_ref() {
                    let theme = ui.theme();
                    let series = |i: usize| Series {
                        data: History::Raw(run[i].clone()),
                        ink: verlet_ui::style::ink(i, &theme),
                        side: Side::Left,
                        step: false,
                    };
                    Plot::new(
                        vec![series(1), series(0)],
                        Window::new(1_090_000, 1_090_000, 0),
                        None,
                        C::WARNING,
                        None,
                    )
                    .show(ui, "guide-preview")
                    .width(170.)
                    .height(84.)
                    .accessibility_hidden(true);
                }
            });
    }
    pub(super) fn guide_page(&self, ui: &mut Ui<'_, Self>, guide: &Guide) {
        if guide.task == Task::Compare && self.intro.as_ref().is_some_and(|i| i.keyboard) {
            let add = guide.add.clone();
            ui.on_mount(move |_, cx| cx.focus(&add));
        }
        ui.stack().fill().show(|ui| {
            panel(ui).show(|ui| {
                ui.part(|d, ui| {
                    if let Some(Page::Guide(g)) = d.intro.as_ref().map(|i| &i.page) {
                        super::super::startup::interval(ui, 1000);
                        d.guide_bar(ui, g);
                    }
                });
                if let Some(text) = self.interruption() {
                    line(ui)
                        .key("guide-news")
                        .fill_width()
                        .height(28.)
                        .padding_x(14.)
                        .background(C::SURFACE)
                        .border_bottom(1.)
                        .border_color(C::DIVIDER)
                        .accessibility_live(Live::Polite)
                        .show(|ui| {
                            ui.icon(Icon::TRIANGLE_ALERT).size(14.).color(C::WARNING);
                            small(ui, text)
                                .fill_width()
                                .color(C::WARNING)
                                .ellipsis(Ellipsis::End);
                        });
                }
                ui.column()
                    .fill()
                    .key("guide-desk")
                    .on_pointer_down(|d, e, cx| d.miss_guide(e.position, cx))
                    .on_pointer_up(|d, e, cx| {
                        if let Some(Page::Guide(g)) = d.intro.as_ref().map(|i| &i.page)
                            && g.task == Task::Compare
                            && !g.busy
                            && let Some([x, y, w, h]) = g.anchors.command.rect()
                            && (x..x + w).contains(&e.position[0])
                            && (y..y + h).contains(&e.position[1])
                        {
                            cx.focus(&g.add);
                        }
                    })
                    .show(|ui| {
                        ui.view(&guide.desk);
                    });
            });
            ui.stack().fill().pointer_events(false).show(|ui| {
                ui.view(&guide.pointer);
            });
        });
    }
    fn guide_bar(&self, ui: &mut Ui<'_, Self>, guide: &Guide) {
        let (title, hint) = words(guide);
        let step = match guide.task {
            Task::Compare => 0,
            Task::Wait | Task::Freeze => 1,
            Task::Read => 2,
        };
        line(ui)
            .key("guide-bar")
            .fill_width()
            .height(56.)
            .gap(14.)
            .padding_x(14.)
            .background(C::RAISED)
            .border_bottom(1.)
            .border_color(C::DIVIDER)
            .show(|ui| {
                line(ui).gap(4.).show(|ui| {
                    for i in 0..3 {
                        ui.block()
                            .width(18.)
                            .height(4.)
                            .radius(2.)
                            .background(if i < step {
                                C::SUCCESS
                            } else if i == step && guide.task != Task::Wait {
                                C::FOCUS
                            } else {
                                C::BORDER
                            });
                    }
                });
                ui.column()
                    .fill_width()
                    .key("guide-task")
                    .gap(2.)
                    .focusable(true)
                    .tab_stop(false)
                    .focus_border_color(rxui::Color::NONE)
                    .reference(&guide.text)
                    .accessibility_role(rxui::Role::Status)
                    .accessibility_label(format!(
                        "Step {} of 3. {}. {hint}",
                        step + 1,
                        title.trim_end_matches('.')
                    ))
                    .accessibility_live(Live::Polite)
                    .show(|ui| {
                        heading(ui, title)
                            .ellipsis(Ellipsis::End)
                            .accessibility_hidden(true);
                        small(ui, hint)
                            .ellipsis(Ellipsis::End)
                            .accessibility_hidden(true);
                    });
                line(ui).gap(6.).show(|ui| {
                    if guide.stalled() {
                        ui.button("Restart guide")
                            .key("restart-guide")
                            .primary()
                            .height(28.)
                            .padding_y(0.)
                            .on_click(|d, cx| {
                                d.start_guide(cx);
                                cx.notify();
                            });
                    } else {
                        quiet(ui, "Show me")
                            .key("show-guide")
                            .height(28.)
                            .padding_y(0.)
                            .disabled(guide.task == Task::Wait)
                            .on_click(|d, cx| d.show_guide(cx));
                    }
                    ui.button("End guide")
                        .key("end-guide")
                        .height(28.)
                        .padding_y(0.)
                        .on_click(|d, cx| {
                            d.close_intro(cx);
                            cx.notify();
                        });
                });
            });
    }
    pub(super) fn done_page(&self, ui: &mut Ui<'_, Self>, peak: Peak) {
        page(ui, |ui| {
            line(ui).gap(12.).show(|ui| {
                ui.icon(*style::MARK).size(30.);
                heading(ui, "Now try your own").font_size(24.);
            });
            small(
                ui,
                format!(
                    "You compared a motor’s speed with its command and found a peak of {}.",
                    speed(peak.value)
                ),
            )
            .wrap()
            .key("guide-result")
            .font_size(13.)
            .accessibility_live(Live::Polite);
            line(ui).fill_width().gap(10.).show(|ui| {
                self.ways_in(ui, true);
                quiet(ui, "Explore the demo")
                    .leading_icon(Icon::PLAY)
                    .key("explore-demo")
                    .disabled(self.opening.is_some())
                    .on_click(|d, cx| {
                        d.open(true, cx);
                        cx.notify();
                    });
                ui.spacer();
                quiet(ui, if self.on_home() { "Home" } else { "Close" })
                    .key("guide-home")
                    .on_click(|d, cx| {
                        d.close_intro(cx);
                        cx.notify();
                    });
            });
            self.intro_news(ui);
        });
    }
    pub(crate) fn lesson_view(&self, ui: &mut Ui<'_, Self>) {
        let Some(tab) = self.tabs.get(self.current) else {
            return;
        };
        let header = |ui: &mut Ui<'_, Desk>, title: &'static str| {
            line(ui)
                .fill_width()
                .height(28.)
                .padding_x(6.)
                .border_bottom(1.)
                .border_color(C::DIVIDER)
                .show(|ui| {
                    line(ui)
                        .fill_height()
                        .padding_x(10.)
                        .border_bottom(2.)
                        .border_color(C::ACCENT)
                        .show(|ui| {
                            ui.label(title).font_size(13.).font_weight(500);
                        });
                    if title == "Browser" {
                        ui.spacer();
                        small(ui, "Simulated");
                    }
                });
        };
        ui.row().fill().show(|ui| {
            ui.column()
                .width(
                    tab.work
                        .charts
                        .document
                        .dock
                        .width(Panel::Browser)
                        .unwrap_or(240.),
                )
                .fill_height()
                .background(C::SURFACE)
                .show(|ui| {
                    header(ui, "Browser");
                    ui.part(Desk::page_browser);
                });
            ui.block()
                .width(crate::docking::DIVIDER)
                .fill_height()
                .background(C::DIVIDER);
            ui.column().fill().show(|ui| {
                header(ui, "Analysis");
                ui.part(Desk::plot_tools);
                ui.part(Desk::page_plots);
            });
        });
    }
}
