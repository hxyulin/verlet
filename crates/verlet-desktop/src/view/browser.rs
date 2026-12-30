//! One Browser over the catalog and the session actions, with the selected
//! row's details below the tree. Moving through rows uses cached metadata.
//! A command or dropping a signal on a chart can start work on the target.
use super::onboarding::dim;
use crate::{
    actions::{Actions, Entry, Tone},
    browse::{Filter, Flat, GROUP_GAP, HEADING, Heading, Item, ROW, reference},
    charts::{Edit, SignalId},
    model::Index,
    onboarding::Control,
    peripherals::{Resource, dma_route},
};
use verlet_core::{
    Availability, Binding, Descriptor, Limits, Operation, Selector, Signature, Type, WatchEvent,
    WatchOptions,
    tree::{Content, NodeRef, OperationView},
};
use verlet_ui::style::PrimaryUnless as _;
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
// The 0.3 dock gives the default half-height pane three extra pixels.
const TALL: f32 = 544.;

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
const END: f32 = 14.;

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

use super::{Desk, Menu, Picker, Tab, Ui};
use crate::browse::TreeNode;
use rxui::{
    Align, Cx, Icon, Key, PointerButton, Role, RowHeight, Value, controls::select, theme as C,
};
use verlet_ui::style::{heading, line, mono, quiet, small, toggle};

impl Tab {
    /// During a dock move the old slot and its replacement can coexist for
    /// one layout. Give the replacement its own handle at the saved offset.
    pub(super) fn panel_scroll(
        &self,
        ui: &mut Ui<'_, Desk>,
        key: &'static str,
        previous: &rxui::ScrollHandle,
        install: fn(&mut Tab, rxui::ScrollHandle),
    ) -> rxui::ScrollHandle {
        let id = self.panel_id();
        let handle = ui.keep((key, id), || {
            let handle = rxui::ScrollHandle::new();
            handle.set_offset(previous.offset());
            handle
        });
        let mounted = handle.clone();
        ui.on_mount(move |d, _| {
            if let Some(tab) = d.tabs.iter_mut().find(|t| t.panel_id() == id) {
                install(tab, mounted.clone());
            }
        });
        handle
    }
}
impl Desk {
    pub(crate) fn page_browser(&self, ui: &mut Ui<'_, Self>) {
        if !self.board_is_live() {
            return;
        }
        let tab = &self.tabs[self.current];
        let id = tab.panel_id();
        ui.on_mount(move |d, cx| {
            if let Some(tab) = d.live_panel(id)
                && tab.work.lesson.is_none()
                && let Some(focus) = &tab.browse.last_focus
            {
                cx.focus(focus);
            }
        });
        let symbols = tab
            .symbols
            .as_ref()
            .filter(|_| tab.show_symbols && tab.connected);
        let height = if symbols.is_some() {
            HEIGHT
        } else {
            FIND + LIST + if tab.details_open() { OPEN } else { DETAILS }
        };
        let pane = tab.panel_scroll(ui, "browser-pane", &tab.pane, |t, h| t.pane = h);
        let tree = tab.panel_scroll(ui, "browser-tree", &tab.scroll, |t, h| t.scroll = h);
        let h = pane.area_size()[1].max(height);
        ui.scroll()
            .scroll_handle(&pane)
            .fill()
            .background(C::SURFACE)
            .show(|ui| {
                ui.column().fill_width().height(h).show(|ui| {
                    if symbols.is_some() {
                        ui.part(move |d, ui| {
                            if let Some(tab) = d.live_panel(id)
                                && let Some(s) = &tab.symbols
                            {
                                s.symbol_panel(ui, tab, &d.search_focus);
                            }
                        });
                        return;
                    }
                    let query = ui.keep(("search", id), || Value::new(tab.search.clone()));
                    query.set(tab.search.clone());
                    let text = query.clone();
                    ui.part(move |d, ui| {
                        if let Some(tab) = d.live_panel(id) {
                            tab.find_bar(ui, d, text.clone());
                        }
                    });
                    let results = query.clone();
                    ui.part(move |d, ui| {
                        results.with(|_| ());
                        if let Some(tab) = d.live_panel(id) {
                            tab.tree(ui, &tree);
                        }
                    });
                    let rtt = query.clone();
                    ui.part(move |d, ui| {
                        rtt.with(|_| ());
                        if let Some(tab) = d.live_panel(id) {
                            tab.rtt_off_row(ui);
                        }
                    });
                    ui.part(move |d, ui| {
                        query.with(|_| ());
                        let Some(tab) = d.live_panel(id) else { return };
                        if tab.work.lesson.is_none() {
                            tab.details(ui, d);
                        }
                    });
                });
            });
    }
}
impl Tab {
    fn details_open(&self) -> bool {
        self.details_open
            .unwrap_or_else(|| self.pane.area_size()[1] >= TALL)
    }
    fn narrow_view(&mut self, text: String, filter: Filter, cx: &mut Cx<'_, Desk>) {
        if self.search == text && self.browse.filter() == filter {
            return;
        }
        if self.search.trim().is_empty() {
            self.places.insert(
                self.browse.filter(),
                (
                    self.scroll.offset().map(|v| v as f32),
                    self.browse.chosen().cloned(),
                ),
            );
        }
        self.narrow(text, filter);
        self.browse.watch_selection.set(self.selected);
        let (offset, chosen) = self
            .places
            .get(&filter)
            .filter(|_| self.search.trim().is_empty())
            .cloned()
            .unwrap_or_default();
        self.scroll.set_offset(offset.map(f64::from));
        if self.browse.chosen() != chosen.as_ref() {
            self.reveal_row(cx);
        }
    }
    pub(super) fn choose_filter(&mut self, filter: Filter, cx: &mut Cx<'_, Desk>) {
        self.narrow_view(self.search.clone(), filter, cx);
    }
    pub(super) fn reveal_row(&self, _: &mut Cx<'_, Desk>) {
        self.show_selected(0.);
    }
    fn show_selected(&self, extra: f32) {
        let Some(key) = self.browse.selection.as_ref() else {
            return;
        };
        let mut top = 0.;
        for (k, h) in &self.browse.rows {
            if k == key {
                let [x, y] = self.scroll.offset();
                let bottom = top + f64::from(*h + extra - self.scroll.area_size()[1]);
                self.scroll.set_offset([x, y.max(bottom).min(top)]);
                break;
            }
            top += f64::from(*h);
        }
    }

    fn find_bar(&self, ui: &mut Ui<'_, Desk>, desk: &Desk, text: Value<String>) {
        let filter = self.browse.filter();
        let id = self.panel_id();
        line(ui)
            .height(FIND)
            .fill_width()
            .gap(4.)
            .padding_x(EDGE)
            .inert(!self.work.allows(Control::Other))
            .opacity(dim(!self.work.allows(Control::Other)))
            .show(|ui| {
                ui.text_input(&text)
                    .key("search")
                    .placeholder("Search")
                    .accessibility_label("Search the browser")
                    .reference(&desk.search_focus)
                    .on_focus(move |d, focused, _| {
                        if focused && d.live_panel(id).is_some() {
                            let focus = d.search_focus.clone();
                            d.active().browse.last_focus = Some(focus);
                        }
                    })
                    .fill_width()
                    .height(28.)
                    .padding_y(3.9)
                    .on_propose(move |d, v, cx| {
                        if d.live_panel(id).is_some() {
                            text.set(v.clone());
                            let t = d.active();
                            let dismissed = t.error.is_some() || t.picker.is_some();
                            t.narrow_view(v, t.browse.filter(), cx);
                            if dismissed {
                                cx.notify();
                            }
                        }
                    })
                    .on_key_capture(|d, e, cx| {
                        let t = d.active();
                        match e.key {
                            Key::Down => {
                                if !t.search.trim().is_empty() {
                                    t.browse.select_first(&t.work);
                                    t.follow_selection();
                                    t.reveal_row(cx);
                                }
                                cx.focus(&t.tree_focus);
                            }
                            Key::Escape if t.search.is_empty() => {
                                cx.focus(&t.tree_focus);
                            }
                            Key::Escape => t.narrow_view(String::new(), t.browse.filter(), cx),
                            _ => return,
                        }
                        cx.prevent_default();
                        cx.stop_propagation();
                        cx.notify();
                    });
                let open = desk.menu == Some(Menu::Filter);
                let choose = if filter == Filter::All {
                    ui.icon_button(Icon::FUNNEL, "Browser filter").width(28.)
                } else {
                    quiet(ui, filter.title())
                        .leading_icon(Icon::FUNNEL)
                        .padding_x(6.)
                        .color(C::TEXT)
                };
                choose
                    .height(28.)
                    .key("browser-filter")
                    .accessibility_label(format!("Browser filter: {}", filter.title()))
                    .accessibility_expanded(open)
                    .on_click(|d, cx| {
                        d.toggle_menu(Menu::Filter);
                        cx.notify();
                    });
                ui.popup(&Value::new(open), move |d, ui| {
                    if let Some(t) = d.live_panel(id) {
                        ui.column().raised().padding(4.).width(210.).show(|ui| {
                            for f in Filter::EACH {
                                let on = t.browse.filter() == f;
                                let row = toggle(ui, f.title(), on);
                                if on {
                                    row.trailing_icon(Icon::CHECK)
                                } else {
                                    row
                                }
                                .accessibility_role(Role::MenuItem)
                                .key(format!("filter-{}", f.title().to_lowercase()))
                                .fill_width()
                                .text_align(Align::Start)
                                .on_click(move |d, cx| {
                                    d.menu = None;
                                    d.active().choose_filter(f, cx);
                                    cx.notify();
                                });
                            }
                            if t.work.board.is_some() {
                                ui.divider();
                                quiet(ui, "Symbols from ELF…")
                                    .key("show-symbols")
                                    .accessibility_role(Role::MenuItem)
                                    .disabled(!t.connected)
                                    .on_click(|d, cx| {
                                        d.menu = None;
                                        d.browse_symbols();
                                        cx.notify();
                                    });
                            }
                        });
                    }
                })
                .align(Align::End)
                .on_close_request(|d, cx| {
                    d.menu = None;
                    cx.notify();
                });
            });
    }
    fn rtt_off_row(&self, ui: &mut Ui<'_, Desk>) {
        if !self.connected
            || !self.work.rtt_off()
            || !matches!(self.browse.filter(), Filter::All | Filter::Session)
            || !self
                .search
                .to_lowercase()
                .split_whitespace()
                .all(|s| "rtt console".contains(s))
        {
            return;
        }
        let owner =
            self.work.board.is_some() && self.work.session.remote().is_none_or(|r| r.owner());
        let reason = if owner {
            "RTT was off when this probe connected. Reconnect with RTT to read logs from the board."
        } else {
            "The session owner must reconnect with RTT enabled. For CLI sessions use attach --rtt."
        };
        line(ui)
            .fill_width()
            .padding_x(EDGE)
            .min_height(30.)
            .show(|ui| {
                small(ui, "RTT console · Off")
                    .key("rtt-off")
                    .accessibility_description(reason)
                    .tooltip(reason)
                    .color(C::TEXT_MUTED);
                ui.spacer();
                if owner {
                    quiet(ui, "Reconnect…")
                        .key("reconnect-rtt")
                        .accessibility_label("Reconnect with RTT")
                        .tooltip(reason)
                        .on_click(|d, cx| {
                            d.offer_rtt();
                            cx.notify();
                        });
                }
            });
    }
    fn tree(&self, ui: &mut Ui<'_, Desk>, tree: &rxui::ScrollHandle) {
        let rows = self.browse.state.rows();
        let id = self.panel_id();
        if rows.is_empty() {
            ui.column().fill().min_height(LIST).padding(10.).show(|ui| {
                small(
                    ui,
                    match self.browse.filter() {
                        _ if !self.search.trim().is_empty() => "No matches",
                        Filter::All => "Nothing declared",
                        Filter::Signals => "No signals",
                        Filter::Parameters => "No parameters",
                        Filter::Session => "No session actions",
                    },
                );
            });
            return;
        }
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
            .map(|u| u.to_string().chars().count() as f32 * HINT)
            .fold(UNIT[0], f32::max)
            .min(UNIT[1]);
        ui.column()
            .fill()
            .min_height(LIST)
            .padding_x(4.)
            .show(|ui| {
                ui.list(rows, RowHeight::by(|n: &TreeNode| n.height), move |ui| {
                    ui.part(move |d, node, ui| {
                        if let Some(t) = d.live_panel(id) {
                            t.tree_row(ui, node, unit);
                        }
                    });
                })
                .fill()
                .scroll_handle(tree)
                // The selected row shows the focus.
                .focus_border_color(rxui::Color::NONE)
                .reference(&self.tree_focus)
                .on_focus(move |d, focused, _| {
                    if focused && d.live_panel(id).is_some() {
                        let t = d.active();
                        t.browse.last_focus = Some(t.tree_focus.clone());
                    }
                })
                .focusable(self.work.lesson.is_none())
                .accessibility_role(Role::Tree)
                .accessibility_label("Browser")
                .on_key_capture(move |d, e, cx| {
                    if !d.live_panel(id).is_some_and(|t| t.work.lesson.is_none()) {
                        return;
                    }
                    let t = d.active();
                    match e.key {
                        Key::Enter => {
                            cx.focus(&t.details_focus);
                        }
                        Key::Escape if !t.search.is_empty() => {
                            t.narrow_view(String::new(), t.browse.filter(), cx)
                        }
                        Key::Char(' ')
                            if !e.modifiers.command()
                                && !e.modifiers.alt
                                && t.selected.is_some() =>
                        {
                            let i = t.selected.unwrap();
                            d.toggle_plot(i);
                            d.watch_changed();
                        }
                        key if !e.modifiers.command() && !e.modifiers.alt => {
                            if !t.tree_key(key) {
                                return;
                            }
                        }
                        _ => return,
                    }
                    cx.prevent_default();
                    cx.stop_propagation();
                    cx.notify();
                });
            });
    }
    fn tree_key(&mut self, key: Key) -> bool {
        let rows = self.browse.state.rows();
        let len = rows.len();
        if len == 0 {
            return false;
        }
        let pos = self
            .browse
            .rows
            .iter()
            .position(|(k, _)| Some(k) == self.browse.selection.as_ref());
        let i = pos.unwrap_or(0);
        let Some(n) = rows.get_at(i) else {
            return false;
        };
        let page = (self.scroll.area_size()[1] / ROW).max(1.) as usize;
        let open = self.browse.state.is_open(&n.key);
        let target = match key {
            Key::Up => i.saturating_sub(1),
            Key::Down => pos.map_or(0, |p| p + 1).min(len - 1),
            Key::Home => 0,
            Key::End => len - 1,
            Key::PageUp => i.saturating_sub(page),
            Key::PageDown => (i + page).min(len - 1),
            Key::Right if n.branch && !open => {
                self.fold_tree(n.key.clone(), true);
                return true;
            }
            Key::Left if n.branch && open => {
                self.fold_tree(n.key.clone(), false);
                return true;
            }
            Key::Left => {
                let Some(parent) = &n.parent else {
                    return false;
                };
                self.pick_tree(parent.clone());
                return true;
            }
            Key::Right if n.branch && open => (i + 1).min(len - 1),
            Key::Char(c) if !c.is_whitespace() => {
                let now = web_time::Instant::now();
                let mut query = self
                    .browse
                    .typeahead
                    .take()
                    .filter(|(last, _)| {
                        now.duration_since(*last) < web_time::Duration::from_millis(750)
                    })
                    .map(|(_, q)| q)
                    .unwrap_or_default();
                let letter = c.to_lowercase().to_string();
                if query != letter {
                    query.push_str(&letter);
                }
                let first = usize::from(query == letter && pos.is_some());
                self.browse.typeahead = Some((now, query.clone()));
                let Some(found) = (first..first + len).map(|by| (by + i) % len).find(|&i| {
                    rows.get_at(i)
                        .is_some_and(|r| r.label.to_lowercase().starts_with(&query))
                }) else {
                    return false;
                };
                found
            }
            _ => return false,
        };
        let Some(row) = rows.get_at(target) else {
            return false;
        };
        self.pick_tree(row.key.clone());
        true
    }
    fn pick_tree(&mut self, key: String) {
        let before = self.browse.row();
        self.browse.selection = Some(key);
        self.settle_tree(before.as_ref());
        self.show_selected(0.);
    }
    fn fold_tree(&mut self, key: String, open: bool) {
        let before = self.browse.row();
        self.browse.state.set_open(key, open);
        self.settle_tree(before.as_ref());
    }
    fn tree_row(&self, ui: &mut Ui<'_, Desk>, node: &TreeNode, unit: f32) {
        let width = Some(self.scroll.area_size()[0]).filter(|w| *w > 0.);
        let selected = self.browse.selection.as_ref() == Some(&node.key);
        let heading = self.browse.heading(&node.key);
        let branch = node.branch;
        let open = self.browse.state.is_open(&node.key);
        let key = node.key.clone();
        let expand = key.clone();
        let mut slot = ui
            .column()
            .key(&key)
            .fill_width()
            .height(node.height)
            .accessibility_role(Role::TreeItem)
            .accessibility_label(node.label.clone())
            .accessibility_level(node.level as u32)
            .accessibility_selected(selected)
            .accessibility_active(selected)
            .on_accessibility_expand(move |d, open, cx| {
                d.active().fold_tree(expand.clone(), open);
                cx.notify();
            })
            .on_pointer_down(move |d, e, cx| {
                if e.button != Some(PointerButton::Primary) {
                    return;
                }
                if branch {
                    cx.prevent_default();
                }
                cx.stop_propagation();
                let t = d.active();
                cx.focus(t.work.lesson.as_ref().map_or(&t.tree_focus, |l| &l.add));
                t.pick_tree(key.clone());
                if branch {
                    t.fold_tree(key.clone(), !open);
                }
                cx.notify();
            });
        if branch {
            slot = slot.accessibility_expanded(open);
        }
        if let Some(lesson) = &self.work.lesson {
            let signal = match self.browse.item(&node.key) {
                Some(Item::Node { at, .. }) => self.work.signal_slot(at),
                _ => None,
            };
            let control = lesson.control(signal);
            slot = slot
                .inert(!lesson.allows(control))
                .opacity(dim(!lesson.allows(control)));
            if control == Control::Command {
                slot = slot.reference(&lesson.anchors.command);
            }
        }
        slot.show(|ui| {
            if node.height > HEADING {
                ui.block().height(GROUP_GAP);
            }
            let row = ui.column().fill().hover_background(C::ROW_HOVER);
            let row = if selected {
                row.background(C::ROW_SELECTED_INACTIVE)
            } else {
                row
            };
            row.show(|ui| {
                if let Some(h) = heading {
                    self.heading_row(ui, node, h, width);
                } else {
                    self.signal_row(
                        ui,
                        node,
                        node.level,
                        &self.work.session.actions(),
                        width,
                        unit,
                        selected,
                    );
                }
            });
        });
    }
    fn chevron(&self, ui: &mut Ui<'_, Desk>, key: &str) {
        let key = key.to_owned();
        let open = self.browse.state.is_open(&key);
        line(ui)
            .width(GUTTER)
            .fill_height()
            .justify(rxui::Justify::Center)
            .on_pointer_down(move |d, e, cx| {
                if e.button != Some(PointerButton::Primary) {
                    return;
                }
                cx.prevent_default();
                cx.stop_propagation();
                cx.focus(&d.active().tree_focus);
                d.active().fold_tree(key.clone(), !open);
                cx.notify();
            })
            .show(|ui| {
                ui.icon(if open {
                    Icon::CHEVRON_DOWN
                } else {
                    Icon::CHEVRON_RIGHT
                })
                .size(13.)
                .color(C::TEXT_MUTED);
            });
    }
    fn heading_row(
        &self,
        ui: &mut Ui<'_, Desk>,
        node: &TreeNode,
        heading: Heading,
        width: Option<f32>,
    ) {
        let open = self.browse.state.is_open(&node.key);
        let fits = width.map_or(usize::MAX, |w| {
            ((w - 5. - GUTTER - GAP - END - if open { 0. } else { 24. }).max(0.) / CHAR) as usize
        });
        let start = path_end(&node.label, heading.keep, fits);
        let text = &node.label[start..];
        let (above, name) = text.split_at(path_end(text, heading.keep, 0));
        let above = format!("{}{above}", if start > 0 { "…" } else { "" });
        let name = name.to_owned();
        line(ui)
            .fill()
            .gap(GAP)
            .padding_left(5.)
            .padding_right(END)
            .show(|ui| {
                self.chevron(ui, &node.key);
                ui.text(move |_, out| {
                    out.color(C::TEXT_MUTED).push(&above)?;
                    out.push(&name)
                })
                .accessibility_label(node.label.clone())
                .font_size(12.5)
                .font_weight(500)
                .ellipsis(rxui::Ellipsis::End)
                .shrink_width();
                if !open {
                    small(ui, heading.rows.to_string()).font_size(11.);
                }
                ui.block().fill_width().height(1.).background(C::DIVIDER);
            });
    }
    #[allow(clippy::too_many_arguments)]
    fn signal_row(
        &self,
        ui: &mut Ui<'_, Desk>,
        node: &TreeNode,
        level: usize,
        actions: &Actions,
        width: Option<f32>,
        unit: f32,
        marked: bool,
    ) {
        let theme = ui.theme();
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
                small(ui, node.label.clone())
                    .padding_left(13. + GUTTER + GAP)
                    .color(C::ACCENT);
                return;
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
        // A counter can have 20 digits. Leave half of the row to its name.
        let most = width.map_or(usize::MAX, |w| {
            ((((w - left - GUTTER) / 2. - unit).max(0.) / DIGIT) as usize).max(VALUE)
        });
        // The text follows each sample. The rest of the row only needs a new
        // layout when the note, state icon or space reserved for digits changes.
        if let Some(row) = watched {
            let index = row.node;
            let id = self.panel_id();
            let owner = ui.entity().downgrade();
            let layout = ui.keep(("reading-layout", id, index, most), || {
                rxui::derive(move || {
                    owner.upgrade()?.read(|d| {
                        let t = d.live_panel(id)?;
                        let r = t.work.row(index)?;
                        r.revision.get();
                        let digits = t
                            .reading_of(&t.work.nodes[index].at, VALUE)
                            .map(|s| s.chars().count().min(most));
                        let gap = matches!(r.live.events.last(), Some(WatchEvent::Gap { .. }));
                        Some((digits, gap, r.running(), r.failure.is_some()))
                    })
                })
            });
            layout.get();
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
            .map_or(0., |v| v.chars().count().min(most) as f32 * DIGIT + GAP);
        let used = left + GUTTER + GAP + value_width + note_width + GAP + END;
        let room = width.map(|w| (w - used).max(0.));
        let fits = room.map_or(usize::MAX, |r| (r / CHAR) as usize);
        let text = flat.map_or(&node.label, |flat: &Flat| &flat.name);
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
        let mut item = line(ui)
            .fill()
            .gap(GAP)
            .padding_left(left)
            .padding_right(END);
        if look.tone == Tone::Warn
            && let Some(NodeRef::Action(key)) = at
            && let Some(reason) = self.session_detail((*key).into(), actions).refusal
        {
            item = item.tooltip(reason);
        }
        if let Some(at @ NodeRef::Value { .. }) = at
            && !node.branch
        {
            let at = at.clone();
            item = verlet_ui::drag::draggable(
                item,
                &node.label,
                verlet_ui::drag::Origin::Browser {
                    watched: watched.is_some_and(|r| r.running() || !self.connected),
                },
                move |d| {
                    let t = d.active();
                    let slot = t.work.ensure_signal(&at).ok_or("Select a scalar")?;
                    t.signal_source(slot).map(|(_, s)| s)
                },
            );
        }
        item.show(|ui| {
            if node.branch {
                self.chevron(ui, &node.key);
            } else {
                self.mark(ui, signal, slot, marked);
            }
            let spoken = match (at, resource, &metric) {
                (Some(NodeRef::Value { capability, select }), ..) => reference(capability, select),
                (
                    _,
                    Some(Resource::Metric(instance, _)),
                    Some(NodeRef::Value { capability, .. }),
                ) => format!("{instance} {}, {capability}", node.label),
                _ => node.label.clone(),
            };
            ui.label(squeeze(text, shared, fits).unwrap_or_else(|| text.clone()))
                .font_size(13.)
                .ellipsis(rxui::Ellipsis::End)
                .shrink_width()
                .accessibility_label(spoken);
            if let Some(context) = context {
                mono(ui, context)
                    .font_size(11.)
                    .color(C::TEXT_MUTED)
                    .ellipsis(rxui::Ellipsis::End)
                    .fill_width();
            } else if short {
                ui.spacer();
            }
            if live {
                let at = signal.cloned();
                let id = self.panel_id();
                ui.text(move |d, out| {
                    if let Some(r) = d
                        .live_panel(id)
                        .and_then(|t| slot.and_then(|i| t.work.row(i)))
                    {
                        r.revision.get();
                    }
                    if let (Some(t), Some(at)) = (d.live_panel(id), at.as_ref())
                        && let Some(value) = t.reading_of(at, VALUE)
                    {
                        if value.chars().count() > most {
                            return out.push(
                                &value
                                    .chars()
                                    .take(most - 1)
                                    .chain(['…'])
                                    .collect::<String>(),
                            );
                        }
                        return out.push(&value);
                    }
                    Ok(())
                })
                .key("browser-reading")
                .font_family(MONO)
                .font_size(12.)
                .text_align(Align::End);
            }
            if note > 0 || live && note_width > 0. {
                let color = if look.tone == Tone::Plain {
                    C::TEXT_MUTED
                } else {
                    super::map::ink(&theme, look.tone)
                };
                let hint = mono(ui, look.note)
                    .font_size(11.)
                    .color(color)
                    .ellipsis(rxui::Ellipsis::End);
                if live {
                    hint.width(unit);
                } else if short {
                    hint.min_width(UNIT[0]).text_align(Align::End);
                } else {
                    hint.fill_width().text_align(Align::End);
                }
            }
        });
    }
    fn mark(&self, ui: &mut Ui<'_, Desk>, at: Option<&NodeRef>, slot: Option<Index>, marked: bool) {
        let Some(at) = at.filter(|at| self.work.signal_at(at).is_some()) else {
            ui.block().width(GUTTER);
            return;
        };
        let watched = slot.and_then(|i| self.work.row(i));
        let trace = slot.map(SignalId::Raw).and_then(|id| {
            self.work
                .charts
                .list()
                .iter()
                .find(|c| c.shows(id))?
                .traces
                .iter()
                .find(|t| t.signal == id)
        });
        let can_plot = self.connected || watched.is_some();
        let mut gutter = line(ui)
            .width(GUTTER)
            .fill_height()
            .justify(rxui::Justify::Center);
        if can_plot && self.work.lesson.is_none() {
            let at = at.clone();
            gutter = gutter.on_pointer_down(move |d, e, cx| {
                if e.button != Some(PointerButton::Primary) {
                    return;
                }
                cx.prevent_default();
                cx.stop_propagation();
                if let Some(i) = d.active().work.ensure_signal(&at) {
                    d.toggle_plot(i);
                    d.watch_changed();
                    cx.notify();
                }
            });
        }
        gutter.show(|ui| match (watched, trace) {
            (Some(r), _) if r.failure.is_some() || !r.running() => {
                super::watches::watch_icon(ui, r)
            }
            (_, Some(trace)) => {
                let color = trace.color.ink(&ui.theme());
                ui.block()
                    .width(12.)
                    .height(3.)
                    .radius(1.5)
                    .background(color);
            }
            _ if marked && can_plot => {
                ui.icon(*super::style::CHART).size(14.).color(C::TEXT_MUTED);
            }
            (Some(r), _) => super::watches::watch_icon(ui, r),
            _ => {}
        });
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
    fn resource_details(&self, ui: &mut Ui<'_, Desk>, at: &Resource) {
        let Some(p) = &self.work.peripherals else {
            return;
        };
        fn muted(ui: &mut Ui<'_, Desk>, text: String) {
            mono(ui, text).wrap().color(C::TEXT_MUTED).selectable();
        }
        match at {
            Resource::Root | Resource::Chip => {
                heading(ui, p.chip().to_owned());
                if let Some(d) = p.description() {
                    muted(
                        ui,
                        format!(
                            "{} · {} {}",
                            d.line(),
                            d.source().package,
                            d.source().version
                        ),
                    );
                } else {
                    small(ui, "No description of this chip");
                }
            }
            Resource::Instance(name) => {
                heading(ui, name.clone());
                if let Some(thing) = p.peripheral(name) {
                    let block = thing.registers.as_ref().map_or_else(String::new, |r| {
                        format!(" · {}/{} {}", r.kind, r.version, r.block)
                    });
                    muted(ui, format!("{:#010x}{block}", thing.address));
                } else {
                    small(
                        ui,
                        format!("Unchecked. There is no description of {}.", p.chip()),
                    )
                    .wrap();
                }
            }
            Resource::Section(name, _) => {
                heading(ui, format!("{name} · {}", p.label(at)));
            }
            Resource::Pin(name, i) => {
                if let Some(pin) = p.pin(name, *i) {
                    let af = pin.af.map_or_else(String::new, |af| format!(" · AF{af}"));
                    heading(ui, format!("{name}.{}", pin.signal));
                    muted(ui, format!("{}{af}", pin.pin));
                    small(ui, "Possible route. The board decides which pin is wired.")
                        .fill_width()
                        .wrap();
                }
            }
            Resource::Dma(name, i) => {
                if let Some(request) = p.dma(name, *i) {
                    let number = request
                        .request
                        .map_or_else(String::new, |n| format!(" · request {n}"));
                    heading(ui, format!("{name}.{}", request.signal));
                    muted(ui, format!("{}{number}", dma_route(request)));
                    small(ui, "Possible route. The firmware picks the channel.")
                        .fill_width()
                        .wrap();
                }
            }
            Resource::Interrupt(name, i) => {
                if let Some((signal, vector)) = p.interrupt(name, *i) {
                    heading(ui, format!("{name}.{signal}"));
                    muted(ui, vector);
                }
            }
            Resource::Problem(i) => {
                if let Some(problem) = p.problem(*i) {
                    heading(ui, problem.resource.clone());
                    small(ui, problem.message.clone())
                        .wrap()
                        .color(C::WARNING)
                        .selectable();
                }
            }
            Resource::Register(instance, name) => {
                if let (Some(d), Some(device), Some(r)) = (
                    p.description(),
                    p.peripheral(instance),
                    p.register(instance, name),
                ) {
                    heading(ui, format!("{instance}.{}", r.label()));
                    muted(
                        ui,
                        format!(
                            "{:#010x} · {} · {} bits",
                            device.address + u64::from(r.offset),
                            r.access.as_str(),
                            r.bits
                        ),
                    );
                    small(ui, "Layout only. Verlet does not read registers.").wrap();
                    for field in d.fields(device, &r).unwrap_or_default() {
                        let bits = field
                            .ranges
                            .iter()
                            .rev()
                            .map(|&(lo, hi)| {
                                if lo == hi {
                                    lo.to_string()
                                } else {
                                    format!("{hi}:{lo}")
                                }
                            })
                            .collect::<Vec<_>>();
                        ui.column().fill_width().gap(1.).show(|ui| {
                            mono(ui, format!("[{}] {}", bits.join(","), field.name))
                                .font_size(11.)
                                .selectable();
                            if let Some(text) = &field.description {
                                small(ui, text.clone()).wrap();
                            }
                            if let Some(names) = &field.enumeration {
                                small(
                                    ui,
                                    names
                                        .variants
                                        .iter()
                                        .map(|v| format!("{} {}", v.value, v.name))
                                        .collect::<Vec<_>>()
                                        .join(", "),
                                )
                                .wrap();
                            }
                        });
                    }
                }
            }
            Resource::Metric(..) => {}
        }
    }
    fn details(&self, ui: &mut Ui<'_, Desk>, desk: &Desk) {
        let open = self.details_open();
        let resource = self
            .browse
            .resource()
            .filter(|r| !matches!(r, Resource::Metric(..)));
        let subject = self.browse.subject(&self.work);
        ui.divider();
        ui.stack()
            .height(if !open {
                DETAILS
            } else if resource.is_some() {
                RESOURCE
            } else {
                OPEN
            })
            .fill_width()
            .key("details")
            .accessibility_role(Role::Group)
            .accessibility_label("Details")
            .reference(&self.details_focus)
            .focusable(true)
            .on_key(|d, e, cx| {
                if e.key == Key::Escape {
                    if d.active().routes_for.take().is_none() {
                        cx.focus(&d.active().tree_focus);
                    }
                    cx.prevent_default();
                    cx.stop_propagation();
                    cx.notify();
                }
            })
            .show(|ui| {
                ui.scroll().fill().show(|ui| {
                    let plain =
                        resource.is_some() || !matches!(subject, Some(NodeRef::Value { .. }));
                    ui.column()
                        .fill_width()
                        .gap(6.)
                        .padding_left(10.)
                        .padding_right(if plain { EDGE + 28. } else { EDGE })
                        .padding_y(if open { 8. } else { 5. })
                        .show(|ui| match (&subject, resource) {
                            (_, Some(at)) => self.resource_details(ui, at),
                            (None, _) => {
                                small(ui, "Nothing selected");
                            }
                            (Some(NodeRef::Group(path)), _) => {
                                heading(ui, path.clone()).font_size(13.);
                            }
                            (Some(NodeRef::SessionGroup), _) => {
                                let target = self.work.session.target();
                                let r = target.connection;
                                heading(ui, target.id.as_str().to_owned()).font_size(13.);
                                mono(
                                    ui,
                                    format!("{} · {} · {}", r.device, r.interface, r.transport),
                                )
                                .color(C::TEXT_MUTED);
                            }
                            (Some(NodeRef::Action(_)), _) => desk.page_map(ui),
                            (Some(at @ NodeRef::Value { select, .. }), _) => {
                                self.value_details(ui, at, select, open)
                            }
                        });
                });
                let title = if open {
                    "Fewer details"
                } else {
                    "More details"
                };
                ui.icon_button(
                    if open {
                        Icon::CHEVRON_DOWN
                    } else {
                        Icon::CHEVRON_UP
                    },
                    title,
                )
                .width(24.)
                .height(24.)
                .align_self(Align::End, Align::Start)
                .offset([-EDGE, 4.])
                .key("details-toggle")
                .accessibility_expanded(open)
                .tooltip(title)
                .on_click(move |d, cx| {
                    let t = d.active();
                    t.details_open = Some(!open);
                    if !open {
                        t.show_selected(OPEN - DETAILS);
                    }
                    cx.notify();
                });
            });
    }
    fn value_details(&self, ui: &mut Ui<'_, Desk>, at: &NodeRef, select: &[Selector], open: bool) {
        let tree = self.work.tree_index();
        let path = tree.path(at).unwrap_or_default();
        let Some(Content::Value {
            capability,
            operations,
        }) = tree.node(at).map(|n| n.content)
        else {
            return;
        };
        let primary = self
            .work
            .descriptor(at)
            .or_else(|| operations.iter().find_map(|o| o.selected));
        let find = |op| operations.iter().find(|o| o.signature.operation() == op);
        let slot = self.selected;
        let stale = slot.and_then(|i| self.work.nodes[i].stale.as_ref());
        let width = self.pane.area_size()[0] - 10. - EDGE;
        let reference = reference(&capability.id, select);
        let text = if open && path.chars().count() as f32 * 7.4 < width - 52. {
            path.clone()
        } else if open {
            path.replace('.', ".\u{200b}").replace('_', "_\u{200b}")
        } else {
            let fits = ((width - 28.).max(0.) / 7.4) as usize;
            let keep = self
                .work
                .label(at)
                .split(" · ")
                .next()
                .map_or(1, |s| s.split('.').count());
            match path_end(&path, keep, fits) {
                0 => ending(&path, fits),
                start => ending(&format!("…{}", &path[start..]), fits),
            }
        };
        line(ui)
            .fill_width()
            .min_height(24.)
            .gap(2.)
            .padding_right(26.)
            .show(|ui| {
                let title = heading(ui, text)
                    .fill_width()
                    .key("details-title")
                    .accessibility_label(path.clone())
                    .font_size(12.5);
                if open {
                    title.wrap();
                    let copied = reference.clone();
                    ui.icon_button(Icon::COPY, "Copy reference")
                        .width(24.)
                        .height(24.)
                        .key("copy-reference")
                        .accessibility_description(copied.clone())
                        .tooltip(format!("Copy {copied}"))
                        .on_click(move |d, cx| {
                            if !cx.write_clipboard(&copied) {
                                d.active().error = Some("Clipboard refused the reference".into());
                                cx.notify();
                            }
                        });
                } else {
                    title.ellipsis(rxui::Ellipsis::End);
                }
            });
        let watch = slot
            .filter(|_| stale.is_none())
            .zip(find(Operation::Subscribe))
            .map(|(i, op)| self.watch_controls(i, op));
        let read = slot.zip(find(Operation::Read).filter(|o| o.selected == primary));
        let parameter = self.parameter_at(at).map(|i| (i, &self.parameters.rows[i]));
        let edit = parameter.filter(|(_, row)| !row.spec.info.fields.is_empty());
        let main_watch = watch.as_ref().is_some_and(|w| w.available);
        let mut problems = Vec::new();
        if let Some(s) = stale {
            problems.push((s.clone(), C::DANGER));
        }
        if let Some(w) = &watch {
            problems.extend(w.failure.clone().map(|s| (s, C::DANGER)));
            problems.extend(w.reason.clone().map(|s| (s, C::WARNING)));
        }
        let first = problems.first().cloned();
        let refusal = read.and_then(|(_, op)| blocked(Operation::Read, op.route()));
        if let Some(r) = &refusal {
            problems.push((r.clone(), C::WARNING));
        }
        if let Some((_, row)) = edit {
            if refusal.is_none()
                && let Some(reason) = blocked(Operation::Read, find_read(tree, capability))
            {
                problems.push((reason, C::WARNING));
            }
            if let Some(reason) = &row.spec.info.read_only {
                problems.push((format!("Read only. {reason}"), C::WARNING));
            }
        }
        let read_button = |ui: &mut Ui<'_, Desk>| {
            if let Some((i, _)) = read {
                compact_button(ui, "Read once")
                    .key("read")
                    .padding_x(6.)
                    .disabled(!self.connected || self.read_task.is_some() || refusal.is_some())
                    .on_click(move |d, cx| {
                        d.read(i, cx);
                        cx.notify();
                    });
            }
        };
        let edit_button = |ui: &mut Ui<'_, Desk>| {
            if let Some((i, row)) = edit {
                compact_button(
                    ui,
                    if row.spec.info.read_only.is_none() {
                        "Edit in Tuning"
                    } else {
                        "Show in Tuning"
                    },
                )
                .key("param-edit")
                .padding_x(6.)
                .accessibility_label(format!("Open {} in Tuning", row.spec.info.id))
                .accessibility_description(if row.edits() > 0 {
                    "Shows your draft in Tuning"
                } else {
                    "Reads the current value and shows it in Tuning"
                })
                .on_click(move |d, cx| {
                    d.active().browse.choose();
                    d.edit_parameter(i, cx);
                    cx.notify();
                });
            }
        };
        let used = if main_watch {
            watch.as_ref().unwrap().width
        } else if read.is_some() || edit.is_some() {
            104.
        } else {
            0.
        };
        let unit = primary
            .and_then(|d| d.unit.as_ref())
            .map_or_else(String::new, |u| format!(" {u}"));
        let fits = ((width - used - unit.chars().count() as f32 * DIGIT).max(0.) / DIGIT) as usize;
        let fallback = match primary {
            Some(schema) if capability.signature(Operation::Invoke).is_none() => kind(schema),
            _ => "Procedure".into(),
        };
        let id = self.panel_id();
        line(ui).fill_width().height(26.).gap(4.).show(|ui| {
            let subject = at.clone();
            ui.part(move |d, ui| {
                let Some(t) = d.live_panel(id) else { return };

                if let Some(r) = slot.and_then(|i| t.work.row(i)) {
                    r.revision.get();
                }
                if !open && let Some((reason, color)) = &first {
                    small(ui, reason.clone())
                        .key("details-value")
                        .fill_width()
                        .color(*color)
                        .ellipsis(rxui::Ellipsis::End)
                        .tooltip(reason.clone());
                } else if let Some(value) = t.reading_of(&subject, fits) {
                    let unit = unit.clone();
                    ui.text(move |_, out| {
                        out.push(&value)?;
                        out.color(C::TEXT_MUTED).push(&unit)
                    })
                    .font_family(MONO)
                    .font_size(12.)
                    .key("details-value")
                    .fill_width()
                    .ellipsis(rxui::Ellipsis::End);
                } else if !open && let Some(reading) = &t.reading {
                    mono(ui, reading.clone())
                        .key("details-value")
                        .fill_width()
                        .ellipsis(rxui::Ellipsis::End)
                        .tooltip(reading.clone());
                } else {
                    mono(ui, fallback.clone())
                        .key("details-value")
                        .fill_width()
                        .color(C::TEXT_MUTED)
                        .ellipsis(rxui::Ellipsis::End);
                }
            });
            if let Some(w) = watch.as_ref().filter(|w| w.available) {
                self.watch_buttons(ui, w);
            } else if edit.is_some() {
                edit_button(ui);
            } else {
                read_button(ui);
            }
        });
        if !open {
            return;
        }
        if let Some(w) = watch.as_ref().filter(|w| w.available) {
            self.watch_request(ui, w.index);
        }
        let limits = primary.and_then(|d| d.limits).map(|limits| match limits {
            Limits::F32Either(a, b) => format!("{a} or {b}"),
            Limits::F32(min, max) => format!("{min} to {max}"),
            Limits::U64(min, max) => format!("{min} to {max}"),
        });
        let facts: Vec<_> = primary
            .map(|d| d.ty.to_string())
            .into_iter()
            .chain(limits)
            .collect();
        let shown = self.routes_for.as_ref() == Some(at);
        line(ui).fill_width().gap(4.).show(|ui| {
            if main_watch || edit.is_some() {
                read_button(ui);
            }
            if main_watch {
                edit_button(ui);
            }
            small(ui, facts.join(" · "))
                .font_size(11.)
                .fill_width()
                .ellipsis(rxui::Ellipsis::End);
            let subject = at.clone();
            ui.icon_button(Icon::INFO, "Signal details")
                .width(24.)
                .height(24.)
                .key("signal-info")
                .accessibility_expanded(shown)
                .tooltip("Show how Verlet reads this value, available rates and memory address.")
                .on_click(move |d, cx| {
                    d.active().routes_for = (!shown).then(|| subject.clone());
                    cx.notify();
                });
            ui.popup(&Value::new(shown), move |d, ui| {
                if let Some(t) = d.live_panel(id)
                    && let Some(subject) = &t.routes_for
                {
                    ui.column()
                        .raised()
                        .width(330.)
                        .padding(12.)
                        .gap(8.)
                        .key("signal-routes")
                        .accessibility_label("Signal details")
                        .show(|ui| {
                            line(ui).fill_width().show(|ui| {
                                heading(ui, "Signal details").fill_width();
                                ui.icon_button(Icon::X, "Close signal details")
                                    .width(22.)
                                    .height(22.)
                                    .key("close-routes")
                                    .on_click(|d, cx| {
                                        d.active().routes_for = None;
                                        cx.notify();
                                    });
                            });
                            ui.scroll().fill_width().max_height(260.).show(|ui| {
                                if let Some(Content::Value { operations, .. }) =
                                    t.work.tree_index().node(subject).map(|n| n.content)
                                {
                                    let primary = t
                                        .work
                                        .descriptor(subject)
                                        .or_else(|| operations.iter().find_map(|o| o.selected));
                                    t.routes(ui, subject, &operations, primary);
                                }
                                mono(ui, reference.clone())
                                    .wrap()
                                    .key("reference")
                                    .font_size(11.)
                                    .color(C::TEXT_MUTED)
                                    .selectable();
                            });
                        });
                }
            })
            .align(Align::End)
            .on_close_request(|d, cx| {
                d.active().routes_for = None;
                cx.notify();
            });
        });
        if let Some(result) = &self.reading {
            mono(ui, result.clone()).wrap().selectable();
        }
        for (reason, color) in problems {
            small(ui, reason).color(color).selectable().wrap();
        }
        for op in &operations {
            if let Signature::Invoke { input, output } = op.signature {
                mono(ui, format!("Input   {}", shape(input)))
                    .wrap()
                    .selectable();
                mono(ui, format!("Result  {}", shape(output)))
                    .wrap()
                    .selectable();
                if let Some(reason) = blocked(Operation::Invoke, op.route()) {
                    small(ui, reason).wrap().color(C::WARNING).selectable();
                } else {
                    small(ui, "Available");
                }
            }
            if watch.is_none()
                && read.is_none()
                && parameter.is_none()
                && op.selected.is_some_and(|d| matches!(d.ty, Type::Scalar(_)))
                && let Some(reason) = blocked(op.signature.operation(), op.route())
            {
                small(ui, reason).wrap().color(C::WARNING).selectable();
            }
        }
    }
    fn routes(
        &self,
        ui: &mut Ui<'_, Desk>,
        at: &NodeRef,
        operations: &[OperationView<'_>],
        primary: Option<&Descriptor>,
    ) {
        for op in operations {
            let name = op.signature.operation();
            // The title shows one schema. Name any operation that differs.
            let schema = op
                .selected
                .filter(|d| Some(*d) != primary)
                .map_or_else(String::new, |d| format!(" · {}", kind(d)));
            if op.bindings.is_empty() {
                small(ui, format!("{name}{schema} · unbound")).wrap();
            }
            for binding in &op.bindings {
                let rate = binding.subscription.map_or_else(String::new, |s| {
                    format!(" · {} Hz · {} clock", s.max_rate_hz, s.clock)
                });
                let status = match &binding.status {
                    Availability::Available => String::new(),
                    status => format!(" · {status}"),
                };
                small(ui, format!("{name}{schema} · {}{rate}{status}", binding.id))
                    .wrap()
                    .selectable();
                if let Some(reason) = binding.status.reason() {
                    small(ui, reason.to_owned())
                        .wrap()
                        .color(C::WARNING)
                        .selectable();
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
            mono(ui, label).selectable();
            if let Some(details) = &origin.details {
                small(ui, details.full.clone()).wrap().selectable();
            }
        }
    }
    fn watch_controls(&self, index: Index, subscribe: &OperationView<'_>) -> WatchControls {
        let mut controls = WatchControls {
            index,
            ..Default::default()
        };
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
        controls.failure = row.and_then(|r| r.failure.clone());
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
        controls.available = true;
        controls.width = 96. + action.map_or(0., |(_, _, w)| w + 4.);
        controls.action = action;
        controls
    }
    fn watch_buttons(&self, ui: &mut Ui<'_, Desk>, controls: &WatchControls) {
        let index = controls.index;
        let disabled = !self.connected || controls.reason.is_some();
        if let Some((action, name, _)) = controls.action {
            let b = compact_button(ui, action)
                .key("watch")
                .padding_x(7.)
                .accessibility_label(name)
                .disabled(disabled)
                .on_click(move |d, cx| {
                    d.watch(index, false);
                    d.watch_changed();
                    cx.notify();
                });
            if self.work.nodes[index]
                .signal
                .as_ref()
                .is_some_and(|s| crate::states::is_state(&s.descriptor))
            {
                b.accessibility_description("Also shows the signal history in States.");
            }
        }
        let row = self.work.row(index);
        let kept = row.is_some_and(|r| r.running() || !self.connected);
        let whole = row.is_some() && self.work.charts.visible(SignalId::Raw(index));
        line(ui).gap(1.).width(92.).show(|ui| {
            if !whole {
                compact_button(ui, "Plot")
                    .leading_icon(*super::style::CHART)
                    .key("plot")
                    .padding_x(8.)
                    .primary_unless(disabled)
                    .on_click(move |d, cx| {
                        d.watch(index, true);
                        d.watch_changed();
                        if d.active().error.is_none() {
                            d.show_chart_page();
                        }
                        cx.notify();
                    });
            }
            self.plot_menu(ui, Picker::Signal(index), disabled && !kept, whole);
        });
    }
    fn watch_request(&self, ui: &mut Ui<'_, Desk>, index: Index) {
        let Some(signal) = &self.work.nodes[index].signal else {
            return;
        };
        let row = self.work.row(index);
        let taken = row.map(|r| format!("{} · {} clock", r.acquisition, r.clock));
        let id = self.panel_id();
        line(ui).fill_width().gap(5.).show(|ui| {
            if let [only] = signal.routes.as_slice() {
                let text = taken
                    .as_ref()
                    .map_or_else(|| only.to_string(), |v| format!("{only} · {v}"));
                small(ui, text.clone())
                    .fill_width()
                    .ellipsis(rxui::Ellipsis::End)
                    .accessibility_label(format!("Binding {text}"))
                    .tooltip(text);
            } else {
                let choice = Value::new(
                    signal
                        .routes
                        .iter()
                        .position(|r| Some(r) == self.route.as_ref())
                        .map_or(0, |i| i + 1),
                );
                ui.add_keyed(
                    ("route", index),
                    select(&choice)
                        .option(0, "Automatic")
                        .options(
                            signal
                                .routes
                                .iter()
                                .enumerate()
                                .map(|(i, r)| (i + 1, r.to_string())),
                        )
                        .on_propose(ui, move |d, i: usize, cx| {
                            if d.live_panel(id).is_some_and(|t| t.selected == Some(index)) {
                                let t = d.active();
                                t.route = t.work.nodes[index]
                                    .signal
                                    .as_ref()
                                    .and_then(|s| i.checked_sub(1).and_then(|i| s.routes.get(i)))
                                    .cloned();
                                cx.notify();
                            }
                        }),
                )
                .accessibility_label("Binding")
                .fill_width();
            }
            let rate = ui.keep(("rate", id, index), || Value::new(self.rate.clone()));
            rate.set(self.rate.clone());
            ui.text_input(&rate)
                .key("rate")
                .accessibility_label("Rate in hertz")
                .width(52.)
                .height(26.)
                .padding_y(2.9)
                .on_propose(move |d, v, cx| {
                    if d.live_panel(id).is_some_and(|t| t.selected == Some(index)) {
                        rate.set(v.clone());
                        d.active().rate = v;
                        cx.notify();
                    }
                });
            small(ui, "Hz");
        });
        if signal.routes.len() > 1
            && let Some((r, taken)) = row.zip(taken)
        {
            small(
                ui,
                if self.route.as_ref() == Some(&r.binding) {
                    taken
                } else {
                    format!("{} · {taken}", r.binding)
                },
            )
            .wrap();
        }
    }
}
#[derive(Default)]
struct WatchControls {
    index: Index,
    available: bool,
    width: f32,
    action: Option<(&'static str, &'static str, f32)>,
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
    fn a_watch_only_rebuilds_the_browser_row_when_its_layout_changes() {
        use rxui::{Find, TestUi};
        let mut desk = crate::tests::demo_desk();
        // Only the browser row observes this watch. RXUI debug checks also
        // evaluate views, so count actual frame work instead of function calls.
        desk.change_panels(|dock| dock.toggle(crate::docking::Panel::Watches));
        desk.active().show(&NodeRef::Group("motor".into()));
        let node = desk.tabs[0].work.rows[0].node;
        let key = crate::browse::key(&desk.tabs[0].work.nodes[node].at);
        let mut ui = TestUi::new(desk, [1180., 780.]);
        ui.settle();
        let reading = Find::key("browser-reading").inside(Find::key(key));
        let mut deliver = |n: u64, value: f32| {
            ui.view().update(|d, _| {
                let r = &mut d.active().work.rows[0];
                r.live.events = std::sync::Arc::from([WatchEvent::Sample(verlet_core::Sample {
                    sequence: n,
                    time_us: n,
                    value: verlet_core::Value::F32(value),
                })]);
                r.live.total = n;
                r.revision.set(n);
            });
            let parts = ui.frame().parts;
            ui.settle();
            assert_eq!(ui.find(reading.clone()).text, value.to_string());
            parts
        };
        assert_eq!(deliver(1, 1.), 1);
        assert_eq!(deliver(2, 2.), 0);
        assert_eq!(deliver(3, 12000.), 1);
        assert_eq!(deliver(4, 12001.), 0);
        assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
    }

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
