//! The Tuning panel. One parameter opens at a time and stays in view while
//! the Browser shows something else. Typing changes a local draft. Only Write
//! to target sends a value.
mod range;
mod sets;
use super::*;
use crate::parameters::{Row as Parameter, sets::Purpose};
use range::Range;
use verlet_core::tree::NodeRef;
use verlet_inspect::{Outcome, ParameterField};
use verlet_ui::style::{compact_button, count};

/// Characters that fit the Active column of a record in the narrowest pane.
const ACTIVE: usize = 12;
/// Characters of the large value of a scalar.
const LARGE: usize = 9;
const ROW: f32 = 28.;
/// Where text starts below the search box: its margin, border and padding.
const TEXT: f32 = 19.;
/// Room for two rows above a whole editor. A shorter pane scrolls as a whole.
const HEIGHT: f32 = 360.;
/// Room for a few rows below the controls of a set.
const SETS: f32 = 440.;

enum Item<'a> {
    Group(String),
    Row(usize, &'a str),
}

/// Rows below the first segments that they share, as `tuning.drive`.
fn items<'a>(ids: impl Iterator<Item = (usize, &'a str)>) -> Vec<Item<'a>> {
    let mut list = Vec::new();
    let mut last = None;
    for (i, id) in ids {
        let depth = id.split('.').count().saturating_sub(1).min(2);
        let at = id
            .match_indices('.')
            .nth(depth.saturating_sub(1))
            .map_or(0, |(at, _)| at);
        let group = &id[..if depth == 0 { 0 } else { at }];
        if last != Some(group) && !group.is_empty() {
            list.push(Item::Group(group.to_owned()));
        }
        last = Some(group);
        list.push(Item::Row(i, id[group.len()..].trim_start_matches('.')));
    }
    list
}

fn numeric(field: &ParameterField) -> Option<[f64; 2]> {
    let [low, high] = field.limits.as_ref()?;
    Some([
        low.to_string().parse().ok()?,
        high.to_string().parse().ok()?,
    ])
}

/// What a draft of this field accepts.
fn allowed(field: &ParameterField) -> Option<String> {
    if let Some([a, b]) = &field.choices {
        return Some(format!("{a} or {b}"));
    }
    field.limits.as_ref().map(|[a, b]| format!("{a} to {b}"))
}

fn outcome(attempt: &verlet_inspect::Attempt) -> (&'static str, C) {
    match attempt.outcome {
        Outcome::Pending => ("Writing…", C::Warning),
        Outcome::Verified => ("Verified", C::Success),
        Outcome::Applied if attempt.observed.is_none() => {
            ("Written, but the readback failed", C::Warning)
        }
        Outcome::Applied => ("Written, but the readback differs", C::Warning),
        Outcome::NotSent => ("Not sent", C::Warning),
        Outcome::Conflict => ("Not sent. The value changed on the target.", C::Warning),
        Outcome::Rejected => ("Rejected", C::Danger),
        Outcome::Unknown => ("Outcome unknown", C::Warning),
        Outcome::Unchanged => ("Unchanged", C::TextMuted),
    }
}

impl Tab {
    /// The captured baseline of a field, or else the first value read here.
    fn baseline(&self, r: &Parameter, i: usize) -> Option<String> {
        self.captured(r, i).or_else(|| r.first(i))
    }

    fn captured(&self, r: &Parameter, i: usize) -> Option<String> {
        let entry = self
            .parameters
            .sets
            .baseline
            .as_ref()?
            .find(&r.spec.info.id)?;
        let name = &r.spec.info.fields[i].field;
        let field = entry.fields().iter().find(|f| f.name == *name)?;
        Some(field.value.to_string())
    }

    /// Rows with a value that differs from the captured baseline.
    fn moved(&self) -> usize {
        let moved = |r: &Parameter| {
            (0..r.spec.info.fields.len()).any(|i| {
                r.known()
                    && self
                        .captured(r, i)
                        .is_some_and(|baseline| baseline != r.active(i))
            })
        };
        self.parameters.rows.iter().filter(|r| moved(r)).count()
    }

    pub(super) fn tuning(&self, cx: Ui<'_, '_>) -> Element {
        let state = &self.parameters;
        if state.sets.show {
            return state
                .sets
                .pane(Some(self), cx, state.filter_focus.clone())
                .min_height(SETS);
        }
        let query = state.search.trim().to_lowercase();
        let items = items(
            state
                .rows
                .iter()
                .enumerate()
                .map(|(i, r)| (i, r.spec.info.id.as_str()))
                .filter(|(_, id)| id.to_lowercase().contains(&query)),
        );
        let shown: Vec<_> = items
            .iter()
            .filter_map(|item| match item {
                Item::Row(i, _) => Some(*i),
                Item::Group(_) => None,
            })
            .collect();
        let empty = shown.is_empty();
        let header = line()
            .fill_width()
            .gap(4.)
            .padding(8.)
            .flex_shrink(0.)
            .child(
                grow(text_input(state.search.clone()))
                    .key("tuning-search")
                    .placeholder("Find parameter")
                    .accessibility_label("Find parameter")
                    .focus_handle(state.filter_focus.clone())
                    .on_change(cx.listener(|app, e: &TextChangeEvent, _| {
                        app.active().parameters.search = e.value.clone()
                    })),
            )
            .child(rxui::tooltip(
                cx,
                icon_button(Icon::REFRESH_CW)
                    .size(26., 26.)
                    .key("tuning-read")
                    .accessibility_label("Read values")
                    .disabled(empty || !self.connected || state.reading())
                    .on_click(cx.listener(move |app, _, cx| app.read_parameters(&shown, cx))),
                "Read the listed values from the target",
            ))
            .child(
                quiet("Sets…")
                    .key("parameter-sets")
                    .padding_x(6.)
                    .accessibility_label("Parameter sets")
                    .disabled(state.rows.is_empty())
                    .on_click(cx.listener(|app, _, _| app.active().parameters.sets.show = true)),
            );
        let mut pane = panel().key("tuning").background(C::Surface).child(header);
        if empty {
            pane = pane.child(
                small(if state.rows.is_empty() {
                    "This target declares no parameters."
                } else {
                    "No matches"
                })
                .padding(12.),
            );
        }
        let list = virtual_list(items.len(), ROW, &state.scroll, cx, |i| match &items[i] {
            Item::Group(name) => line()
                .fill_width()
                .height(ROW)
                .padding_x(10.)
                .child(
                    heading(name.clone())
                        .font_size(12.)
                        .color(C::TextMuted)
                        .text_overflow(TextOverflow::Ellipsis),
                )
                .child(spacer().height(1.).background(C::Divider)),
            Item::Row(index, name) => self.tuning_row(cx, *index, name),
        });
        // Keep the list origin fixed when the selection changes.
        pane = pane.child(list);
        if let Some(index) = state.opened() {
            pane = pane
                .min_height(HEIGHT)
                .child(self.parameter_editor(cx, index));
        }
        let drafts = state.drafts().count();
        let footer = || {
            // The buttons move below a label that has no room beside them.
            line()
                .fill_width()
                .min_height(38.)
                .gap(4.)
                .padding_y(5.)
                .layout(|s| s.flex_wrap = rxui::taffy::style::FlexWrap::Wrap)
                .padding_left(TEXT)
                .padding_right(8.)
                .flex_shrink(0.)
                .border_top(1.)
                .border_color(C::Divider)
        };
        if drafts > 1 {
            let legacy = self.work.session.target().connection.device == verlet_core::Device::Probe
                && self.work.session.firmware_identity().is_none();
            let mut review = compact_button(format!("Review {drafts}…"))
                .key("review-drafts")
                .disabled(!self.connected || state.sets.busy() || legacy)
                .on_click(cx.listener(|app, _, cx| app.read_set(Purpose::Drafts, cx)));
            if legacy {
                review = rxui::tooltip(
                    cx,
                    review,
                    "This attachment has no running build ID. Write each parameter by itself.",
                );
            }
            pane = pane.child(
                footer()
                    .child(
                        small(count(drafts as u64, "draft"))
                            .color(C::Warning)
                            .flex_grow(1.),
                    )
                    .child(
                        line()
                            .gap(4.)
                            .layout(|s| s.margin.left = rxui::taffy::prelude::auto())
                            .child(
                                quiet("Discard all")
                                    .key("discard-drafts")
                                    .on_click(cx.listener(|app, _, _| app.discard_drafts())),
                            )
                            .child(review),
                    ),
            );
        } else {
            let moved = self.moved();
            if moved > 0 {
                pane = pane.child(
                    footer()
                        .child(small(format!("{moved} changed from baseline")).flex_grow(1.))
                        .child(
                            quiet("Restore…")
                                .key("restore-baseline")
                                .accessibility_label("Review restoring the baseline")
                                .disabled(!self.connected || state.sets.busy())
                                .on_click(
                                    cx.listener(|app, _, cx| app.read_set(Purpose::Restore, cx)),
                                ),
                        ),
                );
            }
        }
        pane
    }

    /// The last read, or else the latest sample of a running watch.
    fn tuning_value(&self, r: &Parameter) -> Option<String> {
        if r.known() {
            return Some(r.active(0));
        }
        let slot = self
            .work
            .signal_slot(&NodeRef::capability(r.spec.id.clone()))?;
        match self.work.row(slot)?.live.events.last()? {
            WatchEvent::Sample(s) => Some(s.value.to_string()),
            _ => None,
        }
    }

    fn tuning_row(&self, cx: Ui<'_, '_>, index: usize, name: &str) -> Element {
        let r = &self.parameters.rows[index];
        let info = &r.spec.info;
        let record = info.fields.iter().any(|f| f.field.is_some());
        let mut said = info.id.clone();
        let edits = r.edits();
        let edited = edits > 0 || r.kept();
        let mut marker = row().size(5., 5.).radius(2.5).flex_shrink(0.);
        if edited || r.open {
            marker = marker.background(if edited { C::Warning } else { C::Text });
        }
        let mut row = line().fill_width().gap(6.).child(marker).child(
            grow(label(name.to_owned()).font_size(12.5))
                .color(if info.read_only.is_some() {
                    C::TextMuted
                } else {
                    C::Text
                })
                .text_overflow(TextOverflow::Ellipsis),
        );
        let mut unit = None;
        if record || info.fields.is_empty() {
            if edited {
                let edits = if edits == 0 {
                    "Draft kept".to_string()
                } else {
                    count(edits as u64, "edit")
                };
                said.push_str(&format!(", {edits}"));
                row = row.child(mono(edits).color(C::Warning));
            } else {
                row = row.child(small(count(info.fields.len() as u64, "field")));
            }
        } else {
            let value = self.tuning_value(r);
            if let Some(value) = &value {
                said.push_str(&format!(", active {value}"));
            }
            let value = value.as_deref().unwrap_or("—");
            let mut cell = value.to_owned();
            if edits > 0 {
                said.push_str(&format!(", draft {}", r.draft[0]));
                if !r.open {
                    cell = format!("{value} → {}", r.draft[0]);
                }
            } else if let Some(old) = self.captured(r, 0).filter(|old| old != value && r.known()) {
                cell = format!("{old} → {value}");
            }
            let tone = if edited && !r.open {
                C::Warning
            } else {
                C::Text
            };
            // Keep the entire button clickable, including the number.
            let value = mono(cell.clone())
                .color(tone)
                .max_width(88.)
                .text_overflow(TextOverflow::Ellipsis);
            row = row.child(if cell.chars().count() > ACTIVE {
                rxui::tooltip(cx, value, cell)
            } else {
                value
            });
            unit = info.fields[0].unit.clone();
        }
        // A record has no unit. Its name needs the room.
        row = row.children((!record).then(|| {
            small(unit.unwrap_or_default())
                .font_size(11.)
                .width_percent(0.25)
                .max_width(64.)
                .flex_shrink(0.)
                .text_overflow(TextOverflow::Ellipsis)
        }));
        verlet_ui::style::row_button(ROW, row)
            .key(format!("tune-{index}"))
            .fill_width()
            // The border of the button takes the last pixel.
            .padding_left(7.)
            .padding_right(8.)
            .radius(0.)
            .background(if r.open { C::RowSelected } else { C::Surface })
            .accessibility_label(said)
            .accessibility_expanded(r.open)
            .on_click(cx.listener(move |app, _, cx| {
                if app.active().parameters.rows[index].open {
                    app.active().parameters.open(None);
                } else {
                    app.edit_parameter(index, cx);
                }
            }))
    }

    fn parameter_editor(&self, cx: Ui<'_, '_>, index: usize) -> Element {
        let r = &self.parameters.rows[index];
        let info = &r.spec.info;
        let editable = info.read_only.is_none() && !info.fields.is_empty();
        let scalar = matches!(info.fields.as_slice(), [only] if only.field.is_none());
        let blocked = !self.connected || r.busy();
        // Long records scroll independently. Keep the write action and
        // some of the parameter list in reach even in a short dock.
        let editor = column()
            .key("param-card")
            .accessibility_role(rxui::SemanticRole::Group)
            .accessibility_label(format!("Tuning {}", info.id))
            .focus_handle(self.parameters.focus.clone())
            .fill_width()
            .layout(|s| s.max_size.height = rxui::taffy::prelude::percent(0.65))
            .border_top(1.)
            .border_color(C::Border)
            .background(C::Raised)
            .min_height(0.)
            .on_key_down(cx.listener(|app, e: &KeyInput, cx| {
                if matches!(e.event.key, KeyboardKey::Escape) {
                    // Leaves the draft as it is.
                    // A narrow window hides the tree behind this panel.
                    let tab = app.active();
                    let _ = tab
                        .tree_focus
                        .placement(cx)
                        .and_then(|tree| tree.focus(cx))
                        .or_else(|_| tab.parameters.filter_focus.clone().focus(cx));
                    e.prevent_default();
                    e.stop_propagation();
                }
            }));
        let mut card = column()
            .key(format!("param-body-{index}"))
            .fill_width()
            .min_height(0.)
            .padding(12.)
            .gap(8.)
            .scroll_y();
        let mut title = caption(
            heading(breakable(&info.id))
                .key("tuning-title")
                .accessibility_label(info.id.clone())
                .font_size(13.),
        );
        if let [only] = info.fields.as_slice()
            && scalar
        {
            title = title.child(small(only.unit.as_ref().unwrap_or(&only.ty).clone()));
        }
        let close = icon_button(Icon::X)
            .key("param-close")
            .size(24., 24.)
            .flex_shrink(0.)
            .accessibility_label("Close parameter editor")
            .on_click(cx.listener(|app, _, cx| {
                let panel = &mut app.active().parameters;
                panel.open(None);
                let _ = panel.filter_focus.clone().focus(cx);
            }));
        let refresh = icon_button(Icon::REFRESH_CW)
            .size(24., 24.)
            .flex_shrink(0.)
            .accessibility_label("Read again")
            .key("param-refresh")
            .disabled(blocked || info.fields.is_empty())
            .on_click(cx.listener(move |app, _, cx| {
                app.read_parameter(index, cx);
                let _ = app.active().parameters.focus.clone().focus(cx);
            }));
        card = card.child(
            line()
                .fill_width()
                .gap(2.)
                .child(grow(title))
                .child(close.accessibility_description("Keeps any unsent draft.")),
        );
        if let Some(reason) = &info.read_only {
            card = card.child(small(format!("Read only. {reason}")));
        }
        if editable && info.write_binding.as_deref() == Some("debug-ram") {
            card = card.child(small("Direct RAM. Bypasses firmware validation.").color(C::Warning));
        }
        if self.work.frozen {
            card = card.child(small("Charts are frozen. Values here stay live.").color(C::Focus));
        }
        // Focus needs an element before the read delivers the first draft.
        if editable && r.draft.is_empty() {
            card = card.child(
                row()
                    .size(1., 1.)
                    .layout(|style| style.position = rxui::taffy::style::Position::Absolute)
                    .key(format!("param-draft-{index}"))
                    .focus_handle(self.parameters.draft_focus.clone())
                    .focusable(true)
                    .accessibility_label(format!("Reading {}", info.id))
                    .on_focus_change(cx.listener(move |app, e: &rxui::FocusEvent, _| {
                        if !e.focused {
                            app.active().parameters.rows[index].awaiting = None;
                        }
                    })),
            );
        }
        if r.draft.is_empty() && !info.fields.is_empty() {
            card = card.child(small(if r.busy() {
                "Reading…"
            } else if self.connected {
                "No value read yet"
            } else {
                "Reconnect to read this value."
            }));
        } else if !r.draft.is_empty() {
            let current = if r.needs_refresh(&self.work.session) || !self.connected {
                "Last read"
            } else {
                "Active"
            };
            let mut headings = line()
                .fill_width()
                .child(grow(small(current).font_size(11.)));
            if editable {
                headings = headings.child(grow(small("Draft").font_size(11.)));
            }
            card = card.child(headings);
            if scalar {
                card = card.child(self.scalar(cx, index, editable, blocked));
                card = card.children(self.range(cx, r));
            } else {
                for i in 0..r.draft.len() {
                    card = self.field(cx, card, index, i, editable, blocked);
                }
            }
        }
        for i in 0..r.draft.len() {
            card = self.conflict(cx, card, index, i, blocked);
        }
        // The plot link shares the line of a short result.
        let plot = scalar.then(|| self.plot_link(cx, index)).flatten();
        card = card.child(
            line()
                .fill_width()
                .layout(|s| s.flex_wrap = rxui::taffy::style::FlexWrap::Wrap)
                .child(
                    self.result(r, editable)
                        .layout(|s| s.size.width = rxui::taffy::prelude::auto())
                        .flex_grow(1.),
                )
                .children(
                    plot.map(|plot| plot.layout(|s| s.margin.left = rxui::taffy::prelude::auto())),
                ),
        );
        let editor = editor.child(card);
        let mut actions = line()
            .key("param-actions")
            .fill_width()
            .flex_shrink(0.)
            .padding_x(12.)
            .layout(|s| s.padding.bottom = rxui::taffy::prelude::length(10.))
            .gap(4.)
            .child(rxui::tooltip(cx, refresh, "Read this parameter again"));
        if !editable {
            return editor.child(actions);
        }
        let stale = r.needs_refresh(&self.work.session);
        if r.edits() > 0 || r.kept() {
            actions = actions.child(
                quiet("Discard")
                    .padding_x(4.)
                    .key("param-discard")
                    .disabled(r.busy())
                    .on_click(cx.listener(move |app, _, cx| {
                        let panel = &mut app.active().parameters;
                        panel.rows[index].discard();
                        let _ = panel.focus.clone().focus(cx);
                    })),
            );
        } else if r.can_restore() {
            let restore = quiet("Restore")
                .padding_x(4.)
                .key("param-restore")
                .disabled(blocked || stale)
                .on_click(
                    cx.listener(move |app, _, _| app.active().parameters.rows[index].restore()),
                );
            let hint = match r.previous(0).filter(|_| scalar) {
                Some(old) => format!("Put {old} back in the draft without writing it."),
                None => "Put the previous values back in the draft without writing them.".into(),
            };
            actions = actions.child(rxui::tooltip(cx, restore, hint));
        }
        if r.conflict() {
            actions = actions.child(
                grow(compact_button("Use new baseline").padding_x(4.))
                    .key("param-rebase")
                    .disabled(blocked || (0..r.draft.len()).any(|i| r.overlapping(i)))
                    .on_click(
                        cx.listener(move |app, _, _| app.active().parameters.rows[index].rebase()),
                    ),
            );
        } else {
            actions = actions.child(
                grow(compact_button("Write to target").padding_x(4.))
                    .key("param-apply")
                    .variant(ButtonVariant::Primary)
                    .disabled(blocked || stale || !r.can_apply())
                    .on_click(cx.listener(move |app, _, cx| {
                        app.apply_parameter(index, cx);
                        // The request disables this button. Stay in the editor.
                        let _ = app.active().parameters.focus.clone().focus(cx);
                    })),
            );
        }
        editor.child(actions)
    }

    /// The trace that shows this parameter, or the button that adds it.
    fn plot_link(&self, cx: Ui<'_, '_>, index: usize) -> Option<Element> {
        let id = &self.parameters.rows[index].spec.id;
        let at = NodeRef::capability(id.clone());
        let slot = self.work.signal_slot(&at);
        let trace = slot.and_then(|slot| {
            let mut traces = self.work.charts.list().iter().flat_map(|c| &c.traces);
            traces.find(|t| t.signal == SignalId::Raw(slot))
        });
        let node = self.work.signal_at(&at);
        let routes = node.and_then(|n| Some(n.signal?.routes));
        let options = self.parameter_schedule(slot);
        let ready = routes.as_ref().is_some_and(|r| !r.is_empty())
            && options
                .resolve(id, self.work.tree_index().bindings(id))
                .is_ok();
        let kept = slot
            .and_then(|slot| self.work.row(slot))
            .is_some_and(|r| r.running() || !self.connected);
        let choose = self.plot_menu(
            cx,
            Picker::Parameter(index),
            picker::arrow()
                .variant(ButtonVariant::Quiet)
                .accessibility_label(format!("Choose a chart for {id}"))
                .disabled(!kept && (!self.connected || !ready)),
            || self.parameter_source(index).map(|s| vec![s]),
        );
        if let Some(trace) = trace {
            return Some(
                line()
                    .gap(6.)
                    .key("param-plotted")
                    .child(
                        row()
                            .size(14., 3.)
                            .radius(1.5)
                            .background(trace_ink(trace.color, cx)),
                    )
                    .child(small("On a chart"))
                    .child(choose),
            );
        }
        routes?;
        let plot = quiet("Plot")
            .padding_x(6.)
            .leading_icon(style::CHART.clone())
            .key("param-plot")
            .accessibility_label(format!("Plot {id}"))
            .disabled(!self.connected || !ready)
            .on_click(cx.listener(move |app, _, _| app.plot_parameter(index)));
        Some(line().gap(1.).child(plot).child(choose))
    }

    fn scalar(&self, cx: Ui<'_, '_>, index: usize, editable: bool, blocked: bool) -> Element {
        let r = &self.parameters.rows[index];
        let active = |value: &str| {
            mono(value)
                .key(format!("param-active-{index}-0"))
                .font_size(if value.chars().count() > LARGE {
                    12.
                } else {
                    18.
                })
        };
        let mut values = line()
            .key(format!("param-values-{index}-0"))
            .fill_width()
            .child(grow(reading(cx, active, &r.active(0), LARGE + 3)));
        if editable {
            values = values.child(grow(column()).child(self.draft(cx, index, 0, blocked)));
        }
        values
    }

    /// The control that changes one draft field.
    fn draft(&self, cx: Ui<'_, '_>, index: usize, i: usize, blocked: bool) -> Element {
        let r = &self.parameters.rows[index];
        let info = &r.spec.info;
        let f = &info.fields[i];
        let name = f.field.as_deref().unwrap_or("Value");
        let mut detail = f.ty.clone();
        for part in [f.unit.clone(), allowed(f)].into_iter().flatten() {
            detail.push_str(&format!(" · {part}"));
        }
        let input = if let Some(choices) = &f.choices {
            let mut options = line().fill_width().gap(2.);
            for (n, choice) in choices.iter().enumerate() {
                let value = choice.to_string();
                options = options.child(grow(
                    toggle(&value, r.draft[i] == value)
                        .key(format!("param-{index}-{i}-{n}"))
                        .padding_x(2.)
                        .disabled(blocked)
                        .accessibility_label(format!("{} {name} draft {value}", info.id))
                        .accessibility_description(detail.clone())
                        .on_click(cx.listener(move |app, _, _| {
                            let row = &mut app.active().parameters.rows[index];
                            row.draft[i].clone_from(&value);
                            row.error = None;
                        })),
                ));
            }
            options
        } else {
            let mut input = text_input(r.draft[i].clone())
                .key(format!("param-{index}-{i}"))
                .fill_width()
                .disabled(blocked)
                .accessibility_label(format!("{} {name} draft", info.id))
                .accessibility_description(detail)
                .on_change(cx.listener(move |app, e: &TextChangeEvent, _| {
                    let row = &mut app.active().parameters.rows[index];
                    row.draft[i] = e.value.clone();
                    row.error = None;
                }));
            if !blocked && !r.valid(i) {
                input = input.border(1., C::Danger);
            } else if !blocked && r.dirty(i) {
                input = input.border(1., C::Warning);
            }
            let limits = numeric(f);
            let float = f.ty.starts_with('f');
            let number = float || f.ty.starts_with(['u', 'i']);
            column()
                .fill_width()
                .child(input)
                .on_key_down_capture(cx.listener(move |app, e: &KeyInput, _| {
                    let steps = match e.event.key {
                        KeyboardKey::ArrowUp => 1.,
                        KeyboardKey::ArrowDown => -1.,
                        _ => return,
                    };
                    let row = &mut app.active().parameters.rows[index];
                    if blocked || !number || row.busy() {
                        return;
                    }
                    let scale = if e.event.modifiers.shift { 10. } else { 1. };
                    let active = row.active(i);
                    if let Some(text) =
                        range::step(&row.draft[i], &active, limits, !float, steps * scale)
                    {
                        row.draft[i] = text;
                        row.error = None;
                    }
                    e.prevent_default();
                    e.stop_propagation();
                }))
        };
        if i > 0 {
            return input;
        }
        line()
            .fill_width()
            .key(format!("param-draft-{index}"))
            .focus_handle(self.parameters.draft_focus.clone())
            .child(grow(column()).child(input))
    }

    fn range(&self, cx: Ui<'_, '_>, r: &Parameter) -> Option<Element> {
        let f = r.spec.info.fields.first()?;
        let limits = numeric(f)?;
        let [low, high] = f.limits.as_ref()?;
        let active = r.active(0);
        let baseline = self.baseline(r, 0);
        let draft = (r.dirty(0) && r.valid(0)).then(|| r.draft[0].as_str());
        let bar = Range::new(
            limits,
            baseline.as_deref().unwrap_or_default(),
            &active,
            draft,
            &cx.theme(),
        );
        let mut said = format!("Range {low} to {high}, active {active}");
        let mut tip = String::new();
        if let Some(baseline) = &baseline {
            let name = if self.captured(r, 0).is_some() {
                "Baseline"
            } else {
                "First read"
            };
            tip = format!("{name} {baseline}");
            said.push_str(&format!(", {} {baseline}", name.to_lowercase()));
        }
        if let Some(draft) = draft {
            said.push_str(&format!(", draft {draft}"));
        }
        let bar = grow(rxui::custom(bar))
            .height(12.)
            .key("param-range")
            .accessibility_role(rxui::SemanticRole::Image)
            .accessibility_label(said);
        let end = |text: String| {
            // A limit of an unbounded type has dozens of digits.
            let text = match text.parse::<f64>() {
                Ok(v) if text.len() > 8 => format!("{v:.3e}"),
                _ => text,
            };
            mono(text)
                .font_size(11.)
                .color(C::TextMuted)
                .flex_shrink(0.)
        };
        Some(
            line()
                .fill_width()
                .child(end(low.to_string()))
                .child(if tip.is_empty() {
                    bar
                } else {
                    rxui::tooltip(cx, bar, tip).into_element()
                })
                .child(end(high.to_string())),
        )
    }

    /// One field of a record: the name over the active value and the draft.
    fn field(
        &self,
        cx: Ui<'_, '_>,
        card: Element,
        index: usize,
        i: usize,
        editable: bool,
        blocked: bool,
    ) -> Element {
        let r = &self.parameters.rows[index];
        let f = &r.spec.info.fields[i];
        let name = f.field.as_deref().unwrap_or("Value");
        let title = mono(breakable(name))
            .key(format!("param-name-{index}-{i}"))
            .accessibility_label(name)
            .color(if r.changed(i) || r.dirty(i) {
                C::Warning
            } else {
                C::Text
            });
        let mut detail = f.unit.clone().unwrap_or_else(|| f.ty.clone());
        if let Some(allowed) = allowed(f) {
            detail.push_str(&format!(" · {allowed}"));
        }
        let active = |value: &str| grow(mono(value)).key(format!("param-active-{index}-{i}"));
        let mut values = line()
            .key(format!("param-values-{index}-{i}"))
            .fill_width()
            .child(reading(cx, active, &r.active(i), ACTIVE));
        if editable {
            values = values.child(grow(column()).child(self.draft(cx, index, i, blocked)));
        }
        card.child(
            column()
                .fill_width()
                .flex_shrink(0.)
                .gap(3.)
                .child(caption(title).child(small(detail).font_size(11.)))
                .child(values),
        )
    }

    /// Another writer moved the active value below a draft.
    fn conflict(
        &self,
        cx: Ui<'_, '_>,
        mut card: Element,
        index: usize,
        i: usize,
        blocked: bool,
    ) -> Element {
        let r = &self.parameters.rows[index];
        let name = r.spec.info.fields[i]
            .field
            .as_deref()
            .unwrap_or("The value");
        if r.changed(i) {
            card = card.child(small(format!("{name} changed on the target.")).color(C::Warning));
        }
        if r.overlapping(i) {
            let mut choices = line().gap(2.);
            for (keep, title) in [(true, "Keep draft"), (false, "Use active")] {
                choices = choices.child(
                    quiet(title)
                        .padding_x(6.)
                        .disabled(blocked)
                        .key(format!("param-resolve-{i}-{keep}"))
                        .on_click(cx.listener(move |app, _, _| {
                            app.active().parameters.rows[index].resolve(i, keep)
                        })),
                );
            }
            card = card.child(choices);
        }
        card
    }

    /// One line: what stands between the draft and the target, or the last
    /// write.
    fn result(&self, r: &Parameter, editable: bool) -> Element {
        let mut lines = column()
            .key("param-result")
            .fill_width()
            .flex_shrink(0.)
            .gap(3.)
            .accessibility_live(rxui::LivePoliteness::Polite);
        let last = r.last();
        if let Some(error) = &r.error {
            return lines.child(small(error.clone()).color(C::Danger).selectable(true));
        }
        if let Some(a) = last.filter(|a| a.outcome == Outcome::Pending) {
            return lines.child(small(format!("Writing {}", a.proposed)).color(C::Warning));
        }
        let invalid = (0..r.draft.len()).find(|&i| editable && !r.valid(i));
        if let Some(i) = invalid {
            let f = &r.spec.info.fields[i];
            let expected = allowed(f).unwrap_or_else(|| format!("a {} value", f.ty));
            return lines.child(small(format!("Enter {expected}")).color(C::Danger));
        }
        if r.edits() > 0 || r.kept() {
            let text = if !self.connected {
                "Draft kept. Not written."
            } else if r.kept() {
                "Draft kept from before the reconnect. Read again to continue."
            } else {
                "Draft not written"
            };
            lines = lines.child(small(text).color(C::Warning));
        }
        if let Some(a) = last.filter(|a| r.edits() == 0 || a.outcome != Outcome::Verified) {
            let (text, color) = outcome(a);
            let text = match r.previous(0) {
                Some(old) if a.outcome == Outcome::Verified && r.draft.len() == 1 => {
                    format!("Verified {old} → {}", r.active(0))
                }
                _ => text.to_owned(),
            };
            lines = lines.child(small(text).color(color));
            if matches!(a.outcome, Outcome::Applied | Outcome::Unknown) {
                lines = lines.child(small(format!("Requested {}", a.proposed)));
            }
            if let Some(reason) = &a.message {
                lines = lines.child(small(reason.clone()).selectable(true));
            }
        }
        if editable && self.connected && r.known() && r.needs_refresh(&self.work.session) {
            lines = lines.child(small("Read again before the next write."));
        }
        lines
    }
}

#[test]
fn rows_group_by_the_segments_before_their_name() {
    let ids = [
        "tuning.drive.kp",
        "tuning.drive.fl.sign",
        "tuning.lift.limit",
        "motor.kp",
        "gain",
    ];
    let text: Vec<_> = items(ids.into_iter().enumerate())
        .iter()
        .map(|item| match item {
            Item::Group(name) => format!("[{name}]"),
            Item::Row(i, name) => format!("{i} {name}"),
        })
        .collect();
    assert_eq!(
        text,
        [
            "[tuning.drive]",
            "0 kp",
            "1 fl.sign",
            "[tuning.lift]",
            "2 limit",
            "[motor]",
            "3 kp",
            "4 gain"
        ]
    );
}
