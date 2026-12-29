//! Welcome and the guided motor demo. They cover the desk for a while and
//! leave it as it was. Only `Preferences::guided` is ever saved.
use crate::{
    Desk,
    model::{Index, Workspace},
};
use rxui::{Cx, ElementRef};
use std::sync::Arc;
use web_time::{Duration, Instant};

#[cfg(any(feature = "mock", test))]
mod guide;
#[cfg(any(feature = "mock", test))]
pub(crate) use guide::Guide;
#[cfg(test)]
mod tests;

pub(crate) enum Page {
    Welcome,
    #[cfg(any(feature = "mock", test))]
    Guide(Box<Guide>),
    /// The guide is complete. Its simulation has ended.
    #[cfg(any(feature = "mock", test))]
    Done(Peak),
}

/// What covers the desk now.
pub(crate) struct Intro {
    pub page: Page,
    /// Help or Home opened it, so it returns to the view below.
    pub reopened: bool,
    /// The view below had the focus.
    focused: bool,
    /// The last press or key came from the keyboard.
    pub keyboard: bool,
    /// The Connect button on Welcome and on the completion page.
    pub focus: ElementRef,
    before: Before,
}

/// Real work at the time Welcome opened. It goes on below.
struct Before {
    live: Vec<Arc<()>>,
    recording: bool,
    error: Option<String>,
}

/// The view below Welcome, which takes its focus back.
#[derive(Default)]
pub(crate) struct Below {
    pub handle: ElementRef,
    pub focused: bool,
}

/// A control that a task can leave live.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Control {
    /// The `command` signal, in the Browser or in the + Trace picker.
    Command,
    AddTrace,
    /// Freeze and Live share a button.
    Freeze,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(any(feature = "mock", test)), expect(dead_code))]
pub(crate) enum Task {
    /// Put `command` on the chart of `speed`.
    Compare,
    /// No run is complete yet.
    Wait,
    Freeze,
    /// Read the peak, then return to live data.
    Read,
}

/// The highest speed of a complete run, as the trial analysis measured it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Peak {
    pub time_us: u64,
    pub value: f64,
    pub command: f64,
}

/// Where the pointer of the guide can go.
#[derive(Clone)]
pub(crate) struct Anchors {
    pub command: ElementRef,
    pub chart: ElementRef,
    pub add: ElementRef,
    pub freeze: ElementRef,
}

/// The guide's hold on its own workspace. A real workspace never has one.
pub(crate) struct Lesson {
    pub task: Task,
    pub began: Instant,
    pub peak: Option<Peak>,
    pub speed: Index,
    pub command: Index,
    pub anchors: Anchors,
    pub add: ElementRef,
    pub freeze: ElementRef,
}

/// The second click of a double-click on Freeze must not leave the peak unread.
const DOUBLE_CLICK: Duration = Duration::from_millis(500);

impl Lesson {
    pub fn allows(&self, control: Control) -> bool {
        match self.task {
            Task::Compare => matches!(control, Control::Command | Control::AddTrace),
            Task::Wait => false,
            Task::Freeze | Task::Read => control == Control::Freeze,
        }
    }

    pub fn settling(&self) -> bool {
        self.task == Task::Read && self.began.elapsed() < DOUBLE_CLICK
    }

    pub fn control(&self, signal: Option<Index>) -> Control {
        if signal == Some(self.command) {
            Control::Command
        } else {
            Control::Other
        }
    }
}

impl Workspace {
    pub fn allows(&self, control: Control) -> bool {
        self.lesson
            .as_ref()
            .is_none_or(|lesson| lesson.allows(control))
    }
}

impl Desk {
    fn cover(&self, reopened: bool) -> Intro {
        Intro {
            page: Page::Welcome,
            reopened,
            focused: reopened && self.below.focused,
            keyboard: false,
            focus: ElementRef::new(),
            before: Before {
                live: self
                    .tabs
                    .iter()
                    .filter(|t| t.connected)
                    .map(|t| t.work.charts.document.token.clone())
                    .collect(),
                recording: self.media.job.is_some(),
                error: self.error.clone(),
            },
        }
    }

    /// Welcomes a new user after an ordinary launch. A file, a session or a
    /// layout that is still resuming goes first.
    pub(crate) fn greet(&mut self) {
        if !self.prefs.guided && self.opening.is_none() && self.on_home() {
            self.intro = Some(self.cover(false));
        }
    }

    /// Opens Welcome again. The preference, the resume choice and the view
    /// below stay as they are.
    pub(crate) fn open_welcome(&mut self, cx: &mut Cx<'_, Self>) {
        if self.intro.is_none() {
            let intro = self.cover(true);
            cx.borrow_focus(&intro.focus);
            self.menu = None;
            self.intro = Some(intro);
            cx.notify();
        }
    }

    /// Returns to the view below, which is Home after a first launch.
    pub(crate) fn close_intro(&mut self, cx: &mut Cx<'_, Self>) {
        if let Some(intro) = self.intro.take() {
            self.prefs.skip();
            cx.notify();
            if intro.focused {
                cx.return_focus();
            }
        }
    }

    /// Escape leaves, unless something in front of the page takes it first.
    pub(crate) fn escape_intro(&mut self, cx: &mut Cx<'_, Self>) -> bool {
        let taken = match &self.intro {
            None => true,
            #[cfg(any(feature = "mock", test))]
            Some(Intro {
                page: Page::Guide(guide),
                ..
            }) => guide.busy,
            Some(_) => self.control_dialog_open() || self.menu.is_some(),
        };
        if !taken {
            self.close_intro(cx);
        }
        !taken
    }

    /// Notes an input to the page. The demonstration gives way to it.
    pub(crate) fn intro_input(&mut self, keyboard: bool, _cx: &mut Cx<'_, Self>) {
        let Some(intro) = &mut self.intro else {
            return;
        };
        intro.keyboard = keyboard;
        #[cfg(any(feature = "mock", test))]
        if let Page::Guide(guide) = &intro.page {
            guide.pointer.update(|pointer, cx| {
                pointer.cancel();
                pointer.restart(cx);
            });
        }
    }

    pub(crate) fn guiding(&self) -> bool {
        match &self.intro {
            #[cfg(any(feature = "mock", test))]
            Some(intro) => matches!(intro.page, Page::Guide(_)),
            _ => false,
        }
    }

    /// An error since the page opened.
    pub(crate) fn intro_error(&self) -> Option<&str> {
        let before = &self.intro.as_ref()?.before;
        self.error
            .as_deref()
            .filter(|e| before.error.as_deref() != Some(e))
    }

    /// What went wrong with real work while the page covered it.
    pub(crate) fn interruption(&self) -> Option<String> {
        let before = &self.intro.as_ref()?.before;
        if let Some(error) = self.intro_error() {
            return Some(error.into());
        }
        if before.recording && self.media.job.is_none() {
            return Some(match &self.media.saved {
                Some(saved) => format!("The recording ended. {saved}"),
                None => "The recording ended.".into(),
            });
        }
        let lost: Vec<_> = self
            .tabs
            .iter()
            .filter(|t| !t.connected)
            .filter(|t| {
                let token = &t.work.charts.document.token;
                before.live.iter().any(|b| Arc::ptr_eq(b, token))
            })
            .map(|t| {
                let target = t.work.session.target().id.as_str();
                t.work.charts.document.name().unwrap_or(target)
            })
            .collect();
        (!lost.is_empty()).then(|| format!("{} lost its connection.", lost.join(", ")))
    }
}

impl Default for Anchors {
    fn default() -> Self {
        Self {
            command: ElementRef::measured(),
            chart: ElementRef::measured(),
            add: ElementRef::measured(),
            freeze: ElementRef::measured(),
        }
    }
}
