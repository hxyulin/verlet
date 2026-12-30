use super::*;
use crate::derived::End;
use crate::{
    Desk,
    rig::{
        self, AngleUnit, Channel, Evidence, Input, JOINTS, Reading, Role, Trust,
        scene::{ARM, Camera, Palette, Scene},
    },
};
use verlet_core::{ClockSource, Descriptor};
use web_time::Instant;

#[derive(Clone, PartialEq)]
struct Pose {
    clock: Option<ClockSource>,
    at: Option<u64>,
    readings: [[Reading; 2]; JOINTS],
}

impl<'a> Board<'a> {
    fn rig_clock(self, raw: usize) -> Option<ClockSource> {
        match self {
            Self::Live(w) => w.row(raw).map(|r| r.clock),
            Self::Replay(p, _) => {
                let track = p.tracks.get(raw)?;
                Some(p.recording.streams()[track.stream].clock)
            }
        }
    }
    fn rig_input(self, raw: usize, at: Option<u64>) -> Option<Input> {
        match self {
            Self::Live(w) => {
                let r = w.row(raw)?;
                let data = r.visible();
                let end = at.map_or(0, |at| data.events.partition_point(|e| e.time_us() <= at));
                Some(Input {
                    clock: r.clock,
                    rate_hz: r.options.rate_hz,
                    event: end.checked_sub(1).map(|i| data.events[i].clone()),
                    ended: end == data.events.len()
                        && matches!(data.end, End::Stopped | End::Failed(_) | End::Drained),
                })
            }
            Self::Replay(p, _) => {
                let track = p.tracks.get(raw)?;
                let stream = &p.recording.streams()[track.stream];
                Some(Input {
                    clock: stream.clock,
                    rate_hz: stream.rate_hz,
                    event: at.and_then(|at| p.event_at(track, at)),
                    ended: false,
                })
            }
        }
    }
    fn pose(self) -> Pose {
        let rig = &self.charts().rig;
        let clock = rig.clock(|raw| self.rig_clock(raw));
        let at = clock.and_then(|c| self.selected_time(c));
        let read = |channel: &Channel| {
            let input = channel.signal.and_then(|raw| self.rig_input(raw, at));
            // With no clock there is no input either.
            channel.read(input.as_ref(), clock.unwrap_or(ClockSource::Host), at)
        };
        Pose {
            clock,
            at,
            readings: std::array::from_fn(|i| std::array::from_fn(|k| read(&rig.channels[i][k]))),
        }
    }
    fn rig_descriptor(self, raw: usize) -> &'a Descriptor {
        self.descriptor(super::SignalId::Raw(raw))
    }
    fn rig_candidates(self) -> Vec<usize> {
        let accepts = |raw: &usize| rig::accepts(self.rig_descriptor(*raw));
        match self {
            Self::Live(w) => w.rows.iter().map(|r| r.node).filter(accepts).collect(),
            Self::Replay(p, _) => (0..p.tracks.len()).filter(accepts).collect(),
        }
    }
    #[cfg(any(feature = "mock", test))]
    fn demo_available(self) -> bool {
        rig::demo::PRESETS.iter().all(|preset| match self {
            Self::Live(w) => !w.signals_at(preset.path).is_empty(),
            Self::Replay(p, _) => p.tracks.iter().any(|t| t.name == preset.path),
        })
    }
    #[cfg(any(feature = "mock", test))]
    fn demo_signals(self) -> Option<[usize; 6]> {
        let mut found = [0; 6];
        for (slot, preset) in found.iter_mut().zip(&rig::demo::PRESETS) {
            *slot = match self {
                Self::Live(w) => w.signal_slot(w.signals_at(preset.path).first()?)?,
                Self::Replay(p, _) => p.tracks.iter().position(|t| t.name == preset.path)?,
            };
        }
        Some(found)
    }
}
fn degrees(reading: &Reading) -> Option<String> {
    reading.angle.map(|a| format!("{:+.1}°", a.to_degrees()))
}
fn describe(reading: &Reading) -> String {
    [degrees(reading), reading.evidence.note()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ")
}
impl Desk {
    fn bind_joint(&mut self, joint: usize, role: Role, raw: usize) {
        let board = self.chart_board();
        let unit = board.rig_descriptor(raw).unit.clone();
        let clocks: Vec<_> = board
            .charts()
            .rig
            .channels
            .iter()
            .flatten()
            .filter_map(|c| c.signal)
            .chain([raw])
            .map(|i| (i, board.rig_clock(i)))
            .collect();
        let clock_of = |raw| clocks.iter().find(|(i, _)| *i == raw).and_then(|(_, c)| *c);
        let rig = &mut self.charts().rig;
        rig.error = rig.bind(joint, role, raw, unit.as_ref(), clock_of).err();
        if rig.error.is_none() {
            rig.query[role as usize].clear();
        }
    }
    #[cfg(any(feature = "mock", test))]
    fn bind_demo_arm(&mut self) {
        use rig::demo::{PRESETS, ROUTE};
        if self.media.selected.is_none() && self.chart_board().demo_available() {
            let work = &mut self.tabs[self.current].work;
            for preset in &PRESETS {
                work.slot_by_path(preset.path);
            }
        }
        let Some(signals) = self.chart_board().demo_signals() else {
            return;
        };
        if self.media.selected.is_none() {
            let available = crate::model::MAX_ROWS.saturating_sub(self.count());
            let tab = &mut self.tabs[self.current];
            let missing: Vec<_> = signals
                .into_iter()
                .filter(|&i| tab.work.row(i).is_none())
                .collect();
            if missing.len() > available {
                tab.work.charts.rig.error = Some(format!(
                    "Remove {} watches first",
                    missing.len() - available
                ));
                return;
            }
            let options = verlet_core::WatchOptions::new(100)
                .binding(ROUTE.parse().expect("valid demo route"));
            for index in missing {
                if let Err(e) = tab.work.watch(index, options.clone(), false, &self.pump) {
                    tab.work.charts.rig.error = Some(e);
                    return;
                }
            }
        }
        self.charts().rig.channels = Default::default();
        for (preset, raw) in PRESETS.iter().zip(signals) {
            self.bind_joint(preset.joint, preset.role, raw);
            let rig = &mut self.charts().rig;
            if rig.error.is_some() {
                return;
            }
            let channel = rig.channel(preset.joint, preset.role);
            channel.reversed = preset.reversed;
            channel.offset = preset.offset.into();
        }
    }
}
#[cfg(test)]
mod tests;

use rxui::{
    Color, ListValue,
    controls::{combobox, segmented},
};
impl Desk {
    pub(crate) fn page_rig(&self, ui: &mut Ui<'_, Desk>) {
        if self.board().is_none() {
            return;
        }
        let board = self.chart_board();
        let rig = &board.charts().rig;
        let pose = Value::new(board.pose());
        let published = pose.clone();
        ui.part(move |app, _| {
            if app.board().is_some() {
                published.set(app.display_board().pose());
            }
        })
        .height(0.);
        line(ui).fill_width().height(38.).padding_x(12.).show(|ui| {
            heading(ui, "Example arm").font_size(17.);
            let time = pose.derive(|p| p.clock.zip(p.at));
            ui.part(move |_, ui| {
                if let Some((clock, at)) = time.get() {
                    line(ui).show(|ui| {
                        mono(ui, format!("{at} µs")).color(C::TEXT_MUTED);
                        small(ui, format!("{clock} clock"));
                    });
                }
            });
            ui.spacer();
            #[cfg(any(feature = "mock", test))]
            if board.demo_available() {
                quiet(ui, "Demo signals")
                    .key("rig-demo")
                    .on_click(|app, cx| {
                        app.bind_demo_arm();
                        cx.notify();
                    });
            }
        });
        if let Some(error) = &rig.error {
            small(ui, error.clone())
                .wrap()
                .padding_x(12.)
                .color(C::DANGER);
        }
        ui.row().fill().show(|ui| {
            let model = pose.clone();
            ui.part(move |app, ui| {
                if app.board().is_some() {
                    ui.column()
                        .fill()
                        .show(|ui| model.with(|p| app.chart_board().rig_canvas(ui, p)));
                }
            })
            .fill();
            ui.scroll().width(298.).fill_height().show(|ui| {
                ui.column().gap(6.).padding(8.).fill_width().show(|ui| {
                    let theme = ui.theme();
                    for (i, joint) in ARM.iter().enumerate() {
                        let selected = i == rig.joint;
                        let card = style::row_button(ui, 72.)
                            .key(format!("joint-{i}"))
                            .fill_width()
                            .padding_x(8.)
                            .on_click(on(move |b| {
                                b.rig.joint = i;
                                b.rig.query = Default::default();
                                b.rig.error = None;
                            }));
                        let card = if selected {
                            card.background(C::ROW_SELECTED_INACTIVE)
                        } else {
                            card
                        };
                        card.show(|ui| {
                            ui.column().fill_width().gap(3.).show(|ui| {
                                line(ui).fill_width().show(|ui| {
                                    style::dot(ui, style::ink([0, 1, 4][i], &theme));
                                    heading(ui, joint.name).font_size(13.);
                                    ui.spacer();
                                    small(ui, format!("{} axis", joint.axis_name));
                                });
                                for role in Role::ALL {
                                    let reading =
                                        pose.derive(move |p| p.readings[i][role as usize].clone());
                                    ui.part(move |_, ui| {
                                        reading.with(|r| {
                                            line(ui).fill_width().show(|ui| {
                                                small(ui, role.name());
                                                ui.spacer();
                                                if let Some(note) = r.evidence.note() {
                                                    small(ui, note).color(
                                                        if matches!(r.evidence, Evidence::Unbound) {
                                                            C::TEXT_MUTED
                                                        } else {
                                                            C::WARNING
                                                        },
                                                    );
                                                }
                                                if let Some(angle) = degrees(r) {
                                                    mono(ui, angle).width(66.).color(
                                                        if r.evidence.trust() == Trust::Held {
                                                            C::WARNING
                                                        } else {
                                                            C::TEXT
                                                        },
                                                    );
                                                }
                                            });
                                        })
                                    })
                                    .fill_width()
                                    .height(18.);
                                }
                            });
                        });
                        if selected {
                            ui.column().gap(8.).padding_x(8.).fill_width().show(|ui| {
                                small(ui, format!("Positive {}", joint.positive));
                                for role in Role::ALL {
                                    board.rig_channel(ui, i, role, &pose);
                                }
                            });
                        }
                    }
                })
            });
        });
    }
}
impl Board<'_> {
    fn rig_canvas(self, ui: &mut Ui<'_, Desk>, pose: &Pose) {
        let rig = &self.charts().rig;
        let theme = ui.theme();
        let dark = theme.is_dark();
        let palette = Palette {
            body: if dark {
                Color::rgb(164, 170, 180)
            } else {
                Color::rgb(214, 218, 225)
            },
            edge: if dark {
                Color::rgb(28, 30, 34)
            } else {
                Color::rgb(82, 86, 94)
            },
            held: C::WARNING,
            unknown: C::TEXT_MUTED,
            command: C::FOCUS,
            grid: C::DIVIDER,
            joints: std::array::from_fn(|i| style::ink([0, 1, 4][i], &theme)),
        };
        let body = palette.body;
        let links = |role: Role| rig::chain(pose.readings.each_ref().map(|r| &r[role as usize]));
        let scene = Scene {
            camera: rig.camera,
            measured: links(Role::Measured),
            commanded: links(Role::Commanded),
            selected: rig.joint,
            palette,
        };
        let summary: Vec<_> = ARM
            .iter()
            .zip(&pose.readings)
            .map(|(joint, r)| format!("{} {}", joint.name, describe(&r[0])))
            .collect();

        ui.canvas(move |_, c| scene.paint(c))
            .fill()
            .focusable(true)
            .key("rig-canvas")
            .accessibility_label(format!("Example arm. {}", summary.join(", ")))
            .on_pointer_down(|app, e, cx| {
                if e.button == Some(PointerButton::Primary) {
                    cx.capture_pointer();
                    let rig = &mut app.charts().rig;
                    rig.drag = Some(rig.camera);
                }
            })
            .on_pointer_move(|app, e, cx| {
                let rig = &mut app.charts().rig;
                if let (Some(start), Some(delta)) = (rig.drag, e.drag) {
                    rig.camera = Camera {
                        zoom: rig.camera.zoom,
                        ..start.orbit(delta)
                    };
                    cx.notify();
                }
            })
            .on_pointer_up(|app, _, _| app.charts().rig.drag = None)
            .on_wheel(|app, e, cx| {
                if e.delta[1] != 0. {
                    let rig = &mut app.charts().rig;
                    rig.camera = rig.camera.magnify((-f64::from(e.delta[1]) * 0.005).exp());
                    cx.prevent_default();
                    cx.notify();
                }
            })
            .on_key(|app, e, cx| {
                let step = match e.key {
                    Key::Left => [-10., 0.],
                    Key::Right => [10., 0.],
                    Key::Up => [0., -10.],
                    Key::Down => [0., 10.],
                    Key::Char(' ') if !e.is_repeat => {
                        if app.media.selected.is_some() {
                            app.playback().toggle(Instant::now());
                        } else {
                            app.toggle_freeze();
                        }
                        cx.prevent_default();
                        cx.notify();
                        return;
                    }
                    _ => return,
                };
                let rig = &mut app.charts().rig;
                rig.camera = rig.camera.orbit(step);
                cx.prevent_default();
                cx.notify();
            });
        line(ui)
            .fill_width()
            .height(30.)
            .padding_x(12.)
            .gap(8.)
            .show(|ui| {
                for (color, solid, text) in [
                    (body, true, "Measured"),
                    (C::FOCUS, false, "Commanded"),
                    (C::WARNING, true, "Stale"),
                    (C::TEXT_MUTED, false, "Unknown"),
                ] {
                    let swatch = ui.row().width(12.).height(8.).radius(1.);
                    if solid {
                        swatch.background(color);
                    } else {
                        swatch.border(1.5).border_color(color);
                    }
                    small(ui, text);
                }
                ui.spacer();
                ui.icon_button(Icon::ROTATE_CCW, "Reset camera")
                    .key("rig-reset")
                    .disabled(rig.camera == Camera::default())
                    .on_click(on(|b| b.rig.camera = Camera::default()));
            });
    }
    fn rig_channel(self, ui: &mut Ui<'_, Desk>, joint: usize, role: Role, pose: &Value<Pose>) {
        let channel = &self.charts().rig.channels[joint][role as usize];
        let id = format!("{joint}-{}", role.name());
        let Some(raw) = channel.signal else {
            let candidates = self
                .rig_candidates()
                .into_iter()
                .map(|raw| {
                    let unit = self
                        .rig_descriptor(raw)
                        .unit
                        .as_ref()
                        .map_or_else(|| "no unit".into(), ToString::to_string);
                    (
                        raw,
                        self.name(SignalId::Raw(raw)).to_owned(),
                        format!("{unit} · {}", self.rig_clock(raw).unwrap()),
                    )
                })
                .collect::<Vec<_>>();
            let items: ListValue<_> = candidates.into_iter().collect();
            let label = format!("{} signal", role.name());
            let picker = combobox(&items, |item| item.1.clone())
                .detail(|item| item.2.clone())
                .placeholder(&label)
                .empty_text(match self {
                    Self::Live(_) => "No watched angle matches",
                    Self::Replay(..) => "No recorded angle matches",
                })
                .on_query(ui, move |app, text, _| {
                    app.charts().rig.query[role as usize] = text
                })
                .on_choose(ui, move |app, row, cx| {
                    app.bind_joint(joint, role, row.0);
                    cx.notify();
                });
            ui.add_keyed(format!("rig-signal-{id}"), picker)
                .fill_width()
                .accessibility_label(label);
            return;
        };
        let signal = super::SignalId::Raw(raw);
        let reading = pose.derive(move |p| p.readings[joint][role as usize].clone());
        ui.part(move |app, ui| {
            if app.board().is_none() {
                return;
            }
            let b = app.chart_board();
            let mut detail = b.detail(signal);
            let reading = reading.get();
            if let Some(sample) = reading.sample {
                let unit = b.rig_descriptor(raw).unit.as_ref();
                detail.push_str(&format!(
                    "\n{} {} @ {} µs",
                    sample.value,
                    unit.map_or_else(String::new, ToString::to_string),
                    sample.time_us
                ));
            }
            if let Evidence::Gap { reason, .. } = &reading.evidence {
                detail.push_str(&format!("\n{reason}"));
            }

            line(ui).fill_width().show(|ui| {
                small(ui, role.name());
                small(ui, b.label(signal).to_owned())
                    .color(C::TEXT)
                    .key(format!("rig-name-{joint}-{}", role.name()))
                    .tooltip(detail)
                    .fill_width();
                ui.icon_button(Icon::X, format!("Clear {} signal", role.name()))
                    .key(format!("rig-clear-{joint}-{}", role.name()))
                    .on_click(on(move |b| {
                        *b.rig.channel(joint, role) = Channel::default();
                        b.rig.error = None;
                    }));
            });
        })
        .fill_width();
        let declared = self
            .rig_descriptor(raw)
            .unit
            .as_ref()
            .is_some_and(|u| AngleUnit::declared(u).is_some());
        line(ui).fill_width().gap(5.).show(|ui| {
            let sign = segmented(Value::new(channel.reversed))
                .option(false, "+")
                .option(true, "−")
                .on_propose(ui, move |app, v, cx| {
                    app.charts().rig.channel(joint, role).reversed = v;
                    cx.notify();
                });
            ui.add_keyed(format!("rig-sign-{id}"), sign)
                .accessibility_label(format!("{} sign", role.name()));
            let unit = segmented(Value::new(channel.unit))
                .option(Some(AngleUnit::Radians), "rad")
                .option(Some(AngleUnit::Degrees), "deg")
                .on_propose(ui, move |app, v, cx| {
                    app.charts().rig.channel(joint, role).unit = v;
                    cx.notify();
                });
            ui.add_keyed(format!("rig-unit-{id}"), unit)
                .accessibility_label(format!("{} signal unit", role.name()))
                .disabled(declared);
            small(ui, "+");
            ui.column().width(62.).show(|ui| {
                let key = format!("rig-offset-{id}");
                let offset = ui.keep(&key, || Value::new(channel.offset.clone()));
                offset.set(channel.offset.clone());
                let pose = pose.clone();
                ui.text_input(&offset)
                    .key(key)
                    .accessibility_label(format!("{} offset in degrees", role.name()))
                    .placeholder("0")
                    .fill_width()
                    .on_propose(move |app, text, _| {
                        offset.set(text.clone());
                        app.charts().rig.channel(joint, role).offset = text;
                        pose.set(app.chart_board().pose());
                    });
            });
            small(ui, "°");
        });
    }
}
