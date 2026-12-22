//! Rows of the Signals browser, loaded from the capability index on demand.
//!
//! Only open branches have rows. An array opens one page at a time, and a
//! search reads the index, so neither depends on what the tree shows. Rows
//! are keyed by reference. Signal slots stay in the workspace.
use crate::model::Workspace;
use rxui::{Key, SelectionMode, TreeData, TreeNode, TreeState};
use std::{
    collections::{HashMap, HashSet},
    fmt::Write as _,
    ops::Range,
};
use verlet_core::{
    Selector, Type,
    tree::{ARRAY_PAGE, NodeRef},
};

/// Search results requested at a time.
pub const HITS: usize = 200;
pub const MORE: &str = "Show more";

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Node {
        at: NodeRef,
        /// The type of a scalar signal. Other rows draw as folders.
        ty: Option<String>,
        /// The element field that made an array a search result.
        hint: Option<String>,
    },
    /// Loads the next rows below `parent`, or the next search results.
    More {
        parent: Option<NodeRef>,
        from: usize,
    },
}

/// Branches the user opened or closed against the default.
#[derive(Default)]
struct Folds {
    open: HashSet<NodeRef>,
    shut: HashSet<NodeRef>,
}

impl Folds {
    fn set(&mut self, at: NodeRef, open: bool) {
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
    hits: usize,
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

fn key(at: &NodeRef) -> Key {
    name(at).into()
}

fn more_key(parent: Option<&NodeRef>, from: usize) -> Key {
    format!("+{from}\x1f{}", parent.map(name).unwrap_or_default()).into()
}

/// Groups and records start open. An array, and anything inside one, opens
/// on request so that no page of elements unfolds a second level.
fn starts_open(work: &Workspace, at: &NodeRef) -> bool {
    match at {
        NodeRef::Group(_) => true,
        NodeRef::Value { select, .. } => {
            !select.iter().any(|s| matches!(s, Selector::Index(_)))
                && !work
                    .descriptor(at)
                    .is_some_and(|d| matches!(d.ty, Type::Array { .. }))
        }
        NodeRef::SessionGroup | NodeRef::Action(_) => false,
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

struct Build<'a> {
    work: &'a Workspace,
    nodes: Vec<TreeNode>,
    items: HashMap<Key, Item>,
    opened: HashSet<Key>,
}

impl Build<'_> {
    /// Adds sibling rows. Values that share a name show their capability ID.
    fn rows(
        &mut self,
        parent: Option<&Key>,
        rows: Vec<(NodeRef, Option<String>)>,
    ) -> Vec<(Key, NodeRef, bool)> {
        let tree = self.work.tree_index();
        let named: Vec<_> = rows
            .into_iter()
            .filter_map(|(at, hint)| Some((tree.node(&at)?, hint)))
            .collect();
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for (node, _) in &named {
            *counts.entry(node.name.as_ref()).or_default() += 1;
        }
        let mut added = Vec::new();
        for (node, hint) in &named {
            let mut label = node.name.to_string();
            if counts[node.name.as_ref()] > 1
                && let NodeRef::Value { capability, .. } = &node.at
            {
                let _ = write!(label, " · {capability}");
            }
            let key = key(&node.at);
            let ty = self
                .work
                .descriptor(&node.at)
                .filter(|d| matches!(d.ty, Type::Scalar(_)))
                .map(|d| d.ty.to_string());
            self.nodes.push(TreeNode {
                key: key.clone(),
                parent: parent.cloned(),
                label,
                branch: node.expandable,
            });
            self.items.insert(
                key.clone(),
                Item::Node {
                    at: node.at.clone(),
                    ty,
                    hint: hint.clone(),
                },
            );
            added.push((key, node.at.clone(), node.expandable));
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
            hits: HITS,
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
                Item::More { .. } => None,
            })
    }

    /// Catalog rows in display order, for choosing the first match.
    pub fn visible(&self) -> impl Iterator<Item = &NodeRef> {
        (0..self.state.rows().len()).filter_map(|i| {
            match self.items.get(&self.state.node(i).key)? {
                Item::Node { at, .. } => Some(at),
                Item::More { .. } => None,
            }
        })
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

    fn open(&self, work: &Workspace, at: &NodeRef, default: bool) -> bool {
        let folds = if self.searching() {
            &self.found
        } else {
            &self.folds
        };
        folds.open.contains(at) || !folds.shut.contains(at) && (default || starts_open(work, at))
    }

    /// Searches the whole index. Pre-search folds and pages come back when
    /// the query is cleared.
    pub fn search(&mut self, work: &Workspace, query: String) {
        self.query = query;
        self.found = Folds::default();
        self.hits = HITS;
        self.build(work);
    }

    /// Opens the branches above `at`, loads its page and selects it. A
    /// search that excludes the row leaves the selection empty.
    pub fn reveal(&mut self, work: &Workspace, at: &NodeRef) {
        // Type-ahead already built the results. Selecting the first visible
        // match must not traverse the full catalog a second time.
        let selected = key(at);
        if self.items.contains_key(&selected) {
            self.state
                .set_selection([selected.clone()], Some(selected.clone()), Some(selected));
            return;
        }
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
            self.folds().set(parent.clone(), true);
            child = parent;
        }
        self.build(work);
        self.state
            .set_selection([selected.clone()], Some(selected.clone()), Some(selected));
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
        if self.selected().is_none()
            && let Some(at) = lineage.iter().find(|at| work.shows(at))
        {
            self.reveal(work, at);
        }
    }

    /// Adopts what an accepted tree proposal changed: a fold, or a request
    /// for more rows. Returns the selected catalog row.
    pub fn settle(&mut self, work: &Workspace) -> Option<NodeRef> {
        let toggled: Vec<_> = self
            .items
            .iter()
            .filter_map(|(key, item)| {
                let Item::Node { at, .. } = item else {
                    return None;
                };
                let open = self.state.expanded(key);
                (open != self.opened.contains(key)).then(|| (at.clone(), open))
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
                Item::Node { .. } => None,
            });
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
        if changed {
            self.build(work);
        }
        if let Some((parent, from)) = more {
            // Move to the first row that the request added.
            let next = if self.searching() && parent.is_none() {
                work.tree_index()
                    .search(&self.query, from..self.hits)
                    .items
                    .into_iter()
                    .find(|at| work.descriptor(at).is_some())
            } else {
                work.tree_index()
                    .children(parent.as_ref(), from..from.saturating_add(ARRAY_PAGE))
                    .items
                    .into_iter()
                    .find(|at| work.shows(at))
            };
            let next = next.map(|at| key(&at));
            self.state.set_selection(next.clone(), next.clone(), next);
        }
        self.selected().cloned()
    }

    /// Rebuilds the rows for the current index, query, folds and pages.
    /// Selection and focus follow their keys.
    pub fn build(&mut self, work: &Workspace) {
        let mut build = Build {
            work,
            nodes: Vec::new(),
            items: HashMap::new(),
            opened: HashSet::new(),
        };
        if self.searching() {
            self.results(&mut build);
        } else {
            self.level(&mut build, None);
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
                .filter(|at| work.shows(at))
                .map(|at| (at, None))
                .collect();
            for (key, at, branch) in build.rows(parent.map(|p| p.0), rows) {
                if branch && self.open(work, &at, false) {
                    build.opened.insert(key.clone());
                    self.level(build, Some((&key, &at)));
                }
            }
            if page.more || i + 1 < ranges.len() {
                build.more(parent, range.end);
            }
        }
    }

    /// Search results below the rows that lead to them.
    fn results(&self, build: &mut Build<'_>) {
        let work = build.work;
        let tree = work.tree_index();
        let page = tree.search(&self.query, 0..self.hits);
        let mut hits = HashSet::new();
        let mut below: HashMap<Option<NodeRef>, Vec<NodeRef>> = HashMap::new();
        let mut seen = HashSet::new();
        // Results arrive in tree order, so first sight orders the siblings.
        for hit in page.items {
            if work.descriptor(&hit).is_none() {
                continue;
            }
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
                let hint = if hits.contains(at)
                    && build
                        .work
                        .descriptor(at)
                        .is_some_and(|d| matches!(d.ty, Type::Array { .. }))
                {
                    tree.search_hint(at, &self.query)
                } else {
                    None
                };
                (at.clone(), hint)
            })
            .collect();
        for (key, at, branch) in build.rows(parent.map(|p| p.0), rows) {
            // A result lists everything below it. A row that only leads to
            // results lists those.
            let hit = hits.contains(&at);
            if !branch || !self.open(build.work, &at, !hit) {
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
