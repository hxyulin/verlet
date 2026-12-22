use crate::{Session, SessionId};
use crate::{
    charts::{Charts, Edit, SignalId, Source},
    plot::Window,
    reader::{Buffer, Pump, WINDOW_US},
};
use std::sync::Arc;
use verlet_core::{
    Acquisition, Availability, BindingId, CapabilityId, ClockSource, Descriptor, Operation,
    Selector, Type, WatchEvent, WatchOptions,
};
use verlet_desktop::derived::{Domain, End};

pub const MAX_ROWS: usize = 32;

/// Index into a tab's immutable discovery snapshot. Search never renumbers it.
pub type Index = usize;

pub struct Node {
    pub parent: Option<Index>,
    pub name: String,
    pub path: String,
    pub signal: Option<Signal>,
}

pub struct Signal {
    /// Short within the entire discovery snapshot, independent of search and visibility.
    pub label: String,
    pub id: CapabilityId,
    pub selection: Vec<Selector>,
    pub descriptor: Descriptor,
    pub readable: bool,
    pub routes: Vec<BindingId>,
}

pub fn discover(session: &Session) -> Vec<Node> {
    let mut nodes: Vec<Node> = Vec::new();
    for (cap, bindings) in session.discovery() {
        let output = |op| cap.signature(op).and_then(|s| s.output());
        let Some(desc) = output(Operation::Subscribe).or_else(|| output(Operation::Read)) else {
            continue;
        };
        let mut parent = None;
        for part in cap.path.split('.') {
            let index = nodes
                .iter()
                .position(|n| n.parent == parent && n.name == part)
                .unwrap_or_else(|| add(&mut nodes, parent, part.to_owned()));
            parent = Some(index);
        }
        let ready = |op| {
            bindings
                .iter()
                .filter(move |b| b.operation == op && b.status == Availability::Available)
        };
        let mut pending = vec![(parent.expect("nonempty capability path"), Vec::new(), desc)];
        while let Some((index, selection, field)) = pending.pop() {
            let mut child = |name, selector, value| {
                let mut steps = selection.clone();
                steps.push(selector);
                pending.push((add(&mut nodes, Some(index), name), steps, value));
            };
            match &field.ty {
                Type::Record { fields, .. } => {
                    for f in fields {
                        child(f.name.clone(), Selector::Field(f.name.clone()), &f.value);
                    }
                }
                Type::Array { element, length } => {
                    for i in 0..length.maximum() {
                        child(format!("[{i}]"), Selector::Index(i), element.as_ref());
                    }
                }
                Type::Scalar(_) => {
                    let readable = ready(Operation::Read).next().is_some()
                        && output(Operation::Read)
                            .is_some_and(|d| d.select(&selection).ok() == Some(field));
                    nodes[index].signal = Some(Signal {
                        label: String::new(),
                        id: cap.id.clone(),
                        selection,
                        descriptor: field.clone(),
                        readable,
                        routes: ready(Operation::Subscribe).map(|b| b.id.clone()).collect(),
                    });
                }
                Type::InvocationId => {}
            }
        }
    }
    let (paths, signals): (Vec<_>, Vec<_>) = nodes
        .iter_mut()
        .filter_map(|node| Some((node.path.as_str(), node.signal.as_mut()?)))
        .unzip();
    for (signal, label) in signals.into_iter().zip(verlet_core::short_labels(&paths)) {
        signal.label = label.to_owned();
    }
    nodes
}

fn add(nodes: &mut Vec<Node>, parent: Option<Index>, name: String) -> Index {
    let path = parent.map_or_else(
        || name.clone(),
        |i| {
            let separator = if name.starts_with('[') { "" } else { "." };
            format!("{}{separator}{name}", nodes[i].path)
        },
    );
    nodes.push(Node {
        name,
        path,
        parent,
        signal: None,
    });
    nodes.len() - 1
}

#[derive(Clone)]
pub struct Snapshot {
    pub events: Arc<[WatchEvent]>,
    pub before_us: Option<u64>,
    pub end: End,
    // Count observations (including gaps) within this reader generation.
    pub total: u64,
    pub generation: Arc<()>,
}

impl PartialEq for Snapshot {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.generation, &other.generation)
            && Arc::ptr_eq(&self.events, &other.events)
            && self.before_us == other.before_us
            && self.end == other.end
    }
}

impl Snapshot {
    pub fn new(events: Arc<[WatchEvent]>) -> Self {
        Self {
            total: events.len() as u64,
            events,
            before_us: None,
            end: End::Live,
            generation: Arc::new(()),
        }
    }

    pub fn latest(&self) -> Option<u64> {
        self.events.last().map(WatchEvent::time_us)
    }
}

pub struct Row {
    pub node: Index,
    pub options: WatchOptions,
    pub binding: BindingId,
    pub clock: ClockSource,
    pub acquisition: Acquisition,
    pub live: Snapshot,
    pub frozen: Option<Snapshot>,
    pub failure: Option<String>,
    pub missing: u64,
    buffer: Option<Buffer>,
}

impl Row {
    pub fn running(&self) -> bool {
        self.buffer.is_some()
    }
    /// The history this row's reader fills while it runs.
    pub fn buffer(&self) -> Option<&Buffer> {
        self.buffer.as_ref()
    }
    pub fn visible(&self) -> &Snapshot {
        self.frozen.as_ref().unwrap_or(&self.live)
    }

    pub fn refresh(&mut self) {
        let Some(buffer) = &self.buffer else { return };
        let history = buffer.lock().expect("desktop history poisoned");
        if history.total != self.live.total {
            self.live.events = history.events.iter().cloned().collect();
            self.live.before_us = history.before_us;
            self.live.total = history.total;
            self.missing = history.missing;
        }
        if let Some(end) = &history.end {
            self.failure = end.as_ref().err().map(ToString::to_string);
            self.live.end = match &self.failure {
                Some(reason) => End::Failed(reason.as_str().into()),
                None => End::Drained,
            };
            drop(history);
            self.buffer = None;
        }
    }

    pub fn stop(&mut self) {
        self.refresh();
        if self.buffer.take().is_some() {
            self.live.end = End::Stopped;
        }
    }
}

pub struct Workspace {
    pub session: Session,
    pub board: Option<Arc<crate::hardware::Board>>,
    pub trigger: Box<crate::scope::Scope>,
    pub id: SessionId,
    pub nodes: Vec<Node>,
    pub rows: Vec<Row>,
    pub frozen: bool,
    pub span: u64,
    pub host_offset: u64,
    pub target_offset: u64,
    pub charts: Charts,
    pub compare: crate::reference::Compare,
    pub dragging: Option<u64>,
}

impl Workspace {
    pub fn empty(session: impl Into<Session>) -> Result<Self, String> {
        let session = session.into();
        Ok(Self {
            id: session.id().ok_or("Expected a managed session")?,
            board: None,
            trigger: Default::default(),
            nodes: discover(&session),
            session,
            rows: vec![],
            frozen: false,
            span: 5_000_000,
            host_offset: 0,
            target_offset: 0,
            charts: Charts::default(),
            compare: Default::default(),
            dragging: None,
        })
    }

    pub fn new(session: impl Into<Session>, pump: &Pump) -> Result<Self, String> {
        let mut workspace = Self::empty(session)?;
        let second = if workspace
            .nodes
            .iter()
            .any(|n| n.path == "motor.state.command")
        {
            "command"
        } else {
            "current"
        };
        for field in ["speed", second] {
            let index = workspace
                .nodes
                .iter()
                .position(|n| {
                    n.signal.as_ref().is_some_and(|s| {
                        s.id.as_str() == "motor.state"
                            && s.selection == [Selector::Field(field.into())]
                    })
                })
                .ok_or("Demo field unavailable")?;
            workspace.watch(
                index,
                WatchOptions::new(100).binding(
                    "telemetry"
                        .parse()
                        .map_err(|e: verlet_core::Error| e.to_string())?,
                ),
                false,
                pump,
            )?;
        }
        workspace.charts = Charts::new(workspace.rows.iter().map(|r| workspace.source(r)));
        crate::reference::Compare::watch(&mut workspace, pump)?;
        Ok(workspace)
    }

    pub fn row(&self, index: Index) -> Option<&Row> {
        self.rows.iter().find(|r| r.node == index)
    }

    pub fn source(&self, row: &Row) -> Source {
        Source {
            id: SignalId::Raw(row.node),
            clock: row.clock,
            unit: self.nodes[row.node]
                .signal
                .as_ref()
                .expect("watched scalar")
                .descriptor
                .unit
                .clone(),
        }
    }

    pub fn remove(&mut self, node: Index) {
        self.charts.forget(SignalId::Raw(node));
        self.rows.retain(|r| r.node != node);
    }

    // Batch additions hold these readers privately until every subscription succeeds.
    pub fn stage_watch(
        &self,
        index: Index,
        options: WatchOptions,
        pump: &Pump,
    ) -> Result<Row, String> {
        let signal = self.nodes[index].signal.as_ref().ok_or("Select a scalar")?;
        let watch = self
            .session
            .watch_with(&signal.id, &signal.selection, options.clone())
            .map_err(|e| e.to_string())?;
        let clock = watch.clock_source();
        self.charts.validate_clock(SignalId::Raw(index), clock)?;
        Ok(Row {
            node: index,
            options,
            binding: watch.binding().id.clone(),
            clock,
            acquisition: watch.acquisition(),
            live: Snapshot::new(Arc::default()),
            frozen: None,
            failure: None,
            missing: 0,
            buffer: Some(pump.subscribe(watch)?),
        })
    }

    pub fn watch(
        &mut self,
        index: Index,
        options: WatchOptions,
        plot: bool,
        pump: &Pump,
    ) -> Result<(), String> {
        if let Some(row) = self.row(index)
            && row.running()
            && row.options == options
        {
            if plot {
                self.charts.edit(Edit::Plot(self.source(row)))?;
            }
            return Ok(());
        }
        // Resolve and attach before retiring the old reader. A failed edit
        // must leave the old schedule, history and UI selection intact.
        let replacement = self.stage_watch(index, options, pump)?;
        let clock = replacement.clock;
        // Recompile before replacing the old watch. A secondary cannot move
        // to another clock while a formula still joins it to this one.
        let updated = if self.row(index).is_some_and(|r| r.clock != clock)
            && self
                .charts
                .dependencies()
                .any(|(id, _)| id.raw() == Some(index))
        {
            let mut inputs = crate::workspace::Active::Live(self).inputs();
            inputs
                .values_mut()
                .find(|i| i.id == SignalId::Raw(index))
                .unwrap()
                .clock = clock;
            Some(crate::charts::Plan::compile(
                &inputs,
                self.charts.definitions().cloned().collect(),
            )?)
        } else {
            None
        };
        if plot {
            self.charts.edit(Edit::Plot(self.source(&replacement)))?;
        }
        if let Some(row) = self.rows.iter_mut().find(|r| r.node == index) {
            if row.clock != clock {
                self.charts.rebind(SignalId::Raw(index), clock);
                if let Some(plan) = updated {
                    self.charts.replace_plan(plan);
                }
            }
            *row = replacement;
        } else {
            self.rows.push(replacement);
        }
        self.follow();
        Ok(())
    }

    pub fn offset(&self, clock: ClockSource) -> u64 {
        match clock {
            ClockSource::Host => self.host_offset,
            ClockSource::Target => self.target_offset,
        }
    }

    pub fn pan(&mut self, clock: ClockSource, end: u64, offset: u64) {
        let bounded = offset.min(end.min(WINDOW_US).saturating_sub(self.span));
        match clock {
            ClockSource::Host => self.host_offset = bounded,
            ClockSource::Target => self.target_offset = bounded,
        }
    }

    pub fn zoom(&mut self, clock: ClockSource, end: u64, pivot: f64, span: u64) {
        self.freeze();
        let at = Window::new(end, self.span, self.offset(clock)).at(pivot);
        let start = at.saturating_sub((pivot * span as f64).round() as u64);
        self.span = span;
        self.host_offset = self.host_offset.min(WINDOW_US - span);
        self.target_offset = self.target_offset.min(WINDOW_US - span);
        self.pan(clock, end, end.saturating_sub(span).saturating_sub(start));
    }

    /// The latest observation on one clock. Running watches define it while
    /// any remain, so a stopped watch scrolls out with its original times.
    pub fn latest(&self, clock: ClockSource) -> Option<u64> {
        let end = |running: bool| {
            self.rows
                .iter()
                .filter(|r| r.clock == clock && (r.running() || !running))
                .filter_map(|r| r.visible().latest())
                .max()
        };
        end(true).or_else(|| end(false))
    }

    /// Hold the current histories and pan until the instant is in view.
    pub fn reveal(&mut self, clock: ClockSource, us: u64) {
        self.freeze();
        let end = self.latest(clock).unwrap_or_default();
        if !Window::new(end, self.span, self.offset(clock)).contains(us) {
            let start = us.saturating_sub(self.span / 2);
            self.pan(
                clock,
                end,
                end.saturating_sub(self.span).saturating_sub(start),
            );
        }
    }

    pub fn calculation(&self, raw: Index) -> crate::charts::Frame {
        let row = self.row(raw).expect("watched input");
        crate::charts::Frame::Live(
            Domain {
                run: self.id.run(),
                clock: row.clock,
            },
            row.visible().clone(),
        )
    }

    pub fn freeze(&mut self) {
        if !self.frozen {
            for row in &mut self.rows {
                let mut snapshot = self
                    .charts
                    .display_input(row.node)
                    .unwrap_or_else(|| row.live.clone());
                if snapshot.end == End::Live {
                    snapshot.end = End::Frozen;
                }
                row.frozen = Some(snapshot);
            }
            self.charts.invalidate();
            self.frozen = true;
        }
    }

    pub fn follow(&mut self) {
        self.restore_span();
        self.charts.invalidate();
        for row in &mut self.rows {
            row.frozen = None;
        }
        self.frozen = false;
        self.host_offset = 0;
        self.target_offset = 0;
        self.charts.cursor = None;
        self.charts.pinned = None;
        self.charts.selection = None;
        self.dragging = None;
    }

    pub fn toggle_freeze(&mut self) {
        if self.frozen {
            self.follow()
        } else {
            self.freeze()
        }
    }
}
