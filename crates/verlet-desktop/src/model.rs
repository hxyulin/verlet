mod scalars;

use crate::derived::{Domain, End};
use crate::{Session, SessionId, browse::Filter, peripherals::Peripherals};
use crate::{
    charts::{ChartId, Charts, Edit, SignalId, Source},
    plot::Window,
    reader::{Buffer, Pump, WINDOW_US},
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};
use verlet_core::{
    Acquisition, Availability, Binding, BindingId, Capability, CapabilityId, ClockSource,
    Descriptor, Operation, Role, Selector, SessionAction, Type, WatchOptions,
    tree::{self, ActionKey, Content, NodeRef, Tree},
};
pub use verlet_ui::Snapshot;

pub const MAX_ROWS: usize = 32;
pub const DEMO_RATE_HZ: u32 = 100;

/// A slot in a tab's signal table. Charts, formulas and recordings hold it
/// as `SignalId::Raw`. Search, expansion and a new catalog never renumber it.
pub type Index = usize;

/// One scalar that this tab has selected, watched or restored.
pub struct Node {
    /// The catalog reference that the slot stands for.
    pub at: NodeRef,
    pub path: String,
    pub signal: Option<Signal>,
    /// Why the current catalog cannot serve this slot as it was captured.
    /// The signal keeps the descriptor of its history.
    pub stale: Option<String>,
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

/// Whether the Parameters filter lists a declaration. The editor can still
/// refuse it, for example without a readable baseline.
fn is_parameter(capability: &Capability) -> bool {
    capability.signature(Operation::Write).is_some() || capability.roles.contains(&Role::Parameter)
}

/// The schema that a watch or a single read returns for a declaration.
fn primary(capability: &Capability) -> Option<&Descriptor> {
    let output = |op| capability.signature(op).and_then(|s| s.output());
    output(Operation::Subscribe).or_else(|| output(Operation::Read))
}

enum Keep {
    /// This many trailing path components tell the signal from all others.
    Last(usize),
    /// Another signal displays the same path. Only the ID tells them apart.
    Shared(usize),
}

/// Facts about every signal of one discovery snapshot. Each schema node is
/// visited once, so an array costs the same at any length.
#[derive(Default)]
struct Summary {
    /// Label rule per display path, with the digits of each index removed.
    keep: HashMap<String, Keep>,
    /// Catalog paths with a signal declared below them.
    hosts: HashSet<String>,
    /// Catalog paths with a parameter declared below them.
    tunable: HashSet<String>,
    signals: bool,
}

fn components(path: &str) -> usize {
    path.split('.').count()
}

fn without_indices(path: &str) -> String {
    let mut inside = false;
    path.chars()
        .filter(|&c| {
            let digit = inside && c != ']';
            inside = c == '[' || digit;
            !digit
        })
        .collect()
}

impl Summary {
    fn new(session: &Session) -> Self {
        // Elements of one array differ in the component that holds the
        // index, so their labels keep everything from that component on.
        fn leaves(
            descriptor: &Descriptor,
            path: &mut String,
            array: usize,
            found: &mut Vec<(String, usize)>,
        ) {
            let length = path.len();
            match &descriptor.ty {
                Type::Record { fields, .. } => {
                    for field in fields {
                        path.push('.');
                        path.push_str(&field.name);
                        leaves(&field.value, path, array, found);
                        path.truncate(length);
                    }
                }
                Type::Array { element, length: n } if n.maximum() > 0 => {
                    path.push_str("[]");
                    let array = if array == 0 && n.maximum() > 1 {
                        components(path)
                    } else {
                        array
                    };
                    leaves(element, path, array, found);
                    path.truncate(length);
                }
                Type::Scalar(_) => {
                    let least = if array == 0 {
                        1
                    } else {
                        components(path) + 1 - array
                    };
                    found.push((path.clone(), least));
                }
                Type::Array { .. } | Type::InvocationId => {}
            }
        }
        let mut summary = Self::default();
        let mut found = Vec::new();
        for (capability, _) in session.discovery() {
            let path = &capability.path;
            let above = || path.match_indices('.').map(|(i, _)| path[..i].to_owned());
            if is_parameter(capability) {
                summary.tunable.extend(above());
            }
            let Some(descriptor) = primary(capability) else {
                continue;
            };
            summary.signals = true;
            summary.hosts.extend(above());
            leaves(descriptor, &mut path.clone(), 0, &mut found);
        }
        let paths: Vec<_> = found.iter().map(|(path, _)| path.as_str()).collect();
        for ((path, least), label) in found.iter().zip(verlet_core::short_labels(&paths)) {
            let keep = Keep::Last(components(label).max(*least));
            summary
                .keep
                .entry(path.clone())
                .and_modify(|keep| *keep = Keep::Shared(*least))
                .or_insert(keep);
        }
        summary
    }

    fn label(&self, path: &str, capability: &Capability) -> String {
        // A catalog path can spell an index of its own. Only the selection
        // below it shares a rule across elements.
        let (declared, selected) = path.split_at(capability.path.len().min(path.len()));
        let suffix = |n: usize| {
            path.rmatch_indices('.')
                .nth(n - 1)
                .map_or(path, |(i, _)| &path[i + 1..])
        };
        match self
            .keep
            .get(&format!("{declared}{}", without_indices(selected)))
        {
            Some(&Keep::Last(n)) => suffix(n).to_owned(),
            Some(&Keep::Shared(n)) => format!("{} · {}", suffix(n), capability.id),
            None => path.to_owned(),
        }
    }
}

/// The selectors that a display path spells below a declaration.
pub(crate) fn selectors(mut rest: &str) -> Option<Vec<Selector>> {
    let mut select = Vec::new();
    while !rest.is_empty() {
        if let Some(index) = rest.strip_prefix('[') {
            let (digits, after) = index.split_once(']')?;
            select.push(Selector::Index(digits.parse().ok()?));
            rest = after;
        } else {
            let field = rest.strip_prefix('.')?;
            let end = field.find(['.', '[']).unwrap_or(field.len());
            select.push(Selector::Field(field[..end].to_owned()));
            rest = &field[end..];
        }
    }
    Some(select)
}

pub struct Row {
    pub node: Index,
    pub options: WatchOptions,
    pub binding: BindingId,
    pub clock: ClockSource,
    pub acquisition: Acquisition,
    pub updated: Option<web_time::Instant>,
    pub live: Snapshot,
    /// Only cells displaying this watch follow its published events.
    pub revision: rxui::Value<u64>,
    pub frozen: Option<Snapshot>,
    pub failure: Option<String>,
    pub missing: u64,
    buffer: Option<Buffer>,
}

impl Row {
    #[cfg(test)]
    pub(crate) fn simulated_reader(&mut self) {
        self.buffer = Some(Buffer::default());
        self.live = Snapshot::new(Arc::default());
    }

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
        let sequence = |s: &Snapshot| match s.events.last() {
            Some(verlet_core::WatchEvent::Sample(sample)) => Some(sample.sequence),
            _ => None,
        };
        let before = sequence(&self.live);
        history.publish(&mut self.live);
        self.revision.set(self.live.total);
        if sequence(&self.live) != before {
            self.updated = Some(web_time::Instant::now());
        }
        self.missing = history.missing;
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
    /// Signal slots in the order this tab first used them. Append only.
    pub nodes: Vec<Node>,
    index: Tree,
    slots: HashMap<NodeRef, Index>,
    summary: Box<Summary>,
    /// Chip and build resources, for a probe session.
    pub peripherals: Option<Box<Peripherals>>,
    pub rows: Vec<Row>,
    pub frozen: bool,
    pub span: u64,
    pub host_offset: u64,
    pub target_offset: u64,
    pub charts: Charts,
    pub compare: crate::reference::Compare,
    pub dragging: Option<u64>,
    /// The guided motor demo sets this on its own workspace.
    pub lesson: Option<Box<crate::onboarding::Lesson>>,
}

impl Workspace {
    pub fn empty(session: impl Into<Session>) -> Result<Self, String> {
        let session = session.into();
        let mut workspace = Self {
            id: session.id().ok_or("Expected a managed session")?,
            board: None,
            trigger: Default::default(),
            nodes: Vec::new(),
            index: Tree::new(session.discovery()),
            slots: HashMap::new(),
            summary: Box::new(Summary::new(&session)),
            peripherals: Peripherals::new(&session).map(Box::new),
            session,
            rows: vec![],
            frozen: false,
            span: 5_000_000,
            host_offset: 0,
            target_offset: 0,
            charts: Charts::default(),
            compare: Default::default(),
            dragging: None,
            lesson: None,
        };
        workspace.sync_actions();
        Ok(workspace)
    }

    pub fn new(session: impl Into<Session>, pump: &Pump) -> Result<Self, String> {
        let mut workspace = Self::empty(session)?;
        let second = if workspace.signals_at("motor.state.command").is_empty() {
            "current"
        } else {
            "command"
        };
        let state: CapabilityId = "motor.state"
            .parse()
            .map_err(|e: verlet_core::Error| e.to_string())?;
        for field in ["speed", second] {
            let index = workspace
                .ensure_signal(&NodeRef::Value {
                    capability: state.clone(),
                    select: vec![Selector::Field(field.into())],
                })
                .ok_or("Demo field unavailable")?;
            workspace.watch(
                index,
                WatchOptions::new(DEMO_RATE_HZ).binding(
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

    /// The capability index of this tab's discovery snapshot.
    pub fn tree_index(&self) -> &Tree {
        &self.index
    }

    /// The slot already allocated for a reference.
    pub fn signal_slot(&self, at: &NodeRef) -> Option<Index> {
        self.slots.get(at).copied()
    }

    /// The slot of a scalar signal, allocated on first use. The reference
    /// resolves by ID and selectors, so no branch has to be open. `None`
    /// unless a subscription or read returns a scalar there. A slot is
    /// permanent: one that went stale is still returned, and
    /// [`Self::watch`] reports why it cannot run.
    pub fn ensure_signal(&mut self, at: &NodeRef) -> Option<Index> {
        if let Some(&slot) = self.slots.get(at) {
            // Nothing holds the old descriptor once the watch has gone.
            if self.nodes[slot].stale.is_some()
                && self.row(slot).is_none()
                && let Some(node) = self.signal_at(at)
            {
                self.nodes[slot] = node;
            }
            return Some(slot);
        }
        let node = self.signal_at(at)?;
        self.nodes.push(node);
        self.slots.insert(at.clone(), self.nodes.len() - 1);
        Some(self.nodes.len() - 1)
    }

    /// The schema node that a watch or a single read of `at` returns.
    pub fn descriptor(&self, at: &NodeRef) -> Option<&Descriptor> {
        let NodeRef::Value { select, .. } = at else {
            return None;
        };
        let Content::Value { capability, .. } = self.index.node(at)?.content else {
            return None;
        };
        primary(capability)?.select(select).ok()
    }

    /// The name of a row that shows no parents: the title of an action, the
    /// shortest label of a signal, or else the whole path.
    pub fn label(&self, at: &NodeRef) -> String {
        if let NodeRef::Action(key) = at {
            return crate::actions::title(*key).to_owned();
        }
        let path = self.index.path(at).unwrap_or_default();
        match self.index.node(at).map(|n| n.content) {
            Some(Content::Value { capability, .. }) => self.summary.label(&path, capability),
            _ => path,
        }
    }

    /// What a slot for `at` would hold, without allocating one.
    pub fn signal_at(&self, at: &NodeRef) -> Option<Node> {
        let NodeRef::Value { select, .. } = at else {
            return None;
        };
        let node = self.index.node(at)?;
        let Content::Value { capability, .. } = node.content else {
            return None;
        };
        let field = primary(capability)?.select(select).ok()?;
        if !matches!(field.ty, Type::Scalar(_)) {
            return None;
        }
        let bindings = self.index.bindings(&capability.id);
        let ready = |b: &Binding| b.status == Availability::Available;
        // A read follows the first route. A later one cannot run in its place.
        let readable = bindings
            .iter()
            .find(|b| b.operation == Operation::Read)
            .is_some_and(ready);
        let read = capability
            .signature(Operation::Read)
            .and_then(|s| s.output());
        let path = self.index.path(at)?;
        Some(Node {
            at: at.clone(),
            signal: Some(Signal {
                label: self.summary.label(&path, capability),
                id: capability.id.clone(),
                selection: select.clone(),
                descriptor: field.clone(),
                readable: readable && read.is_some_and(|d| d.select(select).ok() == Some(field)),
                routes: bindings
                    .iter()
                    .filter(|b| b.operation == Operation::Subscribe && ready(b))
                    .map(|b| b.id.clone())
                    .collect(),
            }),
            path,
            stale: None,
        })
    }

    pub fn rtt_off(&self) -> bool {
        self.index.actions().iter().any(|action| matches!(action,
            SessionAction::ReadRttUp(access) if access.reason() == Some(verlet_core::ActionReason::RttDisabled)))
    }

    /// Whether a row is what the filter asks for, beyond leading to one.
    pub fn matches(&self, filter: Filter, at: &NodeRef) -> bool {
        match (filter, at) {
            // The Console panel picks the channel.
            (_, NodeRef::Action(ActionKey::RttUp { channel: Some(_) })) => false,
            // An off console has its own non-selectable row with a reconnect action.
            (_, NodeRef::Action(ActionKey::RttUp { channel: None })) if self.rtt_off() => false,
            (Filter::All, _) => self.index.node(at).is_some(),
            (Filter::Session, _) => {
                matches!(at, NodeRef::SessionGroup | NodeRef::Action(_))
                    && self.index.node(at).is_some()
            }
            (Filter::Signals, _) => self.descriptor(at).is_some(),
            (Filter::Parameters, _) => matches!(
                self.index.node(at).map(|n| n.content),
                Some(Content::Value { capability, .. }) if is_parameter(capability)
            ),
        }
    }

    /// The catalog paths that lead to a match. `None` if every path does.
    fn hosts(&self, filter: Filter) -> Option<&HashSet<String>> {
        match filter {
            Filter::Signals => Some(&self.summary.hosts),
            Filter::Parameters => Some(&self.summary.tunable),
            Filter::All | Filter::Session => None,
        }
    }

    /// Whether the Browser lists a row: a match, or a path to one.
    pub fn shows(&self, filter: Filter, at: &NodeRef) -> bool {
        self.matches(filter, at)
            || self.hosts(filter).is_some_and(|hosts| match at {
                NodeRef::Group(path) => hosts.contains(path),
                NodeRef::Value { select, .. } if select.is_empty() => matches!(
                    self.index.node(at).map(|n| n.content),
                    Some(Content::Value { capability, .. }) if hosts.contains(&capability.path)
                ),
                _ => false,
            })
    }

    /// Whether the filter leaves rows below this one.
    pub fn branches(&self, filter: Filter, node: &tree::Node<'_>) -> bool {
        node.expandable
            && match (&node.content, &node.at) {
                (Content::Action(_), _) => false,
                (
                    Content::Value {
                        capability,
                        operations,
                    },
                    NodeRef::Value { select, .. },
                ) => {
                    self.hosts(filter)
                        .is_none_or(|h| select.is_empty() && h.contains(&capability.path))
                        || self.matches(filter, &node.at)
                            && operations
                                .iter()
                                .filter_map(|o| o.selected)
                                .any(|d| matches!(d.ty, Type::Record { .. } | Type::Array { .. }))
                }
                _ => true,
            }
    }

    /// Adopts the owner's current session actions. Returns whether the set
    /// of rows changed. Readiness alone does not change it.
    pub fn sync_actions(&mut self) -> bool {
        let actions = self.session.actions().into_vec();
        let keys = |a: &[SessionAction]| a.iter().map(ActionKey::of).collect::<Vec<_>>();
        let changed = keys(&actions) != keys(self.index.actions());
        self.index.set_actions(actions);
        changed
    }

    /// Whether any declaration can be watched or read.
    pub fn has_signals(&self) -> bool {
        self.summary.signals
    }

    /// Every scalar signal that displays `path`, parents before the
    /// declarations below them. For fixed demo paths and old path-based
    /// requests. A reference from the tree names one signal exactly.
    pub fn signals_at(&self, path: &str) -> Vec<NodeRef> {
        let mut found = Vec::new();
        // A literal catalog segment can include an index. Try every
        // declaration prefix, including `a[0]` as well as `a` in `a[0][1]`.
        for end in path
            .match_indices(['.', '['])
            .map(|(i, _)| i)
            .chain([path.len()])
        {
            let Some(group) = self.index.path_group(&path[..end]) else {
                continue;
            };
            let Some(select) = selectors(&path[end..]) else {
                continue;
            };
            for (capability, _) in group.declarations() {
                let at = NodeRef::Value {
                    capability: capability.id.clone(),
                    select: select.clone(),
                };
                let scalar = |d: &Descriptor| matches!(d.ty, Type::Scalar(_));
                if self.descriptor(&at).is_some_and(scalar) {
                    found.push(at);
                }
            }
        }
        found
    }

    /// The slot of the first signal at a display path, for demo presets.
    #[cfg(any(feature = "mock", test))]
    pub fn slot_by_path(&mut self, path: &str) -> Option<Index> {
        let at = self.signals_at(path).into_iter().next()?;
        self.ensure_signal(&at)
    }

    /// Adopts the session's current discovery snapshot. Slots keep their
    /// numbers. One whose field is gone or has another type or unit keeps
    /// the descriptor of its history and cannot start a new watch.
    pub fn refresh_catalog(&mut self) {
        self.index = Tree::new(self.session.discovery());
        self.sync_actions();
        *self.summary = Summary::new(&self.session);
        self.peripherals = Peripherals::new(&self.session).map(Box::new);
        for slot in 0..self.nodes.len() {
            let current = self.signal_at(&self.nodes[slot].at);
            let held = self.row(slot).is_some();
            let node = &mut self.nodes[slot];
            let old = node.signal.as_mut().expect("slots hold scalars");
            let reason = match current {
                Some(new) => {
                    let found = new.signal.as_ref().expect("resolved scalar");
                    let same = found.descriptor.ty == old.descriptor.ty
                        && found.descriptor.unit == old.descriptor.unit;
                    if same || !held {
                        *node = new;
                        continue;
                    }
                    old.label = found.label.clone();
                    "The catalog now declares another type or unit here. Remove the watch to use it."
                }
                None => "The catalog no longer has this field.",
            };
            old.readable = false;
            old.routes.clear();
            node.stale = Some(reason.into());
        }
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
        let node = &self.nodes[index];
        if let Some(reason) = &node.stale {
            return Err(reason.clone());
        }
        let signal = node.signal.as_ref().ok_or("Select a scalar")?;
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
            updated: None,
            live: Snapshot::new(Arc::default()),
            revision: rxui::Value::default(),
            frozen: None,
            failure: None,
            missing: 0,
            buffer: Some(pump.subscribe(watch)?),
        })
    }

    /// The source that a watch with these options would plot, without starting it.
    pub fn plot_source(&self, at: &NodeRef, options: &WatchOptions) -> Result<Source, String> {
        let slot = self.signal_slot(at);
        if let Some(reason) = slot.and_then(|i| self.nodes[i].stale.as_ref()) {
            return Err(reason.clone());
        }
        let signal = self
            .signal_at(at)
            .and_then(|node| node.signal)
            .ok_or("Select a scalar")?;
        let bindings = self.index.bindings(&signal.id);
        if signal.readable && !bindings.iter().any(|b| b.operation == Operation::Subscribe) {
            return Err(
                "This value has no live stream. Select it in Browser and choose Read once.".into(),
            );
        }
        let route = options
            .resolve(&signal.id, bindings)
            .map_err(|e| e.to_string())?;
        Ok(Source {
            // Only an allocated slot can already be on a chart.
            id: SignalId::Raw(slot.unwrap_or(Index::MAX)),
            clock: route.subscription.ok_or("No subscribe binding")?.clock,
            unit: signal.descriptor.unit,
        })
    }

    pub fn watch(
        &mut self,
        index: Index,
        options: WatchOptions,
        plot: bool,
        pump: &Pump,
    ) -> Result<(), String> {
        let edit: Option<fn(Source) -> Edit> = plot.then_some(Edit::Plot);
        self.start(index, options, edit, pump)
    }

    /// Watches a signal and adds it to `to`, or to a new chart. A refused
    /// placement starts nothing.
    pub fn watch_on(
        &mut self,
        index: Index,
        options: WatchOptions,
        to: Option<ChartId>,
        pump: &Pump,
    ) -> Result<(), String> {
        let source = self.plot_source(&self.nodes[index].at, &options)?;
        self.charts.check_plots(vec![source], to)?;
        self.start(index, options, Some(|s| Edit::Place(s, to)), pump)
    }

    fn start(
        &mut self,
        index: Index,
        options: WatchOptions,
        edit: Option<impl Fn(Source) -> Edit>,
        pump: &Pump,
    ) -> Result<(), String> {
        if let Some(row) = self.row(index)
            && row.running()
            && row.options == options
        {
            if let Some(edit) = edit {
                self.charts.edit(edit(self.source(row)))?;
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
        if let Some(edit) = edit {
            self.charts.edit(edit(self.source(&replacement)))?;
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
        if self.lesson.as_ref().is_some_and(|l| l.settling()) {
            return;
        }
        if self.frozen {
            self.follow()
        } else {
            self.freeze()
        }
    }
}
