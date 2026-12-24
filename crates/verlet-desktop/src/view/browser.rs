//! One Browser over the catalog and the session actions, with the selected
//! row's details below the tree. Moving through rows uses cached metadata.
//! A command or dropping a signal on a chart can start work on the target.
use super::{
    C, Desk, Picker, Tab, Ui, grow, heading, line, mono, panel, quiet, small, spacer, watch_icon,
};
use crate::{
    actions::{Actions, Entry, Tone},
    browse::{Filter, Flat, GROUP_GAP, HEADING, Heading, Item, ROW, reference},
    charts::{Edit, SignalId},
    model::Index,
    onboarding::Control,
    peripherals::{Peripherals, Resource, dma_route},
};
use rxui::{
    AnchorHandle, ButtonVariant, ChoiceEvent, Element, FocusHandle, FontWeight, HoverEvent, Icon,
    IntoElement, Key, KeyInput, KeyboardKey, PointerButton, PointerInput, SemanticAction,
    SemanticRole, TextAlign, TextChangeEvent, TextOverflow, TreeCommand, TreeNode, choice, column,
    icon, icon_button, label, rich_text, row, select_keyed, span, text_input, variable_list,
};
use verlet_core::{
    Availability, Binding, Descriptor, Limits, Operation, Selector, Signature, Type, WatchEvent,
    WatchOptions,
    tree::{Content, NodeRef, OperationView},
};
use verlet_ui::style::{MONO, compact_button, count};

/// The search field, the details and Symbols start and end here.
pub(super) const EDGE: f32 = 8.;
/// A Symbols panel or a recorded list shorter than this scrolls as a whole.
pub(super) const HEIGHT: f32 = 416.;
/// The search field and its filter.
const FIND: f32 = 38.;
/// The path with the value and its two main actions.
const DETAILS: f32 = 68.;
/// Adds the rate, the binding and the remaining actions. A steady height
/// keeps the row that was just selected from sliding under the details.
const OPEN: f32 = 156.;
/// A register or a pin can fill more than a signal does.
const RESOURCE: f32 = 232.;
/// Rows that stay visible above the details.
const LIST: f32 = 96.;
/// A pane at least this high starts with its details open. A 660 px window
/// passes with an error row too, so an error does not close them.
const TALL: f32 = 540.;

/// Type and unit, as in `f32 rad/s`.
fn kind(descriptor: &Descriptor) -> String {
    match &descriptor.unit {
        Some(unit) => format!("{} {unit}", descriptor.ty),
        None => descriptor.ty.to_string(),
    }
}

/// Average advance of a tree label.
const CHAR: f32 = 7.;
/// Advance of a value.
const DIGIT: f32 = 7.3;
/// Advance of the monospace text beside it.
const HINT: f32 = 6.7;
/// Characters of a live value. Longer readings are rounded.
const VALUE: usize = 7;
/// The narrowest and the widest unit column. A long unit ends in an ellipsis
/// here, because the names need the space more.
const UNIT: [f32; 2] = [34., 41.];
/// The swatch, icon or chevron before a name.
const GUTTER: f32 = 18.;
const GAP: f32 = 6.;
const END: f32 = 9.;

/// The right side of a row. A value lines up with the values around it.
#[derive(Default)]
struct Look {
    value: Option<String>,
    note: String,
    tone: Tone,
}

impl Look {
    fn plain(note: impl Into<String>) -> Self {
        Self {
            note: note.into(),
            ..Self::default()
        }
    }

    fn warn(note: impl Into<String>) -> Self {
        Self {
            note: note.into(),
            tone: Tone::Warn,
            ..Self::default()
        }
    }
}

/// The end of a long text, which tells it from others with the same start.
fn ending(text: &str, fits: usize) -> String {
    let n = text.chars().count();
    if n <= fits {
        return text.to_owned();
    }
    let rest = text.chars().skip(n - fits.saturating_sub(1).min(n));
    format!("…{}", rest.collect::<String>())
}

/// The longest end of a dotted path that fits, cut between components. The
/// last `keep` components always stay.
fn path_end(path: &str, keep: usize, fits: usize) -> usize {
    let last = path
        .rmatch_indices('.')
        .nth(keep.saturating_sub(1))
        .map_or(0, |(i, _)| i + 1);
    std::iter::once(0)
        .chain(path.match_indices('.').map(|(i, _)| i + 1))
        .take_while(|&i| i < last)
        .find(|&i| path[i..].chars().count() + usize::from(i > 0) <= fits)
        .unwrap_or(last)
}

/// Drops the start that a name shares with a sibling when an ellipsis at the
/// end would leave the two looking alike. `shared` and `fits` count characters.
fn squeeze(name: &str, shared: usize, fits: usize) -> Option<String> {
    const HEAD: usize = 3;
    let chars: Vec<_> = name.chars().collect();
    let tail = fits.checked_sub(HEAD + 1).filter(|n| *n > HEAD)?;
    if chars.len() <= fits || shared + 1 < fits {
        return None;
    }
    let start = shared.min(chars.len() - tail);
    let part = |c: &[char]| c.iter().collect::<String>();
    Some(format!(
        "{}…{}",
        part(&chars[..HEAD]),
        part(&chars[start..])
    ))
}

/// A procedure's input or result with the fields of a record.
fn shape(descriptor: &Descriptor) -> String {
    let Type::Record { name, fields } = &descriptor.ty else {
        return kind(descriptor);
    };
    let fields: Vec<_> = fields
        .iter()
        .map(|f| format!("{}: {}", f.name, kind(&f.value)))
        .collect();
    format!("{name} {{ {} }}", fields.join(", "))
}

fn blocked(op: Operation, binding: Option<&Binding>) -> Option<String> {
    let Some(binding) = binding else {
        return Some(format!("No {op} binding"));
    };
    match &binding.status {
        Availability::Available => None,
        status => Some(
            status
                .reason()
                .map_or_else(|| format!("{op} is {status}"), str::to_owned),
        ),
    }
}

/// One word for a value that no operation can reach now.
fn unreachable(operations: &[OperationView<'_>]) -> Option<&'static str> {
    let mut routes = operations.iter().flat_map(|o| &o.bindings).peekable();
    if routes.peek().is_none() {
        return Some("unbound");
    }
    if routes.any(|b| b.status == Availability::Available) {
        return None;
    }
    let first = operations.iter().find_map(OperationView::route)?;
    Some(match first.status {
        Availability::Blocked(_) => "blocked",
        Availability::Unsupported(_) => "unsupported",
        Availability::Unknown | Availability::Available => "unknown",
    })
}

fn gutter(mark: Element) -> Element {
    row()
        .width(GUTTER)
        .fill_height()
        .flex_shrink(0.)
        .align_items(rxui::taffy::prelude::AlignItems::CENTER)
        .justify_content(rxui::taffy::prelude::JustifyContent::CENTER)
        .child(mark)
}

impl Desk {
    /// Adds a signal to a chart and watches it if nothing does yet. A signal
    /// that a chart shows is hidden there and stays watched.
    fn toggle_plot(&mut self, index: Index) {
        let tab = self.active();
        // The guide asks for a drag. One press would skip it.
        if tab.work.lesson.is_some() {
            return;
        }
        let shown = tab.work.charts.visible(SignalId::Raw(index));
        if let Some(r) = tab
            .work
            .row(index)
            .filter(|r| r.running() || shown || !tab.connected)
        {
            let source = tab.work.source(r);
            self.edit_chart(Edit::ToggleSignal(source));
        } else if tab.connected {
            let options = tab.schedule(index);
            self.watch_with_options(index, true, options);
        }
        if !shown && self.active().error.is_none() {
            self.show_chart_page();
        }
    }
}

impl Tab {
    /// Moves between lists without losing the place in the one left behind.
    fn narrow_view(&mut self, text: String, filter: Filter, cx: &mut rxui::Context<'_, Desk>) {
        let current = self.browse.filter();
        if self.search.trim().is_empty()
            && let Some(scroll) = self.scroll.state(cx)
        {
            self.places
                .insert(current, (scroll.offset, self.browse.chosen().cloned()));
        }
        self.narrow(text, filter);
        let place = self
            .places
            .get(&filter)
            .filter(|_| self.search.trim().is_empty());
        let (offset, chosen) = place.cloned().unwrap_or_default();
        let _ = self.scroll.jump_to(cx, offset);
        if self.browse.chosen() != chosen.as_ref() {
            self.reveal_row(cx);
        }
    }

    pub(super) fn choose_filter(&mut self, filter: Filter, cx: &mut rxui::Context<'_, Desk>) {
        self.narrow_view(self.search.clone(), filter, cx);
    }

    pub(super) fn reveal_row(&self, cx: &mut rxui::Context<'_, Desk>) {
        let rows = &self.browse.rows;
        if let Some(i) = self.browse.state.active().and_then(|k| rows.index_of(k)) {
            let _ = self.scroll.reveal_list_row(cx, rows, i);
        }
    }

    /// Whether the details show every control. Follows the height of the pane
    /// until the user chooses.
    fn details_open(&self, cx: Ui<'_, '_>) -> bool {
        self.details_open.unwrap_or_else(|| {
            self.pane
                .state(cx)
                .is_some_and(|pane| pane.viewport[1] >= TALL)
        })
    }

    /// A shorter pane scrolls as a whole.
    pub(super) fn browser_height(&self, cx: Ui<'_, '_>) -> f32 {
        FIND + LIST + if self.details_open(cx) { OPEN } else { DETAILS }
    }

    /// Applies a pointer, keyboard or assistive command to the tree.
    fn tree_command(
        &mut self,
        command: TreeCommand,
        modifiers: rxui::Modifiers,
        cx: &mut rxui::Context<'_, Desk>,
    ) -> bool {
        let before = self.browse.row();
        let page = self
            .scroll
            .state(cx)
            .map_or(1, |s| (s.viewport[1] / ROW).max(1.) as usize);
        let folds = matches!(command, TreeCommand::Expand(..));
        let tree = &mut self.browse.state;
        let Some(proposal) = tree.propose(command, modifiers, page, tree.input_time()) else {
            return false;
        };
        tree.apply(&proposal);
        self.settle_tree(before.as_ref());
        if !folds {
            // A page request replaces the active row. Keep the new one in view.
            self.reveal_row(cx);
        }
        true
    }

    /// The switch between the live catalog and the ELF.
    pub(super) fn symbols_header(&self, cx: Ui<'_, '_>) -> Element {
        line().fill_width().child(
            quiet("Back to signals")
                .leading_icon(Icon::ARROW_LEFT)
                .key("show-capabilities")
                .on_click(cx.listener(|app, _, _| app.active().show_symbols = false)),
        )
    }

    pub(super) fn browser(
        &self,
        cx: Ui<'_, '_>,
        focus: FocusHandle,
        actions: &Actions,
        filter_menu: (bool, &AnchorHandle),
    ) -> Element {
        let filter = self.browse.filter();
        let search = text_input(self.search.clone())
            .key("search")
            .placeholder("Search")
            .accessibility_label("Search the browser")
            .focus_handle(focus)
            .fill_width()
            .height(28.)
            .padding_y(3.9)
            .on_change(cx.listener(|app, e: &TextChangeEvent, cx| {
                let tab = app.active();
                tab.narrow_view(e.value.clone(), tab.browse.filter(), cx);
            }));
        let (open, anchor) = filter_menu;
        // The name of a filter shows only while it hides rows.
        let choose = if filter == Filter::All {
            icon_button(Icon::FUNNEL).size(28., 28.)
        } else {
            quiet(filter.title())
                .leading_icon(Icon::FUNNEL)
                .height(28.)
                .padding_x(6.)
                .color(C::Text)
        };
        let choose = choose
            .flex_shrink(0.)
            .key("browser-filter")
            .accessibility_label(format!("Browser filter: {}", filter.title()))
            .accessibility_expanded(open)
            .anchor_handle(anchor.clone())
            .on_click(cx.listener(|app, _, _| app.toggle_menu(super::Menu::Filter)));
        let find = line()
            .fill_width()
            .height(FIND)
            .flex_shrink(0.)
            .gap(4.)
            .padding_x(EDGE)
            .child(grow(column()).child(search).on_key_down(cx.listener(
                |app, e: &KeyInput, cx| {
                    let tab = app.active();
                    match &e.event.key {
                        KeyboardKey::ArrowDown => {
                            if !tab.search.trim().is_empty() {
                                tab.browse.select_first(&tab.work);
                                tab.follow_selection();
                                tab.reveal_row(cx);
                            }
                            let _ = tab.tree_focus.clone().focus(cx);
                        }
                        KeyboardKey::Escape if tab.search.is_empty() => {
                            let _ = tab.tree_focus.clone().focus(cx);
                        }
                        KeyboardKey::Escape => {
                            tab.narrow_view(String::new(), tab.browse.filter(), cx)
                        }
                        _ => return,
                    }
                    e.prevent_default();
                    e.stop_propagation();
                },
            )))
            .child(choose);
        let area = if self.browse.state.rows().is_empty() {
            grow(column().fill_width()).child(
                small(match filter {
                    _ if !self.search.trim().is_empty() => "No matches",
                    Filter::All => "Nothing declared",
                    Filter::Signals => "No signals",
                    Filter::Parameters => "No parameters",
                    Filter::Session => "No session actions",
                })
                .padding(10.),
            )
        } else {
            self.tree(cx, actions)
        };
        panel()
            .background(C::Surface)
            .child(self.work.gate(Control::Other, find))
            .child(area.min_height(LIST).padding_x(4.))
            .children(self.rtt_off_row(cx))
            .children((self.work.lesson.is_none()).then(|| self.details(cx, actions)))
    }

    fn rtt_off_row(&self, cx: Ui<'_, '_>) -> Option<Element> {
        if !self.connected
            || !self.work.rtt_off()
            || !matches!(self.browse.filter(), Filter::All | Filter::Session)
            || !self
                .search
                .to_lowercase()
                .split_whitespace()
                .all(|s| "rtt console".contains(s))
        {
            return None;
        }
        let owner =
            self.work.board.is_some() && self.work.session.remote().is_none_or(|r| r.owner());
        let reason = if owner {
            "RTT was off when this probe connected. Reconnect with RTT to read logs from the board."
        } else {
            "The session owner must reconnect with RTT enabled. For CLI sessions use attach --rtt."
        };
        let label = rxui::tooltip(
            cx,
            small("RTT console · Off")
                .key("rtt-off")
                .accessibility_description(reason)
                .color(C::TextMuted),
            reason,
        );
        let mut row = line()
            .fill_width()
            .padding_x(EDGE)
            .min_height(30.)
            .child(label)
            .child(spacer());
        if owner {
            row = row.child(rxui::tooltip(
                cx,
                quiet("Reconnect…")
                    .key("reconnect-rtt")
                    .accessibility_label("Reconnect with RTT")
                    .on_click(cx.listener(|app, _, _| app.offer_rtt())),
                reason,
            ));
        }
        Some(row)
    }

    /// The rows of the catalog. Headings and rows differ in height, so this is
    /// a list over the state of a tree. The root keeps the keyboard focus.
    fn tree(&self, cx: Ui<'_, '_>, actions: &Actions) -> Element {
        let state = &self.browse.state;
        let width = self.scroll.state(cx).map(|s| s.viewport[0]);
        // One column holds the units of all live values, so the values align.
        let unit = self
            .work
            .rows
            .iter()
            .filter_map(|r| {
                self.work.nodes[r.node]
                    .signal
                    .as_ref()?
                    .descriptor
                    .unit
                    .as_ref()
            })
            .map(|unit| unit.to_string().chars().count() as f32 * HINT)
            .fold(UNIT[0], f32::max)
            .min(UNIT[1]);
        let active = rxui::AccessibilityHandle::new();
        let list = variable_list(&self.browse.rows, &self.scroll, cx, |i| {
            let node = state.node(i);
            let selected = state.selected().contains(&node.key);
            let marked = selected || self.hovered.as_ref() == Some(&node.key);
            let heading = self.browse.heading(&node.key);
            let content = match heading {
                Some(heading) => self.heading_row(cx, node, heading, width, marked),
                None => self.tree_row(
                    cx,
                    node,
                    state.rows()[i].level,
                    actions,
                    width,
                    unit,
                    marked,
                ),
            };
            let (key, hovered) = (node.key.clone(), node.key.clone());
            let branch = node.branch;
            let body = column()
                .fill_width()
                .height(if heading.is_some() { HEADING } else { ROW })
                .list_row(selected)
                .padding_x(0.)
                .on_hover(cx.listener(move |app, e: &HoverEvent, _| {
                    let now = &mut app.active().hovered;
                    if e.hovered {
                        *now = Some(hovered.clone());
                    } else if now.as_ref() == Some(&hovered) {
                        *now = None;
                    }
                }))
                .on_pointer_down(cx.listener(move |app, e: &PointerInput, cx| {
                    if e.button != Some(PointerButton::Primary) {
                        return;
                    }
                    // Preventing the press would also prevent a signal drag.
                    if branch {
                        e.prevent_default();
                    }
                    e.stop_propagation();
                    let tab = app.active();
                    // The guide disables tree navigation. Keep its keyboard
                    // alternative available even after a click or aborted drag.
                    let focus = tab.work.lesson.as_ref().map_or(&tab.tree_focus, |l| &l.add);
                    let _ = focus.focus(cx);
                    let open = tab.browse.state.expanded(&key);
                    tab.tree_command(TreeCommand::Select(key.clone()), e.modifiers, cx);
                    if branch {
                        tab.tree_command(TreeCommand::Expand(key.clone(), !open), e.modifiers, cx);
                    }
                }))
                .child(content);
            let key = node.key.clone();
            let mut slot = column()
                .key(node.key.clone())
                .fill_width()
                .accessibility_role(SemanticRole::TreeItem)
                .accessibility_label(node.label.clone())
                .accessibility_level(state.rows()[i].level)
                .accessibility_selected(selected)
                .on_semantic_action(cx.listener(move |app, e: &SemanticAction, cx| {
                    let command = match e {
                        SemanticAction::Activate(_) | SemanticAction::Select(_) => {
                            TreeCommand::Select(key.clone())
                        }
                        SemanticAction::Expand(_) => TreeCommand::Expand(key.clone(), true),
                        SemanticAction::Collapse(_) => TreeCommand::Expand(key.clone(), false),
                        _ => return,
                    };
                    app.active().tree_command(command, Default::default(), cx);
                }));
            if heading.is_some() && i > 0 {
                slot = slot.child(row().height(GROUP_GAP).flex_shrink(0.));
            }
            if branch {
                slot = slot.accessibility_expanded(state.expanded(&node.key));
            }
            if state.active() == Some(&node.key) {
                slot = slot.accessibility_handle(active.clone());
            }
            let slot = slot.child(body);
            let Some(lesson) = &self.work.lesson else {
                return slot;
            };
            let signal = match self.browse.item(&node.key) {
                Some(Item::Node { at, .. }) => self.work.signal_slot(at),
                _ => None,
            };
            let control = lesson.control(signal);
            let slot = self.work.gate(control, slot);
            if control == Control::Command {
                slot.anchor_handle(lesson.anchors.command.clone())
            } else {
                slot
            }
        })
        .fill_width()
        .fill_height();
        let tree = grow(column().fill_width());
        if self.work.lesson.is_some() {
            return tree.child(list);
        }
        tree.focusable(true)
            .focus_handle(self.tree_focus.clone())
            .accessibility_role(SemanticRole::Tree)
            .accessibility_label("Browser")
            .accessibility_active_descendant(active.clone())
            .on_key_down(cx.listener(|app, e: &KeyInput, cx| {
                let tab = app.active();
                let plain = !e.event.modifiers.primary() && !e.event.modifiers.alt;
                match &e.event.key {
                    KeyboardKey::Enter => {
                        let _ = tab.details_focus.clone().focus(cx);
                    }
                    KeyboardKey::Escape if !tab.search.is_empty() => {
                        tab.narrow_view(String::new(), tab.browse.filter(), cx)
                    }
                    KeyboardKey::Space if plain && tab.selected.is_some() => {
                        let index = tab.selected.expect("a selected signal");
                        app.toggle_plot(index);
                    }
                    key => {
                        let command = TreeCommand::Key(key.clone());
                        if !tab.tree_command(command, e.event.modifiers, cx) {
                            return;
                        }
                    }
                }
                e.prevent_default();
                e.stop_propagation();
            }))
            .child(list)
    }

    /// The chevron alone folds. The rest of the row also selects.
    fn chevron(&self, cx: Ui<'_, '_>, key: &Key) -> Element {
        let open = self.browse.state.expanded(key);
        let key = key.clone();
        gutter(
            icon(if open {
                Icon::CHEVRON_DOWN
            } else {
                Icon::CHEVRON_RIGHT
            })
            .size(13., 13.)
            .color(C::TextMuted),
        )
        .on_pointer_down(cx.listener(move |app, e: &PointerInput, cx| {
            if e.button != Some(PointerButton::Primary) {
                return;
            }
            e.prevent_default();
            e.stop_propagation();
            let tab = app.active();
            let _ = tab.tree_focus.clone().focus(cx);
            tab.tree_command(TreeCommand::Expand(key.clone(), !open), e.modifiers, cx);
        }))
    }

    /// One path with values of its own. Its parents are quieter, and give way
    /// first in a narrow pane.
    fn heading_row(
        &self,
        cx: Ui<'_, '_>,
        node: &TreeNode,
        heading: Heading,
        width: Option<f32>,
        marked: bool,
    ) -> Element {
        let open = self.browse.state.expanded(&node.key);
        let fits = width.map_or(usize::MAX, |w| {
            let used = 5. + GUTTER + GAP + END + if open { 0. } else { 24. };
            ((w - used).max(0.) / CHAR) as usize
        });
        let start = path_end(&node.label, heading.keep, fits);
        let text = &node.label[start..];
        let keep = path_end(text, heading.keep, 0);
        let (above, name) = text.split_at(keep);
        let cut = if start > 0 { "…" } else { "" };
        let theme = cx.theme();
        let color = if marked {
            theme.color(C::Text)
        } else {
            // Between a row and the paths above it.
            let (a, b) = (theme.color(C::Text), theme.color(C::TextMuted));
            std::array::from_fn(|i| (a[i] + b[i]) / 2.)
        };
        line()
            .fill_width()
            .fill_height()
            .gap(GAP)
            .padding_left(5.)
            .padding_right(END)
            .child(self.chevron(cx, &node.key))
            .child(
                rich_text([
                    span(format!("{cut}{above}")).color(C::TextMuted),
                    span(name),
                ])
                .accessibility_label(node.label.clone())
                .font_size(12.5)
                .font_weight(FontWeight::MEDIUM)
                .color(color)
                .text_overflow(TextOverflow::Ellipsis)
                .flex_shrink(1.)
                .min_width(0.),
            )
            .children((!open).then(|| small(heading.rows.to_string()).font_size(11.)))
            .children((!marked).then(|| grow(row()).height(1.).background(C::Divider)))
    }

    #[allow(clippy::too_many_arguments)]
    fn tree_row(
        &self,
        cx: Ui<'_, '_>,
        node: &TreeNode,
        level: usize,
        actions: &Actions,
        width: Option<f32>,
        unit: f32,
        marked: bool,
    ) -> Element {
        let theme = cx.theme();
        let none = None;
        let (at, hint, shared, flat) = match self.browse.item(&node.key) {
            Some(Item::Node {
                at,
                hint,
                shared,
                flat,
            }) => (Some(at), hint, *shared, flat.as_ref()),
            Some(Item::Resource { hint, .. }) => (None, hint, 0, None),
            _ => (None, &none, 0, None),
        };
        let resource = match self.browse.item(&node.key) {
            Some(Item::Resource { at, .. }) => Some(at),
            Some(Item::More { .. } | Item::MoreResources) => {
                return line()
                    .fill_height()
                    .padding_left(13. + GUTTER + GAP)
                    .child(small(node.label.clone()).color(C::Accent));
            }
            _ => None,
        };
        let metric = resource.and_then(|at| self.work.peripherals.as_ref()?.signal(at));
        // A metric stands for its signal.
        let signal = at.or(metric.as_ref());
        let slot = signal.and_then(|at| self.work.signal_slot(at));
        let watched = slot.and_then(|i| self.work.row(i));
        let mut look = match (signal, resource) {
            (Some(at), _) => self.look(at, actions),
            (None, Some(at)) => self.resource_look(at),
            _ => Look::default(),
        };
        if let Some(hint) = hint {
            look = Look::plain(hint.clone());
        }
        let left = if level == 1 {
            4.
        } else {
            13. + (level as f32 - 2.) * 14.
        };
        if let (Some(value), Some(w)) = (&mut look.value, width) {
            // A counter can have 20 digits. Leave half of the row to its name.
            let half = (((w - left - GUTTER) / 2. - unit).max(0.) / DIGIT) as usize;
            let most = half.max(VALUE);
            if value.chars().count() > most {
                *value = value.chars().take(most - 1).chain(['…']).collect();
            }
        }
        let live = look.value.is_some();
        // The unit never changes, so a narrow search result drops it first.
        if live && flat.is_some() && width.is_some_and(|w| w < 232.) {
            look.note.clear();
        }
        let note = look.note.chars().count();
        // A unit and a short state stay whole. A type gives way to the name.
        let short = note <= 11;
        let note_width = match (note, live, short) {
            (0, true, _) if flat.is_some() => 0.,
            (_, true, _) => unit,
            (0, ..) => 0.,
            (_, _, true) => (note as f32 * HINT).max(UNIT[0]),
            _ => 0.,
        };
        let value_width = look
            .value
            .as_ref()
            .map_or(0., |v| v.chars().count() as f32 * DIGIT + GAP);
        let used = left + GUTTER + GAP + value_width + note_width + GAP + END;
        let room = width.map(|w| (w - used).max(0.));
        let fits = room.map_or(usize::MAX, |r| (r / CHAR) as usize);
        let text = flat.map_or(&node.label, |flat: &Flat| &flat.name);
        let name = label(squeeze(text, shared, fits).unwrap_or_else(|| text.clone()))
            .font_size(13.)
            .text_overflow(TextOverflow::Ellipsis)
            .flex_shrink(1.)
            .min_width(0.)
            // The visible label can repeat or lose its middle. The reference cannot.
            .accessibility_label(match (at, resource, &metric) {
                (Some(NodeRef::Value { capability, select }), ..) => reference(capability, select),
                // Two instances can have the same metric.
                (
                    _,
                    Some(Resource::Metric(instance, _)),
                    Some(NodeRef::Value { capability, .. }),
                ) => format!("{instance} {}, {capability}", node.label),
                _ => node.label.clone(),
            });
        let context = flat.map(|flat| {
            let room = room.map_or(f32::MAX, |r| r - text.chars().count() as f32 * CHAR - GAP);
            let fits = (room.max(0.) / HINT) as usize;
            let context = &flat.context;
            let whole = context.iter().find(|c| c.chars().count() <= fits);
            match whole.or(context.last()) {
                Some(text) if fits >= 3 => ending(text, fits),
                _ => String::new(),
            }
        });
        let mut item = line()
            .fill_width()
            .fill_height()
            .gap(GAP)
            .padding_left(left)
            .padding_right(END)
            .child(if node.branch {
                self.chevron(cx, &node.key)
            } else {
                self.mark(cx, signal, slot, marked)
            })
            .child(name);
        item = match context {
            Some(text) => item.child(grow(
                mono(text)
                    .font_size(11.)
                    .color(C::TextMuted)
                    .text_overflow(TextOverflow::Ellipsis),
            )),
            None if short => item.child(spacer()),
            None => item,
        };
        if let Some(value) = &look.value {
            item = item.child(
                mono(value.clone())
                    .text_align(TextAlign::End)
                    .flex_shrink(0.),
            );
        }
        let color = match look.tone {
            Tone::Plain => C::TextMuted,
            tone => super::map::ink(&theme, tone),
        };
        if note > 0 || live && note_width > 0. {
            let text = mono(look.note)
                .font_size(11.)
                .color(color)
                .text_overflow(TextOverflow::Ellipsis);
            item = item.child(match (live, short) {
                (true, _) => text.width(unit).flex_shrink(0.),
                (_, true) => text
                    .min_width(UNIT[0])
                    .text_align(TextAlign::End)
                    .flex_shrink(0.),
                _ => grow(text.text_align(TextAlign::End)),
            });
        }
        if look.tone == Tone::Warn
            && let Some(NodeRef::Action(key)) = at
            && let Some(reason) = self.session_detail((*key).into(), actions).refusal
        {
            return rxui::tooltip(cx, item, reason);
        }
        if let Some(at @ NodeRef::Value { .. }) = at
            && !node.branch
        {
            let at = at.clone();
            return verlet_ui::drag::draggable(
                cx,
                item,
                &node.label,
                verlet_ui::drag::Origin::Browser {
                    watched: watched.is_some_and(|r| r.running() || !self.connected),
                },
                move |app| {
                    let tab = app.active();
                    let slot = tab.work.ensure_signal(&at).ok_or("Select a scalar")?;
                    tab.signal_source(slot).map(|(_, source)| source)
                },
            );
        }
        item
    }

    /// The start of a signal's row: its trace color, or how its watch does.
    /// A press adds the signal to a chart or hides it there.
    fn mark(
        &self,
        cx: Ui<'_, '_>,
        at: Option<&NodeRef>,
        slot: Option<Index>,
        marked: bool,
    ) -> Element {
        let Some(at) = at.filter(|at| self.work.signal_at(at).is_some()) else {
            return gutter(row());
        };
        let watched = slot.and_then(|i| self.work.row(i));
        let trace = slot.map(SignalId::Raw).and_then(|id| {
            let charts = self.work.charts.list();
            let chart = charts.iter().find(|c| c.shows(id))?;
            chart.traces.iter().find(|t| t.signal == id)
        });
        let healthy = watched.is_none_or(|r| r.failure.is_none() && r.running());
        let can_plot = self.connected || watched.is_some();
        let mark = match (watched, trace) {
            (Some(r), _) if !healthy => watch_icon(r),
            (_, Some(trace)) => row()
                .size(12., 3.)
                .radius(1.5)
                .background(super::trace_ink(trace.color, cx)),
            _ if marked && can_plot => icon(super::style::CHART.clone())
                .size(14., 14.)
                .color(C::TextMuted),
            (Some(r), None) => watch_icon(r),
            (None, None) => row(),
        };
        // In the guide a drag starts anywhere on the row.
        if !can_plot || self.work.lesson.is_some() {
            return gutter(mark);
        }
        let at = at.clone();
        gutter(mark).on_pointer_down(cx.listener(move |app, e: &PointerInput, _| {
            if e.button != Some(PointerButton::Primary) {
                return;
            }
            e.prevent_default();
            e.stop_propagation();
            if let Some(index) = app.active().work.ensure_signal(&at) {
                app.toggle_plot(index);
            }
        }))
    }

    fn resource_look(&self, at: &Resource) -> Look {
        let Some(peripherals) = &self.work.peripherals else {
            return Look::default();
        };
        match at {
            Resource::Problem(i) => peripherals
                .problem(*i)
                .map_or_else(Look::default, |p| Look::warn(p.message.clone())),
            Resource::Instance(instance)
                if peripherals.description().is_none()
                    && peripherals.declared(instance).is_some() =>
            {
                Look::plain("unchecked")
            }
            Resource::Pin(instance, i) => {
                let af = peripherals.pin(instance, *i).and_then(|p| p.af);
                Look::plain(af.map_or_else(String::new, |af| format!("AF{af}")))
            }
            Resource::Dma(instance, i) => {
                let request = peripherals.dma(instance, *i).and_then(|r| r.request);
                Look::plain(request.map_or_else(String::new, |n| format!("request {n}")))
            }
            Resource::Interrupt(instance, i) => Look::plain(
                peripherals
                    .interrupt(instance, *i)
                    .map_or_else(String::new, |r| r.1),
            ),
            _ => Look::default(),
        }
    }

    /// What the chip description or the build says about a resource. Nothing
    /// here is a value of the target.
    fn resource_details(&self, pane: Element, at: &Resource) -> Element {
        let Some(peripherals) = &self.work.peripherals else {
            return pane;
        };
        let muted = |text: String| mono(text).color(C::TextMuted).selectable(true);
        match at {
            Resource::Root | Resource::Chip => {
                let pane = pane.child(heading(peripherals.chip().to_owned()));
                match peripherals.description() {
                    Some(d) => pane.child(muted(format!(
                        "{} · {} {}",
                        d.line(),
                        d.source().package,
                        d.source().version
                    ))),
                    None => pane.child(small("No description of this chip")),
                }
            }
            Resource::Instance(name) => {
                let pane = pane.child(heading(name.clone()));
                let Some(p) = peripherals.peripheral(name) else {
                    return pane.child(small(format!(
                        "Unchecked. There is no description of {}.",
                        peripherals.chip()
                    )));
                };
                let block = p.registers.as_ref().map_or_else(String::new, |r| {
                    format!(" · {}/{} {}", r.kind, r.version, r.block)
                });
                pane.child(muted(format!("{:#010x}{block}", p.address)))
            }
            Resource::Section(name, _) => {
                pane.child(heading(format!("{name} · {}", peripherals.label(at))))
            }
            Resource::Pin(name, i) => {
                let Some(pin) = peripherals.pin(name, *i) else {
                    return pane;
                };
                let af = pin.af.map_or_else(String::new, |af| format!(" · AF{af}"));
                pane.child(heading(format!("{name}.{}", pin.signal)))
                    .child(muted(format!("{}{af}", pin.pin)))
                    .child(small(
                        "Possible route. The board decides which pin is wired.",
                    ))
            }
            Resource::Dma(name, i) => {
                let Some(request) = peripherals.dma(name, *i) else {
                    return pane;
                };
                let number = request
                    .request
                    .map_or_else(String::new, |n| format!(" · request {n}"));
                pane.child(heading(format!("{name}.{}", request.signal)))
                    .child(muted(format!("{}{number}", dma_route(request))))
                    .child(small("Possible route. The firmware picks the channel."))
            }
            Resource::Interrupt(name, i) => {
                let Some((signal, vector)) = peripherals.interrupt(name, *i) else {
                    return pane;
                };
                pane.child(heading(format!("{name}.{signal}")))
                    .child(muted(vector))
            }
            Resource::Problem(i) => {
                let Some(problem) = peripherals.problem(*i) else {
                    return pane;
                };
                pane.child(heading(problem.resource.clone())).child(
                    small(problem.message.clone())
                        .color(C::Warning)
                        .selectable(true),
                )
            }
            Resource::Register(name, register) => {
                self.register_details(pane, peripherals, name, register)
            }
            Resource::Metric(..) => pane,
        }
    }

    fn register_details(
        &self,
        mut pane: Element,
        peripherals: &Peripherals,
        instance: &str,
        name: &str,
    ) -> Element {
        let (Some(d), Some(p), Some(register)) = (
            peripherals.description(),
            peripherals.peripheral(instance),
            peripherals.register(instance, name),
        ) else {
            return pane;
        };
        pane = pane
            .child(heading(format!("{instance}.{}", register.label())))
            .child(
                mono(format!(
                    "{:#010x} · {} · {} bits",
                    p.address + u64::from(register.offset),
                    register.access.as_str(),
                    register.bits
                ))
                .color(C::TextMuted)
                .selectable(true),
            )
            .child(small("Layout only. Verlet does not read registers."));
        for field in d.fields(p, &register).unwrap_or_default() {
            let bits: Vec<_> = field
                .ranges
                .iter()
                .rev()
                .map(|&(low, high)| {
                    if low == high {
                        low.to_string()
                    } else {
                        format!("{high}:{low}")
                    }
                })
                .collect();
            let mut row = column().fill_width().gap(1.).child(
                mono(format!("[{}] {}", bits.join(","), field.name))
                    .font_size(11.)
                    .selectable(true),
            );
            if let Some(text) = &field.description {
                row = row.child(small(text.clone()));
            }
            if let Some(names) = &field.enumeration {
                let names: Vec<_> = names
                    .variants
                    .iter()
                    .map(|v| format!("{} {}", v.value, v.name))
                    .collect();
                row = row.child(small(names.join(", ")));
            }
            pane = pane.child(row);
        }
        pane
    }

    /// The right side of a row: a value this client already has with its unit,
    /// or else the unit or the type. One word says why nothing can reach it.
    fn look(&self, at: &NodeRef, actions: &Actions) -> Look {
        let Some(node) = self.work.tree_index().node(at) else {
            return Look::default();
        };
        let (capability, operations) = match node.content {
            Content::Group => return Look::default(),
            Content::Action(_) => {
                let NodeRef::Action(key) = at else {
                    return Look::default();
                };
                let summary = self.session_summary(Entry::from(*key), actions);
                return Look {
                    note: summary.text,
                    tone: summary.tone,
                    value: None,
                };
            }
            Content::Value {
                capability,
                operations,
            } => (capability, operations),
        };
        let NodeRef::Value { select, .. } = at else {
            return Look::default();
        };
        let tuned = self.parameter_at(at).map(|i| &self.parameters.rows[i]);
        if select.is_empty()
            && let Some(edits) = tuned.map(|r| r.edits()).filter(|n| *n > 0)
        {
            return Look::warn(count(edits as u64, "edit"));
        }
        if let Some(word) = unreachable(&operations) {
            return Look::warn(word);
        }
        if capability.signature(Operation::Invoke).is_some() {
            return Look::plain("Procedure");
        }
        let schema = self
            .work
            .descriptor(at)
            .or_else(|| operations.iter().find_map(|o| o.selected));
        let unit = schema.and_then(|d| d.unit.as_ref());
        let note = unit.map_or_else(String::new, ToString::to_string);
        if let Some(value) = self.reading_of(at, VALUE) {
            return Look {
                value: Some(value),
                note,
                tone: Tone::Plain,
            };
        }
        Look::plain(match (unit, schema) {
            (None, Some(schema)) => kind(schema),
            _ => note,
        })
    }

    /// The latest value of a watch, or what Tuning last read, without a unit.
    /// `room` counts the characters it has.
    fn reading_of(&self, at: &NodeRef, room: usize) -> Option<String> {
        let watched = self
            .work
            .signal_slot(at)
            .and_then(|i| self.work.row(i))
            .and_then(|r| r.live.events.last());
        if let Some(WatchEvent::Sample(sample)) = watched {
            let exact = sample.value.to_string();
            let short = (exact.chars().count() > room)
                .then(|| super::rounded(&sample.value, "", room))
                .flatten();
            return Some(short.unwrap_or(exact));
        }
        let NodeRef::Value { select, .. } = at else {
            return None;
        };
        let field = match select.as_slice() {
            [] => None,
            [Selector::Field(name)] => Some(name.as_str()),
            _ => return None,
        };
        self.parameters.rows[self.parameter_at(at)?].value(field)
    }

    /// The controls of the selected row. Leaving them by Escape returns to
    /// the tree and keeps every draft.
    fn details(&self, cx: Ui<'_, '_>, actions: &Actions) -> Element {
        let open = self.details_open(cx);
        let body = column()
            .fill_width()
            .flex_shrink(0.)
            .gap(6.)
            .padding_left(10.)
            .padding_right(EDGE)
            .padding_y(if open { 8. } else { 5. });
        // A metric shows its signal, with the same controls and state.
        let subject = self.browse.subject(&self.work);
        let resource = self
            .browse
            .resource()
            .filter(|at| !matches!(at, Resource::Metric(..)));
        // Everything but a value starts with a heading. Keep it off the chevron.
        let plain = || body.clone().padding_right(EDGE + 28.);
        let content = match (&subject, resource) {
            (_, Some(at)) => self.resource_details(plain(), at),
            (None, _) => plain().child(small("Nothing selected")),
            (Some(NodeRef::Group(path)), _) => plain().child(heading(path.clone()).font_size(13.)),
            (Some(NodeRef::SessionGroup), _) => {
                let target = self.work.session.target();
                let route = target.connection;
                plain()
                    .child(heading(target.id.as_str()).font_size(13.))
                    .child(
                        mono(format!(
                            "{} · {} · {}",
                            route.device, route.interface, route.transport
                        ))
                        .color(C::TextMuted),
                    )
            }
            (Some(NodeRef::Action(key)), _) => self.action_details(cx, plain(), *key, actions),
            (Some(at @ NodeRef::Value { select, .. }), _) => {
                self.value_details(cx, body, at, select, open)
            }
        };
        let title = if open {
            "Fewer details"
        } else {
            "More details"
        };
        let toggle = icon_button(if open {
            Icon::CHEVRON_DOWN
        } else {
            Icon::CHEVRON_UP
        })
        .size(24., 24.)
        .key("details-toggle")
        .accessibility_label(title)
        .accessibility_expanded(open)
        .on_click(cx.listener(move |app, _, cx| {
            let tab = app.active();
            tab.details_open = Some(!open);
            let rows = &tab.browse.rows;
            if !open && let Some(i) = tab.browse.state.active().and_then(|k| rows.index_of(k)) {
                // The details are about to cover the end of the list.
                let height = rows.height(i).unwrap_or(ROW) + OPEN - DETAILS;
                let _ = tab.scroll.reveal_span(cx, rows.offset(i), height);
            }
        }));
        let scroll = column().fill_width().scroll_y().child(content);
        let pane = column()
            .key("details")
            .accessibility_role(SemanticRole::Group)
            .accessibility_label("Details")
            .fill_width()
            .border_top(1.)
            .border_color(C::Divider)
            .focus_handle(self.details_focus.clone())
            .on_key_down(cx.listener(|app, e: &KeyInput, cx| {
                if matches!(e.event.key, KeyboardKey::Escape) {
                    if app.active().routes_for.take().is_none() {
                        let _ = app.active().tree_focus.clone().focus(cx);
                    }
                    e.prevent_default();
                    e.stop_propagation();
                }
            }));
        match (open, resource) {
            (false, _) => pane
                .height(DETAILS)
                .flex_shrink(0.)
                .child(scroll.fill_height()),
            // A register can have dozens of fields. Scroll them and keep the tree.
            (true, Some(_)) => pane
                .height(RESOURCE)
                .flex_shrink(1.)
                .min_height(OPEN)
                .child(scroll.fill_height()),
            (true, None) => pane
                .flex_shrink(1.)
                .min_height(OPEN)
                .child(scroll.flex_shrink(1.).min_height(0.)),
        }
        .child(
            row()
                .absolute()
                .top(4.)
                .right(EDGE)
                .child(rxui::tooltip(cx, toggle, title)),
        )
    }

    /// The path, then the value with its main actions. Open details add the
    /// rate, the binding, the other actions and every reason in full.
    fn value_details(
        &self,
        cx: Ui<'_, '_>,
        mut pane: Element,
        at: &NodeRef,
        select: &[Selector],
        open: bool,
    ) -> Element {
        let tree = self.work.tree_index();
        let path = tree.path(at).unwrap_or_default();
        let Some(Content::Value {
            capability,
            operations,
        }) = tree.node(at).map(|n| n.content)
        else {
            return pane;
        };
        let primary = self
            .work
            .descriptor(at)
            .or_else(|| operations.iter().find_map(|o| o.selected));
        let find = |op| operations.iter().find(|o| o.signature.operation() == op);
        let slot = self.selected;
        let stale = slot.and_then(|i| self.work.nodes[i].stale.as_ref());
        let width = self.pane.state(cx).map_or(240., |s| s.viewport[0]) - 10. - EDGE;
        pane = pane.child(self.details_title(
            cx,
            at,
            &path,
            reference(&capability.id, select),
            open,
            width,
        ));

        let watch = slot
            .filter(|_| stale.is_none())
            .zip(find(Operation::Subscribe))
            .map(|(index, subscribe)| self.watch_controls(cx, index, subscribe));
        let mut read = None;
        let mut reasons = Vec::new();
        // A read whose schema differs from the watch has its own entry below.
        if let Some(index) = slot
            && let Some(op) = find(Operation::Read).filter(|o| o.selected == primary)
        {
            let reason = blocked(Operation::Read, op.route());
            read = Some(
                compact_button("Read once")
                    .key("read")
                    .padding_x(6.)
                    .flex_shrink(0.)
                    .disabled(!self.connected || self.read_task.is_some() || reason.is_some())
                    .on_click(cx.listener(move |app, _, cx| app.read(index, cx))),
            );
            reasons.extend(reason);
        }
        let parameter = self.parameter_at(at).map(|i| (i, &self.parameters.rows[i]));
        let mut edit = None;
        if let Some((index, row)) = parameter
            && !row.spec.info.fields.is_empty()
        {
            let effect = if row.edits() > 0 {
                "Shows your draft in Tuning"
            } else {
                "Reads the current value and shows it in Tuning"
            };
            edit = Some(
                compact_button(if row.spec.info.read_only.is_none() {
                    "Edit in Tuning"
                } else {
                    "Show in Tuning"
                })
                .key("param-edit")
                .padding_x(6.)
                .flex_shrink(0.)
                .accessibility_label(format!("Open {} in Tuning", row.spec.info.id))
                .accessibility_description(effect)
                .on_click(cx.listener(move |app, _, cx| {
                    app.active().browse.choose();
                    app.edit_parameter(index, cx);
                })),
            );
            if let Some(reason) = blocked(Operation::Read, find_read(tree, capability))
                && reasons.is_empty()
            {
                reasons.push(reason);
            }
            if let Some(reason) = &row.spec.info.read_only {
                reasons.push(format!("Read only. {reason}"));
            }
        }
        let any = watch.is_some() || read.is_some() || edit.is_some();
        // What stops the controls, or what broke. Closed details show the first.
        let mut problems: Vec<_> = stale.cloned().map(|r| (r, C::Danger)).into_iter().collect();
        if let Some(watch) = &watch {
            problems.extend(watch.failure.clone().map(|r| (r, C::Danger)));
            problems.extend(watch.reason.clone().map(|r| (r, C::Warning)));
        }
        let first = problems.first().cloned();
        problems.extend(reasons.into_iter().map(|r| (r, C::Warning)));

        // The main actions stay beside the value. A value that cannot be
        // watched has its next best action there.
        let (actions, used) = match &watch {
            Some(watch) if !watch.buttons.is_empty() => (watch.buttons.clone(), watch.width),
            _ => {
                let main = edit.take().or_else(|| read.take());
                let used = if main.is_some() { 104. } else { 0. };
                (main.into_iter().collect(), used)
            }
        };
        let unit = primary
            .and_then(|d| d.unit.as_ref())
            .map(ToString::to_string);
        let unit_width = unit
            .as_ref()
            .map_or(0., |u| (u.chars().count() + 1) as f32 * DIGIT);
        let fits = ((width - used - unit_width).max(0.) / DIGIT) as usize;
        let value = match (self.reading_of(at, fits), &self.reading) {
            _ if first.is_some() && !open => {
                let (reason, color) = first.expect("a problem");
                rxui::tooltip(
                    cx,
                    small(reason.clone())
                        .color(color)
                        .text_overflow(TextOverflow::Ellipsis),
                    reason,
                )
            }
            (Some(value), _) => rich_text([
                span(value),
                span(unit.map_or_else(String::new, |u| format!(" {u}"))).color(C::TextMuted),
            ])
            .font_family(MONO.clone())
            .font_size(12.)
            .text_overflow(TextOverflow::Ellipsis),
            (None, Some(reading)) if !open => rxui::tooltip(
                cx,
                mono(reading.clone()).text_overflow(TextOverflow::Ellipsis),
                reading.clone(),
            ),
            _ => mono(match primary {
                Some(schema) if capability.signature(Operation::Invoke).is_none() => kind(schema),
                _ => "Procedure".into(),
            })
            .color(C::TextMuted)
            .text_overflow(TextOverflow::Ellipsis),
        };
        pane = pane.child(
            line()
                .fill_width()
                .height(26.)
                .gap(4.)
                .child(grow(value).key("details-value"))
                .children(actions),
        );
        if !open {
            return pane;
        }
        if let Some(watch) = watch {
            pane = pane.children(watch.request).children(watch.route);
        }
        let limits = primary.and_then(|d| d.limits).map(|limits| match limits {
            Limits::F32Either(a, b) => format!("{a} or {b}"),
            Limits::F32(min, max) => format!("{min} to {max}"),
            Limits::U64(min, max) => format!("{min} to {max}"),
        });
        let anchor = AnchorHandle::new();
        let shown = self.routes_for.as_ref() == Some(at);
        let subject = at.clone();
        let info = icon_button(Icon::INFO)
            .size(24., 24.)
            .key("signal-info")
            .accessibility_label("Signal details")
            .accessibility_expanded(shown)
            .anchor_handle(anchor.clone())
            .on_click(cx.listener(move |app, _, _| {
                app.active().routes_for = (!shown).then(|| subject.clone());
            }));
        let facts: Vec<_> = primary
            .map(|d| d.ty.to_string())
            .into_iter()
            .chain(limits)
            .collect();
        pane = pane.child(
            line()
                .fill_width()
                .gap(4.)
                .children(read)
                .children(edit)
                .child(grow(
                    small(facts.join(" · "))
                        .font_size(11.)
                        .text_overflow(TextOverflow::Ellipsis),
                ))
                .child(rxui::tooltip(
                    cx,
                    info,
                    "Show how Verlet reads this value, available rates and memory address.",
                )),
        );
        if shown {
            let content = column()
                .fill_width()
                .padding(12.)
                .gap(8.)
                .child(
                    line()
                        .fill_width()
                        .child(grow(heading("Signal details")))
                        .child(
                            icon_button(Icon::X)
                                .size(22., 22.)
                                .key("close-routes")
                                .accessibility_label("Close signal details")
                                .on_click(cx.listener(|app, _, _| app.active().routes_for = None)),
                        ),
                )
                .child(
                    self.routes(at, &operations, primary)
                        .child(
                            mono(reference(&capability.id, select))
                                .key("reference")
                                .font_size(11.)
                                .color(C::TextMuted)
                                .selectable(true),
                        )
                        .max_height(260.)
                        .scroll_y(),
                );
            pane = pane.child(
                rxui::popover(anchor, content)
                    .key("signal-routes")
                    .accessibility_label("Signal details")
                    .width(330.)
                    .placement(rxui::PopoverPlacement::BottomEnd)
                    .on_dismiss(cx.listener(|app, _, _| app.active().routes_for = None)),
            );
        }
        if let Some(result) = &self.reading {
            pane = pane.child(mono(result.clone()).selectable(true));
        }
        for (reason, color) in problems {
            pane = pane.child(small(reason).color(color).selectable(true));
        }
        for op in &operations {
            if let Signature::Invoke { input, output } = op.signature {
                let state = blocked(Operation::Invoke, op.route());
                pane = pane
                    .child(mono(format!("Input   {}", shape(input))).selectable(true))
                    .child(mono(format!("Result  {}", shape(output))).selectable(true))
                    .child(match state {
                        Some(reason) => small(reason).color(C::Warning).selectable(true),
                        None => small("Available"),
                    });
            }
        }
        // Nothing above explains a value without a usable operation.
        if !any && parameter.is_none() {
            for op in &operations {
                if op.selected.is_some_and(|d| matches!(d.ty, Type::Scalar(_)))
                    && let Some(reason) = blocked(op.signature.operation(), op.route())
                {
                    pane = pane.child(small(reason).color(C::Warning).selectable(true));
                }
            }
        }
        pane
    }

    /// Similar subsystems differ in one part of a long path. Open details show
    /// all of it. Closed ones drop whole components from the start.
    fn details_title(
        &self,
        cx: Ui<'_, '_>,
        at: &NodeRef,
        path: &str,
        reference: String,
        open: bool,
        width: f32,
    ) -> Element {
        let text = if open {
            super::breakable(path)
        } else {
            let fits = ((width - 28.).max(0.) / 7.4) as usize;
            let label = self.work.label(at);
            let keep = label
                .split(" · ")
                .next()
                .map_or(1, |l| l.split('.').count());
            match path_end(path, keep, fits) {
                0 => ending(path, fits),
                start => ending(&format!("…{}", &path[start..]), fits),
            }
        };
        let title = heading(text)
            .key("details-title")
            .accessibility_label(path.to_owned())
            .font_size(12.5);
        let title = if open {
            title
        } else {
            title.text_overflow(TextOverflow::Ellipsis)
        };
        let mut bar = line()
            .fill_width()
            .min_height(24.)
            .gap(2.)
            // The chevron sits in this space.
            .padding_right(26.)
            .child(grow(title));
        if open {
            let copied = reference.clone();
            bar = bar.child(rxui::tooltip(
                cx,
                icon_button(Icon::COPY)
                    .size(24., 24.)
                    .key("copy-reference")
                    .accessibility_label("Copy reference")
                    .accessibility_description(reference.clone())
                    .on_click(cx.listener(move |app, _, cx| {
                        if let Err(e) = cx.write_clipboard_text(copied.clone()) {
                            app.active().error = Some(e.to_string());
                        }
                    })),
                format!("Copy {reference}"),
            ));
        }
        bar
    }

    /// Every operation with its bindings, then where a memory signal lives.
    fn routes(
        &self,
        at: &NodeRef,
        operations: &[OperationView<'_>],
        primary: Option<&Descriptor>,
    ) -> Element {
        let mut list = column().fill_width().gap(4.);
        for op in operations {
            let name = op.signature.operation();
            // The title shows one schema. Name any operation that differs.
            let schema = op
                .selected
                .filter(|d| Some(*d) != primary)
                .map_or_else(String::new, |d| format!(" · {}", kind(d)));
            if op.bindings.is_empty() {
                list = list.child(small(format!("{name}{schema} · unbound")));
            }
            for binding in &op.bindings {
                let rate = binding.subscription.map_or_else(String::new, |s| {
                    format!(" · {} Hz · {} clock", s.max_rate_hz, s.clock)
                });
                let status = match &binding.status {
                    Availability::Available => String::new(),
                    status => format!(" · {status}"),
                };
                list = list.child(
                    small(format!("{name}{schema} · {}{rate}{status}", binding.id))
                        .selectable(true),
                );
                if let Some(reason) = binding.status.reason() {
                    list = list.child(small(reason.to_owned()).color(C::Warning).selectable(true));
                }
            }
        }
        if let NodeRef::Value { capability, .. } = at
            && let Some(origin) = self
                .work
                .board
                .as_ref()
                .and_then(|b| b.origins.get(capability))
        {
            let address = format!("{:#x}", origin.read.address);
            let label = origin
                .sdk_label()
                .map_or_else(|| address.clone(), |source| format!("{address} · {source}"));
            list = list.child(mono(label).selectable(true));
            if let Some(details) = &origin.details {
                list = list.child(small(details.full.clone()).selectable(true));
            }
        }
        list
    }

    fn watch_controls(
        &self,
        cx: Ui<'_, '_>,
        index: Index,
        subscribe: &OperationView<'_>,
    ) -> WatchControls {
        let mut controls = WatchControls::default();
        let Some(signal) = &self.work.nodes[index].signal else {
            return controls;
        };
        // The rule that a watch request follows, applied to the cached catalog.
        let bindings = self.work.tree_index().bindings(&signal.id);
        let reason = match self.rate.parse() {
            Err(_) => Some("Enter an integer rate in Hz".to_owned()),
            Ok(rate_hz) => WatchOptions {
                rate_hz,
                binding: self.route.clone(),
                clock: None,
            }
            .resolve(&signal.id, bindings)
            .err()
            .map(|e| e.to_string()),
        };
        if signal.routes.is_empty() {
            controls.reason = blocked(Operation::Subscribe, subscribe.route()).or(reason);
            return controls;
        }
        let row = self.work.row(index);
        let taken = row.map(|r| format!("{} · {} clock", r.acquisition, r.clock));
        // One route leaves nothing to choose. Automatic already resolves to it.
        let binding = match signal.routes.as_slice() {
            [only] => {
                let text = match &taken {
                    Some(taken) => format!("{only} · {taken}"),
                    None => only.to_string(),
                };
                rxui::tooltip(
                    cx,
                    small(text.clone())
                        .text_overflow(TextOverflow::Ellipsis)
                        .accessibility_label(format!("Binding {text}")),
                    text,
                )
            }
            routes => {
                controls.route = row.zip(taken).map(|(row, taken)| {
                    // The choice above already names a chosen route.
                    small(if self.route.as_ref() == Some(&row.binding) {
                        taken
                    } else {
                        format!("{} · {taken}", row.binding)
                    })
                });
                select_keyed(cx, ("route", index))
                    .accessibility_label("Binding")
                    .option(choice(0usize, "Automatic"))
                    .options(
                        routes
                            .iter()
                            .enumerate()
                            .map(|(i, r)| choice(i + 1, r.to_string())),
                    )
                    .selected(
                        routes
                            .iter()
                            .position(|r| Some(r) == self.route.as_ref())
                            .map_or(0, |i| i + 1),
                    )
                    .on_change(cx.listener(move |app, e: &ChoiceEvent, _| {
                        if let Key::Integer(i) = e.key {
                            let tab = app.active();
                            tab.route = tab.work.nodes[index]
                                .signal
                                .as_ref()
                                .and_then(|s| {
                                    (i as usize).checked_sub(1).and_then(|n| s.routes.get(n))
                                })
                                .cloned();
                        }
                    }))
                    .into_element()
            }
        };
        controls.request = Some(
            line()
                .fill_width()
                .gap(5.)
                .child(grow(binding))
                .child(
                    text_input(self.rate.clone())
                        .key("rate")
                        .accessibility_label("Rate in hertz")
                        .width(52.)
                        .height(26.)
                        .padding_y(2.9)
                        .on_change(cx.listener(|app, e: &TextChangeEvent, _| {
                            app.active().rate = e.value.clone()
                        })),
                )
                .child(small("Hz")),
        );
        controls.failure = row.and_then(|r| r.failure.clone());
        let disabled = !self.connected || reason.is_some();
        controls.reason = reason;
        // A running watch follows its request. Only a change needs a button.
        let action = match row {
            Some(r) if !r.running() => Some(("Restart", "Restart watch", 62.)),
            Some(r)
                if self.rate.parse() != Ok(r.options.rate_hz)
                    || self.route != r.options.binding =>
            {
                Some(("Update", "Update watch", 60.))
            }
            Some(_) => None,
            None => Some(("Watch", "Watch", 56.)),
        };
        if let Some((action, name, width)) = action {
            let watch = compact_button(action)
                .key("watch")
                .padding_x(7.)
                .flex_shrink(0.)
                .accessibility_label(name)
                .disabled(disabled)
                .on_click(cx.listener(move |app, _, _| app.watch(index, false)));
            controls.width += width + 4.;
            controls
                .buttons
                .push(if crate::states::is_state(&signal.descriptor) {
                    watch.accessibility_description("Also shows the signal history in States.")
                } else {
                    watch
                });
        }
        // Placing a running watch, or the history of an ended session, starts nothing.
        let kept = row.is_some_and(|r| r.running() || !self.connected);
        let choose = |arrow: Element| {
            self.plot_menu(
                cx,
                Picker::Signal(index),
                arrow
                    .accessibility_label(format!(
                        "Choose a chart for {}",
                        self.work.nodes[index].path
                    ))
                    .disabled(disabled && !kept),
                || self.signal_source(index).map(|s| vec![s]),
            )
        };
        let shown = self.work.charts.visible(SignalId::Raw(index));
        controls.width += 96.;
        controls.buttons.push(if shown && row.is_some() {
            choose(super::picker::plot()).flex_shrink(0.)
        } else {
            let plot = compact_button("Plot")
                .leading_icon(super::style::CHART.clone())
                .key("plot")
                .padding_x(8.)
                .variant(ButtonVariant::Primary)
                .disabled(disabled)
                .on_click(cx.listener(move |app, _, _| {
                    app.watch(index, true);
                    if app.active().error.is_none() {
                        app.show_chart_page();
                    }
                }));
            let arrow = choose(super::picker::arrow().variant(ButtonVariant::Primary));
            line().gap(1.).flex_shrink(0.).child(plot).child(arrow)
        });
        controls
    }
}

/// The parts of a watch request. They sit on separate lines of the details.
#[derive(Default)]
struct WatchControls {
    /// Watch and Plot, with the width that both take.
    buttons: Vec<Element>,
    width: f32,
    /// The binding and the rate.
    request: Option<Element>,
    /// What a running watch uses, when the choice of a binding does not say it.
    route: Option<Element>,
    reason: Option<String>,
    failure: Option<String>,
}

fn find_read<'a>(
    tree: &'a verlet_core::tree::Tree,
    capability: &verlet_core::Capability,
) -> Option<&'a Binding> {
    tree.bindings(&capability.id)
        .iter()
        .find(|b| b.operation == Operation::Read)
}

#[cfg(test)]
mod tests {
    use super::*;
    use verlet_core::{Capability, ClockSource, ScalarType, tree::Tree};

    #[test]
    fn sibling_names_keep_the_part_that_differs() {
        let (gain, reverse) = ("proportional_gain", "proportional_gain_reverse");
        assert_eq!(squeeze(gain, 17, 12).unwrap(), "pro…nal_gain");
        assert_eq!(squeeze(reverse, 17, 12).unwrap(), "pro…_reverse");
        // Names that fit, or that already differ before the cut, stay whole.
        assert_eq!(squeeze(gain, 17, 17), None);
        assert_eq!(squeeze("front_left_steering_module", 6, 12), None);
        assert_eq!(squeeze(gain, 17, 4), None);
        assert_eq!(
            squeeze("größe_größe_größe_a", 18, 12).unwrap(),
            "grö…_größe_a"
        );
    }

    #[test]
    fn a_row_names_a_state_only_when_no_operation_can_run() {
        let ty = Descriptor::scalar(ScalarType::F32);
        let capability = Capability::new(
            "motor.speed".parse().unwrap(),
            vec![],
            vec![Signature::Read(ty.clone()), Signature::Subscribe(ty)],
        );
        let at = NodeRef::capability(capability.id.clone());
        let route = |status: Availability| {
            let mut route = Binding::poll("ram".parse().unwrap(), 10, ClockSource::Host);
            route.status = status;
            route
        };
        let word = |bindings: &[Binding]| {
            let tree = Tree::new([(&capability, bindings)]);
            let Content::Value { operations, .. } = tree.node(&at).unwrap().content else {
                panic!("a value")
            };
            unreachable(&operations)
        };
        let halted = || Availability::Blocked("Halted".into());
        assert_eq!(word(&[]), Some("unbound"));
        assert_eq!(word(&[route(Availability::Unknown)]), Some("unknown"));
        assert_eq!(word(&[route(halted())]), Some("blocked"));
        assert_eq!(
            word(&[route(halted()), route(Availability::Available)]),
            None
        );
        // The details give the reason in the owner's words.
        let op = Operation::Subscribe;
        assert_eq!(blocked(op, None).unwrap(), format!("No {op} binding"));
        assert_eq!(blocked(op, Some(&route(halted()))).unwrap(), "Halted");
        assert_eq!(blocked(op, Some(&route(Availability::Available))), None);
    }
}
