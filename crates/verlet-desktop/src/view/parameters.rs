//! The Tuning panel. One parameter opens at a time and stays in view while
//! the Browser shows something else. Typing changes a local draft. Only Write
//! to target sends a value.
mod range;
mod sets;
use super::*;
use crate::charts::SignalId;
use crate::parameters::{Row as Parameter, sets::Purpose};
use rxui::{Color, Ellipsis, Icon, Key, ListValue, Role, theme as C};
use verlet_core::tree::NodeRef;
use verlet_inspect::{Outcome, ParameterField};
use verlet_ui::style::PrimaryUnless as _;
use verlet_ui::style::{compact_button, count};
use verlet_ui::style::{heading, line, mono, panel, quiet, row_button, small, toggle};

const NO_BUILD: &str = "This attachment has no running build ID. Write each parameter by itself.";

const RESTORE: &str = "Put the previous values back in the draft without writing them.";

const DIRECT: &str = "Direct RAM. Bypasses firmware validation.";

const FROZEN: &str = "Charts are frozen. Values here stay live.";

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

// ListValue::replace wakes its followers even when every row is equal.
fn sync_rows<T: PartialEq + 'static, K: Eq + std::hash::Hash>(
    rows: &ListValue<T>,
    next: Vec<T>,
    key: impl Fn(&T) -> K,
) {
    if !rows.with(|old| old.iter().map(|r| &**r).eq(&next)) {
        rows.replace(next, key);
    }
}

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

fn outcome(attempt: &verlet_inspect::Attempt) -> (&'static str, Color) {
    match attempt.outcome {
        Outcome::Pending => ("Writing…", C::WARNING),
        Outcome::Verified => ("Verified", C::SUCCESS),
        Outcome::Applied if attempt.observed.is_none() => {
            ("Written, but the readback failed", C::WARNING)
        }
        Outcome::Applied => ("Written, but the readback differs", C::WARNING),
        Outcome::NotSent => ("Not sent", C::WARNING),
        Outcome::Conflict => ("Not sent. The value changed on the target.", C::WARNING),
        Outcome::Rejected => ("Rejected", C::DANGER),
        Outcome::Unknown => ("Outcome unknown", C::WARNING),
        Outcome::Unchanged => ("Unchanged", C::TEXT_MUTED),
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

    fn tuning(&self, ui: &mut Ui<'_, Desk>, height: f32) {
        let state = &self.parameters;
        state.revision.get();
        if state.sets.show {
            state.sets.revision.get();
            ui.column()
                .height(height.max(SETS))
                .fill_width()
                .show(|ui| {
                    if !state.sets.modal() {
                        state
                            .sets
                            .page(ui, Some(self), &state.filter_focus, "Parameter sets");
                    }
                });
            return;
        }
        let id = self.work.charts.document.view_id;
        let query = state.search.trim().to_lowercase();
        let entries = items(
            state
                .rows
                .iter()
                .enumerate()
                .map(|(i, r)| (i, r.spec.info.id.as_str()))
                .filter(|(_, id)| id.to_lowercase().contains(&query)),
        );
        let shown: Vec<_> = entries
            .iter()
            .filter_map(|e| match e {
                Item::Row(i, _) => Some(*i),
                Item::Group(_) => None,
            })
            .collect();
        let empty = shown.is_empty();
        let opened = state.opened();
        let height = if opened.is_some() {
            height.max(HEIGHT)
        } else {
            height
        };
        panel(ui)
            .key("tuning")
            .height(height)
            .background(C::SURFACE)
            .show(|ui| {
                line(ui).fill_width().gap(4.).padding(8.).show(|ui| {
                    let search =
                        ui.keep(("tuning-search", id), || Value::new(state.search.clone()));
                    search.set(state.search.clone());
                    ui.text_input(&search)
                        .fill_width()
                        .key("tuning-search")
                        .placeholder("Find parameter")
                        .accessibility_label("Find parameter")
                        .reference(&state.filter_focus)
                        .on_propose(move |app, text, _| {
                            search.set(text.clone());
                            app.active().parameters.search = text;
                            app.active().parameters.changed();
                        });
                    ui.icon_button(Icon::REFRESH_CW, "Read values")
                        .width(26.)
                        .height(26.)
                        .key("tuning-read")
                        .disabled(empty || !self.connected || state.reading())
                        .tooltip("Read the listed values from the target")
                        .on_click(move |app, cx| {
                            app.read_parameters(&shown, cx);
                            cx.notify();
                        });
                    quiet(ui, "Sets…")
                        .key("parameter-sets")
                        .padding_x(6.)
                        .accessibility_label("Parameter sets")
                        .disabled(state.rows.is_empty())
                        .on_click(|app, _| {
                            app.active().parameters.sets.show = true;
                            app.active().parameters.changed();
                        });
                });
                if empty {
                    small(
                        ui,
                        if state.rows.is_empty() {
                            "This target declares no parameters."
                        } else {
                            "No matches"
                        },
                    )
                    .wrap()
                    .padding(12.);
                }
                let rows = ui.keep(("tuning-list", id), ListValue::new);
                sync_rows(
                    &rows,
                    entries
                        .into_iter()
                        .map(|e| match e {
                            Item::Group(name) => (None, name),
                            Item::Row(i, name) => (Some(i), name.to_owned()),
                        })
                        .collect(),
                    |(i, name)| (*i, name.clone()),
                );
                let scroll = self.panel_scroll(ui, "tuning-scroll", &state.scroll, |t, h| {
                    t.parameters.scroll = h
                });
                ui.list(&rows, ROW, |row| {
                    row.part(move |d, item, ui| {
                        let Some(tab) = d
                            .tabs
                            .get(d.current)
                            .filter(|t| t.work.charts.document.view_id == id)
                        else {
                            return;
                        };
                        if let Some(index) = item.0 {
                            tab.parameters.revision.get();
                            if !tab.parameters.rows[index].known() {
                                d.readings.get();
                            }
                            tab.tuning_row(ui, index, &item.1);
                        } else {
                            line(ui).fill_width().height(ROW).padding_x(10.).show(|ui| {
                                heading(ui, item.1.clone())
                                    .font_size(12.)
                                    .color(C::TEXT_MUTED)
                                    .ellipsis(Ellipsis::End);
                                ui.spacer().height(1.).background(C::DIVIDER);
                            });
                        }
                    });
                })
                .scroll_handle(&scroll)
                .fill();
                ui.part(move |d, ui| {
                    if let Some(tab) = d
                        .tabs
                        .get(d.current)
                        .filter(|t| t.work.charts.document.view_id == id)
                    {
                        tab.tuning_footer(ui, height);
                    }
                })
                .fill_width();
            });
    }

    fn tuning_footer(&self, ui: &mut Ui<'_, Desk>, height: f32) {
        let state = &self.parameters;
        let drafts = state.drafts().count();
        if let Some(index) = state.opened() {
            self.parameter_editor(ui, index, height * 0.65);
        }

        let moved = self.moved();
        if drafts > 1 || moved > 0 {
            ui.divider();
            ui.wrap()
                .fill_width()
                .min_height(38.)
                .justify(rxui::Justify::SpaceBetween)
                .gap(4.)
                .padding_y(5.)
                .padding_left(TEXT)
                .padding_right(8.)
                .show(|ui| {
                    if drafts > 1 {
                        let legacy = self.work.session.target().connection.device
                            == verlet_core::Device::Probe
                            && self.work.session.firmware_identity().is_none();
                        small(ui, count(drafts as u64, "draft")).color(C::WARNING);
                        line(ui).gap(4.).show(|ui| {
                            quiet(ui, "Discard all")
                                .padding_x(5.)
                                .key("discard-drafts")
                                .on_click(|app, _| {
                                    app.discard_drafts();
                                });
                            let review = compact_button(ui, format!("Review {drafts}…"))
                                .padding_x(8.)
                                .key("review-drafts")
                                .disabled(!self.connected || state.sets.busy() || legacy)
                                .on_click(|app, cx| {
                                    app.read_set(Purpose::Drafts, cx);
                                    cx.notify();
                                });
                            if legacy {
                                review.tooltip(NO_BUILD);
                            }
                        });
                    } else {
                        small(ui, format!("{moved} changed from baseline"));
                        quiet(ui, "Restore…")
                            .key("restore-baseline")
                            .accessibility_label("Review restoring the baseline")
                            .disabled(!self.connected || state.sets.busy())
                            .on_click(|app, cx| {
                                app.read_set(Purpose::Restore, cx);
                                cx.notify();
                            });
                    }
                });
        }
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

    fn tuning_row(&self, ui: &mut Ui<'_, Desk>, index: usize, name: &str) {
        let r = &self.parameters.rows[index];
        let info = &r.spec.info;
        let record = info.fields.iter().any(|f| f.field.is_some());
        let mut said = info.id.clone();
        let edits = r.edits();
        let edited = edits > 0 || r.kept();
        let mut unit = None;
        let (cell, tone) = if record || info.fields.is_empty() {
            if edited {
                let edits = if edits == 0 {
                    "Draft kept".to_string()
                } else {
                    count(edits as u64, "edit")
                };
                said.push_str(&format!(", {edits}"));
                (edits, C::WARNING)
            } else {
                (count(info.fields.len() as u64, "field"), C::TEXT_MUTED)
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
                C::WARNING
            } else {
                C::TEXT
            };
            unit = info.fields[0].unit.clone();
            (cell, tone)
        };
        row_button(ui, ROW)
            .key(format!("tune-{index}"))
            .fill_width()
            .padding_left(7.)
            .padding_right(8.)
            .radius(0.)
            .background(if r.open { C::ROW_SELECTED } else { C::SURFACE })
            .accessibility_label(said)
            .accessibility_expanded(r.open)
            .on_click(move |app, cx| {
                if app.active().parameters.rows[index].open {
                    app.active().parameters.open(None);
                } else {
                    app.edit_parameter(index, cx);
                }
                cx.notify();
            })
            .show(|ui| {
                line(ui).fill_width().gap(6.).show(|ui| {
                    ui.block()
                        .width(5.)
                        .height(5.)
                        .radius(2.5)
                        .background(if edited {
                            C::WARNING
                        } else if r.open {
                            C::TEXT
                        } else {
                            Color::NONE
                        });
                    ui.label(name.to_owned())
                        .font_size(12.5)
                        .fill_width()
                        .color(if info.read_only.is_some() {
                            C::TEXT_MUTED
                        } else {
                            C::TEXT
                        })
                        .ellipsis(Ellipsis::End);
                    if tone == C::TEXT_MUTED {
                        small(ui, cell);
                    } else {
                        let value = mono(ui, cell.clone())
                            .color(tone)
                            .max_width(88.)
                            .ellipsis(Ellipsis::End);
                        if cell.chars().count() > ACTIVE {
                            value.tooltip(cell);
                        }
                    }
                    if !record {
                        small(ui, unit.unwrap_or_default())
                            .font_size(11.)
                            .width_fraction(0.25)
                            .max_width(64.)
                            .ellipsis(Ellipsis::End);
                    }
                });
            });
    }
    fn parameter_editor(&self, ui: &mut Ui<'_, Desk>, index: usize, height: f32) {
        let r = &self.parameters.rows[index];
        let info = &r.spec.info;
        let editable = info.read_only.is_none() && !info.fields.is_empty();
        let scalar = matches!(info.fields.as_slice(),[only] if only.field.is_none());
        let blocked = !self.connected || r.busy();
        let place = self.parameters.draft_focus.clone();
        let view = self.work.charts.document.view_id;
        let card = ui
            .column()
            .key("param-card")
            .accessibility_role(Role::Group)
            .accessibility_label(format!("Tuning {}", info.id));
        // The fields take the focus once they exist, so the next Tab reaches a draft.
        let card = if r.draft.is_empty() {
            card.reference(&self.parameters.focus).focusable(true)
        } else {
            card
        };
        card.fill_width()
            .max_height(height)
            .background(C::RAISED)
            .on_focus(move |app, focused, _| {
                if !focused
                    && let Some(tab) = app
                        .tabs
                        .iter_mut()
                        .find(|t| t.work.charts.document.view_id == view)
                    && tab.parameters.draft_focus == place
                    && let Some(row) = tab.parameters.rows.get_mut(index)
                {
                    row.awaiting = None;
                }
            })
            .on_key_capture(|app, e, _| {
                // Tab can move to a child of this group without blurring the group.
                if e.key == Key::Tab {
                    let panel = &mut app.active().parameters;
                    if let Some(i) = panel.opened() {
                        panel.rows[i].awaiting = None;
                    }
                }
            })
            .on_key(|app, e, cx| {
                if e.key == Key::Escape {
                    let tab = app.active();
                    tab.parameters
                        .rows
                        .iter_mut()
                        .for_each(|r| r.awaiting = None);
                    if tab.work.charts.document.dock.visible(Panel::Browser) {
                        cx.focus(&tab.tree_focus);
                    } else {
                        cx.focus(&tab.parameters.filter_focus);
                    }
                    cx.prevent_default();
                    cx.stop_propagation();
                }
            })
            .show(|ui| {
                ui.divider();
                ui.scroll()
                    .key(format!("param-body-{index}"))
                    .fill_width()
                    .max_height(height - 40.)
                    .padding(12.)
                    .gap(8.)
                    .show(|ui| {
                        line(ui).fill_width().gap(2.).show(|ui| {
                            ui.wrap().gap(6.).fill_width().show(|ui| {
                                heading(ui, breakable(&info.id))
                                    .key("tuning-title")
                                    .accessibility_label(info.id.clone())
                                    .font_size(13.)
                                    .shrink_width();
                                if let [only] = info.fields.as_slice()
                                    && scalar
                                {
                                    small(ui, only.unit.as_ref().unwrap_or(&only.ty).clone());
                                }
                            });
                            ui.icon_button(Icon::X, "Close parameter editor")
                                .key("param-close")
                                .width(24.)
                                .height(24.)
                                .accessibility_description("Keeps any unsent draft.")
                                .on_click(|app, cx| {
                                    let panel = &mut app.active().parameters;
                                    panel.open(None);
                                    cx.focus(&panel.filter_focus);
                                    panel.changed();
                                });
                        });
                        if let Some(reason) = &info.read_only {
                            small(ui, format!("Read only. {reason}")).wrap();
                        }
                        if editable && info.write_binding.as_deref() == Some("debug-ram") {
                            small(ui, DIRECT).color(C::WARNING);
                        }
                        if self.work.frozen {
                            small(ui, FROZEN).color(C::FOCUS);
                        }
                        if r.draft.is_empty() && !info.fields.is_empty() {
                            small(
                                ui,
                                if r.busy() {
                                    "Reading…"
                                } else if self.connected {
                                    "No value read yet"
                                } else {
                                    "Reconnect to read this value."
                                },
                            )
                            .wrap()
                            .key(format!("param-draft-{index}"))
                            .accessibility_label(format!("Reading {}", info.id));
                        } else if !r.draft.is_empty() {
                            ui.column()
                                .key("param-fields")
                                .accessibility_role(Role::Group)
                                .accessibility_label("Values")
                                .reference(&self.parameters.focus)
                                .focusable(true)
                                .tab_stop(false)
                                .fill_width()
                                .gap(8.)
                                .show(|ui| {
                                    self.parameter_fields(ui, index, scalar, editable, blocked);
                                });
                        }
                        for (i, field) in info.fields.iter().take(r.draft.len()).enumerate() {
                            let name = field.field.as_deref().unwrap_or("The value");
                            if r.changed(i) {
                                small(ui, format!("{name} changed on the target."))
                                    .wrap()
                                    .color(C::WARNING);
                            }
                            if r.overlapping(i) {
                                line(ui).gap(2.).show(|ui| {
                                    for (keep, title) in
                                        [(true, "Keep draft"), (false, "Use active")]
                                    {
                                        quiet(ui, title)
                                            .padding_x(6.)
                                            .disabled(blocked)
                                            .key(format!("param-resolve-{i}-{keep}"))
                                            .on_click(move |app, _| {
                                                app.active().parameters.rows[index]
                                                    .resolve(i, keep);
                                                app.active().parameters.rows[index].draft_changed();
                                            });
                                    }
                                });
                            }
                        }
                        line(ui).fill_width().gap(4.).show(|ui| {
                            ui.column()
                                .key("param-result")
                                .gap(3.)
                                .accessibility_live(rxui::Live::Polite)
                                .fill_width()
                                .show(|ui| self.result(ui, r, editable));
                            if scalar {
                                ui.part(move |d, ui| {
                                    if let Some(tab) = d.tabs.get(d.current)
                                        && tab.work.charts.document.view_id == view
                                        && tab.parameters.opened() == Some(index)
                                    {
                                        tab.plot_link(ui, index);
                                    }
                                });
                            }
                        });
                    });
                line(ui)
                    .key("param-actions")
                    .fill_width()
                    .padding_x(12.)
                    .padding_bottom(8.)
                    .gap(4.)
                    .show(|ui| {
                        ui.icon_button(Icon::REFRESH_CW, "Read again")
                            .width(24.)
                            .height(24.)
                            .key("param-refresh")
                            .disabled(blocked || info.fields.is_empty())
                            .tooltip("Read this parameter again")
                            .on_click(move |app, cx| {
                                app.read_parameter(index, cx);
                                cx.focus(&app.active().parameters.focus);
                                cx.notify();
                            });
                        if !editable {
                            return;
                        }
                        let stale = r.needs_refresh(&self.work.session);
                        if r.edits() > 0 || r.kept() {
                            quiet(ui, "Discard")
                                .padding_x(4.)
                                .key("param-discard")
                                .disabled(r.busy())
                                .on_click(move |app, cx| {
                                    let panel = &mut app.active().parameters;
                                    panel.rows[index].discard();
                                    cx.focus(&panel.focus);
                                    app.active().parameters.rows[index].draft_changed();
                                });
                        } else if r.can_restore() {
                            let hint = match r.previous(0).filter(|_| scalar) {
                                Some(old) => {
                                    format!("Put {old} back in the draft without writing it.")
                                }
                                None => RESTORE.into(),
                            };
                            quiet(ui, "Restore")
                                .padding_x(4.)
                                .key("param-restore")
                                .disabled(blocked || stale)
                                .tooltip(hint)
                                .on_click(move |app, _| {
                                    app.active().parameters.rows[index].restore();
                                    app.active().parameters.rows[index].draft_changed();
                                });
                        }
                        if r.conflict() {
                            compact_button(ui, "Use new baseline")
                                .fill_width()
                                .padding_x(4.)
                                .key("param-rebase")
                                .disabled(blocked || (0..r.draft.len()).any(|i| r.overlapping(i)))
                                .on_click(move |app, _| {
                                    app.active().parameters.rows[index].rebase();
                                    app.active().parameters.rows[index].draft_changed();
                                });
                        } else {
                            compact_button(ui, "Write to target")
                                .fill_width()
                                .padding_x(4.)
                                .key("param-apply")
                                .primary_unless(blocked || stale || !r.can_apply())
                                .on_click(move |app, cx| {
                                    if app.selected_view_id() == Some(view)
                                        && app.active().parameters.opened() == Some(index)
                                    {
                                        app.apply_parameter(index, cx);
                                        cx.focus(&app.active().parameters.focus);
                                        cx.notify();
                                    }
                                });
                        }
                    });
            });
    }
    fn parameter_fields(
        &self,
        ui: &mut Ui<'_, Desk>,
        index: usize,
        scalar: bool,
        editable: bool,
        blocked: bool,
    ) {
        let r = &self.parameters.rows[index];
        let info = &r.spec.info;
        line(ui).fill_width().show(|ui| {
            small(
                ui,
                if r.needs_refresh(&self.work.session) || !self.connected {
                    "Last read"
                } else {
                    "Active"
                },
            )
            .font_size(11.)
            .fill_width();
            if editable {
                small(ui, "Draft").font_size(11.).fill_width();
            }
        });
        for (i, f) in info.fields.iter().take(r.draft.len()).enumerate() {
            ui.column().fill_width().gap(3.).show(|ui| {
                if !scalar {
                    let name = f.field.as_deref().unwrap_or("Value");
                    let mut detail = f.unit.clone().unwrap_or_else(|| f.ty.clone());
                    if let Some(allowed) = allowed(f) {
                        detail.push_str(&format!(" · {allowed}"));
                    }
                    ui.wrap().gap(6.).fill_width().show(|ui| {
                        mono(ui, breakable(name))
                            .key(format!("param-name-{index}-{i}"))
                            .accessibility_label(name.to_owned())
                            .color(if r.changed(i) || r.dirty(i) {
                                C::WARNING
                            } else {
                                C::TEXT
                            })
                            .shrink_width();
                        small(ui, detail).wrap().font_size(11.);
                    });
                }
                line(ui)
                    .key(format!("param-values-{index}-{i}"))
                    .fill_width()
                    .show(|ui| {
                        let value = r.active(i);
                        let n = value.chars().count();
                        let cell = mono(ui, value.clone())
                            .key(format!("param-active-{index}-{i}"))
                            .fill_width()
                            .font_size(if scalar && n <= LARGE { 18. } else { 12. });
                        if n > ACTIVE {
                            cell.ellipsis(Ellipsis::End).tooltip(value);
                        } else {
                            cell.selectable();
                        }
                        if editable {
                            self.draft(ui, index, i, blocked);
                        }
                    });
            });
        }
        if scalar {
            self.range(ui, r);
        }
    }
    fn plot_link(&self, ui: &mut Ui<'_, Desk>, index: usize) {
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
        if trace.is_none() && routes.is_none() {
            return;
        }
        let theme = ui.theme();
        line(ui)
            .gap(if trace.is_some() { 6. } else { 1. })
            .show(|ui| {
                if let Some(trace) = trace {
                    line(ui).gap(6.).key("param-plotted").show(|ui| {
                        ui.block()
                            .width(14.)
                            .height(3.)
                            .radius(1.5)
                            .background(trace.color.ink(&theme));
                        small(ui, "On a chart");
                    });
                } else {
                    quiet(ui, "Plot")
                        .padding_x(6.)
                        .leading_icon(*style::CHART)
                        .key("param-plot")
                        .accessibility_label(format!("Plot {id}"))
                        .disabled(!self.connected || !ready)
                        .on_click(move |app, cx| {
                            app.plot_parameter(index);
                            cx.notify();
                        });
                }
                self.parameter_picker(ui, index, !kept && (!self.connected || !ready));
            });
    }
    fn draft(&self, ui: &mut Ui<'_, Desk>, index: usize, i: usize, blocked: bool) {
        let r = &self.parameters.rows[index];
        let info = &r.spec.info;
        let f = &info.fields[i];
        let name = f.field.as_deref().unwrap_or("Value");
        let mut detail = f.ty.clone();
        for part in [f.unit.clone(), allowed(f)].into_iter().flatten() {
            detail.push_str(&format!(" · {part}"));
        }
        let view = self.work.charts.document.view_id;
        ui.column()
            .fill_width()
            .key(if i == 0 {
                format!("param-draft-{index}")
            } else {
                format!("param-draft-{index}-{i}")
            })
            .show(|ui| {
                if let Some(choices) = &f.choices {
                    line(ui).fill_width().gap(2.).show(|ui| {
                        for (n, choice) in choices.iter().enumerate() {
                            let value = choice.to_string();
                            let button = toggle(ui, value.clone(), r.draft[i] == value)
                                .fill_width()
                                .key(format!("param-{index}-{i}-{n}"))
                                .padding_x(2.)
                                .disabled(blocked)
                                .accessibility_label(format!("{} {name} draft {value}", info.id))
                                .accessibility_description(detail.clone())
                                .on_click(move |app, _| {
                                    let row = &mut app.active().parameters.rows[index];
                                    row.draft[i].clone_from(&value);
                                    row.error = None;
                                    app.active().parameters.rows[index].draft_changed();
                                });
                            if i == 0 && n == 0 {
                                button.reference(&self.parameters.draft_focus);
                            }
                        }
                    });
                    return;
                }
                let limits = numeric(f);
                let float = f.ty.starts_with('f');
                let number = float || f.ty.starts_with(['u', 'i']);
                let text = ui.keep(("draft", view, index, i), || Value::new(r.draft[i].clone()));
                text.set(r.draft[i].clone());
                let input = ui
                    .text_input(&text)
                    .key(format!("param-{index}-{i}"))
                    .fill_width()
                    .disabled(blocked)
                    .accessibility_label(format!("{} {name} draft", info.id))
                    .accessibility_description(detail)
                    .on_propose(move |app, value, _| {
                        if app.selected_view_id() != Some(view) {
                            return;
                        }
                        let row = &mut app.active().parameters.rows[index];
                        if row.busy() || !row.open {
                            return;
                        }
                        text.set(value.clone());
                        row.draft[i] = value;
                        row.error = None;
                        app.active().parameters.rows[index].draft_changed();
                    })
                    .on_key_capture(move |app, e, cx| {
                        let steps = match e.key {
                            Key::Up => 1.,
                            Key::Down => -1.,
                            _ => return,
                        };
                        let row = &mut app.active().parameters.rows[index];
                        if blocked || !number || row.busy() {
                            return;
                        }
                        let scale = if e.modifiers.shift { 10. } else { 1. };
                        let active = row.active(i);
                        if let Some(text) =
                            range::step(&row.draft[i], &active, limits, !float, steps * scale)
                        {
                            row.draft[i] = text;
                            row.error = None;
                            app.active().parameters.rows[index].draft_changed();
                        }
                        cx.prevent_default();
                        cx.stop_propagation();
                    });
                let input = if i == 0 {
                    input.reference(&self.parameters.draft_focus)
                } else {
                    input
                };
                if !blocked && !r.valid(i) {
                    input.border(1.).border_color(C::DANGER);
                } else if !blocked && r.dirty(i) {
                    input.border(1.).border_color(C::WARNING);
                }
            });
    }
    fn range(&self, ui: &mut Ui<'_, Desk>, r: &Parameter) {
        let Some(f) = r.spec.info.fields.first() else {
            return;
        };
        let Some(limits) = numeric(f) else { return };
        let Some([low, high]) = f.limits.as_ref() else {
            return;
        };
        let active = r.active(0);
        let baseline = self.baseline(r, 0);
        let draft = (r.dirty(0) && r.valid(0)).then(|| r.draft[0].as_str());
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
        let end = |ui: &mut Ui<'_, Desk>, text: String| {
            let text = match text.parse::<f64>() {
                Ok(v) if text.len() > 8 => format!("{v:.3e}"),
                _ => text,
            };
            mono(ui, text).font_size(11.).color(C::TEXT_MUTED);
        };
        line(ui).fill_width().show(|ui| {
            end(ui, low.to_string());
            range::bar(ui, limits, baseline.as_deref(), &active, draft, said, tip);
            end(ui, high.to_string());
        });
    }
    fn result(&self, ui: &mut Ui<'_, Desk>, r: &Parameter, editable: bool) {
        let last = r.last();
        if let Some(error) = &r.error {
            small(ui, error.clone())
                .wrap()
                .color(C::DANGER)
                .selectable();
            return;
        }
        if let Some(a) = last.filter(|a| a.outcome == Outcome::Pending) {
            small(ui, format!("Writing {}", a.proposed)).color(C::WARNING);
            return;
        }
        let invalid = (0..r.draft.len()).find(|&i| editable && !r.valid(i));
        if let Some(i) = invalid {
            let f = &r.spec.info.fields[i];
            let expected = allowed(f).unwrap_or_else(|| format!("a {} value", f.ty));
            small(ui, format!("Enter {expected}")).color(C::DANGER);
            return;
        }
        if r.edits() > 0 || r.kept() {
            let text = if !self.connected {
                "Draft kept. Not written."
            } else if r.kept() {
                "Draft kept from before the reconnect. Read again to continue."
            } else {
                "Draft not written"
            };
            small(ui, text).wrap().color(C::WARNING);
        }
        if let Some(a) = last.filter(|a| r.edits() == 0 || a.outcome != Outcome::Verified) {
            let (text, color) = outcome(a);
            let text = match r.previous(0) {
                Some(old) if a.outcome == Outcome::Verified && r.draft.len() == 1 => {
                    format!("Verified {old} → {}", r.active(0))
                }
                _ => text.to_owned(),
            };
            small(ui, text).wrap().color(color);
            if matches!(a.outcome, Outcome::Applied | Outcome::Unknown) {
                small(ui, format!("Requested {}", a.proposed));
            }
            if let Some(reason) = &a.message {
                small(ui, reason.clone()).wrap().selectable();
            }
        }
        if editable && self.connected && r.known() && r.needs_refresh(&self.work.session) {
            small(ui, "Read again before the next write.").wrap();
        }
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

fn breakable(name: &str) -> String {
    name.replace('.', ".\u{200b}").replace('_', "_\u{200b}")
}

impl Desk {
    pub(crate) fn page_parameters(&self, ui: &mut Ui<'_, Self>) {
        ui.sized(|d, [_, height], ui| {
            if let Some(tab) = d.tabs.get(d.current)
                && d.board_is_live()
            {
                ui.scroll().fill().show(|ui| tab.tuning(ui, height));
            }
        })
        .fill();
    }
    pub(crate) fn experiment_dialog(&self, ui: &mut Ui<'_, Self>) {
        let [w, h] = ui.window_size();
        ui.scroll()
            .key("experiment")
            .accessibility_label("Compare runs")
            .padding(18.)
            .width(900f32.min(w - 32.))
            .max_height(h - 32.)
            .show(|ui| self.page_experiment(ui));
    }
}
