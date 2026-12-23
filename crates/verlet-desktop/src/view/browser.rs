//! One Browser over the catalog and the session actions, with the selected
//! row's details below the tree. Moving through rows uses cached metadata.
//! A command or dropping a signal on a chart can start work on the target.
use super::{
    C, Desk, Picker, Tab, Ui, grow, heading, line, mono, panel, quiet, small, spacer, watch_icon,
};
use crate::{
    actions::{Actions, Entry, Summary, Tone},
    browse::{Filter, Item, reference},
    model::Index,
    peripherals::{Peripherals, Resource, dma_route},
};
use rxui::{
    ButtonVariant, ChoiceEvent, Element, FocusHandle, FontWeight, Icon, IntoElement, Key, KeyInput,
    KeyboardKey, TextAlign, TextChangeEvent, TextOverflow, TreeProposal, button, choice, column,
    icon_button, label, select_keyed, text_input, virtual_tree,
};
use verlet_core::{
    Availability, Binding, Descriptor, Limits, Operation, Selector, Signature, Type, WatchEvent,
    WatchOptions,
    tree::{Content, NodeRef, OperationView},
};
use verlet_ui::style::{compact_button, count};

const ROW: f32 = 24.;
/// The header, the details and Symbols start and end here.
pub(super) const EDGE: f32 = 8.;
/// Fits the controls of a watched signal. A steady height keeps the row that
/// was just selected from sliding under the details.
const DETAILS: f32 = 232.;
/// A shorter pane scrolls as a whole.
pub(super) const HEIGHT: f32 = 416.;

/// Type and unit, as in `f32 rad/s`.
fn kind(descriptor: &Descriptor) -> String {
    match &descriptor.unit {
        Some(unit) => format!("{} {unit}", descriptor.ty),
        None => descriptor.ty.to_string(),
    }
}

/// Average advance of a tree label.
const CHAR: f32 = 7.;
/// Advance of the monospace text beside it.
const HINT: f32 = 6.7;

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

    pub(super) fn reveal_row(&self, cx: &mut rxui::Context<'_, Desk>) {
        if let Some(key) = self.browse.state.active() {
            let _ = self.browse.state.reveal(key, &self.scroll, ROW, cx);
        }
    }

    /// The filter, and the switch between the live catalog and the ELF.
    pub(super) fn browser_header(&self, cx: Ui<'_, '_>, symbols: bool) -> Element {
        let mut header = line().fill_width().gap(4.);
        if !symbols {
            header = header.child(
                select_keyed(cx, "browser-filter")
                    .accessibility_label("Browser filter")
                    .width(112.)
                    .options(
                        Filter::EACH
                            .iter()
                            .enumerate()
                            .map(|(i, f)| choice(i, f.title())),
                    )
                    .selected(
                        Filter::EACH
                            .iter()
                            .position(|f| *f == self.browse.filter())
                            .unwrap_or_default(),
                    )
                    .on_change(cx.listener(|app, e: &ChoiceEvent, cx| {
                        if let Key::Integer(i) = e.key {
                            let tab = app.active();
                            let text = tab.search.clone();
                            tab.narrow_view(text, Filter::EACH[i as usize], cx);
                        }
                    }))
                    .into_element()
                    // The narrowest pane has less room beside Symbols.
                    .flex_shrink(1.)
                    .min_width(72.)
                    .key("browser-filter"),
            );
        }
        if symbols {
            header = header.child(
                quiet("Back to signals")
                    .leading_icon(Icon::ARROW_LEFT)
                    .key("show-capabilities")
                    .on_click(cx.listener(|app, _, _| app.active().show_symbols = false)),
            );
        }
        header = header.child(spacer());
        if !symbols && self.work.board.is_some() {
            header = header.child(
                quiet("Symbols")
                    .key("show-symbols")
                    .padding_x(6.)
                    .disabled(!self.connected)
                    .on_click(cx.listener(|app, _, _| app.browse_symbols())),
            );
        }
        header.child(super::browser_button(cx))
    }

    pub(super) fn browser(&self, cx: Ui<'_, '_>, focus: FocusHandle, actions: &Actions) -> Element {
        let filter = self.browse.filter();
        let search = text_input(self.search.clone())
            .key("search")
            .placeholder("Search")
            .accessibility_label("Search the browser")
            .focus_handle(focus)
            .fill_width()
            .on_change(cx.listener(|app, e: &TextChangeEvent, cx| {
                let tab = app.active();
                tab.narrow_view(e.value.clone(), tab.browse.filter(), cx);
            }));
        let query = line()
            .fill_width()
            .gap(4.)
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
            )));
        let mut area = grow(column().fill_width().padding_x(6.)).min_height(96.);
        area = if self.browse.state.rows().is_empty() {
            area.child(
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
            area.child(self.tree(cx, actions))
        };
        area = area
            .focus_handle(self.tree_focus.clone())
            .on_key_down(cx.listener(|app, e: &KeyInput, cx| {
                let tab = app.active();
                match &e.event.key {
                    KeyboardKey::Enter => {
                        let _ = tab.details_focus.clone().focus(cx);
                    }
                    KeyboardKey::Escape if !tab.search.is_empty() => {
                        tab.narrow_view(String::new(), tab.browse.filter(), cx)
                    }
                    _ => return,
                }
                e.prevent_default();
                e.stop_propagation();
            }));
        panel()
            .background(C::Surface)
            .child(
                column()
                    .padding(EDGE)
                    .gap(6.)
                    .fill_width()
                    .flex_shrink(0.)
                    .child(self.browser_header(cx, false))
                    .child(query),
            )
            .child(area)
            .children(self.rtt_off_row(cx))
            .child(self.details(cx, actions))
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

    fn tree(&self, cx: Ui<'_, '_>, actions: &Actions) -> Element {
        let change = cx.listener(move |app, proposal: &TreeProposal, cx| {
            let tab = app.active();
            let before = tab.browse.row();
            if proposal
                .accept(&mut tab.browse.state, &tab.scroll, ROW, cx)
                .unwrap_or(false)
            {
                tab.settle_tree(before.as_ref());
                // A page request replaces the active row. Keep the new one in view.
                tab.reveal_row(cx);
            }
        });
        let theme = cx.theme();
        let width = self.scroll.state(cx).map(|s| s.viewport[0]);
        virtual_tree(
            &self.browse.state,
            ROW,
            &self.scroll,
            cx,
            change,
            |_, node, info| {
                let (at, hint, shared) = match self.browse.item(&node.key) {
                    Some(Item::Node {
                        at, hint, shared, ..
                    }) => (at, hint, *shared),
                    Some(Item::Resource { at, hint, .. }) => {
                        let row = self.resource_row(cx, node.label.clone(), at, hint, actions);
                        return self.branch_row(cx, node, row);
                    }
                    Some(Item::More { .. } | Item::MoreResources) => {
                        return line().child(small(node.label.clone()).color(C::Accent));
                    }
                    None => return small(node.label.clone()),
                };
                let watched = self.work.signal_slot(at).and_then(|i| self.work.row(i));
                let used =
                    (info.level as f32 - 1.) * 16. + if watched.is_some() { 59. } else { 39. };
                let fits = width.map_or(usize::MAX, |w| ((w - used).max(0.) / CHAR) as usize);
                let short = squeeze(&node.label, shared, fits);
                let mut name = label(short.unwrap_or_else(|| node.label.clone()))
                    .font_size(13.)
                    .text_overflow(TextOverflow::Ellipsis);
                // The visible label can repeat or lose its middle. The reference cannot.
                name = name.accessibility_label(match at {
                    NodeRef::Value { capability, select } => reference(capability, select),
                    _ => node.label.clone(),
                });
                if matches!(at, NodeRef::Group(_) | NodeRef::SessionGroup) {
                    name = name.font_weight(FontWeight::SEMIBOLD);
                }
                let mut item = line().fill_width().gap(6.).padding_right(19.);
                if let Some(r) = watched {
                    item = item.child(watch_icon(r));
                }
                let (text, tone) = match hint {
                    Some(hint) => (hint.clone(), Tone::Plain),
                    None => {
                        // The name takes its share first, then a gap.
                        let name = node.label.chars().count() as f32 * CHAR;
                        let room = width.map_or(usize::MAX, |w| {
                            ((w - used - name - 6.) / HINT).max(0.) as usize
                        });
                        let look = self.look(at, actions, room);
                        (look.text, look.tone)
                    }
                };
                // The name tells rows apart. The rest gets the space it leaves.
                let row = item.child(name.flex_shrink(1.).min_width(0.)).child(grow(
                    mono(text)
                        .font_size(11.)
                        .text_align(TextAlign::End)
                        .text_overflow(TextOverflow::Ellipsis)
                        .color(match tone {
                            Tone::Plain => C::TextMuted,
                            tone => super::map::ink(&theme, tone),
                        }),
                ));
                if tone == Tone::Warn
                    && let NodeRef::Action(key) = at
                    && let Some(reason) = self.session_detail((*key).into(), actions).refusal
                {
                    return rxui::tooltip(cx, row, reason);
                }
                if !node.branch && matches!(at, NodeRef::Value { .. }) {
                    let at = at.clone();
                    return verlet_ui::drag::draggable(
                        cx,
                        row,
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
                self.branch_row(cx, node, row)
            },
        )
        .fill_width()
        .fill_height()
        .accessibility_label("Browser")
    }

    // RXUI handles the chevron and keyboard. The label and trailing space
    // also select the branch, so its details stay available when folded.
    fn branch_row(&self, cx: Ui<'_, '_>, node: &rxui::TreeNode, row: Element) -> Element {
        if !node.branch {
            return row;
        }
        let key = node.key.clone();
        let row = row.fill_height().on_pointer_down(cx.listener(
            move |app, e: &rxui::PointerInput, cx| {
                use rxui::TreeCommand;
                if e.button != Some(rxui::PointerButton::Primary) {
                    return;
                }
                e.prevent_default();
                e.stop_propagation();
                let tab = app.active();
                let _ = tab.tree_focus.clone().focus(cx);
                let before = tab.browse.row();
                let tree = &mut tab.browse.state;
                for command in [
                    TreeCommand::Select(key.clone()),
                    TreeCommand::Expand(key.clone(), !tree.expanded(&key)),
                ] {
                    if let Some(proposal) = tree.propose(command, e.modifiers, 1, tree.input_time())
                    {
                        tree.apply(&proposal);
                    }
                }
                tab.settle_tree(before.as_ref());
                tab.reveal_row(cx);
            },
        ));
        row.key(format!("branch-{:?}", node.key))
    }

    fn resource_row(
        &self,
        cx: Ui<'_, '_>,
        text: String,
        at: &Resource,
        hint: &Option<String>,
        actions: &Actions,
    ) -> Element {
        let Some(peripherals) = &self.work.peripherals else {
            return small(text);
        };
        let mut item = line().fill_width().gap(6.).padding_right(19.);
        let mut name = label(text.clone())
            .font_size(13.)
            .text_overflow(TextOverflow::Ellipsis);
        let mut look = Summary {
            text: String::new(),
            tone: Tone::Plain,
        };
        match at {
            Resource::Root => name = name.font_weight(FontWeight::SEMIBOLD),
            Resource::Metric(instance, _) => {
                if let Some(signal) = peripherals.signal(at) {
                    if let Some(r) = self
                        .work
                        .signal_slot(&signal)
                        .and_then(|i| self.work.row(i))
                    {
                        item = item.child(watch_icon(r));
                    }
                    look = self.look(&signal, actions, usize::MAX);
                    // Two instances can have the same metric.
                    if let NodeRef::Value { capability, .. } = &signal {
                        name = name.accessibility_label(format!("{instance} {text}, {capability}"));
                    }
                }
            }
            Resource::Problem(i) => {
                if let Some(problem) = peripherals.problem(*i) {
                    look.text.clone_from(&problem.message);
                    look.tone = Tone::Warn;
                }
            }
            Resource::Instance(instance)
                if peripherals.description().is_none()
                    && peripherals.declared(instance).is_some() =>
            {
                look.text = "unchecked".into();
            }
            Resource::Pin(instance, i) => {
                let af = peripherals.pin(instance, *i).and_then(|p| p.af);
                look.text = af.map_or_else(String::new, |af| format!("AF{af}"));
            }
            Resource::Dma(instance, i) => {
                let request = peripherals.dma(instance, *i).and_then(|r| r.request);
                look.text = request.map_or_else(String::new, |n| format!("request {n}"));
            }
            Resource::Interrupt(instance, i) => {
                look.text = peripherals
                    .interrupt(instance, *i)
                    .map_or_else(String::new, |r| r.1);
            }
            _ => {}
        }
        if let Some(hint) = hint {
            look.text.clone_from(hint);
        }
        item.child(name.flex_shrink(1.).min_width(0.)).child(grow(
            mono(look.text)
                .font_size(11.)
                .text_align(TextAlign::End)
                .text_overflow(TextOverflow::Ellipsis)
                .color(match look.tone {
                    Tone::Plain => C::TextMuted,
                    tone => super::map::ink(&cx.theme(), tone),
                }),
        ))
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

    /// The right side of a row: a value this client already has, the type,
    /// or the reason in one word why nothing can reach it. `room` counts the
    /// characters that a value has.
    fn look(&self, at: &NodeRef, actions: &Actions, room: usize) -> Summary {
        let plain = |text: String| Summary {
            text,
            tone: Tone::Plain,
        };
        let warn = |text: String| Summary {
            text,
            tone: Tone::Warn,
        };
        let Some(node) = self.work.tree_index().node(at) else {
            return plain(String::new());
        };
        let (capability, operations) = match node.content {
            Content::Group => return plain(String::new()),
            Content::Action(_) => {
                let NodeRef::Action(key) = at else {
                    return plain(String::new());
                };
                return self.session_summary(Entry::from(*key), actions);
            }
            Content::Value {
                capability,
                operations,
            } => (capability, operations),
        };
        let NodeRef::Value { select, .. } = at else {
            return plain(String::new());
        };
        let tuned = self.parameter_at(at).map(|i| &self.parameters.rows[i]);
        if select.is_empty()
            && let Some(edits) = tuned.map(|r| r.edits()).filter(|n| *n > 0)
        {
            return warn(count(edits as u64, "edit"));
        }
        if let Some(word) = unreachable(&operations) {
            return warn(word.into());
        }
        if capability.signature(Operation::Invoke).is_some() {
            return plain("Procedure".into());
        }
        let watched = self
            .work
            .signal_slot(at)
            .and_then(|i| self.work.row(i))
            .and_then(|r| r.live.events.last());
        if let Some(WatchEvent::Sample(sample)) = watched {
            let unit = operations
                .iter()
                .find_map(|o| o.selected?.unit.as_ref())
                .map_or_else(String::new, |u| format!(" {u}"));
            let exact = format!("{}{unit}", sample.value);
            let short = (exact.chars().count() > room)
                .then(|| super::rounded(&sample.value, &unit, room))
                .flatten();
            return plain(short.unwrap_or(exact));
        }
        let field = match select.as_slice() {
            [] => Some(None),
            [Selector::Field(name)] => Some(Some(name.as_str())),
            _ => None,
        };
        if let Some(value) = field.and_then(|f| tuned?.value(f)) {
            return plain(value);
        }
        plain(
            self.work
                .descriptor(at)
                .or_else(|| operations.iter().find_map(|o| o.selected))
                .map_or_else(String::new, kind),
        )
    }

    /// The controls of the selected row. Leaving them by Escape returns to
    /// the tree and keeps every draft.
    fn details(&self, cx: Ui<'_, '_>, actions: &Actions) -> Element {
        let pane = column()
            .key("details")
            .accessibility_role(rxui::SemanticRole::Group)
            .accessibility_label("Details")
            .fill_width()
            .flex_shrink(1.)
            .min_height(DETAILS)
            .scroll_y()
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
        let body = column()
            .fill_width()
            .flex_shrink(0.)
            .gap(6.)
            .padding_x(EDGE)
            .padding_y(10.);
        if let Some(at) = self.browse.resource()
            && !matches!(at, Resource::Metric(..))
        {
            // A register can have dozens of fields. Scroll them and keep the tree.
            return pane.height(DETAILS).child(self.resource_details(body, at));
        }
        // A metric shows its signal, with the same controls and state.
        let subject = self.browse.subject(&self.work);
        pane.child(match &subject {
            None => body.child(small("Nothing selected")),
            Some(NodeRef::Group(path)) => body.child(heading(path.clone())),
            Some(NodeRef::SessionGroup) => {
                let target = self.work.session.target();
                let route = target.connection;
                body.child(heading(target.id.as_str())).child(
                    mono(format!(
                        "{} · {} · {}",
                        route.device, route.interface, route.transport
                    ))
                    .color(C::TextMuted),
                )
            }
            Some(NodeRef::Action(key)) => self.action_details(cx, body, *key, actions),
            Some(at @ NodeRef::Value { select, .. }) => self.value_details(cx, body, at, select),
        })
    }

    fn value_details(
        &self,
        cx: Ui<'_, '_>,
        mut pane: Element,
        at: &NodeRef,
        select: &[Selector],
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
        // Similar subsystems differ in one part of a long path. Show all of it.
        let mut title = super::caption(
            heading(super::breakable(&path))
                .key("details-title")
                .accessibility_label(path)
                .font_size(13.),
        );
        if let Some(primary) = primary {
            title = title.child(mono(kind(primary)).font_size(11.).color(C::TextMuted));
        }
        let anchor = rxui::AnchorHandle::new();
        let open = self.routes_for.as_ref() == Some(at);
        let subject = at.clone();
        let info = icon_button(Icon::INFO)
            .size(24., 24.)
            .key("signal-info")
            .accessibility_label("Signal details")
            .accessibility_expanded(open)
            .anchor_handle(anchor.clone())
            .on_click(cx.listener(move |app, _, _| {
                app.active().routes_for = (!open).then(|| subject.clone());
            }));
        pane = pane.child(
            line()
                .fill_width()
                .gap(4.)
                .child(grow(title))
                .child(rxui::tooltip(
                    cx,
                    info,
                    "Show how Verlet reads this value, available rates and memory address.",
                )),
        );
        if open {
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
        if let Some(limits) = primary.and_then(|d| d.limits) {
            pane = pane.child(small(match limits {
                Limits::F32Either(a, b) => format!("{a} or {b}"),
                Limits::F32(min, max) => format!("{min} to {max}"),
                Limits::U64(min, max) => format!("{min} to {max}"),
            }));
        }
        let find = |op| operations.iter().find(|o| o.signature.operation() == op);
        let parameter = self.parameter_at(at).map(|i| (i, &self.parameters.rows[i]));
        let slot = self.selected;
        let stale = slot.and_then(|i| self.work.nodes[i].stale.as_ref());

        let mut controls = line().fill_width().gap(4.);
        let mut any = false;
        let mut reasons = Vec::new();
        // A read whose schema differs from the watch has its own entry below.
        if let Some(index) = slot
            && let Some(read) = find(Operation::Read).filter(|o| o.selected == primary)
        {
            any = true;
            let reason = blocked(Operation::Read, read.route());
            controls = controls.child(
                compact_button("Read once")
                    .key("read")
                    .padding_x(6.)
                    .disabled(!self.connected || self.read_task.is_some() || reason.is_some())
                    .on_click(cx.listener(move |app, _, cx| app.read(index, cx))),
            );
            reasons.extend(reason);
        }
        if let Some((index, row)) = parameter
            && !row.spec.info.fields.is_empty()
        {
            any = true;
            let editable = row.spec.info.read_only.is_none();
            let effect = if row.edits() > 0 {
                "Shows your draft in Tuning"
            } else {
                "Reads the current value and shows it in Tuning"
            };
            controls = controls.child(
                compact_button(if editable {
                    "Edit in Tuning"
                } else {
                    "Show in Tuning"
                })
                .key("param-edit")
                .padding_x(6.)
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
        if any {
            pane = pane.child(controls);
        }
        if let Some(result) = &self.reading {
            pane = pane.child(mono(result.clone()).selectable(true));
        }
        if let Some(reason) = stale {
            pane = pane.child(small(reason.clone()).color(C::Danger));
        }
        for reason in &reasons {
            pane = pane.child(small(reason.clone()).color(C::Warning).selectable(true));
        }
        if let Some(index) = slot
            && stale.is_none()
            && let Some(subscribe) = find(Operation::Subscribe)
        {
            any = true;
            pane = self.watch_controls(cx, pane, index, subscribe);
        }
        for op in &operations {
            if let Signature::Invoke { input, output } = op.signature {
                any = true;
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
        let text = reference(&capability.id, select);
        let copied = text.clone();
        pane.child(
            // The controls above come and go. A key keeps focus on the button.
            line()
                .key("reference")
                .fill_width()
                .gap(2.)
                .child(grow(
                    mono(text)
                        .font_size(11.)
                        .color(C::TextMuted)
                        .selectable(true)
                        .text_overflow(TextOverflow::Ellipsis),
                ))
                .child(rxui::tooltip(
                    cx,
                    icon_button(Icon::COPY)
                        .key("copy-reference")
                        .accessibility_label("Copy reference")
                        .on_click(cx.listener(move |app, _, cx| {
                            if let Err(e) = cx.write_clipboard_text(copied.clone()) {
                                app.active().error = Some(e.to_string());
                            }
                        })),
                    "Copy the exact capability ID and field selection.",
                )),
        )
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
        mut pane: Element,
        index: Index,
        subscribe: &OperationView<'_>,
    ) -> Element {
        let Some(signal) = &self.work.nodes[index].signal else {
            return pane;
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
            let reason = blocked(Operation::Subscribe, subscribe.route()).or(reason);
            return pane.child(
                small(reason.unwrap_or_default())
                    .color(C::Warning)
                    .selectable(true),
            );
        }
        // One route leaves nothing to choose. Automatic already resolves to it.
        let binding = match signal.routes.as_slice() {
            [only] => small(only.to_string())
                .text_overflow(TextOverflow::Ellipsis)
                .accessibility_label(format!("Binding {only}")),
            routes => select_keyed(cx, ("route", index))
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
                            .and_then(|s| (i as usize).checked_sub(1).and_then(|n| s.routes.get(n)))
                            .cloned();
                    }
                }))
                .into_element(),
        };
        pane = pane.child(
            line()
                .fill_width()
                .gap(5.)
                .child(grow(binding))
                .child(
                    text_input(self.rate.clone())
                        .key("rate")
                        .accessibility_label("Rate in hertz")
                        .width(60.)
                        .on_change(cx.listener(|app, e: &TextChangeEvent, _| {
                            app.active().rate = e.value.clone()
                        })),
                )
                .child(small("Hz")),
        );
        if let Some(reason) = &reason {
            pane = pane.child(small(reason.clone()).color(C::Warning).selectable(true));
        }
        if let Some(row) = self.work.row(index) {
            // The row above already names a chosen or an only route.
            let named = self.route.as_ref() == Some(&row.binding) || signal.routes.len() == 1;
            let route = if named {
                String::new()
            } else {
                format!("{}  ·  ", row.binding)
            };
            pane = pane.child(small(format!(
                "{route}{}  ·  {} clock",
                row.acquisition, row.clock
            )));
            if let Some(error) = &row.failure {
                pane = pane.child(
                    line()
                        .gap(4.)
                        .child(watch_icon(row))
                        .child(grow(small(error.clone()).color(C::Danger))),
                );
            }
        }
        let disabled = !self.connected || reason.is_some();
        // A running watch follows its request. Only a change needs a button.
        let action = match self.work.row(index) {
            Some(r) if !r.running() => Some("Restart"),
            Some(r)
                if self.rate.parse() != Ok(r.options.rate_hz)
                    || self.route != r.options.binding =>
            {
                Some("Update watch")
            }
            Some(_) => None,
            None => Some("Watch"),
        };
        let shown = self
            .work
            .charts
            .visible(crate::charts::SignalId::Raw(index));
        let mut buttons = line().fill_width();
        if let Some(action) = action {
            let watch = grow(button(action))
                .key("watch")
                .disabled(disabled)
                .on_click(cx.listener(move |app, _, _| app.watch(index, false)));
            buttons = buttons.child(if crate::states::is_state(&signal.descriptor) {
                watch.accessibility_description("Also shows the signal history in States.")
            } else {
                watch
            });
        }
        // Placing a running watch, or the history of an ended session, starts nothing.
        let kept = self
            .work
            .row(index)
            .is_some_and(|r| r.running() || !self.connected);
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
        if shown && self.work.row(index).is_some() {
            buttons = buttons.child(grow(choose(super::picker::plot())));
        } else {
            let plot = grow(button("Plot").leading_icon(super::style::CHART.clone()))
                .key("plot")
                .variant(ButtonVariant::Primary)
                .disabled(disabled)
                .on_click(cx.listener(move |app, _, _| {
                    app.watch(index, true);
                    if app.active().error.is_none() {
                        app.show_chart_page();
                    }
                }));
            let arrow = choose(super::picker::arrow().variant(ButtonVariant::Primary));
            buttons = buttons.child(grow(line().gap(1.)).child(plot).child(arrow));
        }
        pane.child(buttons)
    }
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
