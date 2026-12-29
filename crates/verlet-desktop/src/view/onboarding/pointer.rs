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

// RXUI03-STUB E pointer
impl rxui::View for Pointer {
    fn build(&self, _: &mut rxui::Ui<'_, Self>) {}
}
