use super::{
    C, Ui, chart, dot, fraction, grow, heading, ink, line, mono, panel, quiet, small, spacer,
};
use crate::{
    media::{Playback, Track},
    plot::{Plot, nearest},
};
use rxui::{
    ButtonVariant, ChoiceEvent, Element, HoverEvent, IntoElement, Key, PointerInput, ResizeEvent,
    SliderEvent, SplitPosition, TextChangeEvent, TextOverflow, WheelInput, button, choice, column,
    custom, label, segmented, slider, split_row, text_input,
};
use std::time::Instant;
use verlet_core::WatchEvent;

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
    ) -> Element {
        let now = Instant::now();
        let pos = self.position(now);
        let playing = self.playing(now);
        if playing {
            cx.request_animation_frame();
        }
        let mut lanes = grow(column().fill_width().scroll_y().gap(12.).padding(16.));
        for (i, t) in self.tracks.iter().enumerate().filter(|(_, t)| t.visible) {
            lanes = lanes.child(self.lane(cx, i, t, pos));
        }
        if !self.tracks.iter().any(|t| t.visible) {
            lanes = lanes.child(small("Select a recorded field to plot it."));
        }
        let body = if collapsed {
            lanes
        } else {
            grow(
                split_row(self.browser(cx), lanes)
                    .position(sidebar)
                    .min_first(232.)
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
            .height(32.)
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
            .filter(|(_, t)| t.name.to_lowercase().contains(&query))
        {
            let s = &self.recording.streams()[t.stream];
            let mut row = button(
                line()
                    .child(dot(if t.visible {
                        ink(i, cx)
                    } else {
                        cx.theme().color(C::TextMuted)
                    }))
                    .child(grow(
                        column()
                            .gap(4.)
                            .child(
                                label(t.name.clone())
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
            .height(50.)
            .flex_shrink(0.)
            .on_click(cx.listener(move |app, _, _| {
                let p = app.playback();
                if !p.tracks[i].visible
                    && p.tracks.iter().filter(|t| t.visible).count() >= crate::model::MAX_ROWS
                {
                    app.error = Some("Hide a trace before adding another".into());
                    return;
                }
                p.tracks[i].visible = !p.tracks[i].visible;
                app.error = None;
            }));
            if t.visible {
                row = row.background(C::RowSelectedInactive);
            }
            list = list.child(row);
        }
        panel()
            .background(C::Surface)
            .padding(12.)
            .gap(10.)
            .child(heading("Recorded signals"))
            .child(
                text_input(self.search.clone())
                    .key("search-file")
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

    fn lane(&self, cx: Ui<'_, '_>, i: usize, t: &Track, pos: u64) -> Element {
        let s = &self.recording.streams()[t.stream];
        let clock = s.clock;
        let (window, at) = self.window(clock, pos);
        let snapshot = self.history(t, window);
        let hover = self.cursor.filter(|(c, _)| *c == clock).map(|(_, x)| x);
        let cursor = hover
            .or_else(|| at.map(|us| us.saturating_sub(window.start) as f64 / window.span as f64));
        let color = ink(i, cx);
        let plot = Plot::new(
            snapshot.clone(),
            window,
            color,
            cx.theme().color(C::Divider),
            cx.theme().color(C::Warning),
            cursor,
        );
        let axis = plot.axis;
        let event = match hover {
            Some(x) => nearest(&snapshot.0, window.at(x)),
            None => at.and_then(|us| {
                snapshot.0[..snapshot.0.partition_point(|e| crate::reader::time(e) <= us)].last()
            }),
        };
        let unit = t
            .descriptor
            .unit
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default();
        let reading = match event {
            Some(WatchEvent::Sample(v)) => format!("{} {unit}   ·   {} µs", v.value, v.time_us),
            Some(WatchEvent::Gap { count, reason, .. }) => format!("Gap ×{count} · {reason}"),
            None => "—".into(),
        };
        let mut header = line()
            .fill_width()
            .child(dot(color))
            .child(heading(t.name.clone()))
            .child(small(format!("{clock} clock")));
        if axis.base != 0 {
            header = header.child(mono(format!("Δ from {}", axis.base)));
        }
        let graph = grow(custom(plot))
            .clip()
            .fill_height()
            .key(format!("replay-chart-{i}"))
            .on_wheel(cx.listener(|app, e: &WheelInput, _| {
                let p = app.playback();
                p.span = (p.span as f64 * (f64::from(e.delta[1]) * 0.005).exp())
                    .clamp(10_000., 9_999_000.) as u64;
                e.prevent_default();
            }))
            .on_pointer_move(cx.listener(move |app, e: &PointerInput, _| {
                app.playback().cursor = Some((clock, fraction(e)))
            }))
            .on_hover(cx.listener(|app, e: &HoverEvent, _| {
                if !e.hovered {
                    app.playback().cursor = None;
                }
            }));
        chart(
            i,
            header.child(spacer()).child(mono(reading).selectable(true)),
            graph,
            axis,
            window,
        )
    }
}
