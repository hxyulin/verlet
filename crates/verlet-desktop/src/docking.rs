//! One controlled dock per workspace. Only stable panel names cross the file boundary.
use rxui::controls::{DockLayout, DockNode, SplitPosition};
use std::sync::atomic::{AtomicUsize, Ordering};
static NEXT: AtomicUsize = AtomicUsize::new(1);
use serde::{Deserialize, Serialize};
use std::cell::Cell;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Panel {
    Browser,
    Analysis,
    Watches,
    Table,
    Tuning,
    Can,
    #[serde(alias = "rtt")]
    Console,
}

impl Panel {
    /// The order of the Panels menu.
    pub const EACH: [Self; 7] = [
        Self::Browser,
        Self::Analysis,
        Self::Watches,
        Self::Table,
        Self::Tuning,
        Self::Console,
        Self::Can,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Browser => "Browser",
            Self::Analysis => "Analysis",
            Self::Table => "Table",
            Self::Watches => "Watches",
            Self::Tuning => "Tuning",
            Self::Can => "CAN",
            Self::Console => "Console",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Browser => "browser",
            Self::Analysis => "analysis",
            Self::Watches => "watches",
            Self::Tuning => "tuning",
            Self::Table => "table",
            Self::Console => "console",
            Self::Can => "can",
        }
    }
    fn from_key(key: &str) -> Self {
        Self::EACH
            .into_iter()
            .find(|p| p.key() == key)
            .expect("registered panel")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Live,
    Replay,
}

impl Mode {
    fn extension(self) -> &'static str {
        match self {
            Self::Live => "verlet_live_dock_v1",
            Self::Replay => "verlet_replay_dock_v1",
        }
    }
}

/// The smallest pane.
pub const PANE: [f32; 2] = [212., 125.];
pub const DIVIDER: f32 = 1.;

fn group(node: &DockNode, key: &str) -> Option<Vec<Panel>> {
    match node {
        DockNode::Tabs { panels, .. } => panels
            .iter()
            .any(|n| n == key)
            .then(|| panels.iter().map(|n| Panel::from_key(n)).collect()),
        DockNode::Split { panes, .. } => panes.iter().find_map(|p| group(p, key)),
    }
}
fn edit_group(node: &mut DockNode, key: &str, f: &mut impl FnMut(&mut Vec<String>, &mut usize)) {
    match node {
        DockNode::Tabs { panels, selected } => {
            if panels.iter().any(|n| n == key) {
                f(panels, selected)
            }
        }
        DockNode::Split { panes, .. } => {
            for p in panes.iter_mut() {
                edit_group(p, key, f)
            }
        }
    }
}
fn select(node: &mut DockNode, panel: Panel) {
    edit_group(node, panel.key(), &mut |names, at| {
        *at = names.iter().position(|n| n == panel.key()).unwrap()
    });
}
fn minimum(node: &DockNode) -> [f32; 2] {
    let DockNode::Split { is_row, panes, .. } = node else {
        return PANE;
    };
    let [[a, b], [c, d]] = panes.each_ref().map(minimum);
    if *is_row {
        [a + DIVIDER + c, b.max(d)]
    } else {
        [a.max(c), b + DIVIDER + d]
    }
}
fn width_in(node: &DockNode, key: &str, width: f32) -> Option<f32> {
    let DockNode::Split {
        is_row,
        position,
        panes,
    } = node
    else {
        return group(node, key).map(|_| width);
    };
    let (first, second) = if *is_row {
        let space = width - DIVIDER;
        let w = match position {
            SplitPosition::Pixels(n) => *n,
            SplitPosition::Fraction(n) => space * n,
        };
        let w = w
            .min(space - minimum(&panes[1])[0])
            .max(minimum(&panes[0])[0]);
        (w, space - w)
    } else {
        (width, width)
    };
    width_in(&panes[0], key, first).or_else(|| width_in(&panes[1], key, second))
}
const WIDE: f32 = 1200.;
struct Defaults {
    wide: DockNode,
    compact: DockNode,
}
impl Defaults {
    fn new(mode: Mode) -> Self {
        let make = |wide| {
            let mut content = DockNode::tabs(["analysis"]);
            if mode == Mode::Live {
                content = DockNode::column(
                    SplitPosition::Fraction(if wide { 0.665 } else { 0.715 }),
                    content,
                    DockNode::tabs(["watches"]),
                );
            }
            DockNode::row(
                SplitPosition::Pixels(if wide { 240. } else { 260. }),
                DockNode::tabs(["browser"]),
                content,
            )
        };
        let mut result = Self {
            wide: make(true),
            compact: make(false),
        };
        if mode == Mode::Live {
            result.add_tuning();
        }
        result
    }
    fn add_tuning(&mut self) {
        if let DockNode::Split { panes, .. } = &mut self.wide {
            panes[1] = DockNode::row(
                SplitPosition::Fraction(0.735),
                std::mem::take(&mut panes[1]),
                DockNode::tabs(["tuning"]),
            );
        }
        beside_browser(&mut self.compact);
    }
}
fn beside_browser(tree: &mut DockNode) {
    edit_group(tree, "browser", &mut |names, _| names.push("tuning".into()));
}
pub struct Panels {
    id: usize,
    // Keep an unreadable extension until an explicit reset. Autosave must not
    // replace a newer or damaged document with the default arrangement.
    unrecognized: Option<toml::Value>,
    mode: Mode,
    defaults: Defaults,
    /// The layout once the user has moved or resized a panel. It never
    /// follows the window.
    arranged: Option<DockNode>,
    /// The width of the window, which the view measures.
    window: Cell<f32>,
    /// A classic scrollbar can take space without changing the window size.
    viewport: Cell<f32>,
    divider_revision: rxui::Value<u64>,
    /// Hidden panels keep their place in the tree.
    hidden: Vec<Panel>,
}

impl Default for Panels {
    fn default() -> Self {
        Self::new(Mode::Live)
    }
}

impl Panels {
    pub fn new(mode: Mode) -> Self {
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            unrecognized: None,
            mode,
            defaults: Defaults::new(mode),
            arranged: None,
            window: Cell::new(WIDE),
            viewport: Cell::new(WIDE),
            divider_revision: rxui::Value::new(0),
            hidden: vec![],
        }
    }

    /// Follows the window width until the user arranges the panels.
    pub fn fit(&self, width: f32) {
        self.window.set(width);
        self.viewport.set(width);
    }

    /// Use the scrollport for tools, but keep the window breakpoint stable.
    pub fn fit_viewport(&self, width: f32) {
        self.viewport.set(width);
    }

    fn tree(&self) -> &DockNode {
        match &self.arranged {
            Some(tree) => tree,
            None if self.window.get() < WIDE => &self.defaults.compact,
            None => &self.defaults.wide,
        }
    }

    fn trees(&mut self) -> impl Iterator<Item = &mut DockNode> {
        [&mut self.defaults.wide, &mut self.defaults.compact]
            .into_iter()
            .chain(&mut self.arranged)
    }

    pub fn has(&self, panel: Panel) -> bool {
        group(self.tree(), panel.key()).is_some()
    }

    pub fn reset(&mut self) {
        let fresh = Self::new(self.mode);
        let tuning = self.has(Panel::Tuning);
        let (console, can) = (self.has(Panel::Console), self.has(Panel::Can));
        let window = self.window.get();
        *self = fresh;
        self.fit(window);
        self.set_tuning(tuning);
        self.set_can(can, false);
        self.set_console(console, false);
    }

    // Restoring a panel position never authorizes an RTT cursor write.
    pub fn set_console(&mut self, enabled: bool, console_only: bool) {
        self.optional(Panel::Console, enabled, console_only);
    }

    pub fn set_can(&mut self, enabled: bool, only: bool) {
        self.optional(Panel::Can, enabled, only);
    }

    /// Show Tuning for live parameters or recorded writes.
    pub fn set_tuning(&mut self, enabled: bool) {
        if !enabled {
            self.remove(Panel::Tuning);
        } else if group(&self.defaults.wide, "tuning").is_none() {
            // Enabling the first RAM binding must not displace a full Table.
            if self.visible(Panel::Table)
                && self.hidden.contains(&Panel::Browser)
                && self.hidden.contains(&Panel::Analysis)
                && self.hidden.contains(&Panel::Watches)
            {
                self.hidden.push(Panel::Tuning);
            }
            self.defaults.add_tuning();
            if let Some(tree) = &mut self.arranged
                && group(tree, "tuning").is_none()
            {
                beside_browser(tree);
            }
        }
    }

    fn remove(&mut self, panel: Panel) {
        for tree in self.trees() {
            tree.retain(|name| name != panel.key());
        }
        self.hidden.retain(|p| *p != panel);
        // A different recording or board can lack the only visible panel.
        if !Panel::EACH
            .into_iter()
            .any(|p| self.has(p) && !self.hidden.contains(&p))
        {
            self.show(Panel::Analysis);
        }
    }

    fn optional(&mut self, panel: Panel, enabled: bool, only: bool) {
        if !enabled {
            self.remove(panel);
            return;
        }
        let neighbor = if only || panel == Panel::Can {
            Panel::Analysis
        } else {
            Panel::Watches
        };

        for tree in self.trees() {
            if group(tree, panel.key()).is_none() {
                edit_group(tree, neighbor.key(), &mut |tabs, at| {
                    if only {
                        *at = tabs.len();
                    }
                    tabs.push(panel.key().into());
                });
            }
        }
    }

    pub fn layout(&self) -> DockLayout {
        DockLayout {
            main: self.tree().clone(),
            closed: self.hidden.iter().map(|p| p.key().into()).collect(),
            windows: vec![],
        }
    }
    fn displayed(&self) -> DockNode {
        let mut node = self.tree().clone();
        node.retain(|n| !self.hidden.contains(&Panel::from_key(n)));
        node
    }
    pub fn visible(&self, panel: Panel) -> bool {
        fn front(node: &DockNode, key: &str) -> bool {
            match node {
                DockNode::Tabs { panels, selected } => {
                    panels.get(*selected).is_some_and(|n| n == key)
                }
                DockNode::Split { panes, .. } => panes.iter().any(|p| front(p, key)),
            }
        }
        front(&self.displayed(), panel.key())
    }
    pub fn available(&self, panel: Panel) -> bool {
        self.has(panel) || (self.mode == Mode::Live && panel == Panel::Table)
    }

    pub fn table_only(&mut self) {
        self.show(Panel::Table);
        self.hidden = Panel::EACH
            .into_iter()
            .filter(|&p| p != Panel::Table && self.has(p))
            .collect();
    }

    pub fn show(&mut self, panel: Panel) {
        if panel == Panel::Table && self.mode == Mode::Live {
            self.optional(panel, true, true);
        }
        self.hidden.retain(|p| *p != panel);
        // Both defaults follow, so the choice survives a resize.

        for tree in self.trees() {
            select(tree, panel);
        }
    }
    /// Hides a panel in front. Brings any other to the front.
    pub fn toggle(&mut self, panel: Panel) {
        if !self.visible(panel) {
            self.show(panel);
        } else if matches!(self.displayed(), DockNode::Split { .. })
            || self.siblings(panel).next().is_some()
        {
            self.hidden.push(panel);
        }
    }

    fn siblings(&self, panel: Panel) -> impl Iterator<Item = Panel> {
        group(&self.displayed(), panel.key())
            .unwrap_or_default()
            .into_iter()
            .filter(move |p| *p != panel)
    }
    /// The width of the group that shows a panel. A measured width would reach
    /// the view one layout too late.
    pub fn width(&self, panel: Panel) -> Option<f32> {
        self.divider_revision.get();
        let tree = self.displayed();
        let root = &tree;
        width_in(root, panel.key(), self.viewport.get().max(minimum(root)[0]))
    }

    /// Whether a panel has a dock header to itself.
    pub fn alone(&self, panel: Panel) -> bool {
        self.siblings(panel).next().is_none()
    }

    /// A grouped Browser yields its space to a sibling. A pane of its own
    /// closes.
    pub fn toggle_browser(&mut self) {
        let other = self.siblings(Panel::Browser).next();
        if let Some(other) = other.filter(|_| self.visible(Panel::Browser)) {
            self.show(other);
        } else {
            self.toggle(Panel::Browser);
        }
    }

    pub fn id(&self) -> usize {
        self.id
    }
    /// The dock has already resized its panes. Only consumers of a computed
    /// width (e.g. the Table) need a new snapshot for a divider movement.
    /// Returns true when the rest of the workspace must also refresh.
    pub fn commit(&mut self, id: usize, layout: &DockLayout) -> bool {
        fn same_panels(a: &DockNode, b: &DockNode) -> bool {
            match (a, b) {
                (
                    DockNode::Split {
                        is_row: x,
                        panes: a,
                        ..
                    },
                    DockNode::Split {
                        is_row: y,
                        panes: b,
                        ..
                    },
                ) => x == y && same_panels(&a[0], &b[0]) && same_panels(&a[1], &b[1]),
                _ => a == b,
            }
        }
        let same = same_panels(self.tree(), &layout.main)
            && layout.windows.is_empty()
            && self
                .hidden
                .iter()
                .map(|p| p.key())
                .eq(layout.closed.iter().map(String::as_str));
        let resized = same && self.tree() != &layout.main;
        self.apply(id, layout);
        if resized {
            self.divider_revision.update(|n| *n = n.wrapping_add(1));
        }
        !same
    }

    pub fn apply(&mut self, id: usize, layout: &DockLayout) {
        if id != self.id
            || !layout.windows.is_empty()
            || layout.closed.len() != self.hidden.len()
            || self
                .hidden
                .iter()
                .any(|p| !layout.closed.iter().any(|name| name == p.key()))
        {
            return;
        }
        let mut expected = self.tree().panels();
        let mut actual = layout.main.panels();
        expected.sort_unstable();
        actual.sort_unstable();
        if expected != actual {
            return;
        }
        let next = Node::capture(&layout.main);
        if next.clone().shape() == Node::capture(self.tree()).shape() {
            for p in next.selected() {
                if !self.hidden.contains(&p) {
                    self.show(p);
                }
            }
        } else {
            self.arranged = Some(layout.main.clone());
        }
    }
    pub fn load(mode: Mode, extensions: &toml::Table) -> Self {
        let Some(value) = extensions.get(mode.extension()) else {
            return Self::new(mode);
        };
        if let Some(panels) = value
            .clone()
            .try_into::<Saved>()
            .ok()
            .and_then(|saved| saved.restore(mode))
        {
            return panels;
        }
        let mut panels = Self::new(mode);
        panels.unrecognized = Some(value.clone());
        panels
    }

    pub fn save(&self, extensions: &mut toml::Table) -> Result<(), String> {
        if let Some(value) = &self.unrecognized {
            extensions.insert(self.mode.extension().into(), value.clone());
            return Ok(());
        }
        let saved = self.snapshot();
        if self.arranged.is_none() && saved == self.pristine().snapshot() {
            extensions.remove(self.mode.extension());
        } else {
            extensions.insert(
                self.mode.extension().into(),
                toml::Value::try_from(saved).map_err(|e| e.to_string())?,
            );
        }
        Ok(())
    }

    /// The default for the same optional panels.
    fn pristine(&self) -> Self {
        let mut fresh = Self::new(self.mode);
        fresh.set_tuning(self.has(Panel::Tuning));
        fresh.set_can(self.has(Panel::Can), false);
        fresh.set_console(self.has(Panel::Console), false);
        fresh
    }

    // An untouched layout is stored as the wide default. A narrow window must
    // not turn it into an arrangement.
    fn snapshot(&self) -> Saved {
        let tree = self.arranged.as_ref().unwrap_or(&self.defaults.wide);
        Saved {
            collapsed: self.hidden.contains(&Panel::Browser),
            hidden: self
                .hidden
                .iter()
                .copied()
                .filter(|p| *p != Panel::Browser)
                .collect(),
            root: Node::capture(tree),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    /// Hides the Browser. Older builds know only this flag.
    collapsed: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    hidden: Vec<Panel>,
    root: Node,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", deny_unknown_fields)]
enum Node {
    Tabs {
        panels: Vec<Panel>,
        selected: Panel,
    },
    Split {
        axis: Direction,
        position: Position,
        first: Box<Node>,
        second: Box<Node>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Direction {
    Horizontal,
    Vertical,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Position {
    Pixels(f32),
    Fraction(f32),
}

impl Node {
    fn capture(node: &DockNode) -> Self {
        match node {
            DockNode::Tabs { panels, selected } => Self::Tabs {
                selected: Panel::from_key(&panels[*selected]),
                panels: panels.iter().map(|p| Panel::from_key(p)).collect(),
            },
            DockNode::Split {
                is_row,
                position,
                panes,
            } => Self::Split {
                axis: if *is_row {
                    Direction::Horizontal
                } else {
                    Direction::Vertical
                },
                position: match position {
                    SplitPosition::Pixels(n) => Position::Pixels(*n),
                    SplitPosition::Fraction(n) => Position::Fraction(*n),
                },
                first: Box::new(Self::capture(&panes[0])),
                second: Box::new(Self::capture(&panes[1])),
            },
        }
    }
    /// The same tree with the first tab of each group in front.
    fn shape(mut self) -> Self {
        fn first(node: &mut Node) {
            match node {
                Node::Tabs { panels, selected } => *selected = panels[0],
                Node::Split {
                    first: a, second, ..
                } => {
                    first(a);
                    first(second);
                }
            }
        }
        first(&mut self);
        self
    }

    fn selected(&self) -> Vec<Panel> {
        match self {
            Self::Tabs { selected, .. } => vec![*selected],
            Self::Split { first, second, .. } => {
                let mut all = first.selected();
                all.extend(second.selected());
                all
            }
        }
    }

    fn restore(&self, seen: &mut Vec<Panel>) -> Option<DockNode> {
        Some(match self {
            Self::Tabs { panels, selected } => {
                let selected = panels.iter().position(|p| p == selected)?;
                for p in panels {
                    if seen.contains(p) {
                        return None;
                    }
                    seen.push(*p);
                }
                DockNode::Tabs {
                    panels: panels.iter().map(|p| p.key().into()).collect(),
                    selected,
                }
            }
            Self::Split {
                axis,
                position,
                first,
                second,
            } => {
                let position = match position {
                    Position::Pixels(n) if n.is_finite() && *n > 0. => SplitPosition::Pixels(*n),
                    Position::Fraction(n) if *n > 0. && *n < 1. => SplitPosition::Fraction(*n),
                    _ => return None,
                };
                DockNode::Split {
                    is_row: matches!(axis, Direction::Horizontal),
                    position,
                    panes: Box::new([first.restore(seen)?, second.restore(seen)?]),
                }
            }
        })
    }
}
impl Saved {
    fn restore(self, mode: Mode) -> Option<Panels> {
        let mut tree = self.root.restore(&mut vec![])?;
        let has = |p: Panel| group(&tree, p.key()).is_some();
        if !has(Panel::Analysis)
            || !has(Panel::Browser)
            || has(Panel::Watches) != (mode == Mode::Live)
            || mode == Mode::Replay && (has(Panel::Console) || has(Panel::Can) || has(Panel::Table))
            || self.hidden.iter().any(|p| !has(*p))
        {
            return None;
        }
        let mut panels = Panels::new(mode);
        panels.hidden = self.hidden;
        if self.collapsed {
            panels.hidden.push(Panel::Browser);
        }
        if mode == Mode::Live && !has(Panel::Tuning) {
            // Saved before Tuning had a panel. Its editor was in the Browser.
            beside_browser(&mut tree);
            if self.collapsed {
                panels.hidden.push(Panel::Tuning);
            }
        }
        for panel in [Panel::Tuning, Panel::Can, Panel::Console] {
            let there = group(&tree, panel.key()).is_some();
            match panel {
                Panel::Tuning => panels.set_tuning(there),
                Panel::Can => panels.set_can(there, false),
                _ => panels.set_console(there, false),
            }
        }
        let saved = Node::capture(&tree);
        let front = saved.selected();
        if saved.shape() == Node::capture(&panels.defaults.wide).shape() {
            // Only tabs or hidden panels differ from the default.
            let hidden = std::mem::take(&mut panels.hidden);
            for panel in front {
                // The compact default shares one group between Browser and
                // Tuning. The wide one cannot say which was in front.
                if !matches!(panel, Panel::Browser | Panel::Tuning) {
                    panels.show(panel);
                }
            }
            panels.hidden = hidden;
        } else {
            panels.arranged = Some(tree);
        }

        (!panels.displayed().panels().is_empty()).then_some(panels)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::demo_desk;
    use rxui::controls::{DockPanel, DockState, DockTarget};
    /// Saves and loads through the text of a workspace file.
    fn reopen(panels: &Panels) -> Panels {
        let mut data = toml::Table::new();
        panels.save(&mut data).unwrap();
        let text = toml::to_string_pretty(&data).unwrap();
        Panels::load(panels.mode, &toml::from_str(&text).unwrap())
    }

    fn drop_tab(panels: &Panels, panel: Panel, onto: Panel, index: usize) -> (usize, DockLayout) {
        let state = DockState::new(panels.layout());
        struct Empty;
        impl rxui::View for Empty {
            fn build(&self, ui: &mut rxui::Ui<'_, Self>) {
                ui.label("panel");
            }
        }
        for name in panels.tree().panels() {
            state.add(
                name,
                DockPanel::new(name.to_owned(), &rxui::Entity::new(Empty)),
            );
        }
        assert!(state.move_panel(panel.key(), DockTarget::Tab(onto.key(), index)));
        (panels.id(), state.layout())
    }
    fn widen_browser(panels: &mut Panels) {
        let mut layout = panels.layout();
        let DockNode::Split { position, .. } = &mut layout.main else {
            panic!()
        };
        *position = SplitPosition::Pixels(320.);
        panels.apply(panels.id(), &layout);
    }
    #[test]
    fn rtt_position_survives_save_but_requires_an_enabled_session() {
        let mut live = Panels::default();
        live.set_console(true, false);
        assert!(live.visible(Panel::Watches));
        live.show(Panel::Console);
        let mut restored = reopen(&live);
        restored.set_console(true, false);
        assert!(restored.visible(Panel::Console));
        restored.reset();
        assert!(restored.has(Panel::Console));
        assert!(restored.visible(Panel::Watches));
        restored.set_console(false, false);
        assert_eq!(restored.snapshot(), Panels::default().snapshot());
        assert!(live.snapshot().restore(Mode::Replay).is_none());
    }

    #[test]
    fn a_scrollbar_reduces_the_tool_width_without_switching_layouts() {
        let panels = Panels::default();
        panels.fit(WIDE);
        let width = panels.width(Panel::Analysis).unwrap();
        panels.fit_viewport(WIDE - 14.);
        assert!(panels.visible(Panel::Browser) && panels.visible(Panel::Tuning));
        assert!(panels.width(Panel::Analysis).unwrap() < width);
    }

    #[test]
    fn an_untouched_layout_follows_the_window_and_an_arranged_one_never_moves() {
        let mut live = Panels::default();
        live.fit(1440.);
        assert!(live.visible(Panel::Browser) && live.visible(Panel::Tuning));
        live.fit(960.);
        assert!(live.visible(Panel::Browser) && !live.visible(Panel::Tuning));
        // Tabs and hidden panels are not an arrangement.
        live.show(Panel::Tuning);
        assert!(live.visible(Panel::Tuning) && !live.visible(Panel::Browser));
        live.show(Panel::Browser);
        live.toggle_browser();
        assert!(live.visible(Panel::Tuning));
        live.fit(1440.);
        assert!(live.visible(Panel::Browser) && live.visible(Panel::Tuning));

        widen_browser(&mut live);
        let before = live.snapshot();
        for width in [960., 1440., 700.] {
            live.fit(width);
            assert_eq!(Node::capture(&live.displayed()), before.root);
        }
        let restored = reopen(&live);
        restored.fit(960.);
        assert_eq!(Node::capture(&restored.displayed()), before.root);

        // A narrow window can start an arrangement too.
        live.reset();
        live.fit(960.);
        widen_browser(&mut live);
        let narrow = Node::capture(&live.displayed());
        live.fit(1440.);
        assert_eq!(Node::capture(&live.displayed()), narrow);
    }

    #[test]
    fn saving_a_narrow_untouched_window_keeps_the_layout_untouched() {
        let mut live = Panels::default();
        live.fit(960.);
        live.show(Panel::Tuning);
        let mut data = toml::Table::new();
        live.save(&mut data).unwrap();
        assert!(data.is_empty());
        live.set_console(true, false);
        live.save(&mut data).unwrap();
        assert!(data.is_empty());
        live.toggle(Panel::Watches);
        let restored = reopen(&live);
        assert!(restored.arranged.is_none());
        assert_eq!(restored.hidden, [Panel::Watches]);
    }

    #[test]
    fn table_layout_round_trips_without_changing_the_default() {
        let mut live = Panels::default();
        assert!(!live.visible(Panel::Table));
        live.set_tuning(false);
        live.table_only();
        live.set_tuning(true);
        assert!(!live.visible(Panel::Tuning));
        let restored = reopen(&live);
        assert!(restored.visible(Panel::Table));
        assert!(!restored.visible(Panel::Browser));
        assert!(!Panels::new(Mode::Replay).available(Panel::Table));
    }

    #[test]
    fn older_layouts_gain_tuning_beside_the_browser() {
        // Written by 0.1.0-alpha.2 with Watches above Analysis.
        let text = |collapsed: bool, selected: &str| {
            format!(
                r#"
                [verlet_live_dock_v1]
                collapsed = {collapsed}
                [verlet_live_dock_v1.root]
                kind = "split"
                axis = "horizontal"
                position = {{ pixels = 310.0 }}
                [verlet_live_dock_v1.root.first]
                kind = "tabs"
                panels = ["browser"]
                selected = "browser"
                [verlet_live_dock_v1.root.second]
                kind = "split"
                axis = "vertical"
                position = {{ fraction = 0.25 }}
                [verlet_live_dock_v1.root.second.first]
                kind = "tabs"
                panels = ["watches", "rtt"]
                selected = "{selected}"
                [verlet_live_dock_v1.root.second.second]
                kind = "tabs"
                panels = ["analysis"]
                selected = "analysis"
                "#
            )
        };
        let load = |text: String| Panels::load(Mode::Live, &toml::from_str(&text).unwrap());
        let tabs = |panels: &[Panel], selected| {
            Box::new(Node::Tabs {
                panels: panels.to_vec(),
                selected,
            })
        };
        let migrated = |console| Node::Split {
            axis: Direction::Horizontal,
            position: Position::Pixels(310.),
            first: tabs(&[Panel::Browser, Panel::Tuning], Panel::Browser),
            second: Box::new(Node::Split {
                axis: Direction::Vertical,
                position: Position::Fraction(0.25),
                first: tabs(&[Panel::Watches, Panel::Console], console),
                second: tabs(&[Panel::Analysis], Panel::Analysis),
            }),
        };
        for (name, console) in [("watches", Panel::Watches), ("rtt", Panel::Console)] {
            let panels = load(text(false, name));
            for width in [1440., 960.] {
                panels.fit(width);
                assert_eq!(Node::capture(&panels.displayed()), migrated(console));
            }
            // The new file keeps the result.
            let again = reopen(&panels);
            assert_eq!(again.snapshot(), panels.snapshot());
        }
        // A closed Browser stays closed, and so does the tab that joined it.
        let mut closed = load(text(true, "watches"));
        assert!(!closed.visible(Panel::Browser) && !closed.visible(Panel::Tuning));
        assert_eq!(reopen(&closed).snapshot(), closed.snapshot());
        closed.show(Panel::Tuning);
        assert!(closed.visible(Panel::Tuning) && closed.visible(Panel::Watches));
    }

    #[test]
    fn replay_offers_tuning_only_with_recorded_writes() {
        let mut replay = Panels::new(Mode::Replay);
        assert!(!replay.has(Panel::Tuning));
        replay.set_tuning(true);
        assert!(replay.visible(Panel::Tuning) && replay.visible(Panel::Browser));
        let mut data = toml::Table::new();
        replay.save(&mut data).unwrap();
        assert!(data.is_empty());
        widen_browser(&mut replay);
        let mut restored = reopen(&replay);
        assert_eq!(restored.snapshot(), replay.snapshot());
        // The same workspace on a file without writes.
        restored.set_tuning(false);
        assert!(!restored.has(Panel::Tuning) && restored.visible(Panel::Analysis));
        restored.set_tuning(true);
        assert!(restored.has(Panel::Tuning) && restored.visible(Panel::Browser));
    }

    #[test]
    fn losing_the_only_visible_panel_reveals_the_charts() {
        let mut replay = Panels::new(Mode::Replay);
        replay.set_tuning(true);
        replay.toggle(Panel::Browser);
        replay.toggle(Panel::Analysis);
        assert!(replay.visible(Panel::Tuning));
        let mut restored = reopen(&replay);
        restored.set_tuning(false);
        assert!(restored.visible(Panel::Analysis));
        assert!(!restored.visible(Panel::Browser));
    }

    #[test]
    fn hidden_panels_keep_their_place_and_one_always_stays() {
        let mut live = Panels::default();
        live.toggle(Panel::Tuning);
        live.toggle(Panel::Watches);
        assert!(!live.visible(Panel::Tuning) && !live.visible(Panel::Watches));
        let mut restored = reopen(&live);
        assert_eq!(restored.snapshot(), live.snapshot());
        for panel in Panel::EACH {
            if restored.visible(panel) {
                restored.toggle(panel);
            }
        }
        let shown = |p: &Panels| Panel::EACH.into_iter().filter(|x| p.visible(*x)).count();
        assert_eq!(shown(&restored), 1);
        restored.reset();
        assert_eq!(restored.snapshot(), Panels::default().snapshot());
        live.toggle(Panel::Watches);
        live.toggle(Panel::Tuning);
        assert_eq!(live.snapshot(), Panels::default().snapshot());
    }

    #[test]
    fn nested_splits_resizes_and_grouped_tabs_round_trip_separately() {
        let mut live = Panels::default();
        let mut replay = Panels::new(Mode::Replay);
        let mut data = toml::Table::new();
        live.save(&mut data).unwrap();
        assert!(data.is_empty());
        let root = live.id();
        widen_browser(&mut live);
        live.save(&mut data).unwrap();
        let restored = Panels::load(Mode::Live, &data);
        assert_eq!(live.snapshot(), restored.snapshot());
        assert_ne!(root, restored.id());

        let (id, layout) = drop_tab(&live, Panel::Watches, Panel::Analysis, 0);
        live.apply(id, &layout);
        live.show(Panel::Analysis);
        live.toggle_browser();
        live.save(&mut data).unwrap();
        replay.toggle_browser();
        replay.save(&mut data).unwrap();
        let text = toml::to_string_pretty(&data).unwrap();
        let mut data = toml::from_str(&text).unwrap();
        assert_eq!(live.snapshot(), Panels::load(Mode::Live, &data).snapshot());
        assert_eq!(
            replay.snapshot(),
            Panels::load(Mode::Replay, &data).snapshot()
        );
        live.reset();
        live.save(&mut data).unwrap();
        assert_eq!(data.len(), 1);
        assert_eq!(
            replay.snapshot(),
            Panels::load(Mode::Replay, &data).snapshot()
        );
    }

    #[test]
    fn broken_extensions_cannot_remove_panels_or_install_invalid_splits() {
        let default = Panels::default().snapshot();
        let mut live = Panels::default();
        live.toggle_browser();
        let mut data = toml::Table::new();
        live.save(&mut data).unwrap();
        let text = toml::to_string(&data).unwrap();
        for (before, after) in [
            ("240.0", "-1.0"),
            ("fraction = 0.", "fraction = 1."),
            ("watches", "browser"),
            ("analysis", "unknown"),
        ] {
            let changed = text.replace(before, after);
            assert_ne!(changed, text);
            let data = toml::from_str(&changed).unwrap();
            let mut restored = Panels::load(Mode::Live, &data);
            assert_eq!(restored.snapshot(), default);
            let mut written = toml::Table::new();
            restored.save(&mut written).unwrap();
            assert_eq!(written, data);
            restored.reset();
            restored.save(&mut written).unwrap();
            assert!(written.is_empty());
        }
        let mut missing = Panels::default();
        missing.remove(Panel::Watches);
        assert!(missing.snapshot().restore(Mode::Live).is_none());
        assert!(default.restore(Mode::Replay).is_none());
    }

    #[test]
    fn hiding_the_browser_keeps_neighbor_edits_and_rejects_stale_drops() {
        let mut panels = Panels::default();
        panels.toggle_browser();
        let drop = drop_tab(&panels, Panel::Watches, Panel::Analysis, 1);
        panels.apply(drop.0, &drop.1);
        panels.toggle_browser();
        assert!(panels.visible(Panel::Browser));
        assert!(panels.visible(Panel::Watches));
        assert!(!panels.visible(Panel::Analysis));
        panels.reset();
        panels.apply(drop.0, &drop.1);
        assert_eq!(panels.snapshot(), Panels::default().snapshot());
    }

    #[test]
    fn dragging_the_browser_divider_saves_width_without_notifying_the_desk() {
        use rxui::{Find, Role, TestUi};
        let mut desk = demo_desk();
        desk.change_panels(|panels| panels.set_tuning(true));
        let entity = rxui::Entity::new(desk);
        let mut ui = TestUi::of(&entity, [1180., 780.]);
        ui.settle();
        ui.click(Find::key("panels-menu"));
        ui.click(Find::key("reset-panels"));
        ui.settle();
        let observed = entity.clone();
        let current =
            rxui::derive(move || observed.read(|d| d.tabs[0].work.charts.document.dock.layout()));
        let before = current.get();
        let width = |d: &crate::Desk| {
            d.tabs[0]
                .work
                .charts
                .document
                .dock
                .width(Panel::Browser)
                .unwrap()
        };
        let measured = entity.clone();
        let browser_width = rxui::derive(move || measured.read(width));
        let start = browser_width.get();
        let index = ui
            .find_all(Role::Splitter)
            .iter()
            .position(|e| e.rect[2] < e.rect[3])
            .unwrap();
        for _ in 0..4 {
            ui.drag(Find::role(Role::Splitter).nth(index), [12., 0.]);
        }
        ui.settle();
        // This derived read depends only on Desk and would see a changed
        // layout if even one of the divider commits notified it.
        assert_eq!(current.get(), before);
        assert!(browser_width.get() > start + 30.);
        assert_eq!(browser_width.get(), entity.read(width));
        entity.read(|d| {
            let panels = &d.tabs[0].work.charts.document.dock;
            assert_eq!(reopen(panels).layout(), panels.layout());
        });
        assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
    }

    #[test]
    #[ignore = "requires a GPU adapter and system fonts"]
    fn native_controls_for_docking() {
        use rxui::{Find, Role};
        let mut ui = crate::tests::rendered(demo_desk(), [1180., 780.]);
        ui.set_system(rxui::SystemState {
            reduce_motion: true,
            ..Default::default()
        });
        let chart = Find::key("chart-stack");
        ui.grab((Role::Tab, "Watches"));
        ui.drag_over(chart.clone());
        assert!(ui.release());
        assert!(!ui.has(chart.clone()));
        assert!(ui.read(|d| {
            d.desktop_snapshot(d.selected_view_id().unwrap())
                .unwrap()
                .charts
                .iter()
                .all(|c| !c.visible)
        }));
        ui.click((Role::Tab, "Analysis"));
        assert!(ui.has(chart.clone()));
        let [x, y, w, _] = ui.find(chart).rect;
        ui.grab((Role::Tab, "Watches"));
        ui.drag_to((ui.current(), [x + w * 0.5, y + 2.]));
        assert!(ui.release());
        assert!(
            ui.find((Role::Tab, "Watches")).center()[1]
                < ui.find((Role::Tab, "Analysis")).center()[1]
        );
        let (index, divider) = ui
            .find_all(Role::Splitter)
            .into_iter()
            .enumerate()
            .find(|(_, e)| e.rect[2] > e.rect[3])
            .unwrap();
        let start = divider.center();
        ui.drag(Find::role(Role::Splitter).nth(index), [0., -80.]);
        assert!(ui.find((Role::Tab, "Analysis")).center()[1] < start[1] - 40.);
        ui.click(Find::key("panels-menu"));
        ui.click(Find::key("panel-browser"));
        assert!(!ui.has(Find::key("search")));
        ui.click(Find::key("panels-menu"));
        ui.click(Find::key("reset-panels"));
        assert!(ui.has(Find::key("search")));
        assert_eq!(ui.read(|d| d.tabs[0].work.rows.len()), 2);
        assert!(ui.read(|d| d.tabs[0].work.charts.document.dock.visible(Panel::Watches)));
    }
}
