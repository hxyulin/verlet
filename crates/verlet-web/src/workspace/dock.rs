//! The panes of one recording, arranged like the desktop: the browser on
//! the left, the charts beside it and the watches and tasks below. A small
//! window stacks every pane in one tab group.
use rxui::{Axis, DockEvent, DockNode, DockSide, DockTree, Key, SplitPosition};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Panel {
    Browser,
    Analysis,
    Watches,
    Tasks,
}

impl Panel {
    pub const ALL: [Self; 4] = [Self::Browser, Self::Analysis, Self::Watches, Self::Tasks];

    pub fn title(self) -> &'static str {
        match self {
            Self::Browser => "Browser",
            Self::Analysis => "Analysis",
            Self::Watches => "Watches",
            Self::Tasks => "Tasks",
        }
    }

    pub fn key(self) -> Key {
        self.title().into()
    }

    pub fn from_key(key: &Key) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|panel| matches!(key, Key::String(name) if name.as_ref() == panel.title()))
    }
}

/// Width of the divider between two panes.
pub const DIVIDER: f32 = 5.;
/// The browser pane when a recording opens.
const BROWSER: f32 = 240.;

pub struct Panels {
    signals: bool,
    tasks: bool,
    /// Splits for a window with room for them.
    wide: DockTree,
    /// One tab group for a small window.
    stacked: DockTree,
    compact: bool,
    /// The browser left the wide layout to give the charts its width.
    collapsed: bool,
}

impl Panels {
    /// The panes for a recording with signals, tasks or both.
    pub fn new(signals: bool, tasks: bool) -> Self {
        let first = if signals {
            Panel::Analysis
        } else {
            Panel::Tasks
        };
        let mut wide = DockTree::from_panels([first.key()]).expect("one panel");
        let mut stacked = wide.clone();
        if signals {
            let analysis = wide.root().id();
            wide.split(
                analysis,
                DockSide::Left,
                Panel::Browser.key(),
                SplitPosition::Pixels(BROWSER),
            )
            .expect("browser beside analysis");
            let below = wide
                .split(
                    analysis,
                    DockSide::Bottom,
                    if tasks { Panel::Tasks } else { Panel::Watches }.key(),
                    SplitPosition::Fraction(if tasks { 0.58 } else { 0.76 }),
                )
                .expect("a pane below analysis");
            let group = stacked.root().id();
            let mut rest = vec![Panel::Watches, Panel::Browser];
            if tasks {
                wide.insert(below, 1, Panel::Watches.key())
                    .expect("watches behind tasks");
                rest.insert(0, Panel::Tasks);
            }
            for (index, panel) in rest.into_iter().enumerate() {
                stacked
                    .insert(group, index + 1, panel.key())
                    .expect("a tab beside analysis");
            }
        }
        Self {
            signals,
            tasks,
            wide,
            stacked,
            compact: false,
            collapsed: false,
        }
    }

    pub fn reset(&mut self) {
        let compact = self.compact;
        *self = Self::new(self.signals, self.tasks);
        self.compact = compact;
    }

    /// Stack the panes in one tab group, or restore the splits.
    pub fn set_compact(&mut self, compact: bool) {
        self.compact = compact;
    }

    pub fn compact(&self) -> bool {
        self.compact
    }

    pub fn has(&self, panel: Panel) -> bool {
        self.wide.group_for(&panel.key()).is_some()
    }

    fn tree(&self) -> &DockTree {
        if self.compact {
            &self.stacked
        } else {
            &self.wide
        }
    }

    /// The tree to draw.
    pub fn displayed(&self) -> DockTree {
        let mut tree = self.tree().clone();
        if self.collapsed && !self.compact {
            tree.remove(&Panel::Browser.key());
        }
        tree
    }

    /// The pane draws its content. A tab behind another draws nothing.
    pub fn visible(&self, panel: Panel) -> bool {
        if self.collapsed && !self.compact && panel == Panel::Browser {
            return false;
        }
        let key = panel.key();
        let tree = self.tree();
        tree.group_for(&key)
            .and_then(|id| tree.node(id)?.tabs()?.selected())
            == Some(&key)
    }

    /// Bring a pane to the front of its group.
    pub fn show(&mut self, panel: Panel) {
        if panel == Panel::Browser {
            self.collapsed = false;
        }
        let key = panel.key();
        let tree = if self.compact {
            &mut self.stacked
        } else {
            &mut self.wide
        };
        if let Some(group) = tree.group_for(&key) {
            let _ = tree.select(group, &key);
        }
    }

    /// Hide a browser that has its own pane, or show it again. A browser
    /// that shares a group yields to the tab beside it.
    pub fn toggle_browser(&mut self) {
        if !self.has(Panel::Browser) {
            return;
        }
        if !self.visible(Panel::Browser) {
            self.show(Panel::Browser);
            return;
        }
        let browser = Panel::Browser.key();
        let compact = self.compact;
        let tree = if compact {
            &mut self.stacked
        } else {
            &mut self.wide
        };
        let Some(group) = tree.group_for(&browser) else {
            return;
        };
        let other = tree
            .node(group)
            .and_then(DockNode::tabs)
            .and_then(|tabs| tabs.panels().iter().find(|p| **p != browser).cloned());
        match other {
            Some(other) => drop(tree.select(group, &other)),
            None => self.collapsed = !compact,
        }
    }

    /// Accept a drag, a tab choice or a resize. Panes are permanent.
    pub fn apply(&mut self, event: &DockEvent) {
        if matches!(event, DockEvent::Close { .. }) {
            return;
        }
        // A stale group ID after a reset is rejected by the tree.
        let _ = if self.compact {
            self.stacked.apply(event)
        } else {
            self.wide.apply(event)
        };
    }

    /// The size of a pane inside a dock of `total` logical pixels, from the
    /// requested split positions.
    pub fn extent(&self, panel: Panel, total: [f32; 2]) -> [f32; 2] {
        fn find(node: &DockNode, key: &Key, size: [f32; 2]) -> Option<[f32; 2]> {
            match node {
                DockNode::Tabs(tabs) => tabs.panels().contains(key).then_some(size),
                DockNode::Split(split) => {
                    let axis = usize::from(split.axis() == Axis::Vertical);
                    let room = (size[axis] - DIVIDER).max(0.);
                    let first = match split.position() {
                        SplitPosition::Pixels(px) => px.min(room),
                        SplitPosition::Fraction(f) => room * f,
                    };
                    let mut a = size;
                    a[axis] = first;
                    let mut b = size;
                    b[axis] = room - first;
                    find(split.first(), key, a).or_else(|| find(split.second(), key, b))
                }
            }
        }
        let tree = self.displayed();
        find(tree.root(), &panel.key(), total).unwrap_or(total)
    }
}
