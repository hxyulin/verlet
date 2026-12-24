//! Adapter between the active tab or recording and the example arm.
use super::{Board, C, Ui, grow, heading, ink, line, mono, panel, small, spacer};
use crate::{
    Desk,
    rig::{
        self, AngleUnit, Channel, Evidence, Input, JOINTS, Reading, Role, Trust,
        scene::{ARM, Camera, Palette, Scene},
    },
    view::dot,
};
use rxui::{
    ChoiceEvent, ChooseEvent, ComboItem, Element, FontWeight, Icon, IntoElement, Key, KeyInput,
    KeyboardKey, PointerButton, PointerInput, QueryEvent, TextAlign, TextChangeEvent, TextOverflow,
    WheelInput, choice, column, combobox_keyed, custom, icon_button, label, rgb8, row, segmented,
    text_input, tooltip,
};
use std::time::Instant;
use verlet_core::{ClockSource, Descriptor};
use verlet_desktop::derived::End;
use verlet_ui::style::row_button;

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

    pub(super) fn rig_view(self, cx: Ui<'_, '_>, toolbar: Element) -> Element {
        let rig = &self.charts().rig;
        let pose = self.pose();
        let mut header = line()
            .fill_width()
            .height(38.)
            .padding_x(12.)
            .child(heading("Example arm").font_size(17.));
        if let (Some(clock), Some(at)) = (pose.clock, pose.at) {
            header = header
                .child(mono(format!("{at} µs")).color(C::TextMuted))
                .child(small(format!("{clock} clock")));
        }
        header = header.child(spacer());
        #[cfg(any(feature = "mock", test))]
        if self.demo_available() {
            header = header.child(
                super::quiet("Demo signals")
                    .key("rig-demo")
                    .on_click(cx.listener(|app, _, _| app.bind_demo_arm())),
            );
        }
        let mut root = panel().child(header);
        if let Some(error) = &rig.error {
            root = root.child(small(error.clone()).padding_x(12.).color(C::Danger));
        }
        root = root.child(
            grow(row().fill_width())
                .child(self.rig_canvas(cx, &pose))
                .child(self.rig_joints(cx, &pose)),
        );
        self.framed(cx, toolbar, root)
    }

    fn rig_canvas(self, cx: Ui<'_, '_>, pose: &Pose) -> Element {
        let rig = &self.charts().rig;
        let theme = cx.theme();
        let dark = theme.color(C::Background)[1] < 0.3;
        let palette = Palette {
            body: if dark {
                rgb8(164, 170, 180)
            } else {
                rgb8(214, 218, 225)
            },
            edge: if dark {
                rgb8(28, 30, 34)
            } else {
                rgb8(82, 86, 94)
            },
            held: theme.color(C::Warning),
            unknown: theme.color(C::TextMuted),
            command: theme.color(C::Focus),
            grid: theme.color(C::Divider),
            joints: std::array::from_fn(|i| joint_ink(i, cx)),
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
        let graph = custom(scene)
            .fill_width()
            .fill_height()
            .clip()
            .focusable(true)
            .key("rig-canvas")
            .accessibility_label(format!("Example arm. {}", summary.join(", ")))
            .on_pointer_down(cx.listener(|app, e: &PointerInput, _| {
                if e.button == Some(PointerButton::Primary) {
                    e.capture_pointer();
                    e.focus();
                    let rig = &mut app.charts().rig;
                    rig.drag = Some(rig.camera);
                }
            }))
            .on_pointer_move(cx.listener(|app, e: &PointerInput, _| {
                let rig = &mut app.charts().rig;
                if let (Some(start), Some(delta)) = (rig.drag, e.drag_delta()) {
                    rig.camera = Camera {
                        zoom: rig.camera.zoom,
                        ..start.orbit(delta)
                    };
                }
            }))
            .on_pointer_up(cx.listener(|app, _, _| app.charts().rig.drag = None))
            .on_pointer_cancel(cx.listener(|app, _, _| app.charts().rig.drag = None))
            .on_wheel(cx.listener(|app, e: &WheelInput, _| {
                if e.delta[1] == 0. {
                    return;
                }
                let rig = &mut app.charts().rig;
                rig.camera = rig.camera.magnify((-f64::from(e.delta[1]) * 0.005).exp());
                e.prevent_default();
            }))
            .on_key_down(cx.listener(|app, e: &KeyInput, _| {
                let step = match e.event.key {
                    KeyboardKey::ArrowLeft => [-10., 0.],
                    KeyboardKey::ArrowRight => [10., 0.],
                    KeyboardKey::ArrowUp => [0., -10.],
                    KeyboardKey::ArrowDown => [0., 10.],
                    KeyboardKey::Space if !e.event.repeat => {
                        if app.media.selected.is_some() {
                            app.playback().toggle(Instant::now());
                        } else {
                            app.active().work.toggle_freeze();
                        }
                        e.prevent_default();
                        return;
                    }
                    _ => return,
                };
                let rig = &mut app.charts().rig;
                rig.camera = rig.camera.orbit(step);
                e.prevent_default();
            }));
        let key = |color: rxui::StyleColor, solid: bool, text: &'static str| {
            let swatch = row().size(12., 8.).radius(1.);
            line()
                .gap(5.)
                .child(if solid {
                    swatch.background(color)
                } else {
                    swatch.border(1.5, color)
                })
                .child(small(text))
        };
        let legend = line()
            .gap(12.)
            .child(key(body.into(), true, "Measured"))
            .child(key(C::Focus.into(), false, "Commanded"))
            .child(key(C::Warning.into(), true, "Stale"))
            .child(key(C::TextMuted.into(), false, "Unknown"));
        grow(column().fill_height())
            .child(grow(column().fill_width()).child(graph))
            .child(
                line()
                    .fill_width()
                    .height(30.)
                    .padding_x(12.)
                    .child(legend)
                    .child(spacer())
                    .child(
                        icon_button(Icon::ROTATE_CCW)
                            .size(24., 24.)
                            .key("rig-reset")
                            .accessibility_label("Reset camera")
                            .disabled(rig.camera == Camera::default())
                            .on_click(cx.listener(|app, _, _| {
                                app.charts().rig.camera = Camera::default();
                            })),
                    ),
            )
    }

    fn rig_joints(self, cx: Ui<'_, '_>, pose: &Pose) -> Element {
        let rig = &self.charts().rig;
        let mut list = column()
            .width(298.)
            .flex_shrink(0.)
            .fill_height()
            .scroll_y()
            .gap(6.)
            .padding(8.)
            .border_left(1.)
            .border_color(C::Divider);
        for (i, (joint, readings)) in ARM.iter().zip(&pose.readings).enumerate() {
            let selected = i == rig.joint;
            let title = line()
                .fill_width()
                .child(dot(joint_ink(i, cx)))
                .child(
                    label(joint.name)
                        .font_size(13.)
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(spacer())
                .child(small(format!("{} axis", joint.axis_name)));
            let mut card = row_button(
                72.,
                column()
                    .fill_width()
                    .gap(3.)
                    .child(title)
                    .children(Role::ALL.map(|role| reading(role, &readings[role as usize]))),
            )
            .key(format!("joint-{i}"))
            .fill_width()
            .padding_x(8.)
            .flex_shrink(0.)
            .on_click(cx.listener(move |app, _, _| {
                let rig = &mut app.charts().rig;
                rig.joint = i;
                rig.query = Default::default();
                rig.error = None;
            }));
            if selected {
                card = card.background(C::RowSelectedInactive);
            }
            list = list.child(card);
            if selected {
                let mut editor = column()
                    .fill_width()
                    .gap(8.)
                    .padding_x(8.)
                    .flex_shrink(0.)
                    .child(small(format!("Positive {}", joint.positive)));
                for role in Role::ALL {
                    editor = editor.child(self.rig_channel(cx, i, role, readings));
                }
                list = list.child(editor);
            }
        }
        list
    }

    fn rig_channel(
        self,
        cx: Ui<'_, '_>,
        joint: usize,
        role: Role,
        readings: &[Reading; 2],
    ) -> Element {
        let rig = &self.charts().rig;
        let channel = &rig.channels[joint][role as usize];
        let id = format!("{joint}-{}", role.name());
        let Some(raw) = channel.signal else {
            let candidates = self.rig_candidates();
            let signals = candidates.clone();
            let picker = combobox_keyed(cx, &id)
                .key(format!("rig-signal-{id}"))
                .fill_width()
                .list_width(330.)
                .accessibility_label(format!("{} signal", role.name()))
                .placeholder(format!("{} signal", role.name()))
                .empty_text(match self {
                    Self::Live(_) => "No watched angle matches",
                    Self::Replay(..) => "No recorded angle matches",
                })
                .query(&rig.query[role as usize])
                .on_query(cx.listener(move |app, e: &QueryEvent, _| {
                    app.charts().rig.query[role as usize].clone_from(&e.text);
                }))
                .items(candidates.len(), move |i| {
                    let raw = candidates[i];
                    let unit = self.rig_descriptor(raw).unit.as_ref();
                    let clock = self.rig_clock(raw).expect("listed signal");
                    ComboItem::new(self.name(super::SignalId::Raw(raw))).detail(format!(
                        "{} · {clock}",
                        unit.map_or_else(|| "no unit".into(), ToString::to_string)
                    ))
                })
                .on_choose(cx.listener(move |app, e: &ChooseEvent, _| {
                    if let Some(&raw) = signals.get(e.index) {
                        app.bind_joint(joint, role, raw);
                    }
                }));
            return picker.into_element();
        };
        let signal = super::SignalId::Raw(raw);
        let mut detail = self.detail(signal);
        let reading = &readings[role as usize];
        if let Some(sample) = reading.sample {
            let unit = self.rig_descriptor(raw).unit.as_ref();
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
        let name = tooltip(
            cx,
            grow(small(self.label(signal)).color(C::Text))
                .key(format!("rig-name-{id}"))
                .text_overflow(TextOverflow::Ellipsis),
            detail,
        );
        let declared = self
            .rig_descriptor(raw)
            .unit
            .as_ref()
            .is_some_and(|u| AngleUnit::declared(u).is_some());
        let mut unit = segmented()
            .key(format!("rig-unit-{id}"))
            .accessibility_label(format!("{} signal unit", role.name()))
            .options([choice(0usize, "rad"), choice(1usize, "deg")])
            .disabled(declared)
            .on_change(cx.listener(move |app, e: &ChoiceEvent, _| {
                app.charts().rig.channel(joint, role).unit = Some(if e.key == Key::from(0usize) {
                    AngleUnit::Radians
                } else {
                    AngleUnit::Degrees
                });
            }));
        if let Some(chosen) = channel.unit {
            unit = unit.selected(chosen as usize);
        }
        let sign = segmented()
            .key(format!("rig-sign-{id}"))
            .accessibility_label(format!("{} sign", role.name()))
            .options([choice(0usize, "+"), choice(1usize, "−")])
            .selected(usize::from(channel.reversed))
            .on_change(cx.listener(move |app, e: &ChoiceEvent, _| {
                app.charts().rig.channel(joint, role).reversed = e.key == Key::from(1usize);
            }));
        let offset = text_input(channel.offset.clone())
            .key(format!("rig-offset-{id}"))
            .accessibility_label(format!("{} offset in degrees", role.name()))
            .placeholder("0")
            .width(62.)
            .text_align(TextAlign::Right)
            .on_change(cx.listener(move |app, e: &TextChangeEvent, _| {
                app.charts()
                    .rig
                    .channel(joint, role)
                    .offset
                    .clone_from(&e.value);
            }));
        column()
            .fill_width()
            .gap(4.)
            .child(
                line()
                    .fill_width()
                    .child(small(role.name()))
                    .child(name)
                    .child(
                        icon_button(Icon::X)
                            .size(22., 22.)
                            .key(format!("rig-clear-{id}"))
                            .accessibility_label(format!("Clear {} signal", role.name()))
                            .on_click(cx.listener(move |app, _, _| {
                                *app.charts().rig.channel(joint, role) = Channel::default();
                                app.charts().rig.error = None;
                            })),
                    ),
            )
            .child(
                line()
                    .fill_width()
                    .gap(5.)
                    .child(sign.into_element())
                    .child(unit.into_element())
                    .child(small("+"))
                    .child(offset)
                    .child(small("°")),
            )
    }

    /// Whether the open target or recording has every mock arm signal.
    #[cfg(any(feature = "mock", test))]
    fn demo_available(self) -> bool {
        rig::demo::PRESETS.iter().all(|preset| match self {
            Self::Live(w) => !w.signals_at(preset.path).is_empty(),
            Self::Replay(p, _) => p.tracks.iter().any(|t| t.name == preset.path),
        })
    }

    /// The mock arm signals. A live tab has them once binding the demo
    /// arm gave each a slot.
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

fn joint_ink(i: usize, cx: Ui<'_, '_>) -> crate::plot::Color {
    // Skip the palette's amber, which marks stale parts here.
    ink([0, 1, 4][i], cx)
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

fn reading(role: Role, reading: &Reading) -> Element {
    let mut row = line()
        .fill_width()
        .child(small(role.name()))
        .child(spacer());
    if let Some(note) = reading.evidence.note() {
        let quiet = matches!(reading.evidence, Evidence::Unbound);
        let tone = if quiet { C::TextMuted } else { C::Warning };
        row = row.child(small(note).color(tone));
    }
    if let Some(angle) = degrees(reading) {
        let held = reading.evidence.trust() == Trust::Held;
        row = row.child(
            mono(angle)
                .width(66.)
                .text_align(TextAlign::Right)
                .color(if held { C::Warning } else { C::Text }),
        );
    }
    row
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

    /// Watches the mock arm if needed and applies its known calibration.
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
