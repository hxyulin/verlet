//! One controlled dock per workspace. Only stable panel names cross the file boundary.
use rxui::{Axis, DockEvent, DockNode, DockNodeId, DockSide, DockTree, Key, SplitPosition};
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, cell::Cell};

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

    fn key(self) -> Key {
        self.title().into()
    }

    pub fn from_key(key: &Key) -> Self {
        Self::EACH
            .into_iter()
            .find(|panel| matches!(key, Key::String(name) if name.as_ref() == panel.title()))
            .expect("dock keys come from Panel")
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
pub const DIVIDER: f32 = 5.;

/// The space that a node needs to keep every pane at its minimum. RXUI applies
/// the same rule in the dock. [`Panels::width`] needs it before the layout.
fn minimum(node: &DockNode) -> [f32; 2] {
    let DockNode::Split(split) = node else {
        return PANE;
    };
    let [a, b] = minimum(split.first());
    let [c, d] = minimum(split.second());
    match split.axis() {
        rxui::Axis::Horizontal => [a + DIVIDER + c, b.max(d)],
        rxui::Axis::Vertical => [a.max(c), b + DIVIDER + d],
    }
}

/// The width of the group that holds `key`, in a node of this width.
fn width_in(node: &DockNode, key: &Key, width: f32) -> Option<f32> {
    let split = match node {
        DockNode::Tabs(tabs) => return tabs.panels().contains(key).then_some(width),
        DockNode::Split(split) => split,
    };
    let (first, second) = match split.axis() {
        rxui::Axis::Vertical => (width, width),
        rxui::Axis::Horizontal => {
            let space = width - DIVIDER;
            let [least, _] = minimum(split.first());
            let most = space - minimum(split.second())[0];
            let first = match split.position() {
                SplitPosition::Fraction(share) => space * share,
                SplitPosition::Pixels(first) => first,
            };
            let first = first.min(most).max(least);
            (first, space - first)
        }
    };
    width_in(split.first(), key, first).or_else(|| width_in(split.second(), key, second))
}

/// Three columns need this much window width.
const WIDE: f32 = 1200.;

/// The two default layouts. An untouched dock follows the window between them.
struct Defaults {
    wide: DockTree,
    compact: DockTree,
}

impl Defaults {
    fn new(mode: Mode) -> Self {
        let mut wide = DockTree::from_panels([Panel::Analysis.key()]).expect("one panel");
        let analysis = wide.root().id();
        wide.split(
            analysis,
            DockSide::Left,
            Panel::Browser.key(),
            SplitPosition::Pixels(240.),
        )
        .expect("browser beside analysis");
        let mut compact = DockTree::from_panels([Panel::Analysis.key()]).expect("one panel");
        let charts = compact.root().id();
        compact
            .split(
                charts,
                DockSide::Left,
                Panel::Browser.key(),
                SplitPosition::Pixels(260.),
            )
            .expect("browser beside analysis");
        let mut defaults = Self { wide, compact };
        if mode == Mode::Live {
            // Split Tuning off first, so that Watches stays below the charts.
            defaults.add_tuning();
            for (tree, group, share) in [
                (&mut defaults.wide, analysis, 0.665),
                (&mut defaults.compact, charts, 0.715),
            ] {
                tree.split(
                    group,
                    DockSide::Bottom,
                    Panel::Watches.key(),
                    SplitPosition::Fraction(share),
                )
                .expect("watches below analysis");
            }
        }
        defaults
    }

    // Only the first pane of a split can have a width in pixels.
    fn add_tuning(&mut self) {
        let charts = self.wide.group_for(&Panel::Analysis.key()).expect("charts");
        self.wide
            .split(
                charts,
                DockSide::Right,
                Panel::Tuning.key(),
                SplitPosition::Fraction(0.735),
            )
            .expect("tuning beside analysis");
        // Browser stays in front. A new session has nothing to tune until a
        // signal is found, and editing one brings Tuning forward.
        beside_browser(&mut self.compact);
    }
}

/// Adds Tuning to the Browser's tabs and keeps the tab that was in front.
fn beside_browser(tree: &mut DockTree) {
    if let Some(group) = tree.group_for(&Panel::Browser.key()) {
        let front = tree
            .node(group)
            .and_then(|n| n.tabs()?.selected())
            .cloned()
            .expect("nonempty group");
        let count = tree
            .node(group)
            .and_then(DockNode::tabs)
            .map_or(0, |t| t.panels().len());
        tree.insert(group, count, Panel::Tuning.key())
            .expect("one tuning panel");
        let _ = tree.select(group, &front);
    }
}

pub struct Panels {
    mode: Mode,
    defaults: Defaults,
    /// The layout once the user has moved or resized a panel. It never
    /// follows the window.
    arranged: Option<DockTree>,
    /// The width of the window, which the view measures.
    window: Cell<f32>,
    /// A classic scrollbar can take space without changing the window size.
    viewport: Cell<f32>,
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
            mode,
            defaults: Defaults::new(mode),
            arranged: None,
            window: Cell::new(WIDE),
            viewport: Cell::new(WIDE),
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

    fn tree(&self) -> &DockTree {
        match &self.arranged {
            Some(tree) => tree,
            None if self.window.get() < WIDE => &self.defaults.compact,
            None => &self.defaults.wide,
        }
    }

    fn trees(&mut self) -> impl Iterator<Item = &mut DockTree> {
        [&mut self.defaults.wide, &mut self.defaults.compact]
            .into_iter()
            .chain(&mut self.arranged)
    }

    pub fn has(&self, panel: Panel) -> bool {
        self.tree().group_for(&panel.key()).is_some()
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
        } else if self.defaults.wide.group_for(&Panel::Tuning.key()).is_none() {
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
                && tree.group_for(&Panel::Tuning.key()).is_none()
            {
                beside_browser(tree);
            }
        }
    }

    fn remove(&mut self, panel: Panel) {
        for tree in self.trees() {
            tree.remove(&panel.key());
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
        let key = panel.key();
        for tree in self.trees() {
            if tree.group_for(&key).is_none()
                && let Some(group) = tree.group_for(&neighbor.key())
            {
                let tabs = tree.node(group).unwrap().tabs().unwrap();
                tree.insert(group, tabs.panels().len(), key.clone())
                    .expect("new optional tab");
                if only {
                    let _ = tree.select(group, &key);
                }
            }
        }
    }

    pub fn displayed(&self) -> Cow<'_, DockTree> {
        if self.hidden.is_empty() {
            return Cow::Borrowed(self.tree());
        }
        let mut tree = self.tree().clone();
        for panel in &self.hidden {
            tree.remove(&panel.key());
        }
        Cow::Owned(tree)
    }

    pub fn visible(&self, panel: Panel) -> bool {
        let key = panel.key();
        let tree = self.displayed();
        tree.group_for(&key)
            .and_then(|id| tree.node(id)?.tabs()?.selected())
            == Some(&key)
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
        let key = panel.key();
        for tree in self.trees() {
            if let Some(group) = tree.group_for(&key) {
                let _ = tree.select(group, &key);
            }
        }
    }

    /// Hides a panel in front. Brings any other to the front.
    pub fn toggle(&mut self, panel: Panel) {
        if !self.visible(panel) {
            self.show(panel);
        } else if matches!(self.displayed().root(), DockNode::Split(_))
            || self.siblings(panel).next().is_some()
        {
            self.hidden.push(panel);
        }
    }

    fn siblings(&self, panel: Panel) -> impl Iterator<Item = Panel> {
        let key = panel.key();
        let tree = self.displayed();
        let panels: Vec<_> = tree
            .group_for(&key)
            .and_then(|id| tree.node(id)?.tabs())
            .map(|tabs| tabs.panels().iter().map(Panel::from_key).collect())
            .unwrap_or_default();
        panels.into_iter().filter(move |p| *p != panel)
    }

    /// The width of the group that shows a panel. A measured width would reach
    /// the view one layout too late.
    pub fn width(&self, panel: Panel) -> Option<f32> {
        let tree = self.displayed();
        let root = tree.root();
        width_in(
            root,
            &panel.key(),
            self.viewport.get().max(minimum(root)[0]),
        )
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

    pub fn apply(&mut self, event: &DockEvent) {
        match event {
            // Panels hide from the menu. A tab has no close button.
            DockEvent::Close { .. } => {}
            DockEvent::Select { group, panel } => {
                // Reject a stale group ID after a tab change or reset.
                if self.tree().group_for(panel) == Some(*group) {
                    self.show(Panel::from_key(panel));
                }
            }
            _ => {
                let mut tree = self.tree().clone();
                if tree.apply(event) == Ok(true) {
                    self.arranged = Some(tree);
                }
            }
        }
    }

    pub fn load(mode: Mode, extensions: &toml::Table) -> Self {
        let Some(saved) = extensions
            .get(mode.extension())
            .cloned()
            .and_then(|value| value.try_into::<Saved>().ok())
        else {
            return Self::new(mode);
        };
        saved.restore(mode).unwrap_or_else(|| Self::new(mode))
    }

    pub fn save(&self, extensions: &mut toml::Table) -> Result<(), String> {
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
            root: Node::capture(tree.root()),
        }
    }
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    /// Hides the Browser. Older builds know only this flag.
    collapsed: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    hidden: Vec<Panel>,
    root: Node,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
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

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Direction {
    Horizontal,
    Vertical,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Position {
    Pixels(f32),
    Fraction(f32),
}

impl Node {
    fn capture(node: &DockNode) -> Self {
        match node {
            DockNode::Tabs(tabs) => Self::Tabs {
                panels: tabs.panels().iter().map(Panel::from_key).collect(),
                selected: Panel::from_key(tabs.selected().expect("nonempty group")),
            },
            DockNode::Split(split) => Self::Split {
                axis: match split.axis() {
                    Axis::Horizontal => Direction::Horizontal,
                    Axis::Vertical => Direction::Vertical,
                },
                position: match split.position() {
                    SplitPosition::Pixels(px) => Position::Pixels(px),
                    SplitPosition::Fraction(f) => Position::Fraction(f),
                },
                first: Box::new(Self::capture(split.first())),
                second: Box::new(Self::capture(split.second())),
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

    fn seed(&self) -> Option<Panel> {
        match self {
            Self::Tabs { panels, .. } => panels.first().copied(),
            Self::Split { first, .. } => first.seed(),
        }
    }

    // Each subtree starts with its first tab already installed. RXUI checks
    // duplicate keys, splitter bounds and selection membership as we go.
    fn populate(&self, tree: &mut DockTree, group: DockNodeId) -> Option<()> {
        match self {
            Self::Tabs { panels, selected } => {
                for (index, panel) in panels.iter().enumerate().skip(1) {
                    tree.insert(group, index, panel.key()).ok()?;
                }
                tree.select(group, &selected.key()).ok()?;
            }
            Self::Split {
                axis,
                position,
                first,
                second,
            } => {
                let side = match axis {
                    Direction::Horizontal => DockSide::Right,
                    Direction::Vertical => DockSide::Bottom,
                };
                let extent = match *position {
                    Position::Pixels(px) => SplitPosition::Pixels(px),
                    Position::Fraction(f) => SplitPosition::Fraction(f),
                };
                let other = tree.split(group, side, second.seed()?.key(), extent).ok()?;
                first.populate(tree, group)?;
                second.populate(tree, other)?;
            }
        }
        Some(())
    }
}

impl Saved {
    fn restore(self, mode: Mode) -> Option<Panels> {
        let mut tree = DockTree::from_panels([self.root.seed()?.key()]).ok()?;
        let root = tree.root().id();
        self.root.populate(&mut tree, root)?;
        let has = |panel: Panel| tree.group_for(&panel.key()).is_some();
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
            let there = tree.group_for(&panel.key()).is_some();
            match panel {
                Panel::Tuning => panels.set_tuning(there),
                Panel::Can => panels.set_can(there, false),
                _ => panels.set_console(there, false),
            }
        }
        let saved = Node::capture(tree.root());
        let front = saved.selected();
        if saved.shape() == Node::capture(panels.defaults.wide.root()).shape() {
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
        // Something must remain on screen.
        let shown = panels
            .displayed()
            .root()
            .tabs()
            .is_none_or(|t| !t.panels().is_empty());
        shown.then_some(panels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::demo_desk;
    use rxui::{DockDropTarget, PointerEvent, SemanticRole, TestUi, drawing::GraphicsContext};

    /// Saves and loads through the text of a workspace file.
    fn reopen(panels: &Panels) -> Panels {
        let mut data = toml::Table::new();
        panels.save(&mut data).unwrap();
        let text = toml::to_string_pretty(&data).unwrap();
        Panels::load(panels.mode, &toml::from_str(&text).unwrap())
    }

    fn drop_tab(panels: &Panels, panel: Panel, onto: Panel, index: usize) -> DockEvent {
        let tree = panels.displayed();
        DockEvent::Drop {
            source: tree.group_for(&panel.key()).unwrap(),
            panel: panel.key(),
            target: DockDropTarget::Tab {
                group: tree.group_for(&onto.key()).unwrap(),
                index,
            },
        }
    }

    fn widen_browser(panels: &mut Panels) {
        let mut tree = panels.tree().clone();
        let split = tree.root().id();
        assert!(tree.resize(split, SplitPosition::Pixels(320.)).unwrap());
        panels.arranged = Some(tree);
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
            assert_eq!(Node::capture(live.displayed().root()), before.root);
        }
        let restored = reopen(&live);
        restored.fit(960.);
        assert_eq!(Node::capture(restored.displayed().root()), before.root);

        // A narrow window can start an arrangement too.
        live.reset();
        live.fit(960.);
        widen_browser(&mut live);
        let narrow = Node::capture(live.displayed().root());
        live.fit(1440.);
        assert_eq!(Node::capture(live.displayed().root()), narrow);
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
                assert_eq!(Node::capture(panels.displayed().root()), migrated(console));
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
        let root = live.displayed().root().id();
        widen_browser(&mut live);
        live.save(&mut data).unwrap();
        let restored = Panels::load(Mode::Live, &data);
        assert_eq!(live.snapshot(), restored.snapshot());
        assert_ne!(root, restored.displayed().root().id());

        live.apply(&drop_tab(&live, Panel::Watches, Panel::Analysis, 0));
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
            assert_eq!(Panels::load(Mode::Live, &data).snapshot(), default);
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
        panels.apply(&drop);
        panels.toggle_browser();
        assert!(panels.visible(Panel::Browser));
        assert!(panels.visible(Panel::Watches));
        assert!(!panels.visible(Panel::Analysis));
        panels.reset();
        panels.apply(&drop);
        assert_eq!(panels.snapshot(), Panels::default().snapshot());
    }

    #[test]
    #[ignore = "requires a GPU adapter and system fonts"]
    fn native_controls_for_docking() {
        let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
        let mut ui = TestUi::new(&graphics, [1180, 780], demo_desk()).unwrap();
        ui.painter_mut().fonts_mut().load_system_fonts();
        ui.runtime().set_reduce_motion(true);
        ui.render().unwrap();
        let header = |ui: &TestUi<crate::Desk>, title: &str| {
            let id = ui
                .ui()
                .semantics()
                .find(|n| n.role == SemanticRole::Tab && n.label == Some(title))
                .unwrap()
                .id;
            let b = ui.ui().element(id).unwrap().bounds;
            [b.x + b.width / 2., b.y + b.height / 2.]
        };
        let from = header(&ui, "Watches");
        let chart = ui.element("chart-stack").unwrap().unwrap().bounds;
        let to = [chart.x + chart.width / 2., chart.y + chart.height / 2.];
        ui.pointer(PointerEvent::Pressed(from)).unwrap();
        ui.pointer(PointerEvent::Moved(to)).unwrap();
        assert!(ui.ui().dock_drag().is_some());
        ui.pointer(PointerEvent::Released(to)).unwrap();
        ui.render().unwrap();
        assert!(ui.element("chart-stack").unwrap().is_none());
        assert!(ui.read(|d| {
            d.desktop_snapshot(d.selected_view_id().unwrap())
                .unwrap()
                .charts
                .iter()
                .all(|c| !c.visible)
        }));
        let analysis = header(&ui, "Analysis");
        ui.pointer(PointerEvent::Pressed(analysis)).unwrap();
        ui.pointer(PointerEvent::Released(analysis)).unwrap();
        assert!(ui.element("chart-stack").unwrap().is_some());
        // Split the grouped tab back out along the top, then resize the new divider.
        let watches = header(&ui, "Watches");
        let chart = ui.element("chart-stack").unwrap().unwrap().bounds;
        let top = [chart.x + chart.width * 0.5, chart.y + 2.];
        ui.pointer(PointerEvent::Pressed(watches)).unwrap();
        ui.pointer(PointerEvent::Moved(top)).unwrap();
        ui.pointer(PointerEvent::Released(top)).unwrap();
        ui.prepare().unwrap();
        assert!(header(&ui, "Watches")[1] < header(&ui, "Analysis")[1]);
        let divider = ui
            .ui()
            .elements()
            .find(|e| e.kind == rxui::ElementType::Splitter && e.bounds.width > e.bounds.height)
            .unwrap()
            .bounds;
        let start = [
            divider.x + divider.width / 2.,
            divider.y + divider.height / 2.,
        ];
        let end = [start[0], start[1] - 80.];
        ui.pointer(PointerEvent::Pressed(start)).unwrap();
        ui.pointer(PointerEvent::Moved(end)).unwrap();
        ui.pointer(PointerEvent::Released(end)).unwrap();
        ui.prepare().unwrap();
        assert!(header(&ui, "Analysis")[1] < start[1] - 40.);
        assert!(ui.click("panels-menu").unwrap());
        assert!(ui.click("panel-browser").unwrap());
        assert!(ui.element("search").unwrap().is_none());
        assert!(ui.click("panels-menu").unwrap());
        assert!(ui.click("reset-panels").unwrap());
        assert!(ui.element("search").unwrap().is_some());
        assert_eq!(ui.read(|d| d.tabs[0].work.rows.len()), 2);
        assert!(ui.read(|d| d.tabs[0].work.charts.document.dock.visible(Panel::Watches)));
    }
}
