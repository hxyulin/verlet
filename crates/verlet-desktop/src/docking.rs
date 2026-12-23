//! One controlled dock per workspace. Only stable panel names cross the file boundary.
use rxui::{Axis, DockEvent, DockNode, DockNodeId, DockSide, DockTree, Key, SplitPosition};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Panel {
    Browser,
    Analysis,
    Watches,
    Can,
    #[serde(alias = "rtt")]
    Console,
}

impl Panel {
    pub fn title(self) -> &'static str {
        match self {
            Self::Browser => "Browser",
            Self::Analysis => "Analysis",
            Self::Watches => "Watches",
            Self::Can => "CAN",
            Self::Console => "Console",
        }
    }

    fn key(self) -> Key {
        self.title().into()
    }

    pub fn from_key(key: &Key) -> Self {
        [
            Self::Browser,
            Self::Analysis,
            Self::Watches,
            Self::Console,
            Self::Can,
        ]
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

pub struct Panels {
    mode: Mode,
    tree: DockTree,
    collapsed: bool,
}

impl Default for Panels {
    fn default() -> Self {
        Self::new(Mode::Live)
    }
}

impl Panels {
    pub fn new(mode: Mode) -> Self {
        let mut tree = DockTree::from_panels([Panel::Analysis.key()]).expect("one panel");
        let analysis = tree.root().id();
        tree.split(
            analysis,
            DockSide::Left,
            Panel::Browser.key(),
            SplitPosition::Pixels(226.),
        )
        .expect("browser beside analysis");
        if mode == Mode::Live {
            tree.split(
                analysis,
                DockSide::Bottom,
                Panel::Watches.key(),
                SplitPosition::Fraction(0.76),
            )
            .expect("watches below analysis");
        }
        Self {
            mode,
            tree,
            collapsed: false,
        }
    }

    pub fn reset(&mut self) {
        let console = self.tree.group_for(&Panel::Console.key()).is_some();
        let can = self.tree.group_for(&Panel::Can.key()).is_some();
        *self = Self::new(self.mode);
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

    fn optional(&mut self, panel: Panel, enabled: bool, only: bool) {
        let key = panel.key();
        if !enabled {
            self.tree.remove(&key);
            return;
        }
        let neighbor = if only || panel == Panel::Can {
            Panel::Analysis
        } else {
            Panel::Watches
        };
        if self.tree.group_for(&key).is_none()
            && let Some(group) = self.tree.group_for(&neighbor.key())
        {
            let tabs = self.tree.node(group).unwrap().tabs().unwrap();
            self.tree
                .insert(group, tabs.panels().len(), key)
                .expect("new optional tab");
            if only {
                self.show(panel);
            }
        }
    }

    pub fn displayed(&self) -> Cow<'_, DockTree> {
        if self.collapsed {
            let mut tree = self.tree.clone();
            tree.remove(&Panel::Browser.key());
            Cow::Owned(tree)
        } else {
            Cow::Borrowed(&self.tree)
        }
    }

    pub fn visible(&self, panel: Panel) -> bool {
        if self.collapsed && panel == Panel::Browser {
            return false;
        }
        let key = panel.key();
        self.tree
            .group_for(&key)
            .and_then(|id| self.tree.node(id)?.tabs()?.selected())
            == Some(&key)
    }

    pub fn show(&mut self, panel: Panel) {
        if panel == Panel::Browser {
            self.collapsed = false;
        }
        let key = panel.key();
        if let Some(group) = self.tree.group_for(&key) {
            let _ = self.tree.select(group, &key);
        }
    }

    pub fn toggle_browser(&mut self) {
        if !self.visible(Panel::Browser) {
            self.show(Panel::Browser);
            return;
        }
        // A grouped browser can yield its space to a sibling. Only collapse a
        // standalone pane, so visible tab indices always match the stored tree.
        let browser = Panel::Browser.key();
        let group = self
            .tree
            .group_for(&browser)
            .expect("every layout has a browser");
        let tabs = self
            .tree
            .node(group)
            .and_then(DockNode::tabs)
            .expect("browser group");
        if let Some(other) = tabs.panels().iter().find(|p| **p != browser).cloned() {
            let _ = self.tree.select(group, &other);
        } else {
            self.collapsed = true;
        }
    }

    pub fn apply(&mut self, event: &DockEvent) {
        // Reject stale group IDs after a tab change or reset. Panels are permanent.
        if !matches!(event, DockEvent::Close { .. }) {
            let _ = self.tree.apply(event);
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
        if saved == Self::new(self.mode).snapshot() {
            extensions.remove(self.mode.extension());
        } else {
            extensions.insert(
                self.mode.extension().into(),
                toml::Value::try_from(saved).map_err(|e| e.to_string())?,
            );
        }
        Ok(())
    }

    fn snapshot(&self) -> Saved {
        Saved {
            collapsed: self.collapsed,
            root: Node::capture(self.tree.root()),
        }
    }
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    collapsed: bool,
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
        tree.group_for(&Panel::Analysis.key())?;
        let browser = tree.group_for(&Panel::Browser.key())?;
        if tree.group_for(&Panel::Watches.key()).is_some() != (mode == Mode::Live)
            || mode == Mode::Replay
                && [Panel::Console, Panel::Can]
                    .iter()
                    .any(|p| tree.group_for(&p.key()).is_some())
            || self.collapsed && tree.node(browser)?.tabs()?.panels().len() != 1
        {
            return None;
        }
        Some(Panels {
            mode,
            tree,
            collapsed: self.collapsed,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::demo_desk;
    use rxui::{DockDropTarget, PointerEvent, SemanticRole, TestUi, drawing::GraphicsContext};

    #[test]
    fn rtt_position_survives_save_but_requires_an_enabled_session() {
        let mut live = Panels::default();
        live.set_console(true, false);
        assert!(live.visible(Panel::Watches));
        live.show(Panel::Console);
        let mut data = toml::Table::new();
        live.save(&mut data).unwrap();
        let mut restored = Panels::load(Mode::Live, &data);
        restored.set_console(true, false);
        assert!(restored.visible(Panel::Console));
        restored.reset();
        assert!(restored.tree.group_for(&Panel::Console.key()).is_some());
        restored.set_console(false, false);
        assert_eq!(restored.snapshot(), Panels::default().snapshot());
        assert!(live.snapshot().restore(Mode::Replay).is_none());
    }

    #[test]
    fn nested_splits_resizes_and_grouped_tabs_round_trip_separately() {
        let mut live = Panels::default();
        let mut replay = Panels::new(Mode::Replay);
        let mut data = toml::Table::new();
        live.save(&mut data).unwrap();
        assert!(data.is_empty());
        let root = live.tree.root().id();
        live.tree.resize(root, SplitPosition::Pixels(320.)).unwrap();
        live.save(&mut data).unwrap();
        let restored = Panels::load(Mode::Live, &data);
        assert_eq!(live.snapshot(), restored.snapshot());
        assert_ne!(root, restored.tree.root().id());

        let group = live.tree.group_for(&Panel::Analysis.key()).unwrap();
        live.tree
            .move_panel(&Panel::Watches.key(), group, 0)
            .unwrap();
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
            ("226.0", "-1.0"),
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
        missing.tree.remove(&Panel::Watches.key());
        assert!(missing.snapshot().restore(Mode::Live).is_none());
        assert!(default.restore(Mode::Replay).is_none());
    }

    #[test]
    fn hiding_the_browser_keeps_neighbor_edits_and_rejects_stale_drops() {
        let mut panels = Panels::default();
        panels.toggle_browser();
        let tree = panels.displayed();
        let drop = DockEvent::Drop {
            source: tree.group_for(&Panel::Watches.key()).unwrap(),
            panel: Panel::Watches.key(),
            target: DockDropTarget::Tab {
                group: tree.group_for(&Panel::Analysis.key()).unwrap(),
                index: 1,
            },
        };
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
        assert!(ui.click("toggle-browser").unwrap());
        assert!(ui.element("search").unwrap().is_none());
        assert!(ui.click("workspace").unwrap());
        assert!(ui.click("reset-panels").unwrap());
        assert!(ui.element("search").unwrap().is_some());
        assert_eq!(ui.read(|d| d.tabs[0].work.rows.len()), 2);
        assert!(ui.read(|d| d.tabs[0].work.charts.document.dock.visible(Panel::Watches)));
    }
}
