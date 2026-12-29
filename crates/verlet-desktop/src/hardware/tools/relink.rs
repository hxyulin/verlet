//! Opens a lost link again a bounded number of times. This only follows a link
//! that broke on its own, and only where the build ID can prove that the same
//! firmware still runs. Every other loss waits for the Reconnect button.
use super::Desk;
use super::reconnect::{Fresh, Reconnect};
use crate::{Session, SessionId, Tab};
use std::collections::HashMap;
use verlet_core::probe::{AttachMode, FirmwareStatus, Health};
use web_time::{Duration, Instant};

const DELAYS: [Duration; 5] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(15),
];
/// A link that breaks again sooner than this continues the same count.
const STEADY: Duration = Duration::from_secs(30);
/// How long to wait for a dialog or the recorder. This uses up no try.
const BUSY: Duration = Duration::from_secs(1);

enum Phase {
    /// Dropping the timer cancels it.
    Waiting {
        _timer: Option<rxui::Task>,
    },
    Opening,
    Resumed(Instant),
    /// Only the user opens this session again.
    Ended,
}

struct Link {
    /// Tries started since the link was last steady.
    tries: usize,
    phase: Phase,
}

#[derive(Default)]
pub(crate) struct Relink(HashMap<SessionId, Link>);

impl Relink {
    /// Whether a newly lost session gets a timer.
    fn lose(&mut self, sid: SessionId, safe: bool, now: Instant) -> bool {
        let tries = match self.0.get(&sid) {
            None => 0,
            Some(link) => match link.phase {
                Phase::Resumed(at) if now.duration_since(at) < STEADY => link.tries,
                Phase::Resumed(_) => 0,
                _ => return false,
            },
        };
        let start = safe && tries < DELAYS.len();
        let phase = if start {
            Phase::Waiting { _timer: None }
        } else {
            Phase::Ended
        };
        self.0.insert(sid, Link { tries, phase });
        start
    }

    /// The number of the next or running try, and the limit.
    pub(crate) fn progress(&self, sid: SessionId) -> Option<(usize, usize)> {
        let link = self.0.get(&sid)?;
        let number = match link.phase {
            Phase::Waiting { .. } => link.tries + 1,
            Phase::Opening => link.tries,
            Phase::Resumed(_) | Phase::Ended => return None,
        };
        Some((number, DELAYS.len()))
    }

    /// Whether Verlet opened this session after a lost link.
    pub(crate) fn resumed(&self, sid: SessionId) -> bool {
        matches!(self.0.get(&sid), Some(l) if matches!(l.phase, Phase::Resumed(_)))
    }

    /// Leaves the session to the user.
    pub(crate) fn end(&mut self, sid: SessionId) {
        let phase = Phase::Ended;
        self.0.insert(sid, Link { tries: 0, phase });
    }
}

fn same_build(status: &FirmwareStatus) -> bool {
    status.last_confirmed.is_some()
        && !matches!(status.health, Health::Restarted | Health::WrongFirmware)
}

/// Another client reopens its own session. A service that stopped would have
/// to start again, which waits for the user.
fn ours(session: &Session) -> bool {
    !session.closed() && session.remote().is_none_or(crate::session::Remote::owner)
}

/// Data that a new session would replace and that the user chose to keep.
fn holds_data(tab: &Tab) -> bool {
    tab.work.frozen
        || tab.work.trigger.capture.is_some()
        || tab.tasks.is_some()
        || tab.work.compare.pinned().is_some()
}

impl Desk {
    fn recoverable(&self, sid: SessionId) -> bool {
        let mut tabs = self.tabs.iter().filter(|t| t.work.id == sid).peekable();
        let Some(board) = tabs.peek().and_then(|t| t.work.board.as_ref()) else {
            return false;
        };
        // Without a serial number a similar probe could answer. Debug can halt
        // the core.
        board.mode == AttachMode::MemAp
            && board.selector.serial_number().is_some()
            && tabs.all(|t| {
                !t.connected
                    && !t.stopped
                    && t.reopens_directly()
                    && !holds_data(t)
                    && ours(&t.work.session)
                    && t.work
                        .session
                        .firmware_status()
                        .is_some_and(|s| same_build(&s))
            })
            && !self.tabs.iter().any(|t| {
                t.connected
                    && t.work
                        .board
                        .as_ref()
                        .is_some_and(|b| b.selector == board.selector)
            })
    }

    /// Starts a timer for each session whose link broke since the last call.
    pub(crate) fn follow_links(&mut self, cx: &mut rxui::Cx<'_, Self>) {
        // A reset or a flash ends the session on purpose and reconnects itself.
        if self.board_operation_running() {
            return;
        }
        let tabs = &self.tabs;
        self.relink
            .0
            .retain(|sid, _| tabs.iter().any(|t| t.work.id == *sid));
        let lost: Vec<_> = self
            .tabs
            .iter()
            .filter(|t| !t.connected && !t.stopped)
            .map(|t| t.work.id)
            .collect();
        for sid in lost {
            let safe = self.recoverable(sid);
            if self.relink.lose(sid, safe, Instant::now()) {
                self.schedule_link(sid, cx);
            }
        }
    }

    fn schedule_link(&mut self, sid: SessionId, cx: &mut rxui::Cx<'_, Self>) {
        let tries = self.relink.0.get(&sid).map_or(0, |l| l.tries);
        if let Some(delay) = DELAYS.get(tries) {
            self.wait_link(sid, *delay, cx);
        }
    }

    fn wait_link(&mut self, sid: SessionId, delay: Duration, cx: &mut rxui::Cx<'_, Self>) {
        let timer = cx.after(delay, move |app, cx| {
            cx.notify();
            app.try_link(sid, cx)
        });
        if let Some(link) = self.relink.0.get_mut(&sid) {
            link.phase = Phase::Waiting {
                _timer: Some(timer),
            };
        }
    }

    fn try_link(&mut self, sid: SessionId, cx: &mut rxui::Cx<'_, Self>) {
        if !matches!(self.relink.0.get(&sid), Some(l) if matches!(l.phase, Phase::Waiting { .. })) {
            return;
        }
        let recording = self.media.job.as_ref().is_some_and(|j| j.session == sid);
        if recording || self.control_dialog_open() {
            self.wait_link(sid, BUSY, cx);
            return;
        }
        let plan = self
            .recoverable(sid)
            .then(|| self.tabs.iter().find(|t| t.work.id == sid))
            .flatten()
            .and_then(Reconnect::for_tab);
        let (Some(plan), Some(link)) = (plan, self.relink.0.get_mut(&sid)) else {
            self.relink.end(sid);
            return;
        };
        link.tries += 1;
        link.phase = Phase::Opening;
        let runtime = self.runtime.clone();
        // The image in memory matched the board. A rebuilt file plays no part.
        self.opening = Some(crate::job::request(
            cx,
            async move { plan.connect(runtime).await?.confirmed() },
            move |app, result, cx| {
                app.opening = None;
                let result = result.map_err(|e| e.to_string()).and_then(|r| r);
                if app.settle_link(sid, result) {
                    app.schedule_link(sid, cx);
                }
            },
        ));
    }

    /// Adopts the result of one try. Returns whether another one follows.
    fn settle_link(&mut self, old: SessionId, result: Result<Fresh, String>) -> bool {
        let Some(link) = self.relink.0.get_mut(&old) else {
            return false;
        };
        if !matches!(link.phase, Phase::Opening) {
            return false;
        }
        let tries = link.tries;
        if !self.tabs.iter().any(|t| t.work.id == old) {
            // The user closed the tab. Dropping the result frees the probe.
            self.relink.0.remove(&old);
            return false;
        }
        // A chart can also be frozen by an inspection client while the
        // worker opens the probe. Never replace that captured history.
        if self.tabs.iter().any(|t| t.work.id == old && holds_data(t)) {
            self.relink.end(old);
            return false;
        }
        let mismatch = verlet_core::Error::ArtifactMismatch.to_string();
        if let Err(e) = &result
            && tries < DELAYS.len()
            && !e.contains(&mismatch)
            && e != Fresh::UNCONFIRMED
        {
            link.phase = Phase::Waiting { _timer: None };
            return true;
        }
        let new = result.as_ref().ok().and_then(Fresh::id);
        self.finish_reconnect(old, result);
        // A tab that could not follow keeps the old session.
        self.relink.end(old);
        if let Some(new) = new.filter(|id| self.tabs.iter().any(|t| t.work.id == *id)) {
            let phase = Phase::Resumed(Instant::now());
            self.relink.0.insert(new, Link { tries, phase });
        }
        false
    }

    /// A frozen chart stays until the user reconnects.
    pub(crate) fn toggle_freeze(&mut self) {
        let tab = self.active();
        tab.work.toggle_freeze();
        let sid = tab.work.id;
        if tab.work.frozen && self.relink.progress(sid).is_some() {
            self.stop_link(sid);
        }
    }

    pub(crate) fn stop_link(&mut self, sid: SessionId) {
        if matches!(self.relink.0.get(&sid), Some(l) if matches!(l.phase, Phase::Opening)) {
            // A result that still arrives is dropped, which frees the probe.
            self.opening = None;
        }
        self.relink.end(sid);
    }
}

#[cfg(test)]
mod tests {
    use super::super::reconnect::tests::{lose, open};
    use super::*;
    use crate::hardware::{
        Action,
        tests::{attached, currents},
    };
    use verlet_core::Identity;

    fn waiting(desk: &mut Desk) -> SessionId {
        let old = lose(desk);
        desk.tabs[0].stopped = false;
        desk.relink.0.clear();
        assert!(desk.relink.lose(old, true, Instant::now()));
        old
    }

    fn start(desk: &mut Desk, sid: SessionId) {
        let link = desk.relink.0.get_mut(&sid).unwrap();
        link.tries += 1;
        link.phase = Phase::Opening;
    }

    #[test]
    fn only_a_confirmed_build_without_a_reboot_counts_as_the_same() {
        let status = |health, confirmed: bool| FirmwareStatus {
            expected: Identity {
                address: 0x2000_0000,
                build_id: [1; 20],
            },
            observed: None,
            health,
            last_confirmed: confirmed.then(Instant::now),
        };
        assert!(same_build(&status(Health::Disconnected, true)));
        assert!(!same_build(&status(Health::Disconnected, false)));
        assert!(!same_build(&status(Health::Restarted, true)));
        assert!(!same_build(&status(Health::WrongFirmware, true)));
    }

    #[test]
    fn a_board_without_a_build_id_waits_for_the_user() {
        let mut desk = attached(currents(), Action::Plot(None), "no-build-id");
        let old = lose(&mut desk);
        desk.tabs[0].stopped = false;
        assert!(!desk.recoverable(old));
        desk.relink.0.clear();
        assert!(!desk.relink.lose(old, false, Instant::now()));
        assert!(desk.relink.progress(old).is_none());
    }

    #[test]
    fn a_requested_end_never_starts_a_timer() {
        let mut desk = attached(currents(), Action::Plot(None), "requested");
        let old = desk.tabs[0].work.id;
        // A reset, a flash and Disconnect all retire the tabs.
        desk.retire_tabs(old, Ok(()));
        assert!(!desk.relink.lose(old, true, Instant::now()));
    }

    #[test]
    fn tries_are_bounded_and_the_last_error_stays() {
        let mut desk = attached(currents(), Action::Plot(None), "bounded");
        let old = waiting(&mut desk);
        for n in 1..=DELAYS.len() {
            assert_eq!(desk.relink.progress(old), Some((n, DELAYS.len())));
            start(&mut desk, old);
            let more = desk.settle_link(old, Err("probe not found".into()));
            assert_eq!(more, n < DELAYS.len());
            assert_eq!(desk.tabs[0].error.is_some(), !more);
        }
        assert!(desk.relink.progress(old).is_none());
        assert!(!desk.relink.lose(old, true, Instant::now()));
        assert!(Reconnect::for_tab(&desk.tabs[0]).is_some());
    }

    #[test]
    fn another_build_ends_the_tries_at_once() {
        for error in [
            verlet_core::Error::ArtifactMismatch.to_string(),
            Fresh::UNCONFIRMED.to_owned(),
        ] {
            let mut desk = attached(currents(), Action::Plot(None), "mismatch");
            let old = waiting(&mut desk);
            start(&mut desk, old);
            assert!(!desk.settle_link(old, Err(error.clone())));
            assert!(desk.tabs[0].error.as_ref().unwrap().contains(&error));
        }
    }

    #[test]
    fn a_link_that_keeps_breaking_uses_up_the_same_tries() {
        let mut desk = attached(currents(), Action::Plot(None), "flapping");
        let mut sid = waiting(&mut desk);
        start(&mut desk, sid);
        let plan = Reconnect::for_tab(&desk.tabs[0]).unwrap();
        let fresh = open(&desk, &plan);
        assert!(!desk.settle_link(sid, Ok(fresh)));
        assert!(desk.tabs[0].connected && desk.tabs[0].error.is_none());
        assert_eq!(desk.tabs[0].work.rows.len(), 2);
        sid = desk.tabs[0].work.id;
        assert!(desk.relink.resumed(sid));

        let soon = Instant::now();
        assert!(desk.relink.lose(sid, true, soon));
        assert_eq!(desk.relink.progress(sid), Some((2, DELAYS.len())));
        desk.relink.0.get_mut(&sid).unwrap().phase = Phase::Resumed(soon);
        assert!(desk.relink.lose(sid, true, soon + STEADY));
        assert_eq!(desk.relink.progress(sid), Some((1, DELAYS.len())));
        desk.relink.0.insert(
            sid,
            Link {
                tries: DELAYS.len(),
                phase: Phase::Resumed(soon),
            },
        );
        assert!(!desk.relink.lose(sid, true, soon));
    }

    #[test]
    fn a_freeze_during_attachment_keeps_the_old_history() {
        let mut desk = attached(currents(), Action::Plot(None), "frozen");
        let old = waiting(&mut desk);
        start(&mut desk, old);
        let plan = Reconnect::for_tab(&desk.tabs[0]).unwrap();
        let fresh = open(&desk, &plan);
        desk.tabs[0].work.freeze();
        assert!(!desk.settle_link(old, Ok(fresh)));
        assert_eq!(desk.tabs[0].work.id, old);
        assert!(desk.tabs[0].work.frozen);
        assert!(desk.relink.progress(old).is_none());
    }

    #[test]
    fn stop_and_a_closed_tab_discard_a_late_result() {
        let mut desk = attached(currents(), Action::Plot(None), "late");
        let old = waiting(&mut desk);
        desk.toggle_freeze();
        assert!(desk.tabs[0].work.frozen && holds_data(&desk.tabs[0]));
        assert!(desk.relink.progress(old).is_none());
        assert!(!desk.relink.lose(old, true, Instant::now()));

        desk.relink.0.clear();
        assert!(desk.relink.lose(old, true, Instant::now()));
        start(&mut desk, old);
        let plan = Reconnect::for_tab(&desk.tabs[0]).unwrap();
        let fresh = open(&desk, &plan);
        let Some(SessionId::Local(id)) = fresh.id() else {
            panic!("local probe")
        };
        desk.tabs.clear();
        assert!(!desk.settle_link(old, Ok(fresh)));
        assert!(desk.runtime.client().open(id).is_err());
        assert_eq!(desk.error, None);
    }

    #[test]
    #[ignore = "requires a GPU adapter and system fonts"]
    fn native_a_lost_link_shows_its_tries_and_a_stop_button() {
        for size in [[960, 660], [1440, 900]] {
            let mut desk = attached(currents(), Action::Plot(None), "relink");
            waiting(&mut desk);
            let graphics = pollster::block_on(rxui::drawing::GraphicsContext::headless()).unwrap();
            let mut ui = rxui::TestUi::new(&graphics, size, desk).unwrap();
            ui.painter_mut().fonts_mut().load_system_fonts();
            ui.parts().1.set_theme(crate::view::themes().dark).unwrap();
            ui.render().unwrap();
            crate::tests::frame(&mut ui, "relink-waiting", size);
            assert!(ui.element("reconnect").unwrap().is_none());
            let text = ui.element("reconnect-progress").unwrap().unwrap().bounds;
            let stop = ui.element("stop-reconnect").unwrap().unwrap().bounds;
            assert!(text.x + text.width <= stop.x && stop.x + stop.width <= size[0] as f32);
            assert!(ui.click("stop-reconnect").unwrap());
            ui.render().unwrap();
            assert!(ui.element("reconnect-progress").unwrap().is_none());
            let button = ui.semantics("reconnect").unwrap().unwrap();
            assert_eq!((button.label, button.disabled), (Some("Reconnect"), false));
        }
    }

    #[test]
    fn a_session_of_the_service_reopens_only_for_the_window_that_attached_it() {
        use verlet_client::{Access, Attach, wait};
        crate::tests::service::with_service(|cli, desktop| {
            let id = cli.attach(Attach::Tuning, Access::User, true).unwrap().id;
            let joined = wait(crate::session::Remote::open(cli, id, false)).unwrap();
            assert!(!ours(&joined));
            let session = wait(crate::session::Remote::open(desktop, id, true)).unwrap();
            assert!(ours(&session));
            // Also what this window sees when the service stops.
            drop(session.remote().unwrap().leave());
            assert!(!ours(&session));
        });
    }
}
