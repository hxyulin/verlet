struct Pose {
    at: [f32; 2],
    down: bool,
    carrying: bool,
    dropping: bool,
    opacity: f32,
}

fn part(time: Duration, from: Duration, to: Duration) -> f32 {
    let time = time.saturating_sub(from).as_secs_f32();
    let t = (time / (to - from).as_secs_f32()).clamp(0., 1.);
    // RXUI 0.2 EaseInOut is cubic-bezier(0.42, 0, 0.58, 1).
    // Solve the horizontal coordinate before sampling the vertical one.
    if t == 0. || t == 1. {
        return t;
    }
    let mut u = t;
    for _ in 0..8 {
        let v = 1. - u;
        let error = 3. * u * v * (0.42 * v + 0.58 * u) + u * u * u - t;
        if error.abs() < 1e-6 {
            break;
        }
        u -= error / (1.26 * (u * u + v * v) + 0.96 * u * v);
    }
    u * u * (3. - 2. * u)
}

fn mix(a: [f32; 2], b: [f32; 2], part: f32) -> [f32; 2] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * part)
}

fn center(b: [f32; 4]) -> [f32; 2] {
    [b[0] + b[2] / 2., b[1] + b[3] * 0.55]
}

impl Pose {
    /// Travels to the control and presses it. With a `drop`, it carries the
    /// name there before it lets go.
    fn at(time: Duration, control: [f32; 4], drop: Option<[f32; 4]>) -> Self {
        let target = center(control);
        let from = [
            target[0] + if drop.is_some() { 80. } else { -90. },
            target[1] + 110.,
        ];
        let arrived = mix(from, target, part(time, ms(250), ms(1100)));
        let (at, release, end) = match drop {
            Some(drop) if time >= ms(1500) => (
                mix(target, center(drop), part(time, ms(1500), ms(2800))),
                ms(3050),
                DRAG,
            ),
            Some(_) => (arrived, ms(3050), DRAG),
            None => (arrived, ms(1550), CLICK),
        };
        let held = drop.is_some() && time < ms(3050);
        let leaving = end.saturating_sub(time).as_secs_f32() / 0.3;
        Self {
            at,
            down: (ms(1250)..release).contains(&time),
            carrying: held && time >= ms(1500),
            dropping: drop.is_some() && (ms(2350)..ms(3500)).contains(&time),
            opacity: (time.as_secs_f32() / 0.25).min(leaving).clamp(0., 1.),
        }
    }
}

use crate::onboarding::{Anchors, Task};
use std::{cell::Cell, time::Duration};

const fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// Rest without input before the one replay of a task.
const IDLE: Duration = Duration::from_secs(14);
const NUDGE: Duration = ms(450);
const DRAG: Duration = ms(3700);
const CLICK: Duration = ms(2100);

pub(crate) struct Pointer {
    timer: Option<rxui::Task>,
    motion: Option<rxui::Task>,
    now: rxui::Value<Duration>,
    anchors: Anchors,
    task: Task,
    /// Something in front of the task has the user's attention.
    pub hidden: bool,
    /// When each showing starts, after `began`. The second one is the idle replay.
    plays: [Option<Duration>; 2],
    /// The first frame since the plan changed. Listeners have no frame time.
    began: Cell<Option<Duration>>,
    replayed: Cell<bool>,
    nudged: bool,
    nudge_began: Cell<Option<Duration>>,
}

impl Pointer {
    pub fn new(anchors: Anchors) -> Self {
        let mut pointer = Self {
            timer: None,
            motion: None,
            now: rxui::Value::new(Duration::ZERO),
            anchors,
            task: Task::Compare,
            hidden: false,
            plays: [None; 2],
            began: Cell::default(),
            replayed: Cell::default(),
            nudged: false,
            nudge_began: Cell::default(),
        };
        pointer.enter(Task::Compare);
        pointer
    }

    pub fn enter(&mut self, task: Task) {
        self.task = task;
        self.replayed.set(false);
        self.nudged = false;
        // Reading the peak comes before the way back.
        let pause = if task == Task::Read {
            ms(1800)
        } else {
            ms(700)
        };
        self.plan((task != Task::Wait).then_some(pause));
    }

    /// Ends the showing in progress or the one that is due.
    pub fn cancel(&mut self) {
        self.plan(None);
    }

    pub fn play(&mut self) {
        self.nudge();
        self.plan(Some(Duration::ZERO));
    }

    pub fn nudge(&mut self) {
        self.nudged = true;
        self.nudge_began.set(None);
    }

    pub fn hide(&mut self, hidden: bool) {
        self.hidden = hidden;
        // A successful drop can start the next task before the drag ends.
        // Revealing its pointer must preserve the new demonstration.
        if hidden {
            self.cancel();
        }
    }

    fn length(&self) -> Duration {
        if self.task == Task::Compare {
            DRAG
        } else {
            CLICK
        }
    }

    fn plan(&mut self, first: Option<Duration>) {
        let idle = first.map_or(IDLE, |first| first + self.length() + IDLE);
        self.plays = [first, (!self.replayed.get()).then_some(idle)];
        self.began.set(None);
    }
}
use super::super::style;
use rxui::{Align, Cx, Justify, Ui, View, theme as C};

impl Pointer {
    pub(crate) fn restart(&mut self, cx: &mut Cx<'_, Self>) {
        self.tick(cx);
        cx.notify();
    }
    fn tick(&mut self, cx: &mut Cx<'_, Self>) {
        self.timer = None;
        if self.hidden || self.task == Task::Wait || cx.system().reduce_motion.get() {
            return;
        }
        let now = cx.now();
        self.now.set(now);
        let start = self.began.get().unwrap_or(now);
        self.began.set(Some(start));
        let elapsed = now.saturating_sub(start);
        let mut next = None;
        for (i, at) in self.plays.iter().enumerate() {
            let Some(at) = *at else { continue };
            if elapsed < at {
                next = Some(at - elapsed);
                break;
            }
            if elapsed < at + self.length() {
                if i == 1 {
                    self.replayed.set(true);
                }
                next = Some(ms(16));
                break;
            }
        }
        if self.nudged {
            let start = self.nudge_began.get().unwrap_or(now);
            self.nudge_began.set(Some(start));
            if now.saturating_sub(start) < NUDGE {
                next = Some(ms(16));
            }
        }
        self.timer = next.map(|delay| cx.after(delay, Self::tick));
    }
    fn draw(&self, ui: &mut Ui<'_, Self>) {
        if self.hidden {
            return;
        }
        let (control, drop) = match self.task {
            Task::Compare => (self.anchors.command.rect(), self.anchors.chart.rect()),
            Task::Wait => return,
            Task::Freeze | Task::Read => (self.anchors.freeze.rect(), None),
        };
        let Some(b) = control else { return };
        if self.task == Task::Compare && drop.is_none() {
            return;
        }
        let [x, y, w, h] = b;
        ui.block()
            .key("guide-ring")
            .translate([x - 2., y - 2.])
            .width(w + 4.)
            .height(h + 4.)
            .radius(7.)
            .border(2.)
            .border_color(C::FOCUS);
        if ui.system().reduce_motion.get() {
            if let Some(drop) = drop {
                dashed(ui, drop, "guide-drop");
                for (key, text, [x, y]) in [
                    ("guide-one", "1", [x + w, y + 2.]),
                    ("guide-two", "2", center(drop)),
                ] {
                    ui.row()
                        .key(key)
                        .translate([x - 11., y - 11.])
                        .width(22.)
                        .height(22.)
                        .radius(11.)
                        .background(C::FOCUS)
                        .align(Align::Center)
                        .justify(Justify::Center)
                        .show(|ui| {
                            ui.label(text)
                                .font_size(12.)
                                .font_weight(700)
                                .color(C::BACKGROUND);
                        });
                }
            }
            return;
        }
        let now = self.now.get();
        if self.nudged
            && let Some(began) = self.nudge_began.get()
        {
            let part = now.saturating_sub(began).as_secs_f32() / NUDGE.as_secs_f32();
            if part < 1. {
                let out = 2. + 14. * part;
                ui.block()
                    .translate([x - out, y - out])
                    .width(w + 2. * out)
                    .height(h + 2. * out)
                    .radius(5. + out)
                    .border(3.)
                    .border_color(C::FOCUS)
                    .opacity(0.5 * (1. - part));
            }
        }
        let Some(start) = self.began.get() else {
            return;
        };
        let since = now.saturating_sub(start);
        let Some(time) = self
            .plays
            .iter()
            .flatten()
            .find_map(|at| since.checked_sub(*at).filter(|dt| *dt < self.length()))
        else {
            return;
        };
        let pose = Pose::at(time, b, drop);
        if let Some(drop) = drop.filter(|_| pose.dropping) {
            dashed(ui, drop, "guide-drop");
        }
        let halo = if pose.down { 34. } else { 16. };
        ui.stack()
            .key("guide-hand")
            .width(25.)
            .height(29.)
            .translate(pose.at)
            .opacity(pose.opacity)
            .show(|ui| {
                ui.block()
                    .translate([-halo / 2.; 2])
                    .width(halo)
                    .height(halo)
                    .radius(halo / 2.)
                    .background(C::FOCUS)
                    .opacity(0.28);
                for [x, y] in [[-1., 0.], [1., 0.], [0., -1.], [0., 1.], [0., 0.]] {
                    ui.icon(*style::POINTER)
                        .size(29.)
                        .width(25.)
                        .height(29.)
                        .translate([x - 3., y - 2.])
                        .color(if x == 0. && y == 0. {
                            C::FOCUS
                        } else {
                            C::BACKGROUND
                        });
                }
                if pose.carrying {
                    ui.stack()
                        .key("guide-copy")
                        .width(82.)
                        .height(28.)
                        .translate([20., 14.])
                        .radius(6.)
                        .background(C::RAISED)
                        .show(|ui| {
                            ui.row()
                                .fill()
                                .align(Align::Center)
                                .justify(Justify::Center)
                                .show(|ui| {
                                    ui.label("command").font_size(12.).color(C::TEXT);
                                });
                            dashed(ui, [3., 3., 76., 22.], "copy-edge");
                        });
                }
            });
    }
}
fn dashed(ui: &mut Ui<'_, Pointer>, [x, y, w, h]: [f32; 4], key: &'static str) {
    ui.canvas(|_, canvas| {
        let [w, h] = canvas.size();
        for k in (0..w as usize).step_by(10) {
            let x = k as f32;
            for y in [0., h - 2.] {
                canvas.fill_rect([x, y, (w - x).min(6.), 2.], 0., C::FOCUS);
            }
        }
        for k in (0..h as usize).step_by(10) {
            let y = k as f32;
            for x in [0., w - 2.] {
                canvas.fill_rect([x, y, 2., (h - y).min(6.)], 0., C::FOCUS);
            }
        }
    })
    .key(key)
    .translate([x - 3., y - 3.])
    .width(w + 6.)
    .height(h + 6.);
}
impl View for Pointer {
    fn build(&self, ui: &mut Ui<'_, Self>) {
        ui.on_mount(|p, cx| {
            p.motion = Some(
                cx.on_change(&cx.system().reduce_motion, |p, _, cx| p.restart(cx))
                    .into_task(),
            );
            p.restart(cx);
        });
        ui.on_unmount(|p, _| {
            p.timer = None;
            p.motion = None;
        });
        ui.stack()
            .fill()
            .key("guide-pointer")
            .pointer_events(false)
            .accessibility_hidden(true)
            .clip()
            .show(|ui| {
                ui.part(Self::draw);
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pointer_uses_the_original_ease_in_out_curve() {
        for (at, expected) in [
            (0, 0.),
            (250, 0.129162),
            (500, 0.5),
            (750, 0.870838),
            (1000, 1.),
        ] {
            assert!((part(ms(at), ms(0), ms(1000)) - expected).abs() < 0.00001);
        }
    }

    #[test]
    fn hidden_and_reduced_motion_cancel_the_timer() {
        let mut ui = rxui::TestUi::new(Pointer::new(Anchors::default()), [640., 480.]);
        assert!(ui.read(|p| p.timer.is_some()));
        ui.update(|p, cx| {
            p.hide(true);
            p.restart(cx);
        });
        assert!(ui.read(|p| p.timer.is_none()));
        ui.update(|p, cx| {
            p.hide(false);
            p.play();
            p.restart(cx);
        });
        assert!(ui.read(|p| p.timer.is_some()));
        ui.set_system(rxui::SystemState {
            reduce_motion: true,
            ..Default::default()
        });
        ui.advance(ms(1000));
        assert!(ui.read(|p| p.timer.is_none()));
        assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
    }

    #[test]
    fn a_showing_follows_controls_that_move() {
        let at = |x, y| [x, y, 100., 20.];
        let chart = at(400., 200.);
        let pressed = Pose::at(ms(1300), at(0., 0.), Some(chart));
        assert_eq!(pressed.at, center(at(0., 0.)));
        assert!(pressed.down && !pressed.carrying);
        // The window changed its size between two frames.
        let moved = Pose::at(ms(1300), at(50., 90.), Some(chart));
        assert_eq!(moved.at, center(at(50., 90.)));
        let dropped = Pose::at(ms(2900), at(0., 0.), Some(chart));
        assert_eq!(dropped.at, center(chart));
        assert!(dropped.down && dropped.carrying && dropped.dropping);
        assert!(!Pose::at(ms(3100), at(0., 0.), Some(chart)).down);
        assert_eq!(Pose::at(DRAG, at(0., 0.), Some(chart)).opacity, 0.);
        let click = Pose::at(ms(1400), chart, None);
        assert!(click.down && !click.carrying && !click.dropping);
        assert_eq!(click.at, center(chart));
    }
}
