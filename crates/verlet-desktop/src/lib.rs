//! The Verlet workbench. No hardware is opened by the demo.
//!
//! `run` opens the native window. Host-side calculations that desktop views
//! share with headless callers are public.

// Only the gated code uses some of the shared items.
#![cfg_attr(not(feature = "native"), allow(dead_code, unused_imports))]

mod acquire;
mod actions;
mod analysis;
#[cfg(feature = "native")]
mod app;
mod browse;
mod charts;
mod docking;
mod experiment;
mod hardware;
mod history;
#[cfg(feature = "native")]
mod install;
mod job;
mod measure;
mod media;
#[cfg(any(feature = "mock", test))]
mod mock_profile;
mod model;
mod onboarding;
mod parameters;
mod peripherals;
mod plot;
#[cfg(not(feature = "native"))]
mod portable;
mod preferences;
mod reader;
mod reference;
mod rig;
mod scope;
mod session;
mod shell;
pub mod trials;
mod updates;
use session::{Session, SessionId};
mod can;
mod console;
mod disk;
mod files;
mod sharing;
mod states;
mod tasks;
mod trigger;
mod view;
#[cfg(target_family = "wasm")]
pub mod web;
mod workspace;

#[cfg(feature = "native")]
pub use app::run;
pub use verlet_inspect::snapshot;
pub use verlet_ui::{HISTORY_LIMIT, HISTORY_US, derived};

use browse::{At, Filter};
use model::{Index, MAX_ROWS, Workspace};
use reader::Pump;
use rxui::{Cx, ElementRef, ScrollHandle, Task};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use verlet_core::{
    BindingId, Runtime, WatchOptions,
    tree::{ActionKey, NodeRef},
};

/// Mode 2 becomes 3 while no frame arrives.
#[cfg(any(feature = "mock", test))]
fn demo_mode(us: u64) -> Option<u8> {
    match us % 4_000_000 {
        500_000..1_000_000 => Some(1),
        1_000_000..2_970_000 => Some(2),
        2_970_000..3_030_000 => None,
        3_030_000..3_500_000 => Some(3),
        _ => Some(0),
    }
}

/// The shared demo plus discrete signals for the States view. Both fields use
/// the motor telemetry clock. A loss every four seconds hides one mode change.
#[cfg(any(feature = "mock", test))]
fn demo_target() -> Result<verlet_core::MockTarget, verlet_core::Error> {
    use verlet_core::{
        Binding, Capability, ClockSource, Descriptor, Field, MockHandlers, Operation, Role,
        ScalarType, Signature, SourceError, Value,
    };
    let mut target = verlet_core::demo::target()?;
    let status = Descriptor::record(
        "DriveStatus",
        vec![
            Field::new("mode", Descriptor::scalar(ScalarType::U8)),
            Field::new("enabled", Descriptor::scalar(ScalarType::Bool)),
        ],
    );
    let telemetry: BindingId = "telemetry".parse()?;
    target.add_capability(
        Capability::new(
            "drive.status".parse()?,
            vec![Role::Signal],
            vec![
                Signature::Read(status.clone()),
                Signature::Subscribe(status),
            ],
        ),
        &[Operation::Read, Operation::Subscribe],
        MockHandlers::default()
            .sample(|us| {
                let mode = demo_mode(us).ok_or_else(|| SourceError::Gap("frame lost".into()))?;
                Ok(Value::Record(
                    [
                        ("mode".into(), Value::U8(mode)),
                        ("enabled".into(), Value::Bool(matches!(mode, 1 | 2))),
                    ]
                    .into(),
                ))
            })
            .subscriptions([Binding::stream(
                telemetry.clone(),
                1000,
                ClockSource::Target,
            )])
            .scheduled_stream(telemetry),
    )?;
    rig::demo::add(&mut target)?;
    Ok(target)
}

#[cfg(any(feature = "mock", test))]
fn open_demo(runtime: &Runtime) -> Result<verlet_core::Session, String> {
    let target = demo_target().map_err(|e| e.to_string())?;
    let id = runtime.attach_mock(target).map_err(|e| e.to_string())?;
    runtime.client().open(id).map_err(|e| e.to_string())
}

/// The PI motor of the tuning demo and of the guide.
#[cfg(any(feature = "mock", test))]
fn open_tuning(runtime: &Runtime) -> Result<verlet_core::Session, String> {
    let target = verlet_core::demo::tuning_target().map_err(|e| e.to_string())?;
    let id = runtime.attach_mock(target).map_err(|e| e.to_string())?;
    runtime.client().open(id).map_err(|e| e.to_string())
}

struct Tab {
    sheet: parameters::table::Sheet,
    parameters: parameters::Panel,
    symbols: Option<hardware::Setup>,
    show_symbols: bool,
    routes_for: Option<NodeRef>,
    show_diagnostics: bool,
    work: Workspace,
    connected: bool,
    /// The user ended this session. A session that ends without it lost its link.
    stopped: bool,
    browse: browse::Browse,
    scroll: ScrollHandle,
    table: ScrollHandle,
    search: String,
    selected: Option<Index>,
    rate: String,
    route: Option<BindingId>,
    reading: Option<String>,
    read_task: Option<Task>,
    error: Option<String>,
    /// The open menu of chart destinations.
    picker: Option<view::Picker>,
    /// The task timeline, once opened. Dropping it ends its capture.
    tasks: Option<tasks::Trace>,
    console: Option<console::Console>,
    can: can::Inspector,
    tree_focus: ElementRef,
    details_focus: ElementRef,
    /// The user's choice to see every control in the details, or fewer.
    details_open: Option<bool>,
    /// Measures the Browser.
    pane: ScrollHandle,
    /// Where the unsearched list of each filter was scrolled, with the row
    /// chosen then.
    places: HashMap<Filter, ([f32; 2], Option<At>)>,
}

impl Tab {
    fn new(session: impl Into<Session>, pump: &Pump) -> Result<Self, String> {
        Ok(Self::from_workspace(Workspace::new(session, pump)?))
    }
    fn from_workspace(mut work: Workspace) -> Self {
        let console = if let Some(baud) = work.session.actions().serial_baud() {
            Some(console::Console::serial(baud))
        } else {
            work.session.rtt_address().map(|address| {
                console::Console::new(
                    address,
                    work.board.as_ref().and_then(|b| b.image.as_deref()),
                    work.session.firmware_status().map(|s| s.expected),
                )
            })
        };
        work.charts
            .document
            .dock
            .set_console(console.is_some(), !work.has_signals());
        let can = can::Inspector::new(&work.session);
        work.charts
            .document
            .dock
            .set_can(!can.sources.is_empty(), !work.has_signals());
        let parameters = parameters::Panel::new(&work.session);
        work.charts
            .document
            .dock
            .set_tuning(!parameters.rows.is_empty());
        let mut tab = Self {
            sheet: Default::default(),
            can,
            parameters,
            symbols: None,
            show_symbols: false,
            routes_for: None,
            show_diagnostics: false,
            browse: browse::Browse::new(&work),
            work,
            connected: true,
            stopped: false,
            scroll: ScrollHandle::new(),
            table: ScrollHandle::new(),
            search: String::new(),
            selected: None,
            rate: String::new(),
            route: None,
            reading: None,
            read_task: None,
            error: None,
            picker: None,
            tasks: None,
            console,
            tree_focus: ElementRef::new(),
            details_focus: ElementRef::new(),
            details_open: None,
            pane: ScrollHandle::new(),
            places: HashMap::new(),
        };
        if let Some(row) = tab.work.rows.first() {
            tab.select(row.node);
        } else if !tab.work.has_signals()
            && let Some(console) = tab
                .work
                .tree_index()
                .actions()
                .iter()
                .map(ActionKey::of)
                .find(|key| {
                    actions::Entry::from(*key)
                        == if tab.can.sources.is_empty() {
                            actions::Entry::Console
                        } else {
                            actions::Entry::Can
                        }
                })
        {
            // An observer or a console can be the only source.
            tab.show(&NodeRef::Action(console));
        }
        tab
    }

    /// Selects a row and opens the branches above it. A search or filter
    /// that hides the row is cleared.
    fn show(&mut self, at: &NodeRef) {
        self.browse.reveal(&self.work, at);
        if self.browse.selected() != Some(at) {
            self.search.clear();
            self.browse
                .narrow(&self.work, String::new(), Filter::default());
        }
        self.follow_selection();
    }

    fn select(&mut self, index: Index) {
        let at = self.work.nodes[index].at.clone();
        self.show(&at);
        self.inspect(Some(index));
    }

    /// Adopts a new discovery snapshot without renumbering any slot.
    fn refresh_catalog(&mut self) {
        let lineage = self.browse.lineage(&self.work);
        self.places.clear();
        self.work.refresh_catalog();
        self.browse.refresh(&self.work, &lineage);
        // The tree moved off a row that the catalog dropped. Follow it.
        if let Some(index) = self.selected {
            let at = &self.work.nodes[index].at;
            if lineage.first() == Some(at) && self.browse.selected() != Some(at) {
                self.inspect(None);
            }
        }
    }

    /// Adopts a fold, a page request or a selection that the tree accepted.
    fn settle_tree(&mut self, before: Option<&At>) {
        self.browse.settle(&self.work, before);
        self.follow_selection();
    }

    /// Points the details at the selected row. Selecting a scalar gives it a
    /// slot. Other rows have none. This never asks the target.
    fn follow_selection(&mut self) {
        self.routes_for = None;
        let slot = self
            .browse
            .subject(&self.work)
            .and_then(|at| self.work.ensure_signal(&at));
        // A fold keeps the row, its pending read and its unsaved rate.
        if slot.is_none() || slot != self.selected {
            self.inspect(slot);
        }
    }

    fn inspect(&mut self, index: Option<Index>) {
        self.selected = index;
        self.read_task = None;
        self.reading = None;
        self.error = None;
        self.picker = None;
        let row = index.and_then(|i| self.work.row(i));
        self.rate = row
            .map_or(self.default_rate(), |r| r.options.rate_hz)
            .to_string();
        self.route = row.and_then(|r| r.options.binding.clone());
    }

    /// The schedule that the Browser's rate and binding ask for.
    fn requested(&self, index: Index) -> Result<WatchOptions, String> {
        Ok(WatchOptions {
            rate_hz: self
                .rate
                .parse()
                .map_err(|_| "Enter an integer rate in Hz".to_string())?,
            binding: self.route.clone(),
            clock: self
                .work
                .row(index)
                .filter(|r| r.options.binding == self.route)
                .and_then(|r| r.options.clock),
        })
    }

    fn default_rate(&self) -> u32 {
        if self.work.session.target().connection.device == verlet_core::Device::Probe {
            hardware::DEFAULT_POLL_HZ
        } else {
            100
        }
    }

    fn narrow(&mut self, text: String, filter: Filter) {
        self.search = text;
        self.browse.narrow(&self.work, self.search.clone(), filter);
        self.follow_selection();
    }

    /// The editor row of the declaration that owns a value.
    fn parameter_at(&self, at: &NodeRef) -> Option<usize> {
        let NodeRef::Value { capability, .. } = at else {
            return None;
        };
        self.parameters
            .rows
            .iter()
            .position(|r| r.spec.id == *capability)
    }
}

struct Desk {
    commands: view::Commands,
    readings: rxui::Value<u64>,
    missed: rxui::Value<u64>,
    guide_progress: rxui::Value<u64>,
    editing: HashMap<SessionId, Arc<()>>,
    file_hover: bool,
    /// Holds focus until the panel that takes it is on screen.
    landing: ElementRef,
    menu: Option<view::Menu>,
    offline_sets: parameters::sets::Sets,
    experiment: experiment::Experiment,
    tuning: parameters::Tuning,
    inspection: Option<verlet_inspect::Server>,
    inspect_wake: Option<Arc<dyn Fn() + Send + Sync>>,
    home: bool,
    /// Welcome or the guide, over the view that the other fields choose.
    intro: Option<onboarding::Intro>,
    below: onboarding::Below,
    prefs: preferences::Preferences,
    layout_timer: Option<Task>,
    relink: hardware::tools::Relink,
    update_check: Option<Task>,
    download: updates::Download,
    watch_warning: Option<view::WatchWarning>,
    review: Option<view::Review>,
    formula: Option<view::Editor>,
    analysis: Option<view::Inspection>,
    media: media::Media,
    dashboard: workspace::Manager,
    tabs: Vec<Tab>,
    current: usize,
    runtime: Arc<Runtime>,
    pump: Pump,
    opening: Option<Task>,
    /// Sessions that did not end cleanly after this window left them.
    departures: Arc<Mutex<Vec<(SessionId, String)>>>,
    setup: Option<hardware::Setup>,
    last_build: Option<verlet_core::build::Recipe>,
    error: Option<String>,
    search_focus: ElementRef,
    changes: ScrollHandle,
}

impl Desk {
    fn new(
        runtime: Arc<Runtime>,
        pump: Pump,
        first: Option<verlet_core::Session>,
    ) -> Result<Self, String> {
        let tabs = first
            .map(|s| Tab::new(s, &pump))
            .transpose()?
            .into_iter()
            .collect();
        Ok(Self {
            commands: view::Commands::new(),
            readings: rxui::Value::new(0),
            missed: rxui::Value::new(0),
            guide_progress: rxui::Value::new(0),
            file_hover: false,
            landing: ElementRef::new(),
            menu: None,
            offline_sets: Default::default(),
            experiment: Default::default(),
            tuning: Default::default(),
            home: false,
            intro: None,
            below: Default::default(),
            editing: Default::default(),
            prefs: Default::default(),
            layout_timer: None,
            relink: Default::default(),
            update_check: None,
            download: Default::default(),
            inspection: None,
            inspect_wake: None,
            runtime,
            pump,
            tabs,
            analysis: None,
            watch_warning: None,
            review: None,
            formula: None,
            media: media::Media::default(),
            dashboard: workspace::Manager::default(),
            current: 0,
            opening: None,
            departures: Arc::default(),
            setup: None,
            last_build: None,
            error: None,
            search_focus: ElementRef::new(),
            changes: ScrollHandle::new(),
        })
    }

    /// Take what the workers have published since the last call.
    fn woken(&mut self, cx: &mut Cx<'_, Self>) {
        // Release the pending slot first. Anything published after this
        // point can post another wake, even during the snapshot below.
        let samples = self.pump.acknowledge();
        let controls = self.pump.take_control_change();
        if !samples && !controls {
            return;
        }
        let changed = self.refresh_batch();
        if samples {
            self.readings.set(self.readings.get().wrapping_add(1));
        }
        // Inspection, departures, Console, CAN, Tasks, parameters and guide
        // can all change plain state. Their producers mark worker_wake.
        if !controls && !changed {
            return;
        }
        self.report_departures();
        self.follow_links(cx);
        self.inspect_requests();
        self.sync_parameters();
        self.sync_tasks();
        self.sync_console();
        for tab in &mut self.tabs {
            tab.can.sync(tab.connected);
        }
        #[cfg(any(feature = "mock", test))]
        self.refresh_guide(cx);
        cx.notify();
    }

    fn refresh(&mut self) {
        self.pump.acknowledge();
        self.refresh_batch();
    }

    /// True when plain controls change in addition to the live histories.
    fn refresh_batch(&mut self) -> bool {
        let mut changed = false;
        // A background tab captures too. Its own rows refresh when selected.
        for tab in &mut self.tabs {
            tab.work.settle_trigger();
            if tab.connected && tab.work.session.closed() {
                changed = true;
                tab.connected = false;
                self.editing.remove(&tab.work.id);
                tab.can.stop();
                tab.read_task = None;
                tab.error = Some("Service session closed".into());
            }
            if tab.connected
                && let Some(status) = tab.work.session.firmware_status()
            {
                use verlet_core::probe::Health;
                if !matches!(status.health, Health::Matched | Health::Unavailable) {
                    changed = true;
                    tab.connected = false;
                    self.editing.remove(&tab.work.id);
                    tab.can.stop();
                    tab.read_task = None;
                }
            }
        }
        if let Some(tab) = self.tabs.get_mut(self.current) {
            let mut gaps_changed = false;
            for row in &mut tab.work.rows {
                let before = (row.running(), row.missing);
                row.refresh();
                changed |= before.0 != row.running();
                gaps_changed |= before.1 != row.missing;
            }
            if gaps_changed {
                self.missed.set(self.missed.get().wrapping_add(1));
            }
            if tab.work.sync_actions() {
                changed = true;
                let lineage = tab.browse.lineage(&tab.work);
                tab.browse.refresh(&tab.work, &lineage);
                tab.follow_selection();
            }
            if tab.connected
                && tab.work.board.is_some()
                && tab.work.rows.iter().any(|r| r.failure.is_some())
                && let SessionId::Local(id) = tab.work.id
                && self.runtime.client().open(id).is_err()
            {
                let id = tab.work.id;
                self.editing.remove(&id);
                for t in self.tabs.iter_mut().filter(|t| t.work.id == id) {
                    changed = true;
                    t.connected = false;
                    t.read_task = None;
                }
            }
        }
        changed
    }

    fn active(&mut self) -> &mut Tab {
        &mut self.tabs[self.current]
    }
    fn count(&self) -> usize {
        self.tabs
            .iter()
            .filter(|t| {
                t.connected || (t.work.board.is_none() && matches!(t.work.id, SessionId::Local(_)))
            })
            .map(|t| t.work.rows.len())
            .sum()
    }

    fn watch(&mut self, index: Index, plot: bool) {
        let options = self.active().requested(index);
        self.watch_with_options(index, plot, options);
    }

    fn watch_with_options(
        &mut self,
        index: Index,
        plot: bool,
        options: Result<WatchOptions, String>,
    ) {
        // The session bar shows this error first. It would hide a new one.
        self.error = None;
        let available = self.count() < MAX_ROWS;
        let tab = &mut self.tabs[self.current];
        tab.browse.choose();
        let result = (|| {
            if !available && tab.work.row(index).is_none() {
                return Err(format!("Remove a row first (limit {MAX_ROWS})"));
            }
            tab.work.watch(index, options?, plot, &self.pump)
        })();
        if result.is_ok() && plot {
            tab.work.charts.document.dock.show(docking::Panel::Analysis);
        }
        tab.error = result.err();
    }

    fn read(&mut self, index: Index, cx: &mut Cx<'_, Self>) {
        self.error = None;
        let tab = self.active();
        tab.browse.choose();
        let Some(signal) = &tab.work.nodes[index].signal else {
            return;
        };
        let descriptor = signal.descriptor.clone();
        let (id, path) = (signal.id.clone(), signal.selection.clone());
        let session = tab.work.session.clone();
        let token = tab.work.charts.document.token.clone();
        tab.reading = None;
        tab.error = None;
        tab.read_task = Some(job::request(
            cx,
            async move {
                session.read_selected(&id, &path).await.map(|r| {
                    format!(
                        "{}  ·  {} µs",
                        descriptor.display_value(&r.value),
                        r.time_us
                    )
                })
            },
            move |app, result, _| {
                if let Some(tab) = app
                    .tabs
                    .iter_mut()
                    .find(|t| Arc::ptr_eq(&t.work.charts.document.token, &token))
                    && tab.connected
                    && tab.selected == Some(index)
                {
                    tab.read_task = None;
                    match result {
                        Ok(Ok(reading)) => tab.reading = Some(reading),
                        Ok(Err(error)) => tab.error = Some(error.to_string()),
                        Err(error) => tab.error = Some(error.to_string()),
                    }
                }
            },
        ));
    }

    #[cfg(any(feature = "mock", test))]
    fn open(&mut self, tuning: bool, cx: &mut Cx<'_, Self>) {
        if self.opening.is_some() {
            return;
        }
        let runtime = self.runtime.clone();
        self.error = None;
        self.opening = Some(cx.spawn_blocking(
            move || {
                if tuning {
                    open_tuning(&runtime)
                } else {
                    open_demo(&runtime)
                }
            },
            move |app, outcome, cx| {
                cx.notify();
                app.opening = None;
                let result =
                    outcome
                        .map_err(|e| e.to_string())
                        .and_then(|s| s)
                        .and_then(|session| {
                            let sid = session.id().expect("managed demo");
                            // Tune also watches four fields of trial evidence.
                            if app.count() + if tuning { 6 } else { 2 } > MAX_ROWS {
                                let _ = app.runtime.detach(sid);
                                return Err("Remove watches before opening another demo".into());
                            }
                            Tab::new(session, &app.pump).inspect_err(|_| {
                                let _ = app.runtime.detach(sid);
                            })
                        });
                match result {
                    Ok(tab) => {
                        app.add_tab(tab);
                        if tuning {
                            let gains = "motor.config".parse().expect("demo ID");
                            app.active().show(&NodeRef::capability(gains));
                        }
                    }
                    Err(error) => app.error = Some(error),
                }
            },
        ));
    }

    /// Apply the default only to new sessions. Restored workspaces keep their dock.
    fn add_tab(&mut self, mut tab: Tab) {
        if self.prefs.table_first {
            tab.work.charts.document.dock.table_only();
        }
        self.enter_tab();
        self.analysis = None;
        self.dashboard.offline = None;
        self.media.selected = None;
        self.current = self.tabs.len();
        self.tabs.push(tab);
    }

    fn disconnect(&mut self, sid: SessionId) {
        let Some(tab) = self.tabs.iter().find(|t| t.work.id == sid && t.connected) else {
            return;
        };
        let result = match sid {
            SessionId::Local(id) => self.runtime.detach(id).map_err(|e| e.to_string()),
            SessionId::Service(_) => {
                let Some(remote) = tab.work.session.remote() else {
                    return;
                };
                let work = remote.leave();
                let (failures, wake) = (self.departures.clone(), self.inspect_wake.clone());
                job::Worker::start("verlet-detach", async move {
                    if let Err(error) = work.await {
                        failures.lock().unwrap().push((sid, error));
                        if let Some(wake) = wake {
                            wake();
                        }
                    }
                })
                .map(drop)
            }
        };
        if result.is_ok() {
            for tab in self.tabs.iter_mut().filter(|t| t.work.id == sid) {
                tab.stopped = true;
            }
        }
        self.retire_tabs(sid, result);
    }

    fn report_departures(&mut self) {
        for (sid, error) in std::mem::take(&mut *self.departures.lock().unwrap()) {
            let mut tabs = self.tabs.iter_mut().filter(|t| t.work.id == sid).peekable();
            if tabs.peek().is_none() {
                self.error = Some(error);
                continue;
            }
            tabs.for_each(|t| t.error = Some(error.clone()));
        }
    }

    fn retire_tabs(&mut self, sid: SessionId, result: Result<(), String>) {
        self.editing.remove(&sid);
        self.forget_parameters(sid);
        self.relink.end(sid);
        for tab in self.tabs.iter_mut().filter(|t| t.work.id == sid) {
            tab.read_task = None;
            tab.connected = false;
            tab.can.stop();
            if let Some(console) = &mut tab.console {
                console.stop();
            }
            if let Some(trace) = &mut tab.tasks {
                trace.stop();
            }
            if matches!(sid, SessionId::Service(_)) {
                for row in &mut tab.work.rows {
                    row.stop();
                }
            }
            if let Err(e) = &result {
                tab.error = Some(e.to_string());
            }
        }
    }

    /// Asks before the window closes or the application quits.
    fn guard_close(cx: &mut Cx<'_, Self>) {
        cx.on_close_request(|d, _, cx| {
            if matches!(d.prepare_close(), shell::CloseResponse::KeepOpen) {
                cx.prevent_default();
                cx.notify();
            }
        });
    }

    fn prepare_close(&mut self) -> shell::CloseResponse {
        self.remember_layout();
        if self.media.job.is_some() {
            self.media.quit_after_save = true;
        }
        self.board_close_response()
    }

    fn close(&mut self) {
        let sid = self.active().work.id;
        if self.tabs.iter().filter(|t| t.work.id == sid).count() == 1 {
            self.disconnect(sid);
            self.editing.remove(&sid);
            self.forget_parameters(sid);
        }
        self.tabs.remove(self.current);
        self.current = self.current.min(self.tabs.len().saturating_sub(1));
        self.refresh();
    }
}

#[cfg(test)]
mod tests;
