mod captures;
mod writes;

use crate::{
    Desk,
    charts::{Edit, SignalId},
    media::{Playback, Step},
};
use rxui::{
    Ellipsis, Icon, Ui, Value,
    controls::{segmented, slider},
    theme as C,
};
use verlet_ui::style::{
    compact_button, dot, heading, ink, line, mono, panel, quiet, row_button, small, toggle,
};
use web_time::Instant;

fn seconds(us: u64) -> String {
    format!("{}.{:03}", us / 1_000_000, (us / 1000) % 1000)
}

// Only the mounted transport advances the shared position. Each reader can
// then settle independently, without scheduling its own next frame.
fn tick(_: &mut rxui::WeakEntity<Desk>, cx: &mut rxui::Cx<'_, rxui::WeakEntity<Desk>>) {
    cx.after(std::time::Duration::from_millis(16), |desk, cx| {
        if let Some(entity) = desk.upgrade() {
            entity.read(|d| {
                if let Some(p) = d.replay_file() {
                    let now = Instant::now();
                    p.sync_playhead(now);
                    if p.playing(now) {
                        tick(desk, cx);
                    }
                }
            });
        }
    })
    .detach();
}

impl Desk {
    fn replay_file(&self) -> Option<&Playback> {
        self.media.files.get(self.media.selected?)
    }
    pub(crate) fn page_playback(&self, ui: &mut Ui<'_, Self>) {
        let Some(p) = self.replay_file() else { return };
        if !p.tracks.is_empty() {
            ui.column()
                .fill()
                .key(format!("workspace-{}", self.current))
                .show(|ui| self.docked(ui, &p.charts.document.dock));
        }
        if p.tasks
            .as_ref()
            .is_some_and(|t| t.show || p.tracks.is_empty())
        {
            let tasks = ui
                .column()
                .fill()
                .min_height(190.)
                .border_top(1.)
                .border_color(C::DIVIDER)
                .key("replay-tasks");
            tasks.show(|ui| {
                ui.part(|d, ui| {
                    if let Some(p) = d.replay_file()
                        && let Some(tasks) = &p.tasks
                    {
                        tasks
                            .panel
                            .view_at(ui, Desk::task_panel, p.task_time(p.playhead()));
                    }
                });
            });
        }
        if p.captures.show && !p.recording.diagnostics().is_empty() {
            p.captures_view(ui);
        }
        if p.recording.observer().is_some() {
            ui.part(|d, ui| {
                if let Some(p) = d.replay_file()
                    && let Some(log) = p.recording.observer()
                {
                    let scroll = ui.keep(
                        ("can", p.charts.document.dock.id()),
                        rxui::ScrollHandle::new,
                    );
                    super::can::replay(ui, log, p.playhead(), &p.can, &scroll);
                }
            });
        }
        ui.part(|d, ui| {
            if let Some(p) = d.replay_file() {
                let playing = p.shown_playing();
                if playing {
                    ui.control(ui.entity().downgrade(), |_, ui| ui.on_mount(tick));
                }
                p.timeline(ui, p.playhead(), playing);
            }
        });
    }
    pub(crate) fn page_replay_browser(&self, ui: &mut Ui<'_, Self>) {
        let Some(p) = self.replay_file() else { return };
        let search = ui.keep(("search-file", p.charts.document.dock.id()), || {
            Value::new(p.search.clone())
        });
        panel(ui)
            .background(C::SURFACE)
            .padding(10.)
            .gap(6.)
            .show(|ui| {
                heading(ui, "Recorded signals");
                let edit = search.clone();
                ui.text_input(&search)
                    .key("search-file")
                    .accessibility_label("Search recorded signals")
                    .placeholder("Search signals")
                    .fill_width()
                    .on_propose(move |d, text, _| {
                        edit.set(text.clone());
                        d.playback().search = text;
                    });
                ui.scroll().fill().show(|ui| {
                    ui.part(move |d, ui| {
                        if let Some(p) = d.replay_file() {
                            p.signals(ui, &search.get().to_lowercase());
                        }
                    });
                });
            });
    }
}

impl Playback {
    fn signals(&self, ui: &mut Ui<'_, Desk>, query: &str) {
        let theme = ui.theme();
        ui.column().fill_width().gap(3.).show(|ui| {
            for (i, t) in self
                .tracks
                .iter()
                .enumerate()
                .filter(|(_, t)| t.matches(query))
            {
                let stream = &self.recording.streams()[t.stream];
                let visible = self.charts.visible(SignalId::Raw(i));
                ui.column()
                    .fill_width()
                    .key(format!("track-row-{i}"))
                    .show(|ui| {
                        let row = row_button(ui, 40.)
                            .key(format!("track-{i}"))
                            .fill_width()
                            .tooltip(t.detail())
                            .on_click(move |d, cx| {
                                let source = d.playback().source(i);
                                d.edit_chart(Edit::ToggleSignal(source));
                                cx.notify();
                            });
                        let row = if visible {
                            row.background(C::ROW_SELECTED_INACTIVE)
                        } else {
                            row
                        };
                        verlet_ui::drag::draggable(
                            row,
                            &t.label,
                            verlet_ui::drag::Origin::Row,
                            move |d| Ok(d.playback().source(i)),
                        )
                        .show(|ui| {
                            line(ui).fill_width().show(|ui| {
                                dot(
                                    ui,
                                    if visible {
                                        ink(i, &theme)
                                    } else {
                                        C::TEXT_MUTED
                                    },
                                );
                                ui.column().fill_width().gap(1.).show(|ui| {
                                    ui.label(t.label.clone())
                                        .font_size(13.)
                                        .ellipsis(Ellipsis::End);
                                    small(
                                        ui,
                                        format!(
                                            "{}   ·   {} Hz   ·   {}",
                                            t.descriptor.ty, stream.rate_hz, stream.binding
                                        ),
                                    )
                                    .ellipsis(Ellipsis::End);
                                });
                            });
                        });
                    });
            }
        });
    }
    fn timeline(&self, ui: &mut Ui<'_, Desk>, pos: u64, playing: bool) {
        let duration = self.recording.duration_us();
        ui.column()
            .fill_width()
            .gap(6.)
            .padding_x(12.)
            .padding_y(8.)
            .background(C::SURFACE)
            .border_top(1.)
            .border_color(C::DIVIDER)
            .show(|ui| {
                line(ui).fill_width().show(|ui| {
                    mono(ui, seconds(pos));
                    ui.column().fill_width().show(|ui| {
                        self.write_marks(ui);
                        let fraction = Value::new(pos as f64 / duration.max(1) as f64);
                        ui.add(slider(&fraction).range(0., 1.).step(0.0001).on_propose(
                            ui,
                            move |d, v, cx| {
                                d.playback().seek((v * duration as f64).round() as u64);
                                cx.notify();
                            },
                        ))
                        .key("timeline")
                        .accessibility_label("Seek recording")
                        .fill_width();
                    });
                    mono(ui, format!("{} s", seconds(duration)));
                });
                line(ui).fill_width().show(|ui| {
                    ui.icon_button(Icon::CHEVRON_LEFT, "Previous event")
                        .width(26.)
                        .height(26.)
                        .key("previous")
                        .on_click(|d, cx| {
                            d.playback().step(Step::Previous, Instant::now());
                            cx.notify();
                        });
                    compact_button(ui, if playing { "Pause" } else { "Play" })
                        .key("play")
                        .width(76.)
                        .primary()
                        .disabled(duration == 0)
                        .on_click(|d, cx| {
                            d.playback().toggle(Instant::now());
                            cx.notify();
                        });
                    ui.icon_button(Icon::CHEVRON_RIGHT, "Next event")
                        .width(26.)
                        .height(26.)
                        .key("next")
                        .on_click(|d, cx| {
                            d.playback().step(Step::Next, Instant::now());
                            cx.notify();
                        });
                    let speed = Value::new((self.speed * 100.) as u64);
                    ui.add(
                        segmented(&speed)
                            .options(
                                [25u64, 50, 100, 200, 400]
                                    .map(|v| (v, format!("{}×", v as f64 / 100.))),
                            )
                            .on_propose(ui, |d, v, cx| {
                                d.playback().change_speed(v as f64 / 100., Instant::now());
                                cx.notify();
                            }),
                    )
                    .accessibility_label("Playback speed");
                    ui.spacer();
                    if let Some(tasks) = self.tasks.as_ref().filter(|_| !self.tracks.is_empty()) {
                        toggle(ui, "Tasks", tasks.show)
                            .key("toggle-replay-tasks")
                            .accessibility_label("Task timeline")
                            .on_click(|d, cx| {
                                if let Some(tasks) = &mut d.playback().tasks {
                                    tasks.show = !tasks.show;
                                    cx.notify();
                                }
                            });
                    }
                    if !self.recording.diagnostics().is_empty() {
                        toggle(ui, "Core", self.captures.show)
                            .key("toggle-replay-core")
                            .accessibility_label("Core captures")
                            .on_click(|d, cx| {
                                let captures = &mut d.playback().captures;
                                captures.show = !captures.show;
                                cx.notify();
                            });
                    }
                    quiet(ui, format!("In  {}", seconds(self.begin)))
                        .key("loop-in")
                        .disabled(pos >= self.end)
                        .on_click(move |d, cx| {
                            let p = d.playback();
                            p.seek(pos);
                            p.begin = pos;
                            cx.notify();
                        });
                    quiet(ui, format!("Out  {}", seconds(self.end)))
                        .key("loop-out")
                        .disabled(pos <= self.begin)
                        .on_click(move |d, cx| {
                            let p = d.playback();
                            p.seek(pos);
                            p.end = pos;
                            cx.notify();
                        });
                    toggle(ui, "Loop", self.looping)
                        .key("loop")
                        .on_click(|d, cx| {
                            let p = d.playback();
                            p.looping = !p.looping;
                            cx.notify();
                        });
                });
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Pump, Runtime,
        docking::{Mode, Panel, Panels},
    };
    use rxui::Find;
    use std::{path::Path, sync::Arc};

    fn replay(name: &str) -> Desk {
        let mut desk =
            Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap();
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../verlet-web/fixtures")
            .join(name);
        desk.media.files.push(Playback::open(&path).unwrap());
        desk.media.selected = Some(0);
        desk
    }

    #[test]
    fn a_task_only_recording_has_no_dock() {
        let ui = rxui::TestUi::new(replay("tasks.mcap"), [1280., 780.]);
        assert!(!ui.has(Find::key("workspace-0")));
        assert!(!ui.has(Find::key("chart-toolbar")));
        assert!(!ui.has(Find::key("search-file")));
        let [_, y, _, h] = ui.find(Find::key("replay-tasks")).rect;
        assert!(h > 500.);
        assert!(y + h <= ui.find(Find::key("timeline")).rect[1]);
        assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
    }

    #[test]
    fn playback_advances_on_the_timer_and_settles_between_ticks() {
        let mut ui = rxui::TestUi::new(replay("tasks-and-watches.mcap"), [1280., 780.]);
        ui.click(Find::key("play"));
        let position = |ui: &rxui::TestUi<Desk>| ui.read(|d| d.media.files[0].playhead());
        let chart = |ui: &mut rxui::TestUi<Desk>| {
            let [x, y, w, h] = ui.find(Find::key("chart-1")).rect.map(|n| n as u32);
            let picture = ui.picture(1.);
            (y..y + h)
                .flat_map(|y| (x..x + w).map(move |x| [x, y]))
                .map(|at| picture.pixel(at))
                .collect::<Vec<_>>()
        };
        let start = position(&ui);
        let before = chart(&mut ui);
        std::thread::sleep(std::time::Duration::from_millis(50));
        ui.advance(std::time::Duration::from_millis(20));
        assert!(position(&ui) > start);
        assert!(chart(&mut ui) != before, "chart did not move");
        ui.click(Find::key("play"));
        let paused = position(&ui);
        ui.advance(std::time::Duration::from_millis(40));
        assert_eq!(position(&ui), paused);
    }

    #[test]
    fn replay_opens_a_version_one_dock_above_tasks_and_transport() {
        // RXUI 0.2 stored panel names and the browser width in the v1 extension.
        let old: toml::Table = toml::from_str(
            r#"
[verlet_replay_dock_v1]
collapsed = true

[verlet_replay_dock_v1.root]
axis = "horizontal"
kind = "split"

[verlet_replay_dock_v1.root.first]
kind = "tabs"
panels = ["browser"]
selected = "browser"

[verlet_replay_dock_v1.root.position]
pixels = 240.0

[verlet_replay_dock_v1.root.second]
kind = "tabs"
panels = ["analysis"]
selected = "analysis"

"#,
        )
        .unwrap();
        let mut desk = replay("tasks-and-watches.mcap");
        desk.playback().charts.document.dock = Panels::load(Mode::Replay, &old);
        let mut ui = rxui::TestUi::new(desk, [1280., 780.]);
        assert!(!ui.has(Find::key("search-file")));
        assert!(!ui.read(|d| {
            d.media.files[0]
                .charts
                .document
                .dock
                .visible(Panel::Browser)
        }));
        ui.click(Find::key("toggle-browser"));
        assert!(ui.has(Find::key("search-file")));
        assert_eq!(
            ui.read(|d| d.media.files[0].charts.document.dock.width(Panel::Browser)),
            Some(240.)
        );
        let [_, y, _, h] = ui.find(Find::key("chart-stack")).rect;
        let [_, tasks, _, height] = ui.find(Find::key("replay-tasks")).rect;
        assert!(y + h <= tasks);
        assert!(tasks + height <= ui.find(Find::key("timeline")).rect[1]);
        assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
    }
}
