//! Rows of the Browser, loaded from the capability index on demand.
//!
//! Only open branches have rows. An array opens one page at a time, and a
//! search reads the index, so neither depends on what the tree shows. Rows
//! are keyed by reference. Signal slots stay in the workspace. The Peripherals
//! branch follows the catalog and never enters its index.
use crate::{
    actions::title,
    model::Workspace,
    peripherals::{Found, Peripherals, Resource},
};
use rxui::{Key, SelectionMode, TreeData, TreeNode, TreeState};
use std::{
    collections::{HashMap, HashSet},
    fmt::Write as _,
    ops::Range,
};
use verlet_chip::PAGE;
use verlet_core::{
    CapabilityId, Selector, Type,
    tree::{ARRAY_PAGE, ActionKey, NodeRef, Page},
};

/// Search results requested at a time.
pub const HITS: usize = 200;
pub const MORE: &str = "Show more";

/// Which rows the Browser lists. A value can pass several filters and keeps
/// its reference, watch and draft in each.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Filter {
    #[default]
    All,
    /// Values with a read or a subscription.
    Signals,
    /// Values with a write or the parameter role.
    Parameters,
    /// Console, task and diagnostic actions.
    Session,
}

impl Filter {
    pub const EACH: [Self; 4] = [Self::All, Self::Signals, Self::Parameters, Self::Session];

    pub fn title(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Signals => "Signals",
            Self::Parameters => "Parameters",
            Self::Session => "Session",
        }
    }
}

/// Any row that can be selected.
#[derive(Clone, Debug, PartialEq)]
pub enum At {
    Node(NodeRef),
    Resource(Resource),
}

impl At {
    fn key(&self) -> Key {
        match self {
            Self::Node(at) => key(at),
            Self::Resource(at) => resource_key(at),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Node {
        at: NodeRef,
        /// The element field that made an array a search result.
        hint: Option<String>,
        /// False for a row that only leads to search results.
        found: bool,
        /// Characters at the start of the label that a sibling also has.
        shared: usize,
    },
    Resource {
        at: Resource,
        hint: Option<String>,
        found: bool,
    },
    /// Loads the next rows below `parent`, or the next search results.
    More {
        parent: Option<NodeRef>,
        from: usize,
    },
    /// Loads the next search results in the chip description.
    MoreResources,
}

/// Branches the user opened or closed against the default.
#[derive(Default)]
struct Folds {
    open: HashSet<Key>,
    shut: HashSet<Key>,
}

impl Folds {
    fn set(&mut self, at: Key, open: bool) {
        let (to, from) = if open {
            (&mut self.open, &mut self.shut)
        } else {
            (&mut self.shut, &mut self.open)
        };
        from.remove(&at);
        to.insert(at);
    }
}

pub struct Browse {
    pub state: TreeState,
    items: HashMap<Key, Item>,
    /// The branches whose rows the last build loaded.
    opened: HashSet<Key>,
    folds: Folds,
    /// Folds made during the current search. Clearing it restores `folds`.
    found: Folds,
    /// Child positions loaded per parent, as ordered separate ranges.
    shown: HashMap<Option<NodeRef>, Vec<Range<usize>>>,
    query: String,
    filter: Filter,
    hits: usize,
    /// Search results requested from the chip description.
    chip_hits: usize,
    /// The last row that the user picked or the app revealed. Narrowing can
    /// hide it. It returns once it is visible again.
    chosen: Option<At>,
}

/// A value as the CLI takes it, `motor.state --select speed`. A shell
/// would expand the brackets of an index, so those are quoted.
pub fn reference(capability: &CapabilityId, select: &[Selector]) -> String {
    let mut path = String::new();
    for (i, step) in select.iter().enumerate() {
        if i > 0 && matches!(step, Selector::Field(_)) {
            path.push('.');
        }
        let _ = write!(path, "{step}");
    }
    match path.as_str() {
        "" => capability.to_string(),
        path if path.contains('[') => format!("{capability} --select '{path}'"),
        path => format!("{capability} --select {path}"),
    }
}

fn name(at: &NodeRef) -> String {
    // No ID, path or field name has a control character.
    let mut text = String::new();
    match at {
        NodeRef::Group(path) => {
            let _ = write!(text, "g\x1f{path}");
        }
        NodeRef::SessionGroup => text.push('s'),
        NodeRef::Value { capability, select } => {
            let _ = write!(text, "v\x1f{capability}");
            for step in select {
                let _ = match step {
                    Selector::Field(field) => write!(text, "\x1f.{field}"),
                    Selector::Index(index) => write!(text, "\x1f[{index}"),
                };
            }
        }
        NodeRef::Action(key) => {
            let _ = write!(text, "a\x1f{key:?}");
        }
    }
    text
}

pub fn key(at: &NodeRef) -> Key {
    name(at).into()
}

fn resource_key(at: &Resource) -> Key {
    format!("p\x1f{at:?}").into()
}

fn more_key(parent: Option<&NodeRef>, from: usize) -> Key {
    format!("+{from}\x1f{}", parent.map(name).unwrap_or_default()).into()
}

/// Groups and records start open. An array, and anything inside one, opens
/// on request so that no page of elements unfolds a second level.
fn starts_open(work: &Workspace, at: &NodeRef) -> bool {
    match at {
        NodeRef::Group(_) | NodeRef::SessionGroup => true,
        NodeRef::Value { select, .. } => {
            !select.iter().any(|s| matches!(s, Selector::Index(_)))
                && !work
                    .descriptor(at)
                    .is_some_and(|d| matches!(d.ty, Type::Array { .. }))
        }
        NodeRef::Action(_) => false,
    }
}

/// Rows listed at once below a group or record. A catalog rarely has more.
const LEVEL: usize = 4096;

/// The rows a parent lists before any request for more. Only an array
/// starts with a single page.
fn first_rows(work: &Workspace, parent: Option<&NodeRef>) -> Range<usize> {
    let array = parent
        .and_then(|at| work.descriptor(at))
        .is_some_and(|d| matches!(d.ty, Type::Array { .. }));
    0..if array { ARRAY_PAGE } else { LEVEL }
}

fn page_of(position: usize) -> Range<usize> {
    let start = position - position % ARRAY_PAGE;
    start..start.saturating_add(ARRAY_PAGE)
}

struct Listed {
    at: NodeRef,
    hint: Option<String>,
    found: bool,
}

/// For each label, the longest start in characters that another one has too.
fn shared_starts(labels: &[String]) -> Vec<usize> {
    let mut order: Vec<_> = (0..labels.len()).collect();
    order.sort_unstable_by_key(|&i| &labels[i]);
    let mut shared = vec![0; labels.len()];
    // The closest match of a label is next to it in sorted order.
    for pair in order.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let same = labels[a].chars().zip(labels[b].chars());
        let n = same.take_while(|(x, y)| x == y).count();
        shared[a] = shared[a].max(n);
        shared[b] = shared[b].max(n);
    }
    shared
}

struct Build<'a> {
    work: &'a Workspace,
    filter: Filter,
    nodes: Vec<TreeNode>,
    items: HashMap<Key, Item>,
    opened: HashSet<Key>,
}

impl Build<'_> {
    /// Adds sibling rows. Values that share a name show their capability ID.
    fn rows(&mut self, parent: Option<&Key>, rows: Vec<Listed>) -> Vec<(Key, NodeRef, bool)> {
        let tree = self.work.tree_index();
        let named: Vec<_> = rows
            .into_iter()
            .filter_map(|row| Some((tree.node(&row.at)?, row.hint, row.found)))
            .collect();
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for (node, ..) in &named {
            *counts.entry(node.name.as_ref()).or_default() += 1;
        }
        let labels: Vec<_> = named
            .iter()
            .map(|(node, ..)| {
                let mut label = match &node.at {
                    NodeRef::Action(key) => title(*key).to_owned(),
                    _ => node.name.to_string(),
                };
                if counts[node.name.as_ref()] > 1
                    && let NodeRef::Value { capability, .. } = &node.at
                {
                    let _ = write!(label, " · {capability}");
                }
                label
            })
            .collect();
        let shared = shared_starts(&labels);
        let mut added = Vec::new();
        for (((node, hint, found), label), shared) in named.iter().zip(labels).zip(shared) {
            let key = key(&node.at);
            let branch = self.work.branches(self.filter, node);
            self.nodes.push(TreeNode {
                key: key.clone(),
                parent: parent.cloned(),
                label,
                branch,
            });
            self.items.insert(
                key.clone(),
                Item::Node {
                    at: node.at.clone(),
                    hint: hint.clone(),
                    found: *found,
                    shared,
                },
            );
            added.push((key, node.at.clone(), branch));
        }
        added
    }

    fn more(&mut self, parent: Option<(&Key, &NodeRef)>, from: usize) {
        let key = more_key(parent.map(|p| p.1), from);
        self.nodes.push(TreeNode {
            key: key.clone(),
            parent: parent.map(|p| p.0.clone()),
            label: MORE.into(),
            branch: false,
        });
        self.items.insert(
            key,
            Item::More {
                parent: parent.map(|p| p.1.clone()),
                from,
            },
        );
    }
}

impl Browse {
    pub fn new(work: &Workspace) -> Self {
        let mut browse = Self {
            state: TreeState::new(
                TreeData::new(Vec::new()).expect("empty tree"),
                SelectionMode::Single,
            ),
            items: HashMap::new(),
            opened: HashSet::new(),
            folds: Folds::default(),
            found: Folds::default(),
            shown: HashMap::new(),
            query: String::new(),
            filter: Filter::All,
            hits: HITS,
            chip_hits: PAGE,
            chosen: None,
        };
        browse.build(work);
        browse
    }

    pub fn item(&self, key: &Key) -> Option<&Item> {
        self.items.get(key)
    }

    /// The row the user selected, if it is a catalog row.
    pub fn selected(&self) -> Option<&NodeRef> {
        self.state
            .selected()
            .iter()
            .find_map(|key| match self.items.get(key)? {
                Item::Node { at, .. } => Some(at),
                _ => None,
            })
    }

    /// The selected row of the Peripherals branch.
    pub fn resource(&self) -> Option<&Resource> {
        self.state
            .selected()
            .iter()
            .find_map(|key| match self.items.get(key)? {
                Item::Resource { at, .. } => Some(at),
                _ => None,
            })
    }

    pub fn row(&self) -> Option<At> {
        let node = self.selected().cloned().map(At::Node);
        node.or_else(|| self.resource().cloned().map(At::Resource))
    }

    /// The catalog row that the details and controls act on. A metric stands
    /// for its signal and has no state of its own.
    pub fn subject(&self, work: &Workspace) -> Option<NodeRef> {
        self.selected()
            .cloned()
            .or_else(|| work.peripherals.as_ref()?.signal(self.resource()?))
    }

    /// The first row worth inspecting: a signal, or a row with nothing below
    /// it. Failing that, the first result.
    fn first(&self, work: &Workspace) -> Option<At> {
        let mut fallback = None;
        for i in 0..self.state.rows().len() {
            let node = self.state.node(i);
            match self.items.get(&node.key) {
                Some(Item::Node {
                    at, found: true, ..
                }) => {
                    let at_node = At::Node(at.clone());
                    if !node.branch || work.signal_at(at).is_some() {
                        return Some(at_node);
                    }
                    fallback.get_or_insert(at_node);
                }
                // These follow every catalog row.
                Some(Item::Resource {
                    at, found: true, ..
                }) => return fallback.or_else(|| Some(At::Resource(at.clone()))),
                _ => {}
            }
        }
        fallback
    }

    /// Selects the first match, as Down does in the search field.
    pub fn select_first(&mut self, work: &Workspace) {
        let first = self.first(work);
        self.mark(first.as_ref());
    }

    pub fn filter(&self) -> Filter {
        self.filter
    }

    /// Keeps the selected row as the user's choice, because it is in use.
    pub fn choose(&mut self) {
        self.chosen = self.row();
    }

    pub fn chosen(&self) -> Option<&At> {
        self.chosen.as_ref()
    }

    /// Moves the selection without making it the user's choice.
    fn mark(&mut self, at: Option<&At>) {
        let key = at.map(At::key);
        self.state.set_selection(key.clone(), key.clone(), key);
    }

    fn lists(&self, at: &At) -> bool {
        matches!(
            self.items.get(&at.key()),
            Some(Item::Node { found: true, .. } | Item::Resource { found: true, .. })
        )
    }

    fn searching(&self) -> bool {
        !self.query.trim().is_empty()
    }

    fn folds(&mut self) -> &mut Folds {
        if self.searching() {
            &mut self.found
        } else {
            &mut self.folds
        }
    }

    fn open(&self, at: &Key, default: bool) -> bool {
        let folds = if self.searching() {
            &self.found
        } else {
            &self.folds
        };
        folds.open.contains(at) || !folds.shut.contains(at) && default
    }

    /// Applies a search and a filter. The folds and pages from before the
    /// search come back when the query is cleared. The chosen row stays
    /// selected while it is listed. Otherwise the first match is selected
    /// until the chosen row is listed again.
    pub fn narrow(&mut self, work: &Workspace, query: String, filter: Filter) {
        self.query = query;
        self.filter = filter;
        self.found = Folds::default();
        self.hits = HITS;
        self.chip_hits = PAGE;
        self.build(work);
        let chosen = self.chosen.clone();
        if let Some(at) = chosen.as_ref().filter(|at| self.lists(at)) {
            self.mark(Some(at));
        } else if self.searching() || filter != Filter::All {
            self.select_first(work);
        } else {
            match &chosen {
                Some(At::Node(at)) => self.reveal(work, at),
                Some(At::Resource(at)) => self.reveal_resource(work, at),
                None => self.mark(None),
            }
        }
    }

    /// Opens the branches above `at`, loads its page and selects it. A
    /// search or filter that excludes the row leaves the selection empty.
    pub fn reveal(&mut self, work: &Workspace, at: &NodeRef) {
        self.chosen = Some(At::Node(at.clone()));
        if !self.items.contains_key(&key(at)) {
            let tree = work.tree_index();
            let mut child = at.clone();
            loop {
                let parent = tree.parent(&child);
                if !self.searching()
                    && let Some(i) = tree.position(&child)
                {
                    self.include(work, parent.clone(), i);
                }
                let Some(parent) = parent else { break };
                self.folds().set(key(&parent), true);
                child = parent;
            }
            self.build(work);
        }
        self.mark(Some(&At::Node(at.clone())));
    }

    fn reveal_resource(&mut self, work: &Workspace, at: &Resource) {
        if let Some(peripherals) = &work.peripherals {
            let mut row = at.clone();
            while let Some(parent) = peripherals.parent(&row) {
                self.folds().set(resource_key(&parent), true);
                row = parent;
            }
            self.build(work);
        }
        self.mark(Some(&At::Resource(at.clone())));
    }

    fn include(&mut self, work: &Workspace, parent: Option<NodeRef>, position: usize) {
        let first = first_rows(work, parent.as_ref());
        let ranges = self.shown.entry(parent).or_insert_with(|| vec![first]);
        if !ranges.iter().any(|r| r.contains(&position)) {
            ranges.push(page_of(position));
            Self::merge(ranges);
        }
    }

    fn merge(ranges: &mut Vec<Range<usize>>) {
        ranges.sort_by_key(|r| r.start);
        let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
        for range in ranges.drain(..) {
            match merged.last_mut() {
                Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
                _ => merged.push(range),
            }
        }
        *ranges = merged;
    }

    /// The selected row and the rows above it, nearest first. Take it
    /// before a catalog change and pass it to [`Self::refresh`].
    pub fn lineage(&self, work: &Workspace) -> Vec<NodeRef> {
        let tree = work.tree_index();
        std::iter::successors(self.selected().cloned(), |at| tree.parent(at)).collect()
    }

    /// Rebuilds after a catalog change. Folds and pages follow their
    /// references. A selection that disappeared moves to the nearest row
    /// above it that survived.
    pub fn refresh(&mut self, work: &Workspace, lineage: &[NodeRef]) {
        self.build(work);
        if self.chosen.as_ref().is_some_and(|at| match at {
            At::Node(at) => work.tree_index().node(at).is_none(),
            At::Resource(at) => !work.peripherals.as_ref().is_some_and(|p| p.contains(at)),
        }) {
            self.chosen = None;
        }
        if self.row().is_none()
            && let Some(at) = lineage.iter().find(|at| work.shows(self.filter, at))
        {
            self.reveal(work, at);
        }
    }

    /// Adopts what an accepted tree proposal changed: a fold, or a request
    /// for more rows. `before` is the row that was selected. Moving off it
    /// makes the new row the user's choice.
    pub fn settle(&mut self, work: &Workspace, before: Option<&At>) {
        let toggled: Vec<_> = self
            .items
            .iter()
            .filter_map(|(key, item)| {
                if matches!(item, Item::More { .. } | Item::MoreResources) {
                    return None;
                }
                let open = self.state.expanded(key);
                (open != self.opened.contains(key)).then(|| (key.clone(), open))
            })
            .collect();
        let mut changed = !toggled.is_empty();
        for (at, open) in toggled {
            self.folds().set(at, open);
        }
        let more = self
            .state
            .selected()
            .iter()
            .find_map(|key| match self.items.get(key)? {
                Item::More { parent, from } => Some((parent.clone(), *from)),
                _ => None,
            });
        let resources = self
            .state
            .selected()
            .iter()
            .any(|key| self.items.get(key) == Some(&Item::MoreResources));
        if resources {
            self.chip_hits += PAGE;
            changed = true;
        }
        if let Some((parent, from)) = &more {
            changed = true;
            if self.searching() && parent.is_none() {
                self.hits += HITS;
            } else {
                let first = first_rows(work, parent.as_ref());
                let ranges = self
                    .shown
                    .entry(parent.clone())
                    .or_insert_with(|| vec![first]);
                ranges.push(*from..from.saturating_add(ARRAY_PAGE));
                Self::merge(ranges);
            }
        }
        let listed: HashSet<_> = if resources {
            self.items.keys().cloned().collect()
        } else {
            HashSet::new()
        };
        if changed {
            self.build(work);
        }
        if let Some((parent, from)) = more {
            // Move to the first row that the request added.
            let next = if self.searching() && parent.is_none() {
                self.hits(work, from..self.hits).items.into_iter().next()
            } else {
                work.tree_index()
                    .children(parent.as_ref(), from..from.saturating_add(ARRAY_PAGE))
                    .items
                    .into_iter()
                    .find(|at| work.shows(self.filter, at))
            };
            self.mark(next.map(At::Node).as_ref());
        }
        if resources {
            // New results sort into their branches. Move to the first one.
            let next = (0..self.state.rows().len()).find_map(|i| {
                let key = &self.state.node(i).key;
                match self.items.get(key)? {
                    Item::Resource {
                        at, found: true, ..
                    } if !listed.contains(key) => Some(At::Resource(at.clone())),
                    _ => None,
                }
            });
            self.mark(next.as_ref());
        }
        if self.row().as_ref() != before {
            self.choose();
        }
    }

    fn hits(&self, work: &Workspace, range: Range<usize>) -> Page {
        work.tree_index()
            .search_where(&self.query, range, |at| work.matches(self.filter, at))
    }

    /// Rebuilds the rows for the current index, query, folds and pages.
    /// Selection and focus follow their keys.
    pub fn build(&mut self, work: &Workspace) {
        let mut build = Build {
            work,
            filter: self.filter,
            nodes: Vec::new(),
            items: HashMap::new(),
            opened: HashSet::new(),
        };
        if self.searching() {
            self.results(&mut build);
        } else {
            self.level(&mut build, None);
        }
        if self.filter == Filter::All
            && let Some(peripherals) = &work.peripherals
        {
            let found = self
                .searching()
                .then(|| peripherals.search(&self.query, self.chip_hits));
            self.resources(
                &mut build,
                peripherals,
                found.as_ref(),
                None,
                &[Resource::Root],
            );
            if found.is_some_and(|f| f.more) {
                let key: Key = "+p".into();
                build.nodes.push(TreeNode {
                    key: key.clone(),
                    parent: None,
                    label: MORE.into(),
                    branch: false,
                });
                build.items.insert(key, Item::MoreResources);
            }
        }
        let Build {
            nodes,
            items,
            opened,
            ..
        } = build;
        self.items = items;
        self.state
            .set_data(TreeData::new(nodes).expect("parents precede unique rows"));
        self.state.set_expanded(opened.iter().cloned());
        self.opened = opened;
    }

    /// The rows below one parent, then below each open child. An array
    /// lists the pages loaded so far. Groups and records list every row,
    /// which the catalog bounds.
    fn level(&self, build: &mut Build<'_>, parent: Option<(&Key, &NodeRef)>) {
        let work = build.work;
        let tree = work.tree_index();
        let at = parent.map(|p| p.1);
        let first = [first_rows(work, at)];
        let ranges = self
            .shown
            .get(&at.cloned())
            .map_or(&first[..], Vec::as_slice);
        for (i, range) in ranges.iter().enumerate() {
            let page = tree.children(at, range.clone());
            let rows = page
                .items
                .into_iter()
                .filter(|at| work.shows(self.filter, at))
                .map(|at| Listed {
                    at,
                    hint: None,
                    found: true,
                })
                .collect();
            for (key, at, branch) in build.rows(parent.map(|p| p.0), rows) {
                if branch && self.open(&key, starts_open(work, &at)) {
                    build.opened.insert(key.clone());
                    self.level(build, Some((&key, &at)));
                }
            }
            if page.more || i + 1 < ranges.len() {
                build.more(parent, range.end);
            }
        }
    }

    /// Rows of the Peripherals branch. A search lists its results and the
    /// rows that lead to them, and below a result everything it holds.
    fn resources(
        &self,
        build: &mut Build<'_>,
        peripherals: &Peripherals,
        found: Option<&Found>,
        parent: Option<&Key>,
        rows: &[Resource],
    ) {
        for at in rows {
            let hit = found.is_none_or(|f| f.hits.contains(at));
            let leads = found.is_some_and(|f| f.paths.contains(at));
            if !hit && !leads {
                continue;
            }
            let branch = peripherals.branch(at);
            let key = resource_key(at);
            build.nodes.push(TreeNode {
                key: key.clone(),
                parent: parent.cloned(),
                label: peripherals.label(at),
                branch,
            });
            build.items.insert(
                key.clone(),
                Item::Resource {
                    at: at.clone(),
                    hint: found.and_then(|f| f.hints.get(at).cloned()),
                    found: hit,
                },
            );
            if branch && self.open(&key, leads || peripherals.starts_open(at)) {
                build.opened.insert(key.clone());
                let children = peripherals.children(at);
                // Rows between a result and another below it stay complete.
                let found = found.filter(|_| !hit);
                self.resources(build, peripherals, found, Some(&key), &children);
            }
        }
    }

    /// Search results below the rows that lead to them.
    fn results(&self, build: &mut Build<'_>) {
        let work = build.work;
        let tree = work.tree_index();
        let mut page = self.hits(work, 0..self.hits);
        // The index knows an action by its API name. The Browser shows a title.
        let query = self.query.to_lowercase();
        page.items
            .extend(tree.actions().iter().filter_map(|action| {
                let key = ActionKey::of(action);
                let title = title(key).to_lowercase();
                let at = NodeRef::Action(key);
                (work.matches(self.filter, &at)
                    && query.split_whitespace().all(|t| title.contains(t)))
                .then_some(at)
            }));
        let mut hits = HashSet::new();
        let mut below: HashMap<Option<NodeRef>, Vec<NodeRef>> = HashMap::new();
        let mut seen = HashSet::new();
        // Results arrive in tree order, so first sight orders the siblings.
        for hit in page.items {
            hits.insert(hit.clone());
            let mut at = hit;
            while seen.insert(at.clone()) {
                let parent = tree.parent(&at);
                below.entry(parent.clone()).or_default().push(at);
                match parent {
                    Some(parent) => at = parent,
                    None => break,
                }
            }
        }
        self.found_below(build, &hits, &below, None);
        if page.more {
            build.more(None, self.hits);
        }
    }

    fn found_below(
        &self,
        build: &mut Build<'_>,
        hits: &HashSet<NodeRef>,
        below: &HashMap<Option<NodeRef>, Vec<NodeRef>>,
        parent: Option<(&Key, &NodeRef)>,
    ) {
        let Some(children) = below.get(&parent.map(|p| p.1.clone())) else {
            return;
        };
        let tree = build.work.tree_index();
        let rows = children
            .iter()
            .map(|at| {
                let found = hits.contains(at);
                let hint = if found
                    && build
                        .work
                        .descriptor(at)
                        .is_some_and(|d| matches!(d.ty, Type::Array { .. }))
                {
                    tree.search_hint(at, &self.query)
                } else {
                    None
                };
                Listed {
                    at: at.clone(),
                    hint,
                    found,
                }
            })
            .collect();
        for (key, at, branch) in build.rows(parent.map(|p| p.0), rows) {
            // A result lists everything below it. A row that only leads to
            // results lists those.
            let hit = hits.contains(&at);
            if !branch || !self.open(&key, !hit || starts_open(build.work, &at)) {
                continue;
            }
            build.opened.insert(key.clone());
            if hit {
                self.level(build, Some((&key, &at)));
            } else {
                self.found_below(build, hits, below, Some((&key, &at)));
            }
        }
    }
}
