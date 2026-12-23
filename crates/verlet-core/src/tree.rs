//! One browsable view of a catalog and the session actions beside it.
//!
//! A [`Tree`] indexes declarations by display path and by ID. It answers
//! lookups from catalog metadata and cached session facts only. It holds no
//! session, so building, expanding and searching cannot reach a target.
//!
//! A [`NodeRef`] identifies a row. Display paths group rows and never
//! identify a value: two declarations can share one path, and a record field
//! can display the same path as another declaration.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::ops::Range;
use std::sync::Arc;

use crate::{
    Binding, Capability, CapabilityId, Descriptor, RTT_CHANNEL_LIMIT, Selector, SessionAction,
    Signature, Type,
};

/// Suggested number of array elements to request per page.
pub const ARRAY_PAGE: usize = 64;

/// Name and display path of the built-in group that holds session actions.
pub const SESSION_GROUP: &str = "Session";

/// Identifies one row within one session.
///
/// A value is its capability ID with typed selectors. An empty selection
/// names the whole capability. Never parse a display path to make one.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum NodeRef {
    /// A catalog path that groups rows. It names no value.
    Group(String),
    /// The built-in group of session actions. A catalog group with the
    /// same name stays a [`Self::Group`].
    SessionGroup,
    /// A declaration, or one field or element of its value.
    Value {
        /// The declaration that owns the value.
        capability: CapabilityId,
        /// Field and index steps below the whole value.
        select: Vec<Selector>,
    },
    /// A session action, outside the typed catalog.
    Action(ActionKey),
}

impl NodeRef {
    /// The whole value of one declaration.
    pub fn capability(id: CapabilityId) -> Self {
        Self::Value {
            capability: id,
            select: Vec::new(),
        }
    }
}

/// Identifies a session action across status updates. Readiness, effects
/// and sharing come from the [`SessionAction`] it resolves to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ActionKey {
    /// A picker of shared histories of this kind.
    History(crate::HistoryKind),
    /// RTT up channels. No channel names the channel picker.
    RttUp {
        /// One up channel by index.
        channel: Option<u32>,
    },
    /// The receive-only serial console.
    Serial,
    /// The task trace reader.
    TaskTrace,
    /// Probe diagnostics.
    Probe,
    /// Firmware link diagnostics.
    Link,
    /// Firmware identity and health.
    Firmware,
}

impl ActionKey {
    /// The key of an action. RTT maps to the channel picker.
    pub fn of(action: &SessionAction) -> Self {
        match action {
            SessionAction::ReadRttUp(_) => Self::RttUp { channel: None },
            SessionAction::ReadSerial { .. } => Self::Serial,
            SessionAction::ReadHistory { kind, .. } => Self::History(*kind),
            SessionAction::StartTaskTrace(_) => Self::TaskTrace,
            SessionAction::InspectProbe => Self::Probe,
            SessionAction::InspectLink => Self::Link,
            SessionAction::InspectFirmware => Self::Firmware,
        }
    }
}

/// What a row stands for, borrowed from the tree.
#[derive(Clone, Debug, PartialEq)]
pub enum Content<'a> {
    /// A catalog group or the session group.
    Group,
    /// A declaration or a selection within it.
    Value {
        /// The declaration that owns the value.
        capability: &'a Capability,
        /// Operations whose schema contains the selection, in declaration
        /// order. The whole capability lists every operation.
        operations: Vec<OperationView<'a>>,
    },
    /// A session action. An RTT channel carries the RTT action.
    Action(&'a SessionAction),
}

/// One operation of a capability as seen from a selection.
#[derive(Clone, Debug, PartialEq)]
pub struct OperationView<'a> {
    /// The full contract of the operation.
    pub signature: &'a Signature,
    /// The descriptor at the selection: the read or subscription output or
    /// the write input. `None` for a procedure, which has two.
    pub selected: Option<&'a Descriptor>,
    /// Routes for this operation in catalog order. Empty when unbound.
    pub bindings: Vec<&'a Binding>,
}

impl<'a> OperationView<'a> {
    /// The route a session follows for a read, write or invocation: the
    /// first binding, whatever its status. A later binding cannot run a
    /// request that this one blocks. Preview a subscription with
    /// [`WatchOptions::resolve`](crate::WatchOptions::resolve) and
    /// [`Tree::bindings`] instead.
    pub fn route(&self) -> Option<&'a Binding> {
        self.bindings.first().copied()
    }
}

/// A row with the metadata needed to draw it.
#[derive(Clone, Debug, PartialEq)]
pub struct Node<'a> {
    /// The reference that resolved to this row.
    pub at: NodeRef,
    /// The last path segment, field name or `[index]`. Siblings can share it.
    pub name: Cow<'a, str>,
    /// Group, value or action metadata.
    pub content: Content<'a>,
    /// Whether [`Tree::children`] has rows below this one.
    pub expandable: bool,
}

/// One page of references in stable order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Page {
    /// The rows inside the requested range.
    pub items: Vec<NodeRef>,
    /// Rows exist after this page.
    pub more: bool,
}

/// One catalog path of the index: its declarations and the paths below it.
/// The CLI prints this grouping. A browser uses [`Tree::children`].
#[derive(Clone, Copy)]
pub struct PathGroup<'a> {
    tree: &'a Tree,
    index: usize,
}

impl<'a> PathGroup<'a> {
    /// The last segment. Empty for the root.
    pub fn name(&self) -> &'a str {
        self.node().name()
    }

    /// The dotted path from the root. Empty for the root.
    pub fn path(&self) -> &'a str {
        &self.node().path
    }

    /// Every declaration at exactly this path, in declaration order.
    pub fn declarations(&self) -> impl Iterator<Item = (&'a Capability, &'a [Binding])> + use<'a> {
        let tree = self.tree;
        self.node().declarations.iter().map(move |&entry| {
            let entry = &tree.entries[entry];
            (&entry.capability, entry.bindings.as_slice())
        })
    }

    /// The paths one segment below, in order of first declaration.
    pub fn children(&self) -> impl Iterator<Item = PathGroup<'a>> + use<'a> {
        let tree = self.tree;
        self.node()
            .children
            .iter()
            .map(move |&index| PathGroup { tree, index })
    }

    fn node(&self) -> &'a PathNode {
        &self.tree.paths[self.index]
    }
}

impl std::fmt::Debug for PathGroup<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("PathGroup").field(&self.path()).finish()
    }
}

const ROOT: usize = 0;

#[derive(Debug)]
struct Entry {
    capability: Capability,
    bindings: Vec<Binding>,
    /// Lowercase ID and display path, for search.
    id: String,
    path: String,
    /// Position of the display path in the index.
    at: usize,
}

impl Entry {
    fn root(&self) -> NodeRef {
        NodeRef::capability(self.capability.id.clone())
    }

    /// The descriptors at a selection across the value operations.
    /// Procedure arguments and results create no fields.
    fn shapes<'a>(&'a self, select: &[Selector]) -> impl Iterator<Item = &'a Descriptor> {
        self.capability
            .operations
            .iter()
            .filter_map(value_schema)
            .filter_map(move |schema| schema.select(select).ok())
    }

    fn resolves(&self, select: &[Selector]) -> bool {
        select.is_empty() || self.shapes(select).next().is_some()
    }
}

fn value_schema(signature: &Signature) -> Option<&Descriptor> {
    match signature {
        Signature::Read(value) | Signature::Subscribe(value) | Signature::Write(value) => {
            Some(value)
        }
        Signature::Invoke { .. } => None,
    }
}

#[derive(Debug)]
struct PathNode {
    path: Arc<str>,
    /// Byte offset of the last segment in `path`.
    name: usize,
    parent: usize,
    children: Vec<usize>,
    declarations: Vec<usize>,
}

impl PathNode {
    fn name(&self) -> &str {
        &self.path[self.name..]
    }

    /// Whether the children hang below a group row. A single declaration
    /// hosts them itself. Several declarations never own them.
    fn is_group(&self) -> bool {
        !self.children.is_empty() && self.declarations.len() != 1
    }
}

/// The steps one level below a selection, merged across its operations.
struct Steps<'a> {
    fields: Vec<&'a str>,
    /// Largest declared array bound.
    indices: usize,
}

impl<'a> Steps<'a> {
    fn of(shapes: impl IntoIterator<Item = &'a Descriptor>) -> Self {
        let mut steps = Self {
            fields: Vec::new(),
            indices: 0,
        };
        let mut seen = HashSet::new();
        for shape in shapes {
            match &shape.ty {
                Type::Record { fields, .. } => steps.fields.extend(
                    fields
                        .iter()
                        .map(|field| field.name.as_str())
                        .filter(|name| seen.insert(*name)),
                ),
                Type::Array { length, .. } => steps.indices = steps.indices.max(length.maximum()),
                Type::Scalar(_) | Type::InvocationId => {}
            }
        }
        steps
    }
}

/// Collects one page from a sequence without building the rows before it.
struct Pager {
    skip: usize,
    take: usize,
    page: Page,
}

impl Pager {
    fn new(range: Range<usize>) -> Self {
        Self {
            skip: range.start,
            take: range.end.saturating_sub(range.start),
            page: Page::default(),
        }
    }

    /// The page is complete and at least one more row exists.
    fn done(&self) -> bool {
        self.page.more
    }

    fn push(&mut self, row: impl FnOnce() -> NodeRef) {
        if self.skip > 0 {
            self.skip -= 1;
        } else if self.page.items.len() < self.take {
            self.page.items.push(row());
        } else {
            self.page.more = true;
        }
    }

    /// Adds a run of `count` indexed rows by arithmetic on the range.
    fn run(&mut self, count: usize, row: impl Fn(usize) -> NodeRef) {
        let start = self.skip.min(count);
        self.skip -= start;
        let room = self.take - self.page.items.len();
        let end = start.saturating_add(room).min(count);
        self.page.items.extend((start..end).map(row));
        self.page.more |= end < count;
    }
}

/// An owned index over one discovery snapshot and the current actions.
///
/// The tree owns one copy of the catalog metadata. References, pages and
/// search results borrow nothing, so a client can keep them beside the tree.
/// Rebuild the tree for a new snapshot. Replace the actions in place.
#[derive(Debug)]
pub struct Tree {
    entries: Vec<Entry>,
    by_id: HashMap<CapabilityId, usize>,
    /// Index 0 is the root, which has no path.
    paths: Vec<PathNode>,
    by_path: HashMap<Arc<str>, usize>,
    actions: Vec<SessionAction>,
}

impl Tree {
    /// Indexes groups and declarations in catalog order, with no actions.
    /// Schemas stay unexpanded. A later declaration that repeats an ID is
    /// ignored. A [`Catalog`](crate::Catalog) never has one.
    pub fn new<'a>(catalog: impl IntoIterator<Item = (&'a Capability, &'a [Binding])>) -> Self {
        let mut tree = Self {
            entries: Vec::new(),
            by_id: HashMap::new(),
            paths: vec![PathNode {
                path: "".into(),
                name: 0,
                parent: ROOT,
                children: Vec::new(),
                declarations: Vec::new(),
            }],
            by_path: HashMap::new(),
            actions: Vec::new(),
        };
        for (capability, bindings) in catalog {
            if tree.by_id.contains_key(&capability.id) {
                continue;
            }
            let mut at = ROOT;
            let mut start = 0;
            for segment in capability.path.split('.') {
                let end = start + segment.len();
                let prefix = &capability.path[..end];
                at = match tree.by_path.get(prefix) {
                    Some(&index) => index,
                    None => {
                        let index = tree.paths.len();
                        let path: Arc<str> = prefix.into();
                        tree.paths.push(PathNode {
                            path: path.clone(),
                            name: start,
                            parent: at,
                            children: Vec::new(),
                            declarations: Vec::new(),
                        });
                        tree.paths[at].children.push(index);
                        tree.by_path.insert(path, index);
                        index
                    }
                };
                start = end + 1;
            }
            let entry = tree.entries.len();
            tree.paths[at].declarations.push(entry);
            tree.by_id.insert(capability.id.clone(), entry);
            tree.entries.push(Entry {
                id: capability.id.as_str().to_lowercase(),
                path: capability.path.to_lowercase(),
                capability: capability.clone(),
                bindings: bindings.to_vec(),
                at,
            });
        }
        tree
    }

    /// Replaces the session actions. The catalog index is untouched, so
    /// value and group references keep resolving as before.
    pub fn set_actions(&mut self, actions: Vec<SessionAction>) {
        self.actions = actions;
    }

    /// The current session actions in declaration order.
    pub fn actions(&self) -> &[SessionAction] {
        &self.actions
    }

    /// Every binding of a declaration, as
    /// [`WatchOptions::resolve`](crate::WatchOptions::resolve) takes them.
    /// Empty for an unknown ID.
    pub fn bindings(&self, capability: &CapabilityId) -> &[Binding] {
        self.entry(capability)
            .map_or(&[], |entry| entry.bindings.as_slice())
    }

    /// The root of the path index, for clients that print by path.
    pub fn root(&self) -> PathGroup<'_> {
        PathGroup {
            tree: self,
            index: ROOT,
        }
    }

    /// A literal catalog path, including every declaration that shares
    /// it. Brackets in the path are part of the name here, so a client
    /// can check both literal and indexed interpretations of a label.
    pub fn path_group(&self, path: &str) -> Option<PathGroup<'_>> {
        Some(PathGroup {
            tree: self,
            index: *self.by_path.get(path)?,
        })
    }

    /// Resolves a reference directly, whether or not a client expanded its
    /// parent. `None` for an unknown ID, a selection that no operation
    /// schema contains, a path that is no group and an absent action.
    ///
    /// An RTT channel below [`RTT_CHANNEL_LIMIT`] resolves once the
    /// attachment has RTT, before any read has observed it.
    pub fn node(&self, at: &NodeRef) -> Option<Node<'_>> {
        let (name, content, expandable) = match at {
            NodeRef::Group(path) => {
                let node = &self.paths[self.group(path)?];
                (Cow::Borrowed(node.name()), Content::Group, true)
            }
            NodeRef::SessionGroup => {
                if self.actions.is_empty() {
                    return None;
                }
                (Cow::Borrowed(SESSION_GROUP), Content::Group, true)
            }
            NodeRef::Value { capability, select } => {
                let entry = self.entry(capability)?;
                let operations = self.operations(entry, select);
                if operations.is_empty() && !select.is_empty() {
                    return None;
                }
                // Inspecting a collapsed row need not merge its field names.
                let expandable = (select.is_empty() && self.hosts(entry))
                    || operations
                        .iter()
                        .filter_map(|view| view.selected)
                        .any(|d| match &d.ty {
                            Type::Record { fields, .. } => !fields.is_empty(),
                            Type::Array { length, .. } => length.maximum() != 0,
                            Type::Scalar(_) | Type::InvocationId => false,
                        });
                let name = match select.last() {
                    None => Cow::Borrowed(self.paths[entry.at].name()),
                    Some(step) => Cow::Owned(step.to_string()),
                };
                let capability = &entry.capability;
                let content = Content::Value {
                    capability,
                    operations,
                };
                (name, content, expandable)
            }
            NodeRef::Action(key) => {
                let action = self.action(*key)?;
                let (name, expandable) = match (key, action) {
                    (
                        ActionKey::RttUp {
                            channel: Some(channel),
                        },
                        _,
                    ) => (Cow::Owned(format!("[{channel}]")), false),
                    (_, SessionAction::ReadRttUp(rtt)) => (
                        Cow::Borrowed(action.name()),
                        rtt.channels().next().is_some(),
                    ),
                    _ => (Cow::Borrowed(action.name()), false),
                };
                (name, Content::Action(action), expandable)
            }
        };
        Some(Node {
            at: at.clone(),
            name,
            content,
            expandable,
        })
    }

    /// The row that lists this one among its children. `None` at the top
    /// level and for a reference that does not resolve.
    pub fn parent(&self, at: &NodeRef) -> Option<NodeRef> {
        match at {
            NodeRef::Group(path) => self.host(self.paths[self.group(path)?].parent),
            NodeRef::SessionGroup => None,
            NodeRef::Value { capability, select } => {
                let entry = self.entry(capability).filter(|e| e.resolves(select))?;
                match select.split_last() {
                    None => self.host(self.paths[entry.at].parent),
                    Some((_, above)) => Some(NodeRef::Value {
                        capability: capability.clone(),
                        select: above.to_vec(),
                    }),
                }
            }
            NodeRef::Action(key) => {
                self.action(*key)?;
                Some(match key {
                    ActionKey::RttUp { channel: Some(_) } => {
                        NodeRef::Action(ActionKey::RttUp { channel: None })
                    }
                    _ => NodeRef::SessionGroup,
                })
            }
        }
    }

    /// Zero-based row under [`Self::parent`], for revealing a selection
    /// without walking preceding pages. Returns `None` for an unlisted
    /// reference, including an RTT channel that has not been observed.
    pub fn position(&self, at: &NodeRef) -> Option<usize> {
        let (path, declaration) = match at {
            NodeRef::Value { capability, select } => {
                let entry = self.entry(capability)?;
                if let Some((step, above)) = select.split_last() {
                    if !entry.resolves(select) {
                        return None;
                    }
                    let steps = Steps::of(entry.shapes(above));
                    return match step {
                        Selector::Field(name) => steps.fields.iter().position(|f| *f == name),
                        Selector::Index(i) => steps.fields.len().checked_add(*i),
                    };
                }
                (entry.at, Some(capability))
            }
            NodeRef::Group(path) => (self.group(path)?, None),
            NodeRef::SessionGroup if !self.actions.is_empty() => (ROOT, None),
            NodeRef::SessionGroup => return None,
            NodeRef::Action(key) => {
                if let ActionKey::RttUp {
                    channel: Some(channel),
                } = key
                {
                    let SessionAction::ReadRttUp(rtt) = self.action(*key)? else {
                        return None;
                    };
                    return rtt.channels().position(|c| c == *channel);
                }
                return self.actions.iter().position(|a| ActionKey::of(a) == *key);
            }
        };
        let parent = &self.paths[self.paths[path].parent];
        // Schema children precede the declarations nested below their host.
        let mut offset = if let &[host] = parent.declarations.as_slice() {
            let steps = Steps::of(self.entries[host].shapes(&[]));
            steps.fields.len().checked_add(steps.indices)?
        } else {
            0
        };
        for &sibling in &parent.children {
            let node = &self.paths[sibling];
            if sibling == path {
                let within = match declaration {
                    Some(id) => node
                        .declarations
                        .iter()
                        .position(|&i| self.entries[i].capability.id == *id)?,
                    None => node.declarations.len(),
                };
                return offset.checked_add(within);
            }
            offset = offset.checked_add(node.declarations.len() + usize::from(node.is_group()))?;
        }
        // The Session group follows all catalog rows at the root.
        Some(offset)
    }

    /// The display path, with fields and indices for a selection. Two
    /// references can share one. `None` for a reference that does not resolve.
    pub fn path(&self, at: &NodeRef) -> Option<String> {
        match at {
            NodeRef::Group(path) => self.group(path).map(|_| path.clone()),
            NodeRef::SessionGroup => (!self.actions.is_empty()).then(|| SESSION_GROUP.into()),
            NodeRef::Value { capability, select } => {
                let entry = self.entry(capability).filter(|e| e.resolves(select))?;
                let mut path = entry.capability.path.clone();
                for step in select {
                    if matches!(step, Selector::Field(_)) {
                        path.push('.');
                    }
                    let _ = write!(path, "{step}");
                }
                Some(path)
            }
            NodeRef::Action(key) => Some(action_path(self.action(*key)?, *key)),
        }
    }

    /// One page of the rows below `parent`, or of the top level.
    ///
    /// A value lists its schema steps first: fields in schema order, merged
    /// across its operations, then array indices up to the declared bound.
    /// The single declaration at a path then lists the declarations below
    /// that path. Paths appear in order of first declaration. The top level
    /// ends with the session group when the session has actions.
    ///
    /// The range bounds the work. An array is never enumerated beyond it,
    /// so request [`ARRAY_PAGE`] rows at a time and continue while
    /// [`Page::more`] is set. A leaf or unknown parent has no rows.
    pub fn children(&self, parent: Option<&NodeRef>, range: Range<usize>) -> Page {
        let mut pager = Pager::new(range);
        match parent {
            None => {
                self.rows_below(ROOT, &mut pager);
                if !self.actions.is_empty() {
                    pager.push(|| NodeRef::SessionGroup);
                }
            }
            Some(NodeRef::Group(path)) => {
                if let Some(index) = self.group(path) {
                    self.rows_below(index, &mut pager);
                }
            }
            Some(NodeRef::SessionGroup) => {
                for action in &self.actions {
                    pager.push(|| NodeRef::Action(ActionKey::of(action)));
                }
            }
            Some(NodeRef::Value { capability, select }) => {
                let Some(entry) = self.entry(capability) else {
                    return pager.page;
                };
                let steps = Steps::of(entry.shapes(select));
                let below = |step| {
                    let mut select = select.clone();
                    select.push(step);
                    NodeRef::Value {
                        capability: capability.clone(),
                        select,
                    }
                };
                for name in steps.fields {
                    pager.push(|| below(Selector::Field(name.to_owned())));
                }
                pager.run(steps.indices, |index| below(Selector::Index(index)));
                if select.is_empty() && self.hosts(entry) {
                    self.rows_below(entry.at, &mut pager);
                }
            }
            Some(NodeRef::Action(ActionKey::RttUp { channel: None })) => {
                if let Some(SessionAction::ReadRttUp(rtt)) =
                    self.action(ActionKey::RttUp { channel: None })
                {
                    for channel in rtt.channels() {
                        pager.push(|| {
                            NodeRef::Action(ActionKey::RttUp {
                                channel: Some(channel),
                            })
                        });
                    }
                }
            }
            Some(NodeRef::Action(_)) => {}
        }
        pager.page
    }

    /// One page of matches in tree order. An empty query matches nothing.
    ///
    /// Each term between spaces must occur in the capability ID or in the
    /// display path, ignoring case. The search walks record fields that no
    /// client expanded and visits an array's element schema once.
    ///
    /// - Only the shallowest match on a schema branch is a hit. A matching
    ///   record is one hit, not one per field. Groups are never hits: a
    ///   term in a group path also occurs in every path below it.
    /// - A term without an index, such as `motors.speed`, can match a field
    ///   of an array element. The hit is the array. [`Self::search_hint`]
    ///   names the field.
    /// - A term with complete indices, such as `motors[3].speed`, selects
    ///   that element. An index beyond the declared bound matches nothing.
    ///   A term can leave out the index of another array on the path. The
    ///   hit is then the outermost array without an index.
    /// - A session action matches by its display path, such as
    ///   `Session.read_rtt_up`.
    pub fn search(&self, query: &str, range: Range<usize>) -> Page {
        self.search_where(query, range, |_| true)
    }

    /// Like [`Self::search`], counting only the matches that `accept` keeps.
    /// The range pages those, so a filter never leaves a page short.
    pub fn search_where(
        &self,
        query: &str,
        range: Range<usize>,
        accept: impl Fn(&NodeRef) -> bool,
    ) -> Page {
        let terms = terms(query);
        let mut pager = Pager::new(range);
        if terms.is_empty() {
            return pager.page;
        }
        let below = |index: usize| self.paths[index].children.iter().rev().copied();
        let mut pending: Vec<_> = below(ROOT).collect();
        while let Some(index) = pending.pop() {
            for &entry in &self.paths[index].declarations {
                let entry = &self.entries[entry];
                Walk::new(entry, &terms).run(&mut |select, _| {
                    let at = NodeRef::Value {
                        capability: entry.capability.id.clone(),
                        select,
                    };
                    if accept(&at) {
                        pager.push(|| at);
                    }
                    !pager.done()
                });
                if pager.done() {
                    return pager.page;
                }
            }
            pending.extend(below(index));
        }
        for action in &self.actions {
            let key = ActionKey::of(action);
            let matches = |key| {
                contains_all(&action_path(action, key).to_lowercase(), &terms)
                    && accept(&NodeRef::Action(key))
            };
            if matches(key) {
                pager.push(|| NodeRef::Action(key));
            } else if let SessionAction::ReadRttUp(rtt) = action {
                for channel in rtt.channels() {
                    let key = ActionKey::RttUp {
                        channel: Some(channel),
                    };
                    if matches(key) {
                        pager.push(|| NodeRef::Action(key));
                    }
                }
            }
        }
        pager.page
    }

    /// The element field that made an array a hit of [`Self::search`], as a
    /// path below the element, such as `speed` or `pid.kp`. `None` when the
    /// query matches `at` itself or not at all.
    pub fn search_hint(&self, at: &NodeRef, query: &str) -> Option<String> {
        let NodeRef::Value { capability, select } = at else {
            return None;
        };
        let terms = terms(query);
        if terms.is_empty() {
            return None;
        }
        let mut found = None;
        Walk::new(self.entry(capability)?, &terms).run(&mut |hit, hint| {
            if hit == *select {
                found = hint;
            }
            found.is_none()
        });
        found
    }

    fn entry(&self, id: &CapabilityId) -> Option<&Entry> {
        self.by_id.get(id).map(|&index| &self.entries[index])
    }

    fn group(&self, path: &str) -> Option<usize> {
        let index = *self.by_path.get(path)?;
        self.paths[index].is_group().then_some(index)
    }

    /// The row that lists the children of a path. `None` for the root.
    fn host(&self, index: usize) -> Option<NodeRef> {
        let node = &self.paths[index];
        match node.declarations.as_slice() {
            _ if index == ROOT => None,
            &[only] => Some(self.entries[only].root()),
            _ => Some(NodeRef::Group(node.path.to_string())),
        }
    }

    /// Whether a declaration lists the declarations below its path.
    fn hosts(&self, entry: &Entry) -> bool {
        let node = &self.paths[entry.at];
        node.declarations.len() == 1 && !node.children.is_empty()
    }

    /// The rows of every path one segment below `index`: the declarations
    /// at each path, then a group when no single declaration hosts its
    /// children.
    fn rows_below(&self, index: usize, pager: &mut Pager) {
        for &child in &self.paths[index].children {
            let node = &self.paths[child];
            for &entry in &node.declarations {
                pager.push(|| self.entries[entry].root());
            }
            if node.is_group() {
                pager.push(|| NodeRef::Group(node.path.to_string()));
            }
            if pager.done() {
                return;
            }
        }
    }

    fn operations<'a>(&'a self, entry: &'a Entry, select: &[Selector]) -> Vec<OperationView<'a>> {
        let capability = &entry.capability;
        capability
            .operations
            .iter()
            .filter_map(|signature| {
                let selected = match value_schema(signature) {
                    Some(schema) => Some(schema.select(select).ok()?),
                    None if select.is_empty() => None,
                    None => return None,
                };
                let operation = signature.operation();
                Some(OperationView {
                    signature,
                    selected,
                    bindings: entry
                        .bindings
                        .iter()
                        .filter(|binding| binding.operation == operation)
                        .collect(),
                })
            })
            .collect()
    }

    fn action(&self, key: ActionKey) -> Option<&SessionAction> {
        let group = match key {
            ActionKey::RttUp { channel } => {
                if channel.is_some_and(|channel| channel >= RTT_CHANNEL_LIMIT) {
                    return None;
                }
                ActionKey::RttUp { channel: None }
            }
            other => other,
        };
        self.actions
            .iter()
            .find(|action| ActionKey::of(action) == group)
    }
}

fn action_path(action: &SessionAction, key: ActionKey) -> String {
    let mut path = format!("{SESSION_GROUP}.{}", action.name());
    if let ActionKey::History(kind) = key {
        let _ = write!(path, ".{kind}");
    }
    if let ActionKey::RttUp {
        channel: Some(channel),
    } = key
    {
        let _ = write!(path, "[{channel}]");
    }
    path
}

/// One lowercase search term, split around its complete `[index]` groups.
struct Term {
    text: String,
    /// The text before, between and after the indices.
    chunks: Vec<String>,
    indices: Vec<usize>,
}

fn terms(query: &str) -> Vec<Term> {
    query
        .split_whitespace()
        .map(|term| {
            let text = term.to_lowercase();
            let mut chunks = Vec::new();
            let mut chunk = String::new();
            let mut indices = Vec::new();
            let mut rest = text.as_str();
            while let Some(open) = rest.find('[') {
                let after = &rest[open + 1..];
                let digits = after.bytes().take_while(u8::is_ascii_digit).count();
                match after[..digits].parse() {
                    Ok(index) if after[digits..].starts_with(']') => {
                        chunk.push_str(&rest[..open]);
                        chunks.push(std::mem::take(&mut chunk));
                        indices.push(index);
                        rest = &after[digits + 1..];
                    }
                    _ => {
                        chunk.push_str(&rest[..=open]);
                        rest = after;
                    }
                }
            }
            chunk.push_str(rest);
            chunks.push(chunk);
            Term {
                text,
                chunks,
                indices,
            }
        })
        .collect()
}

fn contains_all(text: &str, terms: &[Term]) -> bool {
    terms.iter().all(|term| text.contains(&term.text))
}

enum Step<'a> {
    Field(&'a str),
    /// Any element of an array. The matching [`Slot`] has the same rank.
    Element,
}

/// One array on the way to the current schema node.
struct Slot {
    /// Byte offset in the implicit path where the index would stand.
    at: usize,
    /// Largest declared bound across the operations.
    bound: usize,
}

/// A search through the schema of one declaration.
struct Walk<'a> {
    entry: &'a Entry,
    /// The terms that the capability ID does not already satisfy.
    terms: Vec<&'a Term>,
    /// Lowercase display path of the current node, without indices.
    text: String,
    steps: Vec<Step<'a>>,
    slots: Vec<Slot>,
    /// Arrays already reported for a match inside their element.
    reported: Vec<Vec<Selector>>,
}

/// Receives a selection and, for an array that stands for a field of its
/// element, that field. Returns whether to continue.
type Emit<'e> = dyn FnMut(Vec<Selector>, Option<String>) -> bool + 'e;

impl<'a> Walk<'a> {
    fn new(entry: &'a Entry, terms: &'a [Term]) -> Self {
        Self {
            entry,
            terms: terms
                .iter()
                .filter(|term| !entry.id.contains(&term.text))
                .collect(),
            text: entry.path.clone(),
            steps: Vec::new(),
            slots: Vec::new(),
            reported: Vec::new(),
        }
    }

    fn run(mut self, emit: &mut Emit<'_>) {
        let shapes: Vec<_> = self.entry.shapes(&[]).collect();
        self.visit(&shapes, emit);
    }

    fn visit(&mut self, shapes: &[&'a Descriptor], emit: &mut Emit<'_>) -> bool {
        if let Some(indices) = self.matched() {
            return self.report(&indices, emit);
        }
        let steps = Steps::of(shapes.iter().copied());
        for (position, name) in steps.fields.into_iter().enumerate() {
            // Operations usually share one layout, so try the same position first.
            let below: Vec<_> = shapes
                .iter()
                .filter_map(|shape| match &shape.ty {
                    Type::Record { fields, .. } => fields
                        .get(position)
                        .filter(|field| field.name == name)
                        .or_else(|| fields.iter().find(|field| field.name == name)),
                    _ => None,
                })
                .map(|field| &field.value)
                .collect();
            let length = self.text.len();
            self.text.push('.');
            self.text.extend(name.chars().flat_map(char::to_lowercase));
            self.steps.push(Step::Field(name));
            let proceed = self.visit(&below, emit);
            self.steps.pop();
            self.text.truncate(length);
            if !proceed {
                return false;
            }
        }
        if steps.indices > 0 {
            let below: Vec<_> = shapes
                .iter()
                .filter_map(|shape| match &shape.ty {
                    Type::Array { element, .. } => Some(element.as_ref()),
                    _ => None,
                })
                .collect();
            self.slots.push(Slot {
                at: self.text.len(),
                bound: steps.indices,
            });
            self.steps.push(Step::Element);
            let proceed = self.visit(&below, emit);
            self.steps.pop();
            self.slots.pop();
            if !proceed {
                return false;
            }
        }
        true
    }

    /// The index each term requires per slot, if every term matches here.
    fn matched(&self) -> Option<Vec<Option<usize>>> {
        let mut indices = vec![None; self.slots.len()];
        for term in &self.terms {
            if !self.text.contains(&term.text) && !self.align(term, &mut indices) {
                return None;
            }
        }
        Some(indices)
    }

    /// Places the indices of a term on consecutive slots so that its text
    /// lines up with the path around them.
    fn align(&self, term: &Term, indices: &mut [Option<usize>]) -> bool {
        let count = term.indices.len();
        if count == 0 || count > self.slots.len() {
            return false;
        }
        'first: for first in 0..=self.slots.len() - count {
            let slots = &self.slots[first..first + count];
            // Consecutive dimensions share a text position. An invalid
            // outer index must never silently become an inner index.
            if first > 0 && self.slots[first - 1].at == slots[0].at {
                continue;
            }
            if !self.text[..slots[0].at].ends_with(&term.chunks[0])
                || !self.text[slots[count - 1].at..].starts_with(&term.chunks[count])
            {
                continue;
            }
            for (pair, chunk) in slots.windows(2).zip(&term.chunks[1..]) {
                if self.text[pair[0].at..pair[1].at] != **chunk {
                    continue 'first;
                }
            }
            let free = slots.iter().zip(&term.indices).zip(&indices[first..]).all(
                |((slot, index), taken)| {
                    *index < slot.bound && taken.is_none_or(|taken| taken == *index)
                },
            );
            if free {
                for (taken, index) in indices[first..].iter_mut().zip(&term.indices) {
                    *taken = Some(*index);
                }
                return true;
            }
        }
        false
    }

    /// Reports the current node, or the outermost array whose element was
    /// left open. Returns whether to continue.
    fn report(&mut self, indices: &[Option<usize>], emit: &mut Emit<'_>) -> bool {
        let mut select = Vec::with_capacity(self.steps.len());
        let mut slots = indices.iter();
        let mut hint = None;
        for (position, step) in self.steps.iter().enumerate() {
            match step {
                Step::Field(name) => select.push(Selector::Field((*name).to_owned())),
                Step::Element => match slots.next().copied().flatten() {
                    Some(index) => select.push(Selector::Index(index)),
                    None => {
                        hint = Some(below_element(&self.steps[position + 1..], slots));
                        break;
                    }
                },
            }
        }
        // The widest array bound can exceed the schema that has this field.
        if !self.slots.is_empty() && !self.entry.resolves(&select) {
            return true;
        }
        if hint.is_some() {
            if self.reported.contains(&select) {
                return true;
            }
            self.reported.push(select.clone());
        }
        emit(select, hint)
    }
}

/// The display path of the steps below an open array element.
fn below_element<'i>(
    steps: &[Step<'_>],
    mut slots: impl Iterator<Item = &'i Option<usize>>,
) -> String {
    let mut path = String::new();
    for step in steps {
        match step {
            Step::Field(name) => {
                if !path.is_empty() {
                    path.push('.');
                }
                path.push_str(name);
            }
            Step::Element => {
                if let Some(Some(index)) = slots.next() {
                    let _ = write!(path, "[{index}]");
                }
            }
        }
    }
    path
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::{
        Availability, ClockSource, Error, Field, Length, Limits, MockSignal, MockTarget, Operation,
        Role, RttAccess, ScalarType, SessionFacts, Source, Value, WatchOptions,
    };

    fn id(text: &str) -> CapabilityId {
        text.parse().unwrap()
    }

    fn float() -> Descriptor {
        Descriptor::scalar(ScalarType::F32)
    }

    fn record(name: &str, fields: &[(&str, Descriptor)]) -> Descriptor {
        let fields = fields.iter().cloned().map(|(n, d)| Field::new(n, d));
        Descriptor::record(name, fields.collect())
    }

    /// A readable and watchable declaration at a display path.
    fn signal(name: &str, path: &str, value: Descriptor) -> Capability {
        let operations = vec![Signature::Read(value.clone()), Signature::Subscribe(value)];
        let mut capability = Capability::new(id(name), vec![Role::Signal], operations);
        capability.path = path.into();
        capability
    }

    fn tree(catalog: &[Capability]) -> Tree {
        Tree::new(catalog.iter().map(|capability| (capability, &[][..])))
    }

    fn at(name: &str, select: &[Selector]) -> NodeRef {
        NodeRef::Value {
            capability: id(name),
            select: select.to_vec(),
        }
    }

    fn field(name: &str) -> Selector {
        Selector::Field(name.into())
    }

    fn group(path: &str) -> NodeRef {
        NodeRef::Group(path.into())
    }

    fn one(row: &NodeRef) -> &[NodeRef] {
        std::slice::from_ref(row)
    }

    fn below(tree: &Tree, parent: &NodeRef) -> Vec<NodeRef> {
        let page = tree.children(Some(parent), 0..100);
        assert!(!page.more);
        for (i, at) in page.items.iter().enumerate() {
            assert_eq!(tree.position(at), Some(i), "{at:?}");
        }
        page.items
    }

    fn top(tree: &Tree) -> Vec<NodeRef> {
        let rows = tree.children(None, 0..100).items;
        for (i, at) in rows.iter().enumerate() {
            assert_eq!(tree.position(at), Some(i), "{at:?}");
        }
        rows
    }

    fn owner<'a>(tree: &'a Tree, at: &NodeRef) -> &'a str {
        match tree.node(at).unwrap().content {
            Content::Value { capability, .. } => capability.id.as_str(),
            other => panic!("{at:?} is {other:?}"),
        }
    }

    fn found(tree: &Tree, query: &str) -> Vec<NodeRef> {
        let page = tree.search(query, 0..200);
        assert!(!page.more);
        page.items
    }

    #[test]
    fn a_tree_and_its_references_move_between_threads() {
        fn shareable<T: Send + Sync + 'static>() {}
        shareable::<Tree>();
        shareable::<NodeRef>();
        shareable::<Page>();
    }

    #[test]
    fn declarations_sharing_a_path_keep_separate_rows_in_either_order() {
        for names in [["left.speed", "right.speed"], ["right.speed", "left.speed"]] {
            let catalog = names.map(|name| signal(name, "motors.speed", float()));
            let tree = tree(&catalog);
            let rows = names.map(|name| at(name, &[]));
            assert_eq!(top(&tree), [group("motors")]);
            assert_eq!(below(&tree, &group("motors")), rows);
            for (row, name) in rows.iter().zip(names) {
                let node = tree.node(row).unwrap();
                assert_eq!((node.name.as_ref(), node.expandable), ("speed", false));
                assert_eq!(owner(&tree, row), name);
                assert_eq!(tree.path(row).unwrap(), "motors.speed");
                assert_eq!(tree.parent(row), Some(group("motors")));
            }
            // The path index lists every ID at the shared path, in catalog order.
            let motors = tree.root().children().next().unwrap();
            let speed = tree.path_group("motors.speed").unwrap();
            assert_eq!(motors.children().next().unwrap().path(), speed.path());
            assert_eq!((motors.path(), speed.name()), ("motors", "speed"));
            let ids: Vec<_> = speed.declarations().map(|(c, _)| c.id.as_str()).collect();
            assert_eq!(ids, names);
            // A path with declarations and nothing below it is no group.
            assert!(tree.node(&group("motors.speed")).is_none());
        }
    }

    #[test]
    fn a_field_and_a_declaration_at_one_path_resolve_separately_in_either_order() {
        let state = record("MotorState", &[("speed", float()), ("current", float())]);
        let mut catalog = [
            signal("motor.state", "motor.state", state),
            signal("raw.speed", "motor.state.speed", float()),
        ];
        for _ in 0..2 {
            let tree = tree(&catalog);
            let record = at("motor.state", &[]);
            let member = at("motor.state", &[field("speed")]);
            let declared = at("raw.speed", &[]);
            assert_eq!(top(&tree), [group("motor")]);
            assert_eq!(below(&tree, &group("motor")), one(&record));
            // Schema fields come first, then the declaration below the path.
            assert_eq!(
                below(&tree, &record),
                [
                    member.clone(),
                    at("motor.state", &[field("current")]),
                    declared.clone()
                ]
            );
            for (row, capability) in [(&member, "motor.state"), (&declared, "raw.speed")] {
                assert_eq!(owner(&tree, row), capability);
                assert_eq!(tree.node(row).unwrap().name, "speed");
                assert_eq!(tree.path(row).unwrap(), "motor.state.speed");
                assert_eq!(tree.parent(row), Some(record.clone()));
            }
            assert_ne!(member, declared);
            catalog.reverse();
        }
    }

    #[test]
    fn a_scalar_hosts_declared_descendants_until_another_declaration_shares_its_path() {
        let mut catalog = vec![
            signal("motor", "motor", float()),
            signal("motor.gain", "motor.gain", float()),
        ];
        let scalar = at("motor", &[]);
        let gain = at("motor.gain", &[]);

        let alone = tree(&catalog);
        assert_eq!(top(&alone), one(&scalar));
        assert!(alone.node(&scalar).unwrap().expandable);
        assert_eq!(below(&alone, &scalar), one(&gain));
        assert_eq!(alone.parent(&gain), Some(scalar.clone()));
        assert!(alone.node(&group("motor")).is_none());

        // Neither declaration at the path may claim the children.
        catalog.push(signal("other", "motor", float()));
        let shared = tree(&catalog);
        let other = at("other", &[]);
        assert_eq!(
            top(&shared),
            [scalar.clone(), other.clone(), group("motor")]
        );
        for row in [&scalar, &other] {
            assert!(!shared.node(row).unwrap().expandable);
            assert!(below(&shared, row).is_empty());
            assert_eq!(shared.parent(row), None);
        }
        assert_eq!(below(&shared, &group("motor")), one(&gain));
        assert_eq!(shared.parent(&gain), Some(group("motor")));
        assert_eq!(
            shared.node(&group("motor")).unwrap().content,
            Content::Group
        );
    }

    #[test]
    fn firmware_named_like_the_session_keeps_its_own_references() {
        let catalog = [signal("read_rtt_up", "Session.read_rtt_up", float())];
        let mut tree = tree(&catalog);
        let value = at("read_rtt_up", &[]);
        assert_eq!(top(&tree), [group("Session")]);
        assert!(tree.node(&NodeRef::SessionGroup).is_none());

        let facts = SessionFacts {
            rtt: RttAccess::observed(Some(2), [0], []),
            probe: true,
            ..SessionFacts::default()
        };
        tree.set_actions(facts.actions());
        let picker = NodeRef::Action(ActionKey::RttUp { channel: None });
        let channel = |index| {
            NodeRef::Action(ActionKey::RttUp {
                channel: Some(index),
            })
        };
        assert_eq!(top(&tree), [group("Session"), NodeRef::SessionGroup]);
        assert_eq!(below(&tree, &group("Session")), one(&value));
        assert_eq!(
            below(&tree, &NodeRef::SessionGroup),
            [picker.clone(), NodeRef::Action(ActionKey::Probe)]
        );
        // Group, capability and owner action share labels, never references.
        for (row, path) in [
            (&group("Session"), "Session"),
            (&NodeRef::SessionGroup, "Session"),
            (&value, "Session.read_rtt_up"),
            (&picker, "Session.read_rtt_up"),
        ] {
            assert_eq!(tree.path(row).unwrap(), path);
        }
        assert_eq!(owner(&tree, &value), "read_rtt_up");
        let node = tree.node(&picker).unwrap();
        assert_eq!((node.name.as_ref(), node.expandable), ("read_rtt_up", true));
        assert!(matches!(
            node.content,
            Content::Action(SessionAction::ReadRttUp(_))
        ));
        assert_eq!(tree.parent(&picker), Some(NodeRef::SessionGroup));

        // Only observed channels are listed. Any index below the host limit
        // resolves, so a person can enter one before the first read.
        assert_eq!(below(&tree, &picker), [channel(0)]);
        assert_eq!(tree.node(&channel(5)).unwrap().name, "[5]");
        assert_eq!(tree.path(&channel(5)).unwrap(), "Session.read_rtt_up[5]");
        assert_eq!(tree.parent(&channel(5)), Some(picker.clone()));
        assert!(tree.node(&channel(RTT_CHANNEL_LIMIT)).is_none());
        assert!(tree.node(&NodeRef::Action(ActionKey::Serial)).is_none());
        assert_eq!(found(&tree, "rtt"), [value.clone(), picker.clone()]);
        assert_eq!(found(&tree, "read_rtt_up[0]"), [channel(0)]);

        // New facts replace the actions and leave the catalog index alone.
        tree.set_actions(Vec::new());
        assert_eq!(top(&tree), [group("Session")]);
        assert!(tree.node(&picker).is_none() && tree.parent(&picker).is_none());
        assert_eq!(owner(&tree, &value), "read_rtt_up");
    }

    #[test]
    fn a_selection_lists_only_the_operations_whose_schema_contains_it() {
        let gain = |limit| float().with_limits(Limits::F32(0.0, limit));
        let read = record("Gains", &[("kp", float()), ("ki", float())]);
        let write = record(
            "Gains",
            &[("kp", gain(100.0)), ("ki", gain(10.0)), ("kd", gain(1.0))],
        );
        let invoke = Signature::Invoke {
            input: record("Reset", &[("kp", float())]),
            output: Descriptor::invocation_id(),
        };
        let capability = Capability::new(
            id("motor.config"),
            vec![Role::Parameter],
            vec![
                Signature::Read(read),
                Signature::Subscribe(float()),
                Signature::Write(write),
                invoke,
            ],
        );
        let tree = tree(std::slice::from_ref(&capability));
        let views = |select: &[Selector]| match tree.node(&at("motor.config", select))?.content {
            Content::Value { operations, .. } => Some(operations),
            _ => None,
        };
        let listed = |select: &[Selector]| -> Vec<_> {
            let operations = views(select).unwrap();
            operations
                .iter()
                .map(|view| view.signature.operation())
                .collect()
        };

        // The root retains every signature. A procedure selects no value.
        let root = views(&[]).unwrap();
        let signatures: Vec<_> = root.iter().map(|view| view.signature).collect();
        assert_eq!(signatures, capability.operations.iter().collect::<Vec<_>>());
        assert!(root[3].selected.is_none());
        assert_eq!(root[1].selected, Some(&float()));

        // Fields merge across operations. Arguments create none.
        let fields = ["kp", "ki", "kd"].map(|name| at("motor.config", &[field(name)]));
        assert_eq!(below(&tree, &at("motor.config", &[])), fields);
        assert_eq!(listed(&[field("kp")]), [Operation::Read, Operation::Write]);
        assert_eq!(listed(&[field("kd")]), [Operation::Write]);
        let kp = views(&[field("kp")]).unwrap();
        assert_eq!(kp[0].selected, Some(&float()));
        assert_eq!(kp[1].selected, Some(&gain(100.0)));
        assert!(!tree.node(&fields[0]).unwrap().expandable);

        // An invalid selection is rejected, never resolved by path.
        for select in [&[field("speed")][..], &[Selector::Index(0)]] {
            assert!(views(select).is_none());
            let unknown = at("motor.config", select);
            assert!(tree.path(&unknown).is_none() && tree.parent(&unknown).is_none());
            assert!(tree.children(Some(&unknown), 0..10).items.is_empty());
        }
        assert!(tree.node(&at("motor.config.kp", &[])).is_none());
        assert!(tree.node(&group("motor.config")).is_none());
    }

    #[test]
    fn bindings_stay_under_their_operation_and_preview_through_the_watch_resolver() {
        let capability = signal("motor.speed", "motor.speed", float());
        let unbound = signal("motor.torque", "motor.torque", float());
        let mut fast = Binding::poll("fast".parse().unwrap(), 1000, ClockSource::Target);
        fast.status = Availability::Blocked("halted".into());
        let slow = Binding::poll("slow".parse().unwrap(), 100, ClockSource::Host);
        let read = Binding {
            id: "ram".parse().unwrap(),
            source: Source::Memory,
            operation: Operation::Read,
            status: Availability::Unknown,
            subscription: None,
        };
        let bindings = [read.clone(), fast.clone(), slow.clone()];
        let tree = Tree::new([(&capability, &bindings[..]), (&unbound, &[][..])]);
        let operations = |name: &str| match tree.node(&at(name, &[])).unwrap().content {
            Content::Value { operations, .. } => operations,
            other => panic!("{other:?}"),
        };

        let views = operations("motor.speed");
        assert_eq!(views[0].bindings, [&read]);
        assert_eq!(views[1].bindings, [&fast, &slow]);
        // An unknown route cannot execute. A read follows the first binding.
        assert_eq!(views[0].route().unwrap().status, Availability::Unknown);

        // The automatic choice respects rate and clock. A pinned route stays blocked.
        let id = id("motor.speed");
        let routes = tree.bindings(&id);
        let resolve = |options: WatchOptions| options.resolve(&id, routes).map(|b| b.id.as_str());
        assert_eq!(resolve(WatchOptions::new(50)).unwrap(), "slow");
        for blocked in [
            WatchOptions::new(50).binding(fast.id.clone()),
            WatchOptions::new(500),
            WatchOptions::new(50).clock(ClockSource::Target),
        ] {
            assert!(matches!(
                resolve(blocked),
                Err(Error::Unavailable(
                    _,
                    Operation::Subscribe,
                    Availability::Blocked(_)
                ))
            ));
        }

        // An unbound declaration stays visible with no route.
        let views = operations("motor.torque");
        assert_eq!(views.len(), 2);
        assert!(views.iter().all(|view| view.route().is_none()));
        assert!(tree.bindings(&"not.present".parse().unwrap()).is_empty());
    }

    #[test]
    fn building_and_navigating_never_sample_a_source() {
        let samples = Arc::new(AtomicUsize::new(0));
        let counter = samples.clone();
        let state = record("MotorState", &[("speed", float())]);
        let mut target = MockTarget::new("bench".parse().unwrap());
        let signal = MockSignal::structured(id("motor.state"), state, move |_| {
            counter.fetch_add(1, Ordering::Relaxed);
            Ok(Value::Record(
                [("speed".to_owned(), Value::F32(1.0))].into(),
            ))
        });
        target.add_signal(signal).unwrap();
        let session = target.open().unwrap();

        let mut tree = Tree::new(session.discovery());
        tree.set_actions(session.facts().actions());
        let root = at("motor.state", &[]);
        let speed = at("motor.state", &[field("speed")]);
        assert_eq!(top(&tree), [group("motor")]);
        assert_eq!(below(&tree, &root), one(&speed));
        assert_eq!(found(&tree, "speed"), one(&speed));
        assert!(tree.node(&speed).is_some() && tree.parent(&speed).is_some());
        assert_eq!(tree.path(&speed).unwrap(), "motor.state.speed");
        assert_eq!(samples.load(Ordering::Relaxed), 0);

        session.read(&id("motor.state")).unwrap();
        assert_eq!(samples.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_declared_child_can_be_revealed_after_a_large_array() {
        let catalog = [
            signal(
                "axes",
                "axes",
                Descriptor::array(float(), Length::Fixed(1_000_000)),
            ),
            signal("state", "axes.state", float()),
        ];
        let tree = tree(&catalog);
        let child = at("state", &[]);
        let parent = tree.parent(&child).unwrap();
        assert_eq!(tree.position(&child), Some(1_000_000));
        assert_eq!(
            tree.children(Some(&parent), 1_000_000..1_000_001).items,
            [child]
        );
    }

    #[test]
    fn arrays_page_by_range_without_enumerating_their_elements() {
        let motor = record("Motor", &[("speed", float())]);
        let huge = Descriptor::array(motor.clone(), Length::Fixed(usize::MAX));
        let short = Descriptor::array(float(), Length::AtMost(4));
        let wide = Descriptor::array(float(), Length::Fixed(6));
        let mut mixed = signal("mixed", "mixed", short.clone());
        mixed.operations.push(Signature::Write(wide));
        let catalog = [
            signal("motors", "motors", huge),
            signal("short", "short", short),
            mixed,
        ];
        let tree = tree(&catalog);
        let element = |index| at("motors", &[Selector::Index(index)]);

        let first = tree.children(Some(&at("motors", &[])), 0..ARRAY_PAGE);
        assert_eq!(first.items.len(), ARRAY_PAGE);
        assert_eq!(
            (&first.items[0], &first.items[63]),
            (&element(0), &element(63))
        );
        assert!(first.more);

        // A distant page costs no more than the first.
        let far = 1 << 40;
        assert_eq!(tree.position(&element(far)), Some(far));
        let page = tree.children(Some(&at("motors", &[])), far..far + 2);
        assert_eq!(page.items, [element(far), element(far + 1)]);
        assert!(page.more);
        let last = usize::MAX - 1;
        let page = tree.children(Some(&at("motors", &[])), last..usize::MAX);
        assert_eq!((page.items, page.more), (vec![element(last)], false));
        assert!(tree.node(&element(last)).unwrap().expandable);
        assert!(tree.node(&element(usize::MAX)).is_none());
        assert_eq!(
            tree.path(&at("motors", &[Selector::Index(far), field("speed")])),
            Some(format!("motors[{far}].speed"))
        );
        assert_eq!(tree.node(&element(far)).unwrap().name, format!("[{far}]"));

        // A variable length lists up to its bound. An empty range reports the rest.
        let page = tree.children(Some(&at("short", &[])), 0..ARRAY_PAGE);
        assert_eq!((page.items.len(), page.more), (4, false));
        let page = tree.children(Some(&at("short", &[])), 2..2);
        assert_eq!((page.items.len(), page.more), (0, true));
        assert_eq!(
            tree.children(Some(&at("short", &[])), 4..9),
            Page::default()
        );

        // The widest operation bounds the list. Each index keeps its own operations.
        assert_eq!(below(&tree, &at("mixed", &[])).len(), 6);
        let operations = |index| match tree.node(&at("mixed", &[Selector::Index(index)])) {
            Some(Node {
                content: Content::Value { operations, .. },
                ..
            }) => operations.len(),
            _ => 0,
        };
        assert_eq!([operations(3), operations(5), operations(6)], [3, 1, 0]);

        // The top level pages like any other list.
        let page = tree.children(None, 1..2);
        assert_eq!((page.items, page.more), (vec![at("short", &[])], true));
    }

    #[test]
    fn a_filtered_search_pages_only_the_rows_it_keeps() {
        let names: Vec<_> = (0..6).map(|i| format!("zone{i}.temp")).collect();
        let catalog: Vec<_> = names.iter().map(|n| signal(n, n, float())).collect();
        let tree = tree(&catalog);
        let even = |at: &NodeRef| {
            let NodeRef::Value { capability, .. } = at else {
                return false;
            };
            ["zone0", "zone2", "zone4"]
                .iter()
                .any(|z| capability.as_str().starts_with(z))
        };
        let first = tree.search_where("temp", 0..2, even);
        assert_eq!(first.items, [at("zone0.temp", &[]), at("zone2.temp", &[])]);
        assert!(first.more);
        let last = tree.search_where("temp", 2..4, even);
        assert_eq!(last.items, [at("zone4.temp", &[])]);
        assert!(!last.more);
    }

    #[test]
    fn search_walks_unexpanded_fields_and_matches_array_fields_with_and_without_indices() {
        let pid = record("Pid", &[("kp", float()), ("ki", float())]);
        let motor = record(
            "Motor",
            &[("speed", float()), ("current", float()), ("pid", pid)],
        );
        let state = record("MotorState", &[("speed", float()), ("trial_kp", float())]);
        let config = record("MotorConfig", &[("kp", float()), ("ki", float())]);
        let cell = record("Cell", &[("v", float())]);
        let row = Descriptor::array(cell, Length::Fixed(4));
        let catalog = [
            signal(
                "robot.motors",
                "robot.motors",
                Descriptor::array(motor, Length::AtMost(1 << 20)),
            ),
            signal("motor.state", "motor.state", state),
            signal("motor.config", "motor.config", config),
            signal("raw.speed", "motor.state.speed", float()),
            signal("grid", "grid", Descriptor::array(row, Length::Fixed(3))),
        ];
        let tree = tree(&catalog);
        let motors = at("robot.motors", &[]);
        let nth = |index, rest: &[Selector]| {
            let mut select = vec![Selector::Index(index)];
            select.extend_from_slice(rest);
            at("robot.motors", &select)
        };

        // Fields match below rows that no client expanded, in tree order.
        // An array stands for a field of its element.
        let kp = at("motor.config", &[field("kp")]);
        assert_eq!(
            found(&tree, "kp"),
            [
                motors.clone(),
                at("motor.state", &[field("trial_kp")]),
                kp.clone()
            ]
        );
        assert_eq!(tree.search_hint(&motors, "kp").as_deref(), Some("pid.kp"));
        assert_eq!(tree.search_hint(&kp, "kp"), None);
        assert_eq!(found(&tree, "motors.speed"), one(&motors));
        assert_eq!(
            tree.search_hint(&motors, "motors.speed").as_deref(),
            Some("speed")
        );

        // A complete index selects that element, far outside the first page.
        assert_eq!(
            found(&tree, "motors[3000].speed"),
            [nth(3000, &[field("speed")])]
        );
        assert_eq!(found(&tree, "MOTORS[3]"), [nth(3, &[])]);
        assert_eq!(found(&tree, "[7].pid"), [nth(7, &[field("pid")])]);
        assert_eq!(
            found(&tree, "robot motors[2].pid.k"),
            [
                nth(2, &[field("pid"), field("kp")]),
                nth(2, &[field("pid"), field("ki")])
            ]
        );
        assert!(found(&tree, "motors[1048576].speed").is_empty());
        assert!(found(&tree, "motors[3].speed motors[4]").is_empty());
        let cell = at(
            "grid",
            &[Selector::Index(2), Selector::Index(1), field("v")],
        );
        assert_eq!(found(&tree, "grid[2][1].v"), [cell]);
        let row = at("grid", &[Selector::Index(2)]);
        assert_eq!(found(&tree, "grid[2].v"), one(&row));
        assert_eq!(tree.search_hint(&row, "grid[2].v").as_deref(), Some("v"));
        // An out-of-bounds row must not alias a column with the same index.
        assert!(found(&tree, "grid[3].v").is_empty());
        assert!(found(&tree, "grid[4].v").is_empty());

        // Every term must match the ID or the path. Only the shallowest
        // match on a branch is a hit.
        assert_eq!(
            found(&tree, "motor speed"),
            [
                motors.clone(),
                at("motor.state", &[field("speed")]),
                at("raw.speed", &[])
            ]
        );
        assert_eq!(
            found(&tree, "State"),
            [at("motor.state", &[]), at("raw.speed", &[])]
        );
        for nothing in ["", "   ", "torque", "motors["] {
            assert!(found(&tree, nothing).is_empty(), "{nothing:?}");
        }

        // Pages continue in the same order.
        let all = found(&tree, "speed");
        assert_eq!(all.len(), 3);
        let page = tree.search("speed", 0..1);
        assert_eq!((page.items.as_slice(), page.more), (&all[..1], true));
        let page = tree.search("speed", 1..9);
        assert_eq!((page.items.as_slice(), page.more), (&all[1..], false));
    }
}
