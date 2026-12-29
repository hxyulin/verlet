//! The panes of one recording, arranged like the desktop: the browser on
//! the left, the charts beside it and the watches and tasks below. A small
//! window stacks every pane in one tab group.
use rxui::controls::{DockLayout, DockNode, SplitPosition};
type Key = String;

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
        Self::ALL.into_iter().find(|panel| key == panel.title())
    }
}

/// Width of the divider between two panes.
pub const DIVIDER: f32 = 1.;
/// The browser pane when a recording opens.
const BROWSER: f32 = 240.;

pub struct Panels {
    signals: bool,
    tasks: bool,
    /// Splits for a window with room for them.
    wide: DockNode,
    /// One tab group for a small window.
    stacked: DockNode,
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

        let mut names = vec![first.key()];
        if signals {
            if tasks {
                names.push(Panel::Tasks.key());
            }
            names.extend([Panel::Watches.key(), Panel::Browser.key()]);
        }
        let stacked = DockNode::tabs(names.clone());
        let wide = if signals {
            names.pop();
            names.remove(0);
            DockNode::row(
                SplitPosition::Pixels(BROWSER),
                DockNode::tabs([Panel::Browser.key()]),
                DockNode::column(
                    SplitPosition::Fraction(if tasks { 0.58 } else { 0.76 }),
                    DockNode::tabs([Panel::Analysis.key()]),
                    DockNode::tabs(names),
                ),
            )
        } else {
            stacked.clone()
        };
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
        self.wide.panels().contains(&panel.title())
    }

    fn tree(&self) -> &DockNode {
        if self.compact {
            &self.stacked
        } else {
            &self.wide
        }
    }

    pub(super) fn layout(&self) -> DockLayout {
        let mut layout = DockLayout::from(self.tree().clone());
        if self.collapsed && !self.compact {
            layout.closed.push(Panel::Browser.key());
        }
        layout
    }

    pub fn displayed(&self) -> DockNode {
        let mut tree = self.tree().clone();
        if self.collapsed && !self.compact {
            tree.retain(|p| p != Panel::Browser.title());
        }
        tree
    }
    pub fn visible(&self, p: Panel) -> bool {
        fn visible(n: &DockNode, p: Panel) -> bool {
            match n {
                DockNode::Tabs { panels, selected } => {
                    panels.get(*selected).is_some_and(|key| key == p.title())
                }
                DockNode::Split { panes, .. } => panes.iter().any(|n| visible(n, p)),
            }
        }
        visible(&self.displayed(), p)
    }
    fn select(&mut self, p: Panel, other: bool) -> bool {
        fn select(n: &mut DockNode, p: Panel, other: bool) -> bool {
            match n {
                DockNode::Tabs { panels, selected } => {
                    if !panels.contains(&p.key()) {
                        return false;
                    }
                    if let Some(index) = panels.iter().position(|k| (k == p.title()) != other) {
                        *selected = index;
                        true
                    } else {
                        false
                    }
                }
                DockNode::Split { panes, .. } => panes.iter_mut().any(|n| select(n, p, other)),
            }
        }
        select(
            if self.compact {
                &mut self.stacked
            } else {
                &mut self.wide
            },
            p,
            other,
        )
    }
    pub fn show(&mut self, p: Panel) {
        if p == Panel::Browser {
            self.collapsed = false;
        }
        self.select(p, false);
    }
    pub fn toggle_browser(&mut self) {
        if !self.visible(Panel::Browser) {
            self.show(Panel::Browser);
        } else if !self.select(Panel::Browser, true) {
            self.collapsed = !self.compact;
        }
    }
    pub fn apply(&mut self, layout: &DockLayout) {
        if self.compact {
            self.stacked = layout.main.clone();
        } else {
            self.wide = layout.main.clone();
        }
    }
    /// The size of a pane inside a dock of `total` logical pixels, from the
    /// requested split positions.
    pub fn extent(&self, panel: Panel, total: [f32; 2]) -> [f32; 2] {
        fn find(node: &DockNode, key: &Key, size: [f32; 2]) -> Option<[f32; 2]> {
            match node {
                DockNode::Tabs { panels, .. } => panels.contains(key).then_some(size),
                DockNode::Split {
                    is_row,
                    position,
                    panes,
                } => {
                    let axis = usize::from(!*is_row);
                    let room = (size[axis] - DIVIDER).max(0.);
                    let first = match *position {
                        SplitPosition::Pixels(px) => px.min(room),
                        SplitPosition::Fraction(f) => room * f,
                    };
                    let mut a = size;
                    a[axis] = first;
                    let mut b = size;
                    b[axis] = room - first;
                    find(&panes[0], key, a).or_else(|| find(&panes[1], key, b))
                }
            }
        }
        let tree = self.displayed();
        find(&tree, &panel.key(), total).unwrap_or(total)
    }
}
