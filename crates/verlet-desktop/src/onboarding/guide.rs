//! The guided motor demo. It runs in a private desk with a runtime of its own,
//! so nothing it does can reach a real session, a file or an agent.
use super::{Anchors, Lesson, Page, Peak, Task};
use crate::{
    Desk, Tab, Workspace,
    charts::{Charts, Edit, SignalId},
    docking::Panel,
    model::Row,
    reader::Pump,
    view::Pointer,
};
use rxui::{Cx, ElementRef, Entity};
use std::sync::Arc;
use verlet_core::Runtime;
use web_time::{Duration, Instant};

/// A run takes 1.5 s, and the first whole one ends within 3 s.
const PATIENCE: Duration = Duration::from_secs(6);

pub(crate) struct Guide {
    /// Nothing else holds this desk. It has no preferences file, no autosave
    /// and no inspection server.
    pub desk: Entity<Desk>,
    pub pointer: Entity<Pointer>,
    pub task: Task,
    samples_at_entry: u64,
    pub peak: Option<Peak>,
    /// The text of the task.
    pub text: ElementRef,
    /// A drag or the picker is in front of the task.
    pub busy: bool,
    /// Samples so far, and when the count last grew.
    pub heard: (u64, Instant),
    running: bool,
    pub anchors: Anchors,
    pub(crate) add: ElementRef,
    freeze: ElementRef,
    misses: u8,
    runtime: Arc<Runtime>,
    _changes: rxui::Task,
}

impl Drop for Guide {
    fn drop(&mut self) {
        // The only failure is a worker of the simulation that panicked.
        let _ = self.runtime.shutdown();
    }
}

/// What the private workspace shows.
struct Seen {
    samples: u64,
    running: bool,
    together: bool,
    frozen: bool,
    peak: Option<Peak>,
    dragging: bool,
    picking: bool,
}

impl Seen {
    fn new(desk: &Desk) -> Self {
        let tab = &desk.tabs[desk.current];
        let work = &tab.work;
        let lesson = work.lesson.as_ref().expect("a guided workspace");
        let [speed, command] = [lesson.speed, lesson.command].map(SignalId::Raw);
        let charts = work.charts.list();
        let together = charts.iter().any(|c| c.shows(speed) && c.shows(command));
        // Trial extraction scans every history. Only look for a complete run
        // while waiting for one, then measure again at the instant of Freeze.
        let peak = match lesson.task {
            Task::Compare | Task::Wait if together => Self::peak(work),
            Task::Freeze if work.frozen => Self::peak(work),
            _ => None,
        };
        Self {
            samples: work.row(lesson.speed).map_or(0, |r| r.live.total),
            running: tab.connected && work.rows.iter().all(Row::running),
            together,
            frozen: work.frozen,
            peak,
            dragging: work.charts.trace_drag.active(),
            picking: work.charts.menu.is_some(),
        }
    }

    /// The peak of the newest complete run in the visible history.
    fn peak(work: &Workspace) -> Option<Peak> {
        let trial = work.compare.found(work)?.latest.clone()?;
        let peak = trial.metrics(trial.duration_us()).peak?;
        Some(Peak {
            time_us: trial.start_us + peak.offset_us,
            value: peak.value,
            command: trial.command,
        })
    }
}

impl Guide {
    fn new(
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
        cx: &mut Cx<'_, Desk>,
    ) -> Result<Self, String> {
        let runtime = Arc::new(Runtime::new());
        let session = crate::open_tuning(&runtime)?;
        let pump = Pump::new(move || {
            if let Some(wake) = &wake {
                wake();
            }
            true
        })
        .map_err(|e| e.to_string())?;
        // This watches both signals and the evidence of each run.
        let mut work = Workspace::new(session, &pump)?;
        let watched = |path| {
            work.signals_at(path)
                .first()
                .and_then(|at| work.signal_slot(at))
                .and_then(|index| work.row(index))
                .ok_or_else(|| format!("The simulated motor is missing {path}."))
        };
        let speed_row = watched("motor.state.speed")?;
        let speed = speed_row.node;
        let command = watched("motor.state.command")?.node;
        work.charts = Charts::new([work.source(speed_row)]);
        let chart = work.charts.list()[0].id;
        work.charts
            .edit(Edit::Rename(chart, None, "Motor speed".into()))?;
        let lesson = Lesson {
            task: Task::Compare,
            began: Instant::now(),
            peak: None,
            speed,
            command,
            anchors: Anchors::default(),
            add: ElementRef::new(),
            freeze: ElementRef::new(),
        };
        let anchors = lesson.anchors.clone();
        let (add, freeze) = (lesson.add.clone(), lesson.freeze.clone());
        work.lesson = Some(Box::new(lesson));
        let mut tab = Tab::from_workspace(work);
        let dock = &mut tab.work.charts.document.dock;
        dock.set_tuning(false);
        dock.toggle(Panel::Watches);
        let mut desk = Desk::new(runtime.clone(), pump, None)?;
        desk.tabs.push(tab);
        let desk = Entity::new(desk);
        // Drag cancellation and opening or dismissing the picker do not edit a
        // chart. Follow those transitions as well as completed guide actions.
        let progress = rxui::derive({
            let desk = desk.clone();
            move || {
                desk.read(|d| {
                    let work = &d.tabs[0].work;
                    (
                        d.guide_progress.get(),
                        work.charts.trace_drag.active(),
                        work.charts.menu.is_some(),
                        work.charts.list()[0].traces.len(),
                        work.frozen,
                    )
                })
            }
        });
        let changes = cx
            .on_change(&progress, |app, _, cx| {
                if app.tend_guide(cx) {
                    cx.notify();
                }
            })
            .into_task();
        Ok(Self {
            pointer: Entity::new(Pointer::new(anchors.clone())),
            desk,
            task: Task::Compare,
            samples_at_entry: 0,
            peak: None,
            text: ElementRef::new(),
            busy: false,
            heard: (0, Instant::now()),
            running: true,
            anchors,
            add,
            freeze,
            misses: 0,
            runtime,
            _changes: changes,
        })
    }

    /// The simulation stopped, or it gives nothing to read.
    pub fn stalled(&self) -> bool {
        !self.running
            || self.heard.1.elapsed() > PATIENCE
            // The mock advances one deadline at a time. A busy host can take
            // longer than six wall seconds to produce six seconds of data.
            || self.task == Task::Wait && self.heard.0.saturating_sub(self.samples_at_entry)
                >= PATIENCE.as_secs() * u64::from(crate::model::DEMO_RATE_HZ)
            || self.task == Task::Read && self.peak.is_none()
    }

    fn target(&self, keyboard: bool) -> &ElementRef {
        match self.task {
            Task::Compare if keyboard => &self.add,
            Task::Freeze | Task::Read if keyboard => &self.freeze,
            _ => &self.text,
        }
    }

    fn enter(&mut self, task: Task, peak: Option<Peak>, _cx: &mut Cx<'_, Desk>) {
        self.task = task;
        self.samples_at_entry = self.heard.0;
        self.peak = peak;
        self.misses = 0;
        let began = Instant::now();
        self.desk.update(|desk, cx| {
            if let Some(lesson) = &mut desk.active().work.lesson {
                (lesson.task, lesson.began, lesson.peak) = (task, began, peak);
                cx.notify();
            }
        });
        self.pointer.update(|pointer, cx| {
            pointer.enter(task);
            pointer.restart(cx);
        });
    }
}

impl Desk {
    fn guide_mut(&mut self) -> Option<&mut Guide> {
        match &mut self.intro.as_mut()?.page {
            Page::Guide(guide) => Some(guide),
            _ => None,
        }
    }

    /// Starts the guide, or starts it again with a new simulation.
    pub(crate) fn start_guide(&mut self, cx: &mut Cx<'_, Self>) {
        if self.opening.is_some() || self.intro.is_none() {
            return;
        }
        let guide = match Guide::new(self.inspect_wake.clone(), cx) {
            Ok(guide) => guide,
            Err(e) => {
                self.error = Some(e);
                return;
            }
        };
        let intro = self.intro.as_mut().expect("checked above");
        if !intro.keyboard {
            cx.focus(&guide.text);
        }
        intro.page = Page::Guide(Box::new(guide));
        cx.notify();
    }

    /// Takes new samples of the simulation. Real tabs refresh on their own.
    pub(crate) fn refresh_guide(&mut self, cx: &mut Cx<'_, Self>) {
        let Some(desk) = self.guide_mut().map(|g| g.desk.clone()) else {
            return;
        };
        desk.update(|desk, _| {
            if desk.pump.pending() {
                desk.refresh();
                desk.readings.update(|n| *n += 1);
            }
        });
        if self.tend_guide(cx) {
            cx.notify();
        }
    }

    /// Moves on once the workspace shows what the task asked for, however the
    /// user got there. Returns whether the page changed.
    pub(crate) fn tend_guide(&mut self, cx: &mut Cx<'_, Self>) -> bool {
        let Some(guide) = self.guide_mut() else {
            return false;
        };
        let seen = guide.desk.read(Seen::new);
        let stalled = guide.stalled();
        if seen.samples != guide.heard.0 {
            guide.heard = (seen.samples, Instant::now());
        }
        guide.running = seen.running;
        let next = match guide.task {
            Task::Compare if seen.together && seen.peak.is_none() => Task::Wait,
            Task::Compare if seen.together => Task::Freeze,
            Task::Wait if seen.peak.is_some() => Task::Freeze,
            Task::Freeze if seen.frozen => Task::Read,
            Task::Read if !seen.frozen => {
                if let Some(peak) = guide.peak {
                    self.finish_guide(peak, cx);
                }
                return true;
            }
            task => task,
        };
        let entered = next != guide.task;
        if entered {
            guide.enter(next, seen.peak.filter(|_| next == Task::Read), cx);
        }
        let busy = seen.dragging || seen.picking;
        let hide = busy || guide.stalled();
        if guide.pointer.read(|p| p.hidden) != hide {
            guide.pointer.update(|pointer, cx| {
                pointer.hide(hide);
                pointer.restart(cx);
            });
        }
        let changed = entered || busy != guide.busy || stalled != guide.stalled();
        guide.busy = busy;
        if entered {
            let intro = self.intro.as_ref().expect("a guide is open");
            if let Page::Guide(guide) = &intro.page {
                cx.focus(guide.target(intro.keyboard));
            }
        }
        changed
    }

    fn finish_guide(&mut self, peak: Peak, cx: &mut Cx<'_, Self>) {
        self.prefs.skip();
        if let Some(intro) = &mut self.intro {
            intro.page = Page::Done(peak);
            cx.focus(&intro.focus);
        }
    }

    /// A press that no live control took points at the task again.
    pub(crate) fn miss_guide(&mut self, position: [f32; 2], _cx: &mut Cx<'_, Self>) {
        let Some(guide) = self.guide_mut() else {
            return;
        };
        let live = match guide.task {
            _ if guide.busy => return,
            Task::Compare => vec![&guide.anchors.command, &guide.anchors.add],
            Task::Wait => return,
            Task::Freeze | Task::Read => vec![&guide.anchors.freeze],
        };
        if live.iter().any(|a| {
            a.rect().is_some_and(|[x, y, w, h]| {
                (x..x + w).contains(&position[0]) && (y..y + h).contains(&position[1])
            })
        }) {
            return;
        }
        guide.misses += 1;
        let replay = guide.misses == 2;
        if replay {
            guide.misses = 0;
        }
        guide.pointer.update(|pointer, cx| {
            pointer.nudge();
            if replay {
                pointer.play();
            }
            pointer.restart(cx);
        });
    }

    pub(crate) fn show_guide(&mut self, _cx: &mut Cx<'_, Self>) {
        if let Some(guide) = self.guide_mut() {
            guide.pointer.update(|pointer, cx| {
                pointer.play();
                pointer.restart(cx);
            });
        }
    }
}
