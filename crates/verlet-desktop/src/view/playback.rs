use super::{
    C, Ui, charts::Board, dot, grow, heading, ink, line, mono, panel, quiet, small, spacer,
};
use crate::{
    charts::{Edit, SignalId},
    media::Playback,
};
use rxui::{
    ButtonVariant, ChoiceEvent, Element, IntoElement, Key, ResizeEvent, SliderEvent, SplitPosition,
    TextChangeEvent, TextOverflow, button, choice, column, label, segmented, slider, split_row,
    text_input,
};
use std::time::Instant;

fn seconds(us: u64) -> String {
    format!("{}.{:03}", us / 1_000_000, (us / 1000) % 1000)
}

impl Playback {
    pub(super) fn view(
        &self,
        cx: Ui<'_, '_>,
        collapsed: bool,
        sidebar: SplitPosition,
        error: Option<&str>,
        changes: &rxui::ScrollHandle,
    ) -> Element {
        let now = Instant::now();
        let pos = self.position(now);
        let playing = self.playing(now);
        if playing {
            cx.request_animation_frame();
        }
        let toolbar = line().gap(4.).child(heading("Replay"));
        let lanes = Board::Replay(self, pos).view(cx, toolbar, changes);
        let body = if collapsed {
            lanes
        } else {
            grow(
                split_row(self.browser(cx), lanes)
                    .position(sidebar)
                    .min_first(212.)
                    .min_second(520.)
                    .on_resize(cx.listener(|app, e: &ResizeEvent, _| app.sidebar = e.position))
                    .into_element(),
            )
        };
        let diagnostic = error.map(str::to_owned).or_else(|| {
            self.recording.streams().iter().find_map(|s| {
                s.failure
                    .as_ref()
                    .map(|(_, e)| format!("{} ended with {e}", s.id))
            })
        });
        let mut status = line()
            .height(26.)
            .padding_x(16.)
            .fill_width()
            .background(C::Surface)
            .child(small("Replay   ·   Read only"))
            .child(small(format!(
                "{} streams   ·   {} events",
                self.recording.streams().len(),
                self.recording.seek(0).len()
            )));
        if let Some(text) = diagnostic {
            status = status.child(grow(small(text).color(C::Danger)));
        } else {
            status = status.child(spacer()).child(small(self.name.clone()));
        }
        panel()
            .child(body)
            .child(self.timeline(cx, pos, playing))
            .child(status)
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
            let mut row = button(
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
                            .child(small(format!(
                                "{}   ·   {} Hz   ·   {}",
                                t.descriptor.ty, s.rate_hz, s.binding
                            ))),
                    )),
            )
            .variant(ButtonVariant::Quiet)
            .key(format!("track-{i}"))
            .fill_width()
            .height(40.)
            .flex_shrink(0.)
            .on_click(cx.listener(move |app, _, _| {
                let source = app.playback().source(i);
                app.edit_chart(Edit::ToggleSignal(source));
            }));
            if visible {
                row = row.background(C::RowSelectedInactive);
            }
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
                quiet("Previous")
                    .key("previous")
                    .on_click(cx.listener(|app, _, _| {
                        app.playback()
                            .step(crate::media::Step::Previous, Instant::now())
                    })),
            )
            .child(
                button(if playing { "Pause" } else { "Play" })
                    .key("play")
                    .width(76.)
                    .variant(ButtonVariant::Primary)
                    .disabled(duration == 0)
                    .on_click(cx.listener(|app, _, _| app.playback().toggle(Instant::now()))),
            )
            .child(quiet("Next").key("next").on_click(cx.listener(|app, _, _| {
                app.playback()
                    .step(crate::media::Step::Next, Instant::now())
            })))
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
                button(if self.looping { "Loop on" } else { "Loop" })
                    .key("loop")
                    .variant(if self.looping {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Default
                    })
                    .on_click(cx.listener(|app, _, _| {
                        let p = app.playback();
                        p.looping = !p.looping;
                    })),
            );
        column()
            .fill_width()
            .gap(8.)
            .padding(14.)
            .border_top(1.)
            .border_color(C::Divider)
            .child(
                line()
                    .fill_width()
                    .child(mono(seconds(pos)))
                    .child(grow(scrub.into_element()))
                    .child(mono(format!("{} s", seconds(duration)))),
            )
            .child(controls)
    }
}
