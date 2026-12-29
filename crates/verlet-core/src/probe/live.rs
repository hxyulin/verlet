//! Board tools on a session that already holds the probe.
//!
//! A [`LiveBoard`] queues each request on the session's worker, so the lease,
//! the watches and the other clients stay in place. Reads leave the core
//! running. Only a capture with [`Halt::Allow`] stops it, and only for the copy.
//!
//! A new boot invalidates what a session knows about the firmware. On a
//! physical board a reset, a run after [`Action::ResetAndHalt`] and a flash
//! therefore end the session for every client. The call returns once the probe
//! is free, so the caller can attach again at once. A simulated board does the
//! same work in place and keeps its session.

use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};

pub use super::board::BoardChange;
use super::board::{
    Action, AfterFlash, Board, BoardError, BoardId, Confirmed, FlashPlan, FlashProgress,
};
use super::inspection::{self, CoreSnapshot, Halt, Layout, MAX_MEMORY_BYTES, RegisterWidth};
#[cfg(feature = "elf")]
use super::inspection::{DebugImage, ImageMatch};
use super::{MemoryDevice, ProbeSelector, SwdSpeed};
use crate::diagnostic::{Diagnostic, DiagnosticKind, Trace};
use crate::owner::Ending;
use crate::{Error, Session, SourceError};

/// Bytes per worker turn. Due polls run between two turns.
const TURN_BYTES: usize = 1024;

/// What a probe session keeps for its board tools. All its catalog snapshots
/// share one.
#[derive(Debug)]
pub(super) struct ProbeBoard {
    layout: Layout,
    /// The core waits at its reset vector, so the next run starts a new boot.
    booting: AtomicBool,
}

impl ProbeBoard {
    pub(super) fn new(chip: &probe_rs::config::Target) -> Self {
        Self {
            layout: Layout::new(chip),
            booting: AtomicBool::new(false),
        }
    }
}

/// The simulated board of one mock session. Built on first use, because
/// looking up a chip definition is slow.
#[cfg(feature = "mock")]
#[derive(Default)]
pub(crate) struct MockSession(std::sync::OnceLock<Result<Simulation, BoardError>>);

#[cfg(feature = "mock")]
struct Simulation {
    layout: Layout,
    state: std::sync::Mutex<super::board::Simulated>,
}

#[cfg(feature = "mock")]
impl std::fmt::Debug for MockSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MockSession").finish_non_exhaustive()
    }
}

#[cfg(feature = "mock")]
impl MockSession {
    /// Only the chip that the simulation models has board tools.
    pub(crate) fn for_chip(chip: &str) -> Option<Arc<Self>> {
        chip.eq_ignore_ascii_case(super::board::MockBoard::CHIP)
            .then(Arc::default)
    }

    fn simulation(&self) -> Result<&Simulation, BoardError> {
        let built = self.0.get_or_init(|| {
            let chip = super::ProbeMemory::new(super::board::MockBoard::CHIP)
                .map_err(|e| BoardError::Unsupported(e.to_string()))?
                .chip;
            Ok(Simulation {
                layout: Layout::new(&chip),
                state: super::board::Simulated::new(&chip, false).into(),
            })
        });
        built.as_ref().map_err(Clone::clone)
    }
}

#[derive(Debug, Clone)]
enum Route {
    Probe(Arc<ProbeBoard>),
    #[cfg(feature = "mock")]
    Mock(Arc<MockSession>),
}

/// Inspection and control of the board behind one session. Clones share it.
///
/// Every call blocks until the worker has served it. The calls keep working
/// while the core is halted or its firmware identity is unavailable.
#[derive(Debug, Clone)]
pub struct LiveBoard {
    session: Session,
    route: Route,
    simulated: bool,
}

impl Session {
    pub(crate) fn waiting_at_reset(&self) -> bool {
        self.probe
            .as_ref()
            .is_some_and(|p| p.board.booting.load(Ordering::Acquire))
    }

    /// Board tools for an attached probe, or for a mock that stands for an
    /// STM32H723VG. This does no I/O.
    pub fn board(&self) -> Option<LiveBoard> {
        if let Some(probe) = &self.probe {
            return Some(LiveBoard {
                simulated: probe.connection.as_ref()?.simulated,
                route: Route::Probe(Arc::clone(&probe.board)),
                session: self.clone(),
            });
        }
        #[cfg(feature = "mock")]
        if let Some(board) = &self.mock_board {
            return Some(LiveBoard {
                simulated: true,
                route: Route::Mock(Arc::clone(board)),
                session: self.clone(),
            });
        }
        None
    }
}

/// One turn's answer, and whether the session has to end before it is sent.
struct Turn<T> {
    result: T,
    end: bool,
}

fn unread(error: inspection::Error) -> BoardError {
    match error {
        inspection::Error::Target(error) => closed(error),
        other => BoardError::Access(other.to_string()),
    }
}

/// The device is gone, so the session cannot serve anything else.
fn lost(error: &inspection::Error) -> bool {
    match error {
        inspection::Error::Target(Error::Source(SourceError::Disconnected))
        | inspection::Error::NotReleased {
            release: SourceError::Disconnected,
            ..
        } => true,
        inspection::Error::NotReleased {
            cause: Some(cause), ..
        } => lost(cause),
        _ => false,
    }
}

fn closed(error: Error) -> BoardError {
    match error {
        Error::Source(SourceError::Disconnected) => BoardError::Closed,
        other => BoardError::Access(other.to_string()),
    }
}

impl LiveBoard {
    /// Whether the open device is a simulated board. It never reaches hardware.
    pub fn simulated(&self) -> bool {
        self.simulated
    }

    /// The probe that this session holds. A mock session has none.
    pub fn probe(&self) -> Option<&ProbeSelector> {
        let probe = self.session.probe.as_ref()?;
        Some(&probe.connection.as_ref()?.selector)
    }

    /// Whether the session has closed.
    pub fn ended(&self) -> bool {
        self.session.shared.check_open().is_err()
    }

    /// Whether this action would close the session for every client.
    pub fn ends_session(&self, action: Action) -> bool {
        !self.simulated
            && match action {
                Action::Reset => true,
                Action::Run => self
                    .booting()
                    .is_some_and(|booting| booting.load(Ordering::Acquire)),
                Action::ResetAndHalt => false,
            }
    }

    fn booting(&self) -> Option<&AtomicBool> {
        match &self.route {
            Route::Probe(board) => Some(&board.booting),
            #[cfg(feature = "mock")]
            Route::Mock(_) => None,
        }
    }

    /// Run one exclusive turn on the device. A turn that never started because
    /// the session closed gives `disconnected`.
    fn turn<T: Send + 'static>(
        &self,
        control: bool,
        run: impl FnOnce(&mut dyn MemoryDevice, &Layout) -> Turn<T> + Send + 'static,
    ) -> Result<T, Error> {
        let board = match &self.route {
            Route::Probe(board) => Arc::clone(board),
            #[cfg(feature = "mock")]
            Route::Mock(board) => {
                self.session.shared.check_open()?;
                let simulation = board
                    .simulation()
                    .map_err(|e| Error::Source(SourceError::Failed(e.to_string())))?;
                let mut state = simulation.state.lock().unwrap_or_else(|e| e.into_inner());
                return Ok(run(&mut *state, &simulation.layout).result);
            }
        };
        let (send, answer) = mpsc::channel();
        self.session.shared.queue_board(
            control,
            Box::new(move |device| {
                let Turn { result, end } = run(device, &board.layout);
                if end {
                    // Answer after the probe is free again.
                    return Some(Box::new(move |link| {
                        drop(link);
                        let _ = send.send(result);
                    }) as Ending);
                }
                let _ = send.send(result);
                None
            }),
        )?;
        answer
            .recv()
            .map_err(|_| Error::Source(SourceError::Disconnected))
    }

    fn inspect<T: Send + 'static>(
        &self,
        run: impl FnOnce(&mut dyn MemoryDevice, &Layout) -> Result<T, inspection::Error>
        + Send
        + 'static,
    ) -> Result<T, inspection::Error> {
        self.turn(false, move |device, layout| {
            let result = run(device, layout);
            Turn {
                end: result.as_ref().is_err_and(lost),
                result,
            }
        })?
    }

    /// As [`Inspector::read_memory`](inspection::Inspector::read_memory). A
    /// long range takes several turns, so watches continue in between.
    ///
    /// # Errors
    /// Rejects empty, long and unmapped ranges, and reports failed transfers.
    pub fn read_memory(&self, address: u64, length: usize) -> Result<Vec<u8>, inspection::Error> {
        if !(1..=MAX_MEMORY_BYTES).contains(&length) {
            return Err(inspection::Error::TooLong(MAX_MEMORY_BYTES));
        }
        let mut bytes = Vec::with_capacity(length);
        while bytes.len() < length {
            let at = address.saturating_add(bytes.len() as u64);
            let rest = length - bytes.len();
            let part = rest.min(TURN_BYTES);
            bytes.extend(self.inspect(move |device, layout| {
                // The whole remainder has to fit, or nothing is read.
                layout.check_range(at, rest)?;
                layout.read_memory(device, at, part)
            })?);
        }
        Ok(bytes)
    }

    /// As [`Inspector::read_register`](inspection::Inspector::read_register).
    /// The read can clear a flag or take data from a FIFO.
    ///
    /// # Errors
    /// Rejects addresses off the peripheral buses and reports failed transfers.
    pub fn read_register(
        &self,
        address: u64,
        width: RegisterWidth,
    ) -> Result<u32, inspection::Error> {
        self.inspect(move |device, _| inspection::read_register(device, address, width))
    }

    /// Decode the fault status without halting, and publish it to the
    /// session's [`DiagnosticJournal`](crate::diagnostic::DiagnosticJournal)s.
    ///
    /// # Errors
    /// Reports failed transfers.
    pub fn faults(&self) -> Result<Diagnostic, inspection::Error> {
        let clock = self.session.clone();
        let simulated = self.simulated();
        let diagnostic = self.inspect(move |device, layout| {
            let started_us = clock.now_us().ok_or(SourceError::Disconnected)?;
            let report = layout.faults(device)?;
            Ok(Diagnostic {
                simulated,
                started_us,
                finished_us: clock.now_us(),
                kind: DiagnosticKind::Fault(report),
            })
        })?;
        self.session.publish_diagnostic(diagnostic.clone())?;
        Ok(diagnostic)
    }

    /// Copy the core registers and fault status of a stopped core, and publish
    /// them once.
    ///
    /// # Errors
    /// As [`Inspector::capture`](inspection::Inspector::capture).
    pub fn capture(&self, halt: Halt, stack_bytes: usize) -> Result<Diagnostic, inspection::Error> {
        Ok(self.hold(halt, stack_bytes)?.finish(None)?)
    }

    /// Capture and unwind with the running build's image. The image is compared
    /// with flash first, so a wrong one never costs a halt.
    ///
    /// # Errors
    /// As [`Self::capture`], and `artifact_mismatch` for another build.
    #[cfg(feature = "elf")]
    pub fn backtrace(
        &self,
        image: &DebugImage,
        halt: Halt,
        stack_bytes: usize,
    ) -> Result<Diagnostic, inspection::Error> {
        let matched = self.check_image(image)?;
        let held = self.hold(halt, stack_bytes)?;
        let trace = Trace::new(matched, image.backtrace(held.snapshot()));
        Ok(held.finish(Some(trace))?)
    }

    /// Compare samples of the image's code with flash, without halting.
    ///
    /// # Errors
    /// Returns `artifact_mismatch` if any sampled byte differs.
    #[cfg(feature = "elf")]
    pub fn check_image(&self, image: &DebugImage) -> Result<ImageMatch, inspection::Error> {
        self.layout()?
            .check_image(image, |address, length| self.read_memory(address, length))
    }

    /// Capture without publishing yet, so that a caller elsewhere can unwind
    /// the stacks first. The result publishes itself when dropped.
    ///
    /// # Errors
    /// As [`Self::capture`].
    pub fn hold(
        &self,
        halt: Halt,
        stack_bytes: usize,
    ) -> Result<PendingCapture, inspection::Error> {
        let clock = self.session.clone();
        let (started_us, finished_us, snapshot) = self.inspect(move |device, layout| {
            let started_us = clock.now_us().ok_or(SourceError::Disconnected)?;
            let snapshot = layout.capture(device, halt, stack_bytes)?;
            Ok((started_us, clock.now_us(), snapshot))
        })?;
        Ok(PendingCapture {
            simulated: self.simulated(),
            session: self.session.clone(),
            started_us,
            finished_us,
            snapshot,
            published: false,
        })
    }

    /// As [`Board::identify`], through the probe of this session.
    ///
    /// # Errors
    /// As [`Board::identify`], and [`BoardError::Closed`].
    pub fn identify(&self) -> Result<BoardId, BoardError> {
        let address = BoardId::address(self.session.chip().ok_or(BoardError::Closed)?)?;
        let words = self
            .inspect(move |device, _| {
                let mut words = [0; 3];
                device.open()?.read(address, &mut words)?;
                Ok(words)
            })
            .map_err(unread)?;
        BoardId::read(words)
    }

    /// Compare flash with a plan's image while the firmware runs. Returns the
    /// bytes compared.
    ///
    /// # Errors
    /// Reports the first differing byte, a plan for another chip and failed
    /// transfers.
    pub fn verify(&self, plan: &FlashPlan) -> Result<u64, BoardError> {
        self.board()?.check(plan)?;
        for (address, expected) in plan.pieces() {
            let found = self.read_memory(address, expected.len()).map_err(unread)?;
            FlashPlan::compare(address, expected, &found)?;
        }
        Ok(plan.image_bytes())
    }

    /// The chip's readable flash, for a client that samples it from another
    /// process.
    ///
    /// # Errors
    /// Reports a chip definition that the simulation cannot load.
    pub fn flash_regions(&self) -> Result<&[Range<u64>], Error> {
        Ok(self.layout()?.flash())
    }

    fn layout(&self) -> Result<&Layout, Error> {
        Ok(match &self.route {
            Route::Probe(board) => &board.layout,
            #[cfg(feature = "mock")]
            Route::Mock(board) => {
                &board
                    .simulation()
                    .map_err(|e| Error::Source(SourceError::Failed(e.to_string())))?
                    .layout
            }
        })
    }

    /// As [`Board::plan`] for this session's chip. Nothing reaches the target.
    ///
    /// # Errors
    /// As [`Board::plan`], and [`BoardError::Closed`].
    pub fn plan(&self, elf: &[u8]) -> Result<FlashPlan, BoardError> {
        self.board()?.plan(elf)
    }

    fn board(&self) -> Result<Board, BoardError> {
        let chip = self.session.chip().ok_or(BoardError::Closed)?;
        // A profile may spell the chip in any case. The registry decides.
        Board::new(chip)
    }

    /// Reset, halt or resume the core. See [`Self::ends_session`] for the
    /// actions that close the session. After [`Action::ResetAndHalt`] it stays
    /// open, but evidence for checked parameter edits is retired.
    ///
    /// # Errors
    /// [`BoardError::Access`] and [`BoardError::Closed`] mean that nothing was
    /// sent. After [`BoardError::State`], ask [`Self::ended`].
    pub fn control(
        &self,
        action: Action,
        _confirmed: Confirmed,
    ) -> Result<BoardChange, BoardError> {
        let this = self.clone();
        let (core, session_ended) = self
            .turn(true, move |device, _| {
                // The queue can hold an earlier control request, so decide here.
                let ends = this.ends_session(action);
                let result = device.control(action);
                let sent = !matches!(result, Err(BoardError::Access(_)));
                if sent && action == Action::ResetAndHalt {
                    if let Some(booting) = this.booting() {
                        booting.store(true, Ordering::Release);
                    }
                    this.session.suspend_identity();
                }
                let end = ends && sent;
                Turn {
                    result: (result, end),
                    end,
                }
            })
            .map_err(closed)?;
        Ok(BoardChange {
            core: core?,
            session_ended,
        })
    }

    /// Erase, program, verify and reset the board with a reviewed plan.
    ///
    /// On a physical board this first closes the session for every client. The
    /// worker keeps its lease on the probe from there to the end, so nothing
    /// else can open it in between. Never stop the process while this runs.
    ///
    /// # Errors
    /// A plan for another chip or another [`FlashPlan::board`] leaves the session
    /// open. Any later failure on a physical board has closed it.
    pub fn flash(
        &self,
        plan: &FlashPlan,
        after: AfterFlash,
        _confirmed: Confirmed,
        progress: &mut dyn FnMut(FlashProgress),
    ) -> Result<BoardChange, BoardError> {
        enum Step {
            Progress(FlashProgress),
            Done(Result<BoardChange, BoardError>),
        }
        let board = self.board()?;
        board.check(plan)?;
        // The flash checks this again, but only after it closed the session.
        if let Some(expected) = plan.board() {
            expected.check(self.identify()?)?;
        }
        #[cfg(feature = "mock")]
        if self.simulated {
            let plan = plan.clone();
            let (send, steps) = mpsc::channel();
            let core = self
                .turn(true, move |device, _| {
                    let mut report = |step| {
                        let _ = send.send(step);
                    };
                    let result = match device.simulated() {
                        Some(state) => super::board::flash(state, &plan, after, &mut report),
                        None => Err(BoardError::Access("not a simulated board".into())),
                    };
                    Turn { result, end: false }
                })
                .map_err(closed)?;
            steps.into_iter().for_each(progress);
            return Ok(BoardChange {
                core: core?,
                session_ended: false,
            });
        }
        let speed = self
            .session
            .probe
            .as_ref()
            .and_then(|p| p.connection.as_ref())
            .map_or(SwdSpeed::Auto, |c| c.requested);
        let plan = plan.clone();
        let (send, steps) = mpsc::channel();
        self.session
            .shared
            .queue_board(
                true,
                Box::new(move |_| {
                    Some(Box::new(move |link| {
                        let mut report = |step| {
                            let _ = send.send(Step::Progress(step));
                        };
                        let result = board.flash_after(
                            link,
                            speed,
                            &plan,
                            after,
                            &mut report,
                            ProbeSelector::open,
                        );
                        let _ = send.send(Step::Done(result.map(|core| BoardChange {
                            core,
                            session_ended: true,
                        })));
                    }) as Ending)
                }),
            )
            .map_err(closed)?;
        for step in steps {
            match step {
                Step::Progress(step) => progress(step),
                Step::Done(result) => return result,
            }
        }
        // The turn was dropped unserved, so no erase can have started.
        Err(BoardError::Closed)
    }
}

/// One capture that its session has not published yet. Finishing or dropping
/// it publishes exactly once, with the times of the capture itself.
#[derive(Debug)]
pub struct PendingCapture {
    simulated: bool,
    session: Session,
    started_us: u64,
    finished_us: Option<u64>,
    snapshot: CoreSnapshot,
    published: bool,
}

impl PendingCapture {
    /// The copied state, including the stacks to unwind.
    pub fn snapshot(&self) -> &CoreSnapshot {
        &self.snapshot
    }

    /// The report without a trace. This does not publish it.
    pub fn diagnostic(&self) -> Diagnostic {
        self.report(None)
    }

    fn report(&self, trace: Option<Trace>) -> Diagnostic {
        Diagnostic {
            simulated: self.simulated,
            started_us: self.started_us,
            finished_us: self.finished_us,
            kind: DiagnosticKind::Core(Box::new(self.snapshot.report(trace))),
        }
    }

    /// Publish the report with an optional trace.
    ///
    /// # Errors
    /// Rejects a trace that exceeds the recording bounds. The report is then
    /// published without it.
    pub fn finish(mut self, trace: Option<Trace>) -> Result<Diagnostic, Error> {
        let diagnostic = self.report(trace);
        self.session.publish_diagnostic(diagnostic.clone())?;
        self.published = true;
        Ok(diagnostic)
    }
}

impl Drop for PendingCapture {
    fn drop(&mut self) {
        if !self.published {
            let _ = self.session.publish_diagnostic(self.report(None));
        }
    }
}

#[cfg(test)]
mod tests;
