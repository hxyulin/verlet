//! The second pointer, which acts out a task. It only paints. Each frame
//! follows from the elapsed time and where the controls are now, and nothing
//! here sends input.
use super::super::{C, style};
use crate::onboarding::{Anchors, Task};
use rxui::{
    AnchorHandle, Bounds, CustomElement, Easing, Element, ElementInfo, IntoElement, PointerEvents,
    UiError, View, ViewContext, custom,
    drawing::{LineDraw, PaintSession},
    icon, label, row,
    taffy::prelude::{AlignItems, JustifyContent, length},
};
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

/// One moment of a demonstration.
struct Pose {
    at: [f32; 2],
    down: bool,
    carrying: bool,
    dropping: bool,
    opacity: f32,
}

fn part(time: Duration, from: Duration, to: Duration) -> f32 {
    let time = time.saturating_sub(from).as_secs_f32();
    Easing::EaseInOut.apply((time / (to - from).as_secs_f32()).clamp(0., 1.))
}

fn mix(a: [f32; 2], b: [f32; 2], part: f32) -> [f32; 2] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * part)
}

fn center(b: Bounds) -> [f32; 2] {
    [b.x + b.width / 2., b.y + b.height * 0.55]
}

impl Pose {
    /// Travels to the control and presses it. With a `drop`, it carries the
    /// name there before it lets go.
    fn at(time: Duration, control: Bounds, drop: Option<Bounds>) -> Self {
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

impl Pointer {
    pub fn new(anchors: Anchors) -> Self {
        let mut pointer = Self {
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

    /// The time into the current showing.
    fn playing(&self, cx: &ViewContext<'_, Self>) -> Option<Duration> {
        let now = cx.frame_time();
        let began = self.began.get().unwrap_or(now);
        self.began.set(Some(began));
        let since = now.saturating_sub(began);
        for (i, start) in self.plays.iter().enumerate() {
            let Some(start) = *start else { continue };
            if since < start {
                cx.request_wakeup_at(began + start);
                return None;
            }
            if since < start + self.length() {
                self.replayed.set(self.replayed.get() || i == 1);
                cx.request_animation_frame();
                return Some(since - start);
            }
        }
        None
    }

    /// How far the last nudge has spread.
    fn spread(&self, cx: &ViewContext<'_, Self>) -> Option<f32> {
        if !self.nudged {
            return None;
        }
        let now = cx.frame_time();
        let began = self.nudge_began.get().unwrap_or(now);
        self.nudge_began.set(Some(began));
        let since = now.saturating_sub(began);
        (since < NUDGE).then(|| {
            cx.request_animation_frame();
            since.as_secs_f32() / NUDGE.as_secs_f32()
        })
    }
}

fn place(element: Element, x: f32, y: f32) -> Element {
    element.absolute().layout(|s| {
        s.inset.left = length(x);
        s.inset.top = length(y);
    })
}

fn around(element: Element, b: Bounds, out: f32) -> Element {
    place(element, b.x - out, b.y - out).size(b.width + 2. * out, b.height + 2. * out)
}

fn dashed() -> Element {
    custom(Dashes).color(C::Focus)
}

fn badge(number: &str, at: [f32; 2]) -> Element {
    place(row(), at[0] - 11., at[1] - 11.)
        .size(22., 22.)
        .radius(11.)
        .background(C::Focus)
        .align_items(AlignItems::CENTER)
        .justify_content(JustifyContent::CENTER)
        .child(
            label(number)
                .font_size(12.)
                .font_weight(rxui::FontWeight::BOLD)
                .color(C::Background),
        )
}

impl View for Pointer {
    fn view(&self, cx: &mut ViewContext<'_, Self>) -> impl IntoElement {
        let mut layer = row()
            .absolute()
            .inset(0.)
            .key("guide-pointer")
            .pointer_events(PointerEvents::None)
            .accessibility_hidden(true)
            .clip();
        let visible = |a: &AnchorHandle| a.bounds(cx).map(|b| b.visible);
        let (control, drop) = match self.task {
            Task::Compare => (visible(&self.anchors.command), visible(&self.anchors.chart)),
            Task::Wait => (None, None),
            Task::Freeze | Task::Read => (visible(&self.anchors.freeze), None),
        };
        let missing = self.task == Task::Compare && drop.is_none();
        let Some(control) = control.filter(|_| !self.hidden && !missing) else {
            return layer;
        };
        let still = cx.reduce_motion();
        let spread = self.spread(cx);
        let width = if still && spread.is_some() { 4. } else { 2. };
        layer = layer.child(
            around(row(), control, 2.)
                .key("guide-ring")
                .radius(7.)
                .border(width, C::Focus),
        );
        if still {
            return match drop {
                Some(drop) => layer
                    .child(around(dashed(), drop, 3.).key("guide-drop"))
                    .child(badge("1", [control.x + control.width, control.y + 2.]).key("guide-one"))
                    .child(badge("2", center(drop)).key("guide-two")),
                None => layer,
            };
        }
        if let Some(part) = spread {
            layer = layer.child(
                around(row(), control, 2. + 14. * part)
                    .radius(7. + 14. * part)
                    .border(3., C::Focus)
                    .opacity(0.5 * (1. - part))
                    .no_transition(),
            );
        }
        let Some(time) = self.playing(cx) else {
            return layer;
        };
        let pose = Pose::at(time, control, drop);
        if let Some(drop) = drop.filter(|_| pose.dropping) {
            layer = layer.child(around(dashed(), drop, 3.).key("guide-drop"));
        }
        let halo = if pose.down { 34. } else { 16. };
        let arrow = |x, y| place(icon(style::POINTER.clone()), x, y).size(25., 29.);
        let mut hand = place(row(), pose.at[0], pose.at[1])
            .key("guide-hand")
            .size(0., 0.)
            .opacity(pose.opacity)
            .no_transition()
            .child(
                place(row(), -halo / 2., -halo / 2.)
                    .size(halo, halo)
                    .radius(halo / 2.)
                    .background(C::Focus)
                    .opacity(0.28)
                    .no_transition(),
            );
        // An edge keeps the arrow apart from a trace in a similar color.
        for [x, y] in [[-1., 0.], [1., 0.], [0., -1.], [0., 1.]] {
            hand = hand.child(arrow(x - 3., y - 2.).color(C::Background));
        }
        hand = hand.child(arrow(-3., -2.).color(C::Focus));
        if pose.carrying {
            hand = hand.child(
                place(row(), 20., 14.)
                    .key("guide-copy")
                    .size(82., 28.)
                    .radius(6.)
                    .background(C::Raised)
                    .align_items(AlignItems::CENTER)
                    .justify_content(JustifyContent::CENTER)
                    .child(label("command").font_size(12.).color(C::Text))
                    .child(dashed().absolute().inset(0.)),
            );
        }
        layer.child(hand)
    }
}

/// A dashed frame in the color of the text.
#[derive(PartialEq)]
struct Dashes;

impl CustomElement for Dashes {
    type State = ();

    fn paint(
        &self,
        _: &(),
        element: &ElementInfo<'_>,
        paint: &mut PaintSession<'_, '_>,
    ) -> Result<(), UiError> {
        const DASH: f32 = 6.;
        const GAP: f32 = 4.;
        let b = element.bounds;
        let (left, top) = (b.x + 1., b.y + 1.);
        let (right, bottom) = (b.x + b.width - 1., b.y + b.height - 1.);
        for (from, to) in [
            ([left, top], [right, top]),
            ([left, bottom], [right, bottom]),
            ([left, top], [left, bottom]),
            ([right, top], [right, bottom]),
        ] {
            let across = to[0] > from[0];
            let end = if across { to[0] } else { to[1] };
            let mut at = if across { from[0] } else { from[1] };
            while at < end {
                let next = (at + DASH).min(end);
                let (a, z) = if across {
                    ([at, from[1]], [next, from[1]])
                } else {
                    ([from[0], at], [from[0], next])
                };
                paint.draw_line(LineDraw::new(a, z, element.color).width(2.))?;
                at = next + GAP;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_showing_follows_controls_that_move() {
        let at = |x, y| Bounds {
            x,
            y,
            width: 100.,
            height: 20.,
        };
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
