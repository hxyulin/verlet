mod captures;
mod writes;

use super::{
    C, Ui, charts::Board, dot, grow, heading, ink, line, mono, panel, quiet, small, spacer, toggle,
};
use crate::{
    Desk,
    charts::{Edit, SignalId},
    docking::Panel,
    media::Playback,
};
use rxui::{
    ButtonVariant, ChoiceEvent, Element, Icon, IntoElement, Key, SliderEvent, TextChangeEvent,
    TextOverflow, choice, column, icon_button, label, segmented, slider, text_input,
};
use verlet_ui::style::{compact_button, count, row_button};
use web_time::Instant;

fn seconds(us: u64) -> String {
    format!("{}.{:03}", us / 1_000_000, (us / 1000) % 1000)
}

impl Playback {
    pub(super) fn view(
        &self,
        cx: Ui<'_, '_>,
        changes: &rxui::ScrollHandle,
        can_scroll: &rxui::ScrollHandle,
        capture_scroll: &rxui::ScrollHandle,
    ) -> Element {
        let now = Instant::now();
        let pos = self.position(now);
        let playing = self.playing(now);
        if playing {
            cx.request_animation_frame();
        }
        // A file can hold signals, a task trace or both.
        let signals = !self.tracks.is_empty();
        let tasks = self.tasks.as_ref().filter(|t| t.show || !signals);
        let mut content = panel();
        if signals {
            let dock = super::docked(cx, &self.charts.document.dock, |panel| match panel {
                Panel::Browser => super::short_pane(self.browser(cx), super::browser::HEIGHT),
                Panel::Analysis => Board::Replay(self, pos).view(cx, line(), changes),
                Panel::Tuning => self.writes(cx, pos),
                Panel::Table | Panel::Watches | Panel::Console | Panel::Can => {
                    unreachable!("replay layouts hold only Browser, Analysis and Tuning")
                }
            });
            content = match tasks {
                Some(_) => content.child(grow(column().fill_width()).child(dock)),
                None => content.child(dock),
            };
        }
        if let Some(tasks) = tasks {
            // The recorder position maps to the newest task event by then.
            let timeline = tasks
                .panel
                .view_at(cx, Desk::task_panel, self.task_time(pos));
            content = content.child(
                grow(column().fill_width())
                    .min_height(190.)
                    .border_top(1.)
                    .border_color(C::Divider)
                    .key("replay-tasks")
                    .child(timeline),
            );
        }
        if self.captures.show && !self.recording.diagnostics().is_empty() {
            content = content.child(self.captures(cx, pos, capture_scroll));
        }
        if let Some(log) = self.recording.observer() {
            content = content.child(super::can::replay(cx, log, pos, &self.can, can_scroll));
        }
        content.child(self.timeline(cx, pos, playing))
    }

    /// Why the recording ended early, if it did.
    pub(super) fn diagnostic(&self) -> Option<String> {
        let stream = self.recording.streams().iter().find_map(|s| {
            let (_, e) = s.failure.as_ref()?;
            Some(format!("{} ended with {e}", s.id))
        });
        stream.or_else(|| {
            let (_, message) = self.recording.trace()?.failure()?;
            Some(format!("Task trace ended with {message}"))
        })
    }

    fn browser(&self, cx: Ui<'_, '_>) -> Element {
        let query = self.search.to_lowercase();
        let mut list = grow(column().fill_width().scroll_y().gap(3.));
        for (i, t) in self
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| t.matches(&query))
        {
            let s = &self.recording.streams()[t.stream];
            let visible = self.charts.visible(SignalId::Raw(i));
            let mut row = row_button(
                40.,
                line()
                    .child(dot(if visible {
                        ink(i, cx)
                    } else {
                        cx.theme().color(C::TextMuted)
                    }))
                    .child(grow(
                        column()
                            .gap(1.)
                            .child(
                                label(t.label.clone())
                                    .font_size(13.)
                                    .text_overflow(TextOverflow::Ellipsis),
                            )
                            .child(
                                small(format!(
                                    "{}   ·   {} Hz   ·   {}",
                                    t.descriptor.ty, s.rate_hz, s.binding
                                ))
                                .text_overflow(TextOverflow::Ellipsis),
                            ),
                    )),
            )
            .key(format!("track-{i}"))
            .fill_width()
            .flex_shrink(0.)
            .on_click(cx.listener(move |app, _, _| {
                let source = app.playback().source(i);
                app.edit_chart(Edit::ToggleSignal(source));
            }));
            if visible {
                row = row.background(C::RowSelectedInactive);
            }
            let row = verlet_ui::drag::draggable(
                cx,
                row,
                &t.label,
                verlet_ui::drag::Origin::Row,
                move |app| Ok(app.playback().source(i)),
            );
            list = list.child(rxui::tooltip(cx, row, t.detail()).key(format!("track-row-{i}")));
        }
        panel()
            .background(C::Surface)
            .padding(10.)
            .gap(6.)
            .child(heading("Recorded signals"))
            .child(
                text_input(self.search.clone())
                    .key("search-file")
                    .accessibility_label("Search recorded signals")
                    .placeholder("Search signals")
                    .fill_width()
                    .on_change(cx.listener(|app, e: &TextChangeEvent, _| {
                        app.playback().search = e.value.clone()
                    })),
            )
            .child(list)
    }

    fn timeline(&self, cx: Ui<'_, '_>, pos: u64, playing: bool) -> Element {
        let duration = self.recording.duration_us();
        let scrub = slider((pos as f64 / duration.max(1) as f64) as f32)
            .key("timeline")
            .range(0., 1.)
            .step(0.0001)
            .accessibility_label("Seek recording")
            .on_change(cx.listener(move |app, e: &SliderEvent, _| {
                app.playback()
                    .seek((f64::from(e.value) * duration as f64).round() as u64)
            }));
        let controls = line()
            .fill_width()
            .child(
                icon_button(Icon::CHEVRON_LEFT)
                    .size(26., 26.)
                    .key("previous")
                    .accessibility_label("Previous event")
                    .on_click(cx.listener(|app, _, _| {
                        app.playback()
                            .step(crate::media::Step::Previous, Instant::now())
                    })),
            )
            .child(
                compact_button(if playing { "Pause" } else { "Play" })
                    .key("play")
                    .width(76.)
                    .variant(ButtonVariant::Primary)
                    .disabled(duration == 0)
                    .on_click(cx.listener(|app, _, _| app.playback().toggle(Instant::now()))),
            )
            .child(
                icon_button(Icon::CHEVRON_RIGHT)
                    .size(26., 26.)
                    .key("next")
                    .accessibility_label("Next event")
                    .on_click(cx.listener(|app, _, _| {
                        app.playback()
                            .step(crate::media::Step::Next, Instant::now())
                    })),
            )
            .child(
                segmented()
                    .accessibility_label("Playback speed")
                    .options(
                        [25u64, 50, 100, 200, 400]
                            .map(|v| choice(v, format!("{}×", v as f64 / 100.))),
                    )
                    .selected((self.speed * 100.) as u64)
                    .on_change(cx.listener(|app, e: &ChoiceEvent, _| {
                        if let Key::Integer(v) = e.key {
                            app.playback().change_speed(v as f64 / 100., Instant::now());
                        }
                    })),
            )
            .child(spacer())
            .children(
                // Signals and tasks share the height. Hide the tasks for room.
                self.tasks
                    .as_ref()
                    .filter(|_| !self.tracks.is_empty())
                    .map(|tasks| {
                        toggle("Tasks", tasks.show)
                            .key("toggle-replay-tasks")
                            .accessibility_label("Task timeline")
                            .on_click(cx.listener(|app, _, _| {
                                if let Some(tasks) = &mut app.playback().tasks {
                                    tasks.show = !tasks.show;
                                }
                            }))
                    }),
            )
            .children((!self.recording.diagnostics().is_empty()).then(|| {
                toggle("Core", self.captures.show)
                    .key("toggle-replay-core")
                    .accessibility_label("Core captures")
                    .on_click(cx.listener(|app, _, _| {
                        let captures = &mut app.playback().captures;
                        captures.show = !captures.show;
                    }))
            }))
            .child(
                quiet(format!("In  {}", seconds(self.begin)))
                    .key("loop-in")
                    .disabled(pos >= self.end)
                    .on_click(cx.listener(move |app, _, _| {
                        let p = app.playback();
                        p.seek(pos);
                        p.begin = pos;
                    })),
            )
            .child(
                quiet(format!("Out  {}", seconds(self.end)))
                    .key("loop-out")
                    .disabled(pos <= self.begin)
                    .on_click(cx.listener(move |app, _, _| {
                        let p = app.playback();
                        p.seek(pos);
                        p.end = pos;
                    })),
            )
            .child(
                toggle("Loop", self.looping)
                    .key("loop")
                    .on_click(cx.listener(|app, _, _| {
                        let p = app.playback();
                        p.looping = !p.looping;
                    })),
            );
        column()
            .fill_width()
            .gap(6.)
            .padding_x(12.)
            .padding_y(8.)
            .flex_shrink(0.)
            .background(C::Surface)
            .border_top(1.)
            .border_color(C::Divider)
            .child(
                line()
                    .fill_width()
                    .child(mono(seconds(pos)))
                    .child(
                        grow(column())
                            .children(self.write_marks(cx))
                            .child(scrub.into_element().fill_width()),
                    )
                    .child(mono(format!("{} s", seconds(duration)))),
            )
            .child(controls)
    }
}
