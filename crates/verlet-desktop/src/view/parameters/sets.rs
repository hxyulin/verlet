use super::*;
use crate::parameters::sets::{
    Compare, Decision, Diff, Document, Entry, Field, FileAction, MAX_ROWS, Purpose, Report, Review,
    Sets,
};
use rxui::{
    Align, ElementRef,
    controls::{Width, table},
};
use std::collections::BTreeMap;
use verlet_core::Limits;

impl Desk {
    pub(crate) fn page_sets(&self, ui: &mut Ui<'_, Self>) {
        if let Some(tab) = self
            .tabs
            .get(self.current)
            .filter(|t| t.parameters.sets.modal())
        {
            let sets = &tab.parameters.sets;
            sets.revision.get();
            let title = if sets.review.is_some() {
                "Review changes"
            } else if sets.progress.is_some() {
                "Writing to target"
            } else {
                "Results"
            };
            ui.column()
                .width(880.)
                .height(sets.review_height() + 20.)
                .key("sets-review")
                .accessibility_label(title)
                .show(|ui| {
                    sets.page(ui, Some(tab), &tab.parameters.review_focus, title);
                });
        } else {
            self.offline_sets.revision.get();
            ui.column()
                .width(520.)
                .height(490.)
                .key("compare-sets")
                .accessibility_label("Compare parameter sets")
                .show(|ui| {
                    self.offline_sets
                        .page(ui, None, &self.search_focus, "Parameter sets");
                });
        }
    }
}

impl Sets {
    /// Room for the rows without a window full of nothing below two of them.
    /// Filters leave the height alone.
    fn review_height(&self) -> f32 {
        let rows = match (&self.review, &self.progress, &self.report) {
            (Some(review), ..) => review.desired.parameters.len(),
            (_, Some(progress), _) => progress.total,
            (.., Some(report)) => report.rows.len(),
            _ => 0,
        };
        let details = if self.details { 90. } else { 0. };
        let fields = self
            .review
            .as_ref()
            .zip(self.expanded.as_deref())
            .and_then(|(review, id)| review.desired.find(id))
            .map_or(0, |entry| entry.fields().len());
        (230. + details + 44. * rows as f32 + LINE * fields as f32).clamp(300., 480.)
    }

    pub(super) fn page(
        &self,
        ui: &mut Ui<'_, Desk>,
        tab: Option<&Tab>,
        focus: &ElementRef,
        title: &'static str,
    ) {
        let offline = tab.is_none();
        let busy = self.busy();
        let reviewing = self.review.is_some() || self.results;
        let dialog = offline || self.modal();
        panel(ui)
            .key("sets-page")
            .background(if dialog { Color::NONE } else { C::SURFACE })
            .padding(if dialog { 24. } else { 10. })
            .gap(if dialog { 10. } else { 6. })
            .show(|ui| {
                let header = line(ui).fill_width();
                let header = if dialog {
                    header.height(36.).border_bottom(1.).border_color(C::BORDER)
                } else {
                    header
                };
                header.show(|ui| {
                    heading(ui, title).fill_width().ellipsis(Ellipsis::End);
                    let close = if reviewing {
                        quiet(ui, "Back").margin_right(-13.)
                    } else {
                        ui.icon_button(Icon::X, "Close parameter sets")
                            .width(24.)
                            .height(24.)
                    };
                    close
                        .key("sets-close")
                        .disabled(busy || self.progress.is_some())
                        .on_click(move |app, cx| {
                            let sets = app.sets_mut(offline);
                            if sets.busy() || sets.progress.is_some() {
                                return;
                            }
                            if reviewing {
                                sets.leave_review();
                            } else {
                                sets.show = false;
                            }
                            cx.notify();
                        });
                });
                if let Some(message) = &self.message {
                    small(ui, message.clone()).wrap().selectable();
                }
                if let Some(tab) = tab {
                    if !tab.connected {
                        small(ui, "Disconnected").color(C::WARNING);
                    }
                    if let Some(progress) = &self.progress {
                        small(
                            ui,
                            format!("{} of {} written", self.written, progress.total),
                        );
                        quiet(
                            ui,
                            if progress.cancelled() {
                                "Stopping…"
                            } else {
                                "Cancel remaining"
                            },
                        )
                        .key("set-cancel")
                        .disabled(progress.cancelled())
                        .on_click(|app, _| {
                            if let Some(p) = &app.sets_mut(false).progress {
                                p.cancel();
                                app.sets_mut(false).changed();
                            }
                        });
                        small(ui, "A submitted write can still finish.");
                        return;
                    }
                    if let Some(report) = self.report.as_ref().filter(|_| self.results) {
                        return self.results_pane(ui, tab, report);
                    }
                    if let Some(review) = &self.review {
                        self.review_header(ui, tab, review);
                        self.differences(ui, &review.desired, false, focus);
                        self.review_actions(ui, tab, review);
                        return;
                    }
                    if self.selecting {
                        return self.selection(ui, tab, focus);
                    }
                }
                ui.wrap().fill_width().gap(3.).show(|ui| {
                    if let Some(tab) = tab {
                        let capture = ui
                            .button("Capture baseline")
                            .key("sets-capture")
                            .font_size(12.)
                            .disabled(busy || !tab.connected)
                            .on_click(|app, _| {
                                let s = app.sets_mut(false);
                                s.selecting = true;
                                s.message = None;
                                s.search.clear();
                                if s.name.is_empty() {
                                    s.name = "Baseline".into();
                                }
                                app.sets_mut(false).changed();
                            });
                        if self.current().is_none() {
                            capture.primary();
                        }
                    }
                    ui.button("Open set…")
                        .key("sets-open")
                        .font_size(12.)
                        .disabled(busy)
                        .on_click(move |app, cx| {
                            app.pick_set(offline, FileAction::Open, cx);
                            cx.notify();
                        });
                });
                let Some(doc) = self.current() else {
                    small(
                        ui,
                        if offline {
                            "Open two sets to compare their values."
                        } else {
                            "Capture active values or open a saved set."
                        },
                    )
                    .wrap();
                    return;
                };
                line(ui).fill_width().gap(4.).show(|ui| {
                    heading(ui, doc.name.clone())
                        .fill_width()
                        .ellipsis(Ellipsis::End);
                    if self.opened.is_some() && self.baseline.is_some() {
                        quiet(ui, "Baseline")
                            .key("sets-baseline")
                            .padding_x(3.)
                            .disabled(busy)
                            .accessibility_label("Return to captured baseline")
                            .on_click(|app, _| {
                                app.sets_mut(false).choose(None);
                                app.sets_mut(false).changed();
                            });
                    }
                });
                source(ui, doc, "Set", C::TEXT_MUTED);
                let blocked = busy || tab.is_none_or(|t| !t.connected);
                if !offline {
                    if self.opened.is_some() {
                        ui.button("Review set")
                            .key("set-review")
                            .font_size(12.)
                            .fill_width()
                            .primary()
                            .disabled(blocked)
                            .on_click(|app, cx| {
                                app.read_set(Purpose::Apply, cx);
                                cx.notify();
                            });
                    } else if self.baseline.is_some() {
                        ui.button("Restore baseline…")
                            .key("set-restore")
                            .font_size(12.)
                            .fill_width()
                            .disabled(blocked)
                            .on_click(|app, cx| {
                                app.read_set(Purpose::Restore, cx);
                                cx.notify();
                            });
                    }
                }
                ui.wrap().fill_width().gap(3.).margin_left(-5.).show(|ui| {
                    if !offline {
                        quiet(ui, if busy { "Reading…" } else { "Read active" })
                            .key("sets-read")
                            .padding_x(4.)
                            .disabled(blocked)
                            .on_click(|app, cx| {
                                app.read_set(Purpose::Compare, cx);
                                cx.notify();
                            });
                    }
                    quiet(ui, "Compare file…")
                        .key("sets-compare")
                        .padding_x(4.)
                        .disabled(busy)
                        .on_click(move |app, cx| {
                            app.pick_set(offline, FileAction::Compare, cx);
                            cx.notify();
                        });
                    quiet(ui, "Save as…")
                        .key("sets-save")
                        .padding_x(4.)
                        .disabled(busy)
                        .on_click(move |app, cx| {
                            app.pick_set(offline, FileAction::Save, cx);
                            cx.notify();
                        });
                    if !offline {
                        if self.opened.is_some() && self.baseline.is_some() {
                            quiet(ui, "Restore baseline…")
                                .key("set-restore")
                                .font_size(12.)
                                .padding_x(4.)
                                .disabled(blocked)
                                .on_click(|app, cx| {
                                    app.read_set(Purpose::Restore, cx);
                                    cx.notify();
                                });
                        }
                        if self.report.is_some() {
                            quiet(ui, "Last apply")
                                .key("set-results")
                                .padding_x(4.)
                                .disabled(busy)
                                .on_click(|app, cx| {
                                    app.sets_mut(false).results = true;
                                    cx.notify();
                                });
                        }
                    }
                });
                if let Some(other) = &self.comparison {
                    let live = other.elapsed.is_some();
                    let label = other.elapsed.map_or_else(
                        || other.doc.name.clone(),
                        |d| format!("Last read · {} ms", d.as_millis()),
                    );
                    source(ui, &other.doc, &label, C::TEXT_MUTED);
                    let a = doc.source.as_ref();
                    let b = other.doc.source.as_ref();
                    ui.wrap().fill_width().gap(6.).show(|ui| {
                        if a.and_then(|s| s.target.as_ref()) != b.and_then(|s| s.target.as_ref()) {
                            small(ui, "Target differs").color(C::WARNING);
                        }
                        build_note(
                            ui,
                            a.and_then(|s| s.build_id.as_deref()),
                            b.and_then(|s| s.build_id.as_deref()),
                            live,
                        );
                    });
                }
                self.differences(ui, doc, offline, focus);
            });
    }
    fn differences(
        &self,
        ui: &mut Ui<'_, Desk>,
        doc: &Document,
        offline: bool,
        focus: &ElementRef,
    ) {
        let comparison = self
            .review
            .as_ref()
            .map(|r| &r.active)
            .or(self.comparison.as_ref());
        let rows = doc.compare(comparison);
        let other = if comparison.is_some_and(|c| c.elapsed.is_some()) {
            "Active"
        } else {
            "Other"
        };
        // The review window has room for one line per parameter.
        let wide = self.review.is_some();
        if comparison.is_some() {
            let changed = rows.iter().filter(|row| !row.unchanged()).count();
            line(ui).fill_width().gap(3.).show(|ui| {
                for (only, key, title) in [
                    (true, "sets-changed", format!("Changed {changed}")),
                    (false, "sets-all", format!("All {}", rows.len())),
                ] {
                    toggle(ui, title, self.changed_only == only)
                        .key(key)
                        .on_click(move |app, _| {
                            app.sets_mut(offline).changed_only = only;
                            app.sets_mut(offline).changed();
                        });
                }
                ui.spacer();
                if wide {
                    ui.column()
                        .width(260.)
                        .show(|ui| self.filter(ui, offline, focus));
                } else {
                    small(ui, format!("{other} → Set")).font_size(11.);
                }
            });
        }
        if !wide {
            self.filter(ui, offline, focus);
        }
        let filter = self.search.trim().to_lowercase();
        let shown: Vec<_> = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                !(self.changed_only && row.unchanged()) && row.id.to_lowercase().contains(&filter)
            })
            .collect();
        let empty = shown.is_empty();
        if let Some(review) = &self.review {
            self.review_table(ui, review, &shown, other);
        } else {
            ui.scroll().fill().gap(2.).show(|ui| {
                for (i, row) in shown {
                    let expanded = self.expanded.as_deref() == Some(row.id);
                    let (status, tone) = status(row);
                    let plain = matches!(
                        row.decision,
                        Decision::Uncompared | Decision::Unchanged | Decision::Changed
                    ) && !row.bounds_changed;
                    name(ui, i, row.id, &status, expanded, offline);
                    if !plain {
                        small(ui, status).color(tone).padding_left(2.);
                    }
                    match (row.other, row.saved) {
                        (Some(from), Some(to)) if !expanded => transition(
                            ui,
                            &from.value().to_string(),
                            &to.value().to_string(),
                            row.decision != Decision::Unchanged,
                        ),
                        (from, to) => {
                            if let Some(from) = from {
                                values(ui, other, from, expanded);
                            }
                            if let Some(to) = to {
                                values(ui, "Set", to, expanded);
                            }
                        }
                    }
                    ui.divider().margin_y(3.);
                }
            });
        }
        if empty {
            small(
                ui,
                if filter.is_empty() {
                    "No changes"
                } else {
                    "No matching parameters"
                },
            );
        }
    }

    fn review_table(
        &self,
        ui: &mut Ui<'_, Desk>,
        review: &Review,
        shown: &[(usize, &Diff<'_>)],
        other: &'static str,
    ) {
        let rows = ui.keep("review-rows", ListValue::new);
        let mut lines = Vec::new();
        for &(i, row) in shown {
            let expanded = self.expanded.as_deref() == Some(row.id);
            let (status, tone) = status(row);
            let field = row.saved.or(row.other).and_then(|e| match e.fields() {
                [only] => Some(only),
                _ => None,
            });
            let (unit, limits) = facts(field);
            let value =
                |entry: Option<&Entry>| entry.map_or_else(|| "—".into(), |e| e.value().to_string());
            lines.push(ReviewLine {
                index: i,
                id: row.id.to_owned(),
                field: 0,
                expanded,
                changed: row.decision == Decision::Changed,
                selected: review.selected.contains(row.id),
                tone,
                cells: [
                    row.id.to_owned(),
                    value(row.other),
                    value(row.saved),
                    unit,
                    limits,
                    status,
                ],
            });
            if expanded {
                for (n, [from, to]) in paired(row.other, row.saved).into_iter().enumerate() {
                    let field = to.or(from);
                    let (unit, limits) = facts(field);
                    let title = field.map_or_else(String::new, |f| {
                        format!("{} · {}", f.name.as_deref().unwrap_or("Value"), f.ty)
                    });
                    let value = |field: Option<&Field>| {
                        field.map_or_else(|| "—".into(), |f| f.value.to_string())
                    };
                    lines.push(ReviewLine {
                        index: i,
                        id: row.id.to_owned(),
                        field: n + 1,
                        expanded: false,
                        changed: false,
                        selected: false,
                        tone: C::TEXT_MUTED,
                        cells: [title, value(from), value(to), unit, limits, String::new()],
                    });
                }
            }
        }
        sync_rows(&rows, lines, |line| (line.id.clone(), line.field));
        let legacy = review.legacy;
        let rows = ReviewRows {
            rows,
            scroll: ui.keep("review-scroll", rxui::ScrollHandle::new),
        };
        // The list publishes cell changes. Filtering and checking a row leave
        // the table's columns, focus and resize bindings mounted.
        ui.part(move |d, ui| {
            if let Some(tab) = d.tabs.get(d.current) {
                tab.parameters.sets.review_grid(ui, &rows, legacy, other);
            }
        })
        .fill();
    }
    fn review_grid(
        &self,
        ui: &mut Ui<'_, Desk>,
        rows: &ReviewRows,
        legacy: bool,
        other: &'static str,
    ) {
        let mut columns = vec![
            ("parameter", "Parameter", PARAMETER),
            ("from", other, NUMBER),
            ("to", "New", NUMBER),
            ("unit", "Unit", UNIT),
            ("limits", "Limits", LIMITS),
            ("status", "Status", STATUS),
        ];
        if legacy {
            columns.push(("action", "Stage", ACTION));
        } else {
            columns.insert(0, ("action", "Select", ACTION));
        }
        let mut grid = table::<Desk, _, _>(rows, LINE).header_background(C::RAISED);
        for (key, title, default) in columns {
            let width = match key {
                "action" => Width::fixed(ACTION),
                "parameter" => Width::fill(PARAMETER),
                _ => {
                    let width = ui.keep(("review-width", key), || {
                        Value::new(self.widths.get(key).copied().unwrap_or(default))
                    });
                    Width::pixels(&width)
                }
            };
            grid = grid
                .column_with(key, title, width, move |row| {
                    row.part(move |_, line, ui| line.cell(ui, key, legacy));
                })
                .align(match key {
                    "from" | "to" => Align::End,
                    "action" => Align::Center,
                    _ => Align::Start,
                });
        }
        let grid = grid.on_commit(ui, |app, (key, width), _| {
            app.sets_mut(false).widths.insert(key.to_owned(), width);
        });
        ui.add(grid)
            .key("sets-review-table")
            .accessibility_label("Parameter changes")
            .fill();
    }
    fn review_header(&self, ui: &mut Ui<'_, Desk>, tab: &Tab, review: &Review) {
        let session = &tab.work.session;
        let target = session.target().id.as_str();
        let set = review.desired.source.as_ref();
        let build = set.and_then(|s| s.build_id.as_deref());
        let board = session
            .firmware_identity()
            .map(|id| verlet_core::elf::hex(&id.build_id));
        let details = self.details;
        line(ui).fill_width().gap(8.).show(|ui| {
            small(ui, review.desired.name.clone())
                .color(C::TEXT)
                .ellipsis(Ellipsis::End);
            small(ui, target.to_owned());
            if review.legacy {
                small(ui, "Legacy SWD · stage only").color(C::WARNING);
            } else {
                build_note(ui, build, board.as_deref(), true);
            }
            ui.spacer();
            quiet(ui, if details { "Hide details" } else { "Details" })
                .padding_x(3.)
                .key("set-details")
                .accessibility_label("Attachment details")
                .accessibility_expanded(details)
                .on_click(|app, _| {
                    let sets = app.sets_mut(false);
                    sets.details = !sets.details;
                    app.sets_mut(false).changed();
                });
        });
        if details {
            let probe = tab
                .work
                .board
                .as_ref()
                .map_or_else(|| "mock".to_owned(), |b| b.selector.to_string());
            let duration = review.active.elapsed.unwrap_or_default().as_millis();
            ui.column().fill_width().gap(2.).show(|ui| {
                for (name, value) in [
                    ("Probe", probe),
                    (
                        "Set target",
                        set.and_then(|s| s.target.clone())
                            .unwrap_or_else(|| "not recorded".into()),
                    ),
                    (
                        "Set build",
                        build.map_or_else(|| "not recorded".into(), str::to_owned),
                    ),
                    ("Board build", board.unwrap_or_else(|| "unknown".into())),
                    ("Read", format!("{duration} ms")),
                ] {
                    line(ui)
                        .fill_width()
                        .gap(6.)
                        .align(Align::Start)
                        .show(|ui| {
                            small(ui, name).font_size(11.).width(68.);
                            mono(ui, value).font_size(11.).fill_width().selectable();
                        });
                }
            });
        }
        if review.target_changed {
            source(ui, &review.desired, "Different target", C::WARNING);
        }
        if !tab.connected || !review.current(session) {
            small(ui, "Attachment changed. Start a new review.")
                .wrap()
                .color(C::DANGER);
        }
    }
    fn review_actions(&self, ui: &mut Ui<'_, Desk>, tab: &Tab, review: &Review) {
        if review.legacy || !tab.connected || !review.current(&tab.work.session) {
            return;
        }
        let count = review.selected.len();
        let filter = self.search.trim().to_lowercase();
        let hidden = review
            .selected
            .iter()
            .filter(|id| !id.to_lowercase().contains(&filter))
            .count();
        line(ui).fill_width().gap(3.).show(|ui| {
            if count > 1 {
                small(ui, "Sequential writes can span control ticks.").color(C::WARNING);
            }
            ui.spacer();
            if review
                .desired
                .compare(Some(&review.active))
                .iter()
                .any(|r| review.compatible(r) && r.id.to_lowercase().contains(&filter))
            {
                quiet(ui, "Select compatible")
                    .key("set-compatible")
                    .padding_x(4.)
                    .on_click(|app, _| {
                        let sets = app.sets_mut(false);
                        if let Some(r) = &mut sets.review {
                            r.select_compatible(&sets.search.trim().to_lowercase());
                            app.sets_mut(false).changed();
                        }
                    });
            }
            if count != 0 {
                quiet(ui, "Clear")
                    .key("set-clear")
                    .padding_x(4.)
                    .on_click(|app, _| {
                        if let Some(r) = &mut app.sets_mut(false).review {
                            r.selected.clear();
                            app.sets_mut(false).changed();
                        }
                    });
            }
            if hidden > 0 {
                quiet(ui, format!("Show {hidden} hidden"))
                    .key("set-show-all")
                    .padding_x(4.)
                    .color(C::WARNING)
                    .accessibility_label(format!("Show {hidden} hidden selections"))
                    .on_click(|app, _| {
                        app.sets_mut(false).search.clear();
                        app.sets_mut(false).changed();
                    });
            }
            let selected = review.selected.clone();
            let view = tab.work.charts.document.view_id;
            ui.button(format!(
                "Write {count} change{} to target",
                if count == 1 { "" } else { "s" }
            ))
            .key("set-apply")
            .font_size(12.)
            .primary()
            .disabled(count == 0 || hidden > 0 || self.busy())
            .on_click(move |app, cx| {
                if app.selected_view_id() != Some(view) {
                    return;
                }
                let sets = app.sets_mut(false);
                if sets.search.trim().to_lowercase() == filter
                    && sets.review.as_ref().is_some_and(|r| r.selected == selected)
                {
                    app.apply_set(cx);
                    cx.notify();
                }
            });
        });
    }
    fn results_pane(&self, ui: &mut Ui<'_, Desk>, tab: &Tab, report: &Report) {
        let n = report.verified();
        let disabled = self.busy() || !tab.connected;
        let failed = |outcome: &Outcome| {
            matches!(
                outcome,
                Outcome::Rejected | Outcome::Conflict | Outcome::Applied | Outcome::Unknown
            )
        };
        let failures = report.rows.iter().filter(|r| failed(&r.outcome)).count();
        line(ui).fill_width().gap(6.).show(|ui| {
            small(ui, format!("{n} of {} verified", report.rows.len())).color(C::TEXT);
            if failures > 0 {
                small(ui, format!("{failures} need attention")).color(C::DANGER);
            }
            ui.spacer();
            if n > 0 {
                quiet(ui, "Undo last apply…")
                    .key("set-undo")
                    .padding_x(4.)
                    .disabled(disabled)
                    .on_click(|app, cx| {
                        app.read_set(Purpose::Undo, cx);
                        cx.notify();
                    });
            }
            if report.purpose != Purpose::Undo && report.stopped.is_some() {
                quiet(ui, "Review remaining")
                    .key("set-remaining")
                    .padding_x(4.)
                    .disabled(disabled)
                    .on_click(|app, cx| {
                        app.read_set(Purpose::Remaining, cx);
                        cx.notify();
                    });
            }
        });
        if let Some(message) = &report.stopped {
            small(ui, message.clone())
                .wrap()
                .color(C::WARNING)
                .selectable();
        }
        ui.scroll().fill().gap(2.).show(|ui| {
            // Rows that need a decision lead. The rest keep their apply order.
            let ordered = report
                .rows
                .iter()
                .filter(|r| failed(&r.outcome))
                .chain(report.rows.iter().filter(|r| !failed(&r.outcome)));
            for row in ordered {
                let (label, color) = match row.outcome {
                    Outcome::Verified => ("Verified", C::SUCCESS),
                    Outcome::Unchanged => ("Unchanged", C::TEXT_MUTED),
                    Outcome::NotSent => ("Not sent", C::TEXT_MUTED),
                    Outcome::Rejected => ("Rejected", C::DANGER),
                    Outcome::Conflict => ("Conflict", C::WARNING),
                    Outcome::Applied => ("Applied · unverified", C::WARNING),
                    Outcome::Unknown => ("Unknown · may still apply", C::DANGER),
                    Outcome::Pending => ("Pending", C::TEXT_MUTED),
                };
                let id = &row.proposed.id;
                line(ui).fill_width().gap(6.).height(22.).show(|ui| {
                    mono(ui, id.clone())
                        .fill_width()
                        .selectable()
                        .ellipsis(Ellipsis::End)
                        .tooltip(id.clone());
                    small(ui, label).color(color);
                });
                transition(
                    ui,
                    &row.before.value().to_string(),
                    &row.proposed.value().to_string(),
                    true,
                );
                if row.outcome != Outcome::Verified
                    && let Some(observed) = &row.observed
                {
                    mono(ui, format!("Observed   {observed}"))
                        .selectable()
                        .ellipsis(Ellipsis::End);
                }
                if let Some(message) = &row.message {
                    small(ui, message.clone()).wrap().color(color).selectable();
                }
                ui.divider().margin_y(3.);
            }
        });
    }
    fn filter(&self, ui: &mut Ui<'_, Desk>, offline: bool, focus: &ElementRef) {
        let search = ui.keep(("sets-search", focus.clone()), || {
            Value::new(self.search.clone())
        });
        search.set(self.search.clone());
        let input = ui
            .text_input(&search)
            .key("sets-search")
            .placeholder("Find parameter ID")
            .fill_width()
            .accessibility_label("Search set by parameter ID")
            .on_propose(move |app, text, _| {
                search.set(text.clone());
                app.sets_mut(offline).search = text;
                app.sets_mut(offline).changed();
            });
        if !offline {
            input.reference(focus);
        }
    }
    fn selection(&self, ui: &mut Ui<'_, Desk>, tab: &Tab, focus: &ElementRef) {
        let count = self.selected.len();
        let busy = self.busy();
        let name = ui.keep(("sets-name", tab.work.charts.document.view_id), || {
            Value::new(self.name.clone())
        });
        name.set(self.name.clone());
        ui.text_input(&name)
            .key("sets-name")
            .fill_width()
            .accessibility_label("Baseline name")
            .on_propose(move |app, text, _| {
                name.set(text.clone());
                app.sets_mut(false).name = text;
                app.sets_mut(false).changed();
            });
        line(ui).fill_width().gap(4.).show(|ui| {
            quiet(ui, "Back")
                .key("sets-back")
                .padding_x(3.)
                .disabled(busy)
                .on_click(|app, _| {
                    let sets = app.sets_mut(false);
                    sets.selecting = false;
                    sets.search.clear();
                    sets.message = None;
                    app.sets_mut(false).changed();
                });
            ui.spacer();
            quiet(
                ui,
                if busy {
                    "Reading…".into()
                } else {
                    format!("Capture {count} selected")
                },
            )
            .key("sets-confirm")
            .disabled(
                busy || !tab.connected
                    || !(1..=MAX_ROWS).contains(&count)
                    || self.name.trim().is_empty(),
            )
            .on_click(|app, cx| {
                app.read_set(Purpose::Capture, cx);
                cx.notify();
            });
        });
        if count > MAX_ROWS {
            small(ui, format!("Select at most {MAX_ROWS} parameters")).color(C::WARNING);
        }
        if let Some(p) = &self.partial {
            let n = p.doc.parameters.len();
            small(
                ui,
                format!("{} failed · baseline unchanged", p.errors.len()),
            )
            .color(C::WARNING);
            quiet(ui, format!("Save {n} successful rows…"))
                .key("sets-save-partial")
                .disabled(busy || n == 0)
                .on_click(|app, cx| {
                    app.pick_set(false, FileAction::SaveSuccessful, cx);
                    cx.notify();
                });
        }
        let mut groups: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        let filter = self.search.trim().to_lowercase();
        for row in &tab.parameters.rows {
            let id = row.spec.id.as_str();
            if row.spec.set_problem().is_none() && id.to_lowercase().contains(&filter) {
                groups
                    .entry(id.rsplit_once('.').map_or("Parameters", |(g, _)| g))
                    .or_default()
                    .push(id);
            }
        }
        self.filter(ui, false, focus);
        ui.scroll().fill().gap(4.).show(|ui| {
            if groups.is_empty() {
                small(ui, "No matching writable parameters").wrap();
            }
            for (i, (group, ids)) in groups.into_iter().enumerate() {
                if ids.len() > 1 {
                    let selected = ids.iter().all(|id| self.selected.contains(*id));
                    let items: Vec<_> = ids.iter().map(|s| s.to_string()).collect();
                    toggle(ui, group.to_owned(), selected)
                        .key(format!("set-group-{i}"))
                        .disabled(busy)
                        .accessibility_label(format!("Select matching parameters in {group}"))
                        .on_click(move |app, _| {
                            let selected_ids = &mut app.sets_mut(false).selected;
                            for id in &items {
                                if selected {
                                    selected_ids.remove(id);
                                } else {
                                    selected_ids.insert(id.clone());
                                }
                            }
                            app.sets_mut(false).changed();
                        });
                }
                for id in ids {
                    let selected = self.selected.contains(id);
                    let key = id.to_owned();
                    toggle(ui, key.clone(), selected)
                        .key(format!("set-pick-{id}"))
                        .disabled(busy)
                        .on_click(move |app, _| {
                            let ids = &mut app.sets_mut(false).selected;
                            if selected {
                                ids.remove(&key);
                            } else {
                                ids.insert(key.clone());
                            }
                            app.sets_mut(false).changed();
                        });
                    if let Some(reason) = self.partial.as_ref().and_then(|p| p.errors.get(id)) {
                        small(ui, reason.clone()).wrap().color(C::WARNING);
                    }
                }
            }
        });
    }
}

// Tab visits mounted elements. Keep the neighbouring rows mounted before
// the next Tab or Shift+Tab, including rows with no selection button.
#[derive(Clone)]
struct ReviewRows {
    rows: ListValue<ReviewLine>,
    scroll: rxui::ScrollHandle,
}

impl rxui::controls::TableRows for ReviewRows {
    type Item = ReviewLine;

    fn list<'u, 'a, V: 'static>(
        &self,
        ui: &'u mut Ui<'a, V>,
        height: rxui::RowHeight<ReviewLine>,
        show: impl FnOnce(&mut rxui::RowUi<'_, V, ReviewLine>),
    ) -> rxui::Element<'u, Ui<'a, V>, rxui::kinds::List> {
        let rows = self.rows.clone();
        let scroll = self.scroll.clone();
        ui.list(&self.rows, height, |ui| {
            ui.column()
                .fill_width()
                .on_focus(move |_, row, focused, _| {
                    if focused && let Some(index) = rows.position(rxui::Row::id(row)) {
                        let top = index as f64 * f64::from(LINE);
                        let h = f64::from(scroll.area_size()[1]);
                        let pad = f64::from(LINE).min(((h - f64::from(LINE)) / 2.).max(0.));
                        let [x, y] = scroll.offset();
                        let next = y.min(top - pad).max(top + f64::from(LINE) + pad - h);
                        scroll.set_offset([x, next]);
                    }
                })
                .show(show);
        })
        .scroll_handle(&self.scroll)
    }

    fn with<R>(&self, f: impl FnOnce(&[rxui::Row<ReviewLine>]) -> R) -> Option<R> {
        Some(self.rows.with(f))
    }
}

#[derive(PartialEq)]
struct ReviewLine {
    index: usize,
    id: String,
    field: usize,
    expanded: bool,
    changed: bool,
    selected: bool,
    tone: Color,
    cells: [String; 6],
}
impl ReviewLine {
    fn cell(&self, ui: &mut Ui<'_, Desk>, key: &str, legacy: bool) {
        let i = self.index;
        let column = match key {
            "parameter" if self.field == 0 => {
                return name(ui, i, &self.id, &self.cells[5], self.expanded, false);
            }
            "parameter" => 0,
            "from" => 1,
            "to" => 2,
            "unit" => 3,
            "limits" => 4,
            "status" => 5,
            _ => {
                if !self.changed {
                    ui.block().height(1.).width(1.);
                    return;
                }
                let id = self.id.clone();
                if legacy {
                    quiet(ui, "Stage")
                        .key(format!("set-stage-{i}"))
                        .padding_x(4.)
                        .accessibility_label(format!("Stage {id} in editor"))
                        .on_click(move |app, cx| {
                            app.stage_set_entry(&id);
                            cx.notify();
                        });
                } else {
                    toggle(ui, if self.selected { "✓" } else { "" }, self.selected)
                        .key(format!("set-select-{i}"))
                        .width(20.)
                        .height(20.)
                        .padding(0.)
                        .border(1.)
                        .border_color(C::BORDER)
                        .accessibility_label(format!("Select {id}"))
                        .on_click(move |app, _| {
                            if let Some(review) = &mut app.sets_mut(false).review
                                && !review.selected.remove(&id)
                            {
                                review.selected.insert(id.clone());
                            }
                            app.sets_mut(false).changed();
                        });
                }
                return;
            }
        };
        let text = self.cells[column].clone();
        let align = if matches!(column, 1 | 2) {
            Align::End
        } else {
            Align::Start
        };
        if self.field != 0 {
            mono(ui, text.clone())
                .padding_left(if column == 0 { 12. } else { 0. })
                .text_align(align)
                .selectable()
                .ellipsis(Ellipsis::End)
                .tooltip(text);
        } else {
            let tone = match column {
                2 => C::TEXT,
                5 => self.tone,
                _ => C::TEXT_MUTED,
            };
            let label = if column < 3 {
                mono(ui, text.clone())
            } else {
                small(ui, text.clone())
            };
            label
                .color(tone)
                .text_align(align)
                .ellipsis(Ellipsis::End)
                .tooltip(text);
        }
    }
}
/// Height of a row of the review table.
const LINE: f32 = 28.;
/// First column widths of the review table, with the space around the cells.
/// They leave the dialog's spare width to the parameter IDs.
const PARAMETER: f32 = 120.;
// Room for a pair of gains or a full-width u64 before truncation.
const NUMBER: f32 = 164.;
const UNIT: f32 = 84.;
const LIMITS: f32 = 96.;
const STATUS: f32 = 104.;
const ACTION: f32 = 64.;

/// Fields that differ only in their value share a row. Any other difference
/// gives each side its own row with its type, unit and limits.
fn paired<'a>(from: Option<&'a Entry>, to: Option<&'a Entry>) -> Vec<[Option<&'a Field>; 2]> {
    let mut rest: Vec<_> = to.map_or(&[][..], Entry::fields).iter().collect();
    let mut rows = Vec::new();
    for a in from.map_or(&[][..], Entry::fields) {
        let same = rest.iter().position(|b| {
            a.name == b.name && a.ty == b.ty && a.unit == b.unit && a.limits == b.limits
        });
        rows.push([Some(a), same.map(|at| rest.remove(at))]);
    }
    rows.extend(rest.into_iter().map(|b| [None, Some(b)]));
    rows
}

/// Unit and limits as the table shows them.
fn facts(field: Option<&Field>) -> (String, String) {
    (
        field.and_then(|f| f.unit.clone()).unwrap_or_default(),
        field
            .and_then(|f| f.limits.as_ref())
            .map_or_else(String::new, limits),
    )
}

fn status(row: &Diff<'_>) -> (String, Color) {
    let (status, tone) = match row.decision {
        Decision::Uncompared => ("", C::TEXT_MUTED),
        Decision::Unchanged => ("Unchanged", C::TEXT_MUTED),
        Decision::Changed => ("Changed", C::TEXT),
        Decision::Missing => ("Missing", C::WARNING),
        Decision::OnlyInComparison => ("Only in comparison", C::TEXT_MUTED),
        Decision::Incompatible => ("Incompatible type or fields", C::WARNING),
        Decision::UnitChanged => ("Unit changed", C::WARNING),
        Decision::OutsideLimits => ("Outside live limits", C::WARNING),
        Decision::Unavailable(reason) => (reason, C::WARNING),
    };
    if row.bounds_changed {
        (format!("{status} · limits changed"), C::WARNING)
    } else {
        (status.to_owned(), tone)
    }
}

/// The parameter ID, which opens its details.
fn name(ui: &mut Ui<'_, Desk>, i: usize, id: &str, status: &str, expanded: bool, offline: bool) {
    let id = id.to_owned();
    let help = if status.is_empty() {
        id.clone()
    } else {
        format!("{id}\n{status}")
    };
    let arrow = if expanded {
        Icon::CHEVRON_DOWN
    } else {
        Icon::CHEVRON_RIGHT
    };
    let key = id.clone();
    row_button(ui, 24.)
        .padding_x(2.)
        .fill_width()
        .key(format!("set-row-{i}"))
        .accessibility_label(format!("{id} {status}"))
        .accessibility_expanded(expanded)
        .tooltip(help)
        .on_click(move |app, _| {
            app.sets_mut(offline).expanded = (!expanded).then(|| key.clone());
            app.sets_mut(offline).changed();
        })
        .show(|ui| {
            line(ui).fill_width().gap(4.).show(|ui| {
                ui.icon(arrow).size(12.).color(C::TEXT_MUTED);
                small(ui, id)
                    .color(C::TEXT)
                    .fill_width()
                    .ellipsis(Ellipsis::End);
            });
        });
}
fn limits(limits: &Limits) -> String {
    match limits {
        Limits::F32(a, b) => format!("{a} to {b}"),
        Limits::U64(a, b) => format!("{a} to {b}"),
        Limits::F32Either(a, b) => format!("{a} or {b}"),
    }
}

fn build_note(ui: &mut Ui<'_, Desk>, set: Option<&str>, other: Option<&str>, live: bool) {
    let (text, help, warn) = match (set, other) {
        (Some(a), Some(b)) if a == b => (
            "Same build",
            "Both sets report the same firmware build ID.",
            false,
        ),
        (Some(_), Some(_)) => (
            "Different build",
            "The build IDs differ. Check the parameter names, types and units before applying.",
            true,
        ),
        (_, None) if live => (
            "No live build ID",
            "Verlet cannot tell whether this set came from the running build. Check the ELF and parameter units.",
            false,
        ),
        (None, _) => (
            "Set has no build ID",
            "This set did not record which firmware build supplied its values.",
            false,
        ),
        (_, None) => (
            "Compared set has no build ID",
            "The second set did not record its firmware build.",
            false,
        ),
    };
    small(ui, text)
        .key("set-build")
        .color(if warn { C::WARNING } else { C::TEXT_MUTED })
        .tooltip(help);
}
fn source(ui: &mut Ui<'_, Desk>, doc: &Document, label: &str, tone: Color) {
    let source = doc.source.as_ref();
    let target = source
        .and_then(|s| s.target.as_deref())
        .unwrap_or("unknown target");
    let build = source.and_then(|s| s.build_id.as_deref());
    // Ten hex digits identify a build. The accessible text keeps all of them.
    let short = build.map_or_else(|| "no build ID".to_owned(), |id| format!("{id:.10}"));
    small(ui, format!("{label} · {target} · {short}"))
        .color(tone)
        .ellipsis(Ellipsis::End)
        .accessibility_description(format!("{target} · {}", build.unwrap_or("no build ID")));
}
fn transition(ui: &mut Ui<'_, Desk>, from: &str, to: &str, changed: bool) {
    let value = |ui: &mut Ui<'_, Desk>, text: String, tone: Color| {
        let cell = mono(ui, text.clone()).color(tone);
        if text.chars().count() > 26 {
            cell.ellipsis(Ellipsis::End).tooltip(text);
        } else {
            cell.selectable();
        }
    };
    if !changed {
        value(ui, to.to_owned(), C::TEXT_MUTED);
    } else if format!("{from} → {to}").chars().count() <= 26 {
        line(ui).fill_width().gap(6.).padding_left(2.).show(|ui| {
            value(ui, from.to_owned(), C::TEXT_MUTED);
            small(ui, "→");
            value(ui, to.to_owned(), C::TEXT);
        });
    } else {
        ui.column()
            .fill_width()
            .gap(2.)
            .padding_left(2.)
            .show(|ui| {
                value(ui, from.to_owned(), C::TEXT_MUTED);
                value(ui, format!("→ {to}"), C::TEXT);
            });
    }
}
fn values(ui: &mut Ui<'_, Desk>, label: &str, entry: &Entry, expanded: bool) {
    if !expanded {
        let text = format!("{label}   {}", entry.value());
        mono(ui, text.clone())
            .ellipsis(Ellipsis::End)
            .accessibility_label(text);
        return;
    }
    small(ui, label.to_owned());
    for f in entry.fields() {
        let limits = f
            .limits
            .as_ref()
            .map_or_else(String::new, |l| format!(" · {}", limits(l)));
        let name = f.name.as_deref().unwrap_or("Value");
        let unit = f.unit.as_deref().unwrap_or("");
        mono(ui, format!("{name}   {} {unit}", f.value))
            .wrap()
            .selectable();
        small(ui, format!("{}{limits}", f.ty));
    }
}
