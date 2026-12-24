use super::*;
use crate::parameters::sets::{
    Compare, Decision, Diff, Document, Entry, Field, FileAction, MAX_ROWS, Purpose, Report, Review,
    Sets,
};
use rxui::{TableColumn, TableResizeEvent, table};
use std::collections::BTreeMap;
use verlet_ui::style::row_button;

impl Desk {
    pub(in crate::view) fn offline_sets_dialog(&self, cx: Ui<'_, '_>) -> rxui::Overlay {
        rxui::modal(
            self.offline_sets
                .pane(None, cx, self.search_focus.clone())
                .background(C::Raised)
                .height(490.),
        )
        .key("compare-sets")
        .accessibility_label("Compare parameter sets")
        .width(520.)
        .on_dismiss(cx.listener(|app, _, _| app.offline_sets.show = false))
    }
}

impl Sets {
    /// Use the window for review so both values stay visible side by side.
    pub(in crate::view) fn review_dialog(&self, cx: Ui<'_, '_>, tab: &Tab) -> rxui::Overlay {
        let title = if self.review.is_some() {
            "Review changes"
        } else if self.progress.is_some() {
            "Writing to target"
        } else {
            "Results"
        };
        let busy = self.busy();
        rxui::modal(
            self.page(Some(tab), cx, tab.parameters.review_focus.clone(), title)
                .background(C::Raised)
                .height(self.review_height()),
        )
        .key("sets-review")
        .accessibility_label(title)
        .width(880.)
        .on_dismiss(cx.listener(move |app, _, _| {
            if !busy {
                app.sets_mut(false).leave_review();
            }
        }))
    }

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

    pub(in crate::view) fn pane(
        &self,
        tab: Option<&Tab>,
        cx: Ui<'_, '_>,
        focus: rxui::FocusHandle,
    ) -> Element {
        if tab.is_some() && self.modal() {
            // The dialog in front holds the controls.
            return panel().background(C::Surface);
        }
        self.page(tab, cx, focus, "Parameter sets")
    }

    // The panel clips. Padding inside it leaves room for focus rings.
    fn page(
        &self,
        tab: Option<&Tab>,
        cx: Ui<'_, '_>,
        focus: rxui::FocusHandle,
        title: &str,
    ) -> Element {
        panel()
            .key("sets-page")
            .background(C::Surface)
            .child(self.contents(tab, cx, focus, title))
    }

    fn contents(
        &self,
        tab: Option<&Tab>,
        cx: Ui<'_, '_>,
        focus: rxui::FocusHandle,
        title: &str,
    ) -> Element {
        let offline = tab.is_none();
        let busy = self.busy();
        let reviewing = self.review.is_some() || self.results;
        let dialog = offline || self.modal();
        let (header, padding, gap) = if dialog {
            (crate::view::dialog_header(), 14., 10.)
        } else {
            (line().fill_width(), 10., 6.)
        };
        let close = if reviewing {
            quiet("Back")
        } else {
            icon_button(Icon::X)
                .size(24., 24.)
                .accessibility_label("Close parameter sets")
        }
        .key("sets-close")
        .flex_shrink(0.)
        .disabled(busy)
        .on_click(cx.listener(move |app, _, _| {
            let sets = app.sets_mut(offline);
            if reviewing {
                sets.leave_review();
            } else {
                sets.show = false;
            }
        }));
        let mut pane = column()
            .fill_width()
            .fill_height()
            .min_height(0.)
            .padding(padding)
            .gap(gap)
            .child(
                header
                    .flex_shrink(0.)
                    .child(grow(heading(title).text_overflow(TextOverflow::Ellipsis)))
                    .child(close),
            );
        if let Some(message) = &self.message {
            pane = pane.child(small(message.clone()).selectable(true));
        }
        if let Some(tab) = tab {
            if !tab.connected {
                pane = pane.child(small("Disconnected").color(C::Warning));
            }
            if let Some(progress) = &self.progress {
                return pane
                    .child(small(format!(
                        "{} of {} written",
                        progress.completed(),
                        progress.total
                    )))
                    .child(
                        quiet(if progress.cancelled() {
                            "Stopping…"
                        } else {
                            "Cancel remaining"
                        })
                        .key("set-cancel")
                        .disabled(progress.cancelled())
                        .on_click(cx.listener(|app, _, _| {
                            if let Some(p) = &app.sets_mut(false).progress {
                                p.cancel();
                            }
                        })),
                    )
                    .child(small("A submitted write can still finish."));
            }
            if let Some(report) = self.report.as_ref().filter(|_| self.results) {
                return self.results_pane(pane, tab, report, cx);
            }
            if let Some(review) = &self.review {
                pane = self.review_header(pane, tab, review, cx);
                return self
                    .differences(pane, &review.desired, false, cx, focus)
                    .children(self.review_actions(tab, review, cx));
            }
            if self.selecting {
                return self.selection(pane, tab, cx, focus);
            }
        }
        // Capture and Open start every flow, so they lead. Capture is the
        // default until a set exists.
        let mut start = wrap();
        if let Some(t) = tab {
            let capture = button("Capture baseline")
                .key("sets-capture")
                .font_size(12.)
                .flex_grow(1.)
                .disabled(busy || !t.connected)
                .on_click(cx.listener(|app, _, _| {
                    let s = app.sets_mut(false);
                    s.selecting = true;
                    s.message = None;
                    s.search.clear();
                    if s.name.is_empty() {
                        s.name = "Baseline".to_owned();
                    }
                }));
            start = start.child(if self.current().is_none() {
                capture.variant(ButtonVariant::Primary)
            } else {
                capture
            });
        }
        pane = pane.child(
            start.child(
                button("Open set…")
                    .key("sets-open")
                    .font_size(12.)
                    .flex_grow(1.)
                    .disabled(busy)
                    .on_click(
                        cx.listener(move |app, _, cx| app.pick_set(offline, FileAction::Open, cx)),
                    ),
            ),
        );
        let Some(doc) = self.current() else {
            return pane.child(small(if offline {
                "Open two sets to compare their values."
            } else {
                "Capture active values or open a saved set."
            }));
        };
        let mut title = line().fill_width().gap(4.).child(grow(
            heading(doc.name.clone()).text_overflow(TextOverflow::Ellipsis),
        ));
        if self.opened.is_some() && self.baseline.is_some() {
            title = title.child(
                quiet("Baseline")
                    .key("sets-baseline")
                    .padding_x(3.)
                    .disabled(busy)
                    .accessibility_label("Return to captured baseline")
                    .on_click(cx.listener(|app, _, _| app.sets_mut(false).choose(None))),
            );
        }
        pane = pane.child(title).child(source(doc, "Set"));
        let blocked = busy || tab.is_none_or(|t| !t.connected);
        let restore = || {
            button("Restore baseline…")
                .key("set-restore")
                .font_size(12.)
                .disabled(blocked)
                .on_click(cx.listener(|app, _, cx| app.read_set(Purpose::Restore, cx)))
        };
        // The one write path for the set on screen. Everything else is secondary.
        if tab.is_some() {
            if self.opened.is_some() {
                pane = pane.child(
                    button("Review set")
                        .key("set-review")
                        .font_size(12.)
                        .fill_width()
                        .variant(ButtonVariant::Primary)
                        .disabled(blocked)
                        .on_click(cx.listener(|app, _, cx| app.read_set(Purpose::Apply, cx))),
                );
            } else if self.baseline.is_some() {
                pane = pane.child(restore().fill_width());
            }
        }
        let secondary = |text: &str, key: &'static str| quiet(text).key(key).padding_x(4.);
        let mut more = flush_start(wrap(), 5.);
        if tab.is_some() {
            more = more.child(
                secondary(if busy { "Reading…" } else { "Read active" }, "sets-read")
                    .disabled(blocked)
                    .on_click(cx.listener(|app, _, cx| app.read_set(Purpose::Compare, cx))),
            );
        }
        more = more
            .child(
                secondary("Compare file…", "sets-compare")
                    .disabled(busy)
                    .on_click(cx.listener(move |app, _, cx| {
                        app.pick_set(offline, FileAction::Compare, cx)
                    })),
            )
            .child(secondary("Save as…", "sets-save").disabled(busy).on_click(
                cx.listener(move |app, _, cx| app.pick_set(offline, FileAction::Save, cx)),
            ));
        if tab.is_some() {
            if self.opened.is_some() && self.baseline.is_some() {
                more = more.child(restore().variant(ButtonVariant::Quiet).padding_x(4.));
            }
            if self.report.is_some() {
                more = more.child(
                    secondary("Last apply", "set-results")
                        .disabled(busy)
                        .on_click(cx.listener(|app, _, _| app.sets_mut(false).results = true)),
                );
            }
        }
        pane = pane.child(more);
        if let Some(other) = &self.comparison {
            let live = other.elapsed.is_some();
            let label = other.elapsed.map_or_else(
                || other.doc.name.clone(),
                |d| format!("Last read · {} ms", d.as_millis()),
            );
            pane = pane.child(source(&other.doc, &label));
            let a = doc.source.as_ref();
            let b = other.doc.source.as_ref();
            let mut notes = wrap().gap(6.);
            if a.and_then(|s| s.target.as_ref()) != b.and_then(|s| s.target.as_ref()) {
                notes = notes.child(small("Target differs").color(C::Warning));
            }
            pane = pane.child(notes.child(build_note(
                cx,
                a.and_then(|s| s.build_id.as_deref()),
                b.and_then(|s| s.build_id.as_deref()),
                live,
            )));
        }
        self.differences(pane, doc, offline, cx, focus)
    }

    fn differences(
        &self,
        mut pane: Element,
        doc: &Document,
        offline: bool,
        cx: Ui<'_, '_>,
        focus: rxui::FocusHandle,
    ) -> Element {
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
            // The legend moves below the buttons in the narrowest pane.
            let filters =
                wrap()
                    .child(
                        toggle(format!("Changed {changed}"), self.changed_only)
                            .key("sets-changed")
                            .on_click(cx.listener(move |app, _, _| {
                                app.sets_mut(offline).changed_only = true
                            })),
                    )
                    .child(
                        toggle(format!("All {}", rows.len()), !self.changed_only)
                            .key("sets-all")
                            .on_click(cx.listener(move |app, _, _| {
                                app.sets_mut(offline).changed_only = false
                            })),
                    )
                    .child(spacer());
            pane = pane.child(if wide {
                filters.child(self.filter(cx, offline, focus.clone()).width(260.))
            } else {
                // One legend replaces a label on every value.
                filters.child(small(format!("{other} → Set")).font_size(11.))
            });
        }
        if !wide {
            pane = pane.child(self.filter(cx, offline, focus));
        }
        let filter = self.search.trim().to_lowercase();
        let shown: Vec<_> = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                !(self.changed_only && row.unchanged()) && row.id.to_lowercase().contains(&filter)
            })
            .collect();
        let empty = shown.is_empty().then(|| {
            small(if filter.is_empty() {
                "No changes"
            } else {
                "No matching parameters"
            })
        });
        if let Some(review) = &self.review {
            // The table is as tall as its rows. The actions stay at the bottom.
            return pane.child(
                grow(column().fill_width())
                    .child(self.review_table(review, &shown, other, cx))
                    .children(empty),
            );
        }
        let mut list = grow(column().fill_width().gap(2.).scroll_y());
        for (i, row) in shown {
            let expanded = self.expanded.as_deref() == Some(row.id);
            let (status, tone) = status(row);
            // The arrow already says Changed and a lone value says Unchanged.
            let plain = matches!(
                row.decision,
                Decision::Uncompared | Decision::Unchanged | Decision::Changed
            ) && !row.bounds_changed;
            list = list.child(
                line()
                    .fill_width()
                    .height(24.)
                    .child(name(cx, i, row, &status, expanded, offline)),
            );
            if !plain {
                list = list.child(small(status).color(tone).padding_left(2.));
            }
            match (row.other, row.saved) {
                (Some(from), Some(to)) if !expanded => {
                    list = list.child(transition(
                        cx,
                        &from.value().to_string(),
                        &to.value().to_string(),
                        row.decision != Decision::Unchanged,
                    ));
                }
                (from, to) => {
                    if let Some(from) = from {
                        list = list.child(values(other, from, expanded));
                    }
                    if let Some(to) = to {
                        list = list.child(values("Set", to, expanded));
                    }
                }
            }
            list = list.child(divider());
        }
        pane.child(list.children(empty))
    }

    /// One line per parameter. An expanded one lists its fields below it, in
    /// the same columns.
    fn review_table(
        &self,
        review: &Review,
        shown: &[(usize, &Diff<'_>)],
        other: &str,
        cx: Ui<'_, '_>,
    ) -> Element {
        let mut lines = Vec::new();
        for &(i, row) in shown {
            lines.push(Line::Parameter(i, row));
            if self.expanded.as_deref() == Some(row.id) {
                lines.extend(
                    paired(row.other, row.saved)
                        .into_iter()
                        .map(|[from, to]| Line::Field(from, to)),
                );
            }
        }
        // A row keeps its identity while filters and details move it.
        let mut id = "";
        let mut field = 0;
        let keys: Vec<rxui::Key> = lines
            .iter()
            .map(|line| match line {
                Line::Parameter(_, row) => {
                    (id, field) = (row.id, 0);
                    format!("set:{id}").into()
                }
                Line::Field(..) => {
                    field += 1;
                    format!("field-{field}:{id}").into()
                }
            })
            .collect();
        let width = |key: &'static str| {
            let set = self.widths.get(&key.into()).copied();
            set.unwrap_or(match key {
                "unit" => UNIT,
                "limits" => LIMITS,
                "status" => STATUS,
                _ => NUMBER,
            })
        };
        let sized = |key, title| TableColumn::new(key, title).width(width(key)).resizable();
        let mut columns = vec![
            TableColumn::new("parameter", "Parameter")
                .fill()
                .min_width(PARAMETER),
            sized("from", other).align(TextAlign::Right),
            sized("to", "New").align(TextAlign::Right),
            sized("unit", "Unit"),
            sized("limits", "Limits"),
            sized("status", "Status"),
        ];
        // A probe without a firmware catalog stages drafts and selects nothing.
        let action = |title: &str| {
            TableColumn::new("action", title)
                .width(ACTION)
                .align(TextAlign::Center)
        };
        if review.legacy {
            columns.push(action("Stage"));
        } else {
            columns.insert(0, action("Select"));
        }
        let inset = 2. * cx.theme().sizes().row_padding_x;
        let clipped = |key: &'static str, element: Element, text: &str| {
            if text.chars().count() as f32 * 8. > width(key) - inset {
                rxui::tooltip(
                    cx,
                    grow(element).key(key).text_overflow(TextOverflow::Ellipsis),
                    text,
                )
            } else {
                element
            }
        };
        table(cx)
            .key("sets-review-table")
            .accessibility_label("Parameter changes")
            .row_height(LINE)
            .columns(columns)
            .rows(lines.len(), |at| {
                let (i, row) = match lines[at] {
                    Line::Parameter(i, row) => (i, row),
                    Line::Field(from, to) => {
                        let mut cells = field_cells(from, to);
                        if !review.legacy {
                            cells.insert(0, small(""));
                        }
                        return cells;
                    }
                };
                let expanded = self.expanded.as_deref() == Some(row.id);
                let (status, tone) = status(row);
                let value = |key, entry: Option<&Entry>, tone: C| {
                    let text = entry.map_or_else(|| "—".into(), |e| e.value().to_string());
                    let cell = mono(text.clone()).color(tone).text_align(TextAlign::Right);
                    clipped(key, cell, &text)
                };
                let field = row.saved.or(row.other).and_then(|e| match e.fields() {
                    [only] => Some(only),
                    _ => None,
                });
                let (unit, limits) = facts(field);
                let mut cells = vec![
                    name(cx, i, row, &status, expanded, false),
                    value("from", row.other, C::TextMuted),
                    value("to", row.saved, C::Text),
                    clipped("unit", small(unit.clone()), &unit),
                    clipped("limits", small(limits.clone()), &limits),
                    clipped("status", small(status.clone()).color(tone), &status),
                ];
                let action = if row.decision == Decision::Changed {
                    decide(cx, i, row.id, review)
                } else {
                    small("")
                };
                cells.insert(if review.legacy { cells.len() } else { 0 }, action);
                cells
            })
            .row_keys(move |at| keys[at].clone())
            .on_resize(cx.listener(|app, e: &TableResizeEvent, _| {
                app.sets_mut(false).widths.insert(e.column.clone(), e.width);
            }))
            .into_element()
            // Cells clip. A focus ring inside its control stays whole.
            .theme(
                cx.theme()
                    .clone()
                    .metrics(|m| m.focus_offset = -m.focus_width),
            )
    }

    fn review_header(
        &self,
        mut pane: Element,
        tab: &Tab,
        review: &Review,
        cx: Ui<'_, '_>,
    ) -> Element {
        let session = &tab.work.session;
        let target = session.target().id.as_str();
        let set = review.desired.source.as_ref();
        let build = set.and_then(|s| s.build_id.as_deref());
        let board = session
            .firmware_identity()
            .map(|id| verlet_core::elf::hex(&id.build_id));
        let details = self.details;
        pane = pane.child(
            wrap()
                .gap(8.)
                .child(
                    small(review.desired.name.clone())
                        .color(C::Text)
                        .min_width(0.)
                        .text_overflow(TextOverflow::Ellipsis),
                )
                .child(small(target))
                // A probe without a firmware catalog can only stage drafts.
                .child(if review.legacy {
                    small("Legacy SWD · stage only").color(C::Warning)
                } else {
                    build_note(cx, build, board.as_deref(), true)
                })
                .child(spacer())
                .child(
                    flush_end(
                        quiet(if details { "Hide details" } else { "Details" }).padding_x(3.),
                        4.,
                    )
                    .key("set-details")
                    .accessibility_label("Attachment details")
                    .accessibility_expanded(details)
                    .on_click(cx.listener(|app, _, _| {
                        let sets = app.sets_mut(false);
                        sets.details = !sets.details;
                    })),
                ),
        );
        if details {
            let probe = tab
                .work
                .board
                .as_ref()
                .map_or_else(|| "mock".to_owned(), |b| b.selector.to_string());
            let duration = review.active.elapsed.unwrap_or_default().as_millis();
            let mut facts = column().fill_width().gap(2.);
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
                facts = facts.child(
                    line()
                        .fill_width()
                        .gap(6.)
                        .align_items(AlignItems::FLEX_START)
                        .child(small(name).font_size(11.).width(68.).flex_shrink(0.))
                        .child(grow(mono(value).font_size(11.).selectable(true))),
                );
            }
            pane = pane.child(facts);
        }
        if review.target_changed {
            pane = pane.child(source(&review.desired, "Different target").color(C::Warning));
        }
        if !tab.connected || !review.current(session) {
            return pane.child(small("Attachment changed. Start a new review.").color(C::Danger));
        }
        pane
    }

    /// The decision closes the dialog, below everything that it covers.
    fn review_actions(&self, tab: &Tab, review: &Review, cx: Ui<'_, '_>) -> Option<Element> {
        if review.legacy || !tab.connected || !review.current(&tab.work.session) {
            return None;
        }
        let count = review.selected.len();
        let filter = self.search.trim().to_lowercase();
        let hidden = review
            .selected
            .iter()
            .filter(|id| !id.to_lowercase().contains(&filter))
            .count();
        let mut actions = wrap().flex_shrink(0.);
        if count > 1 {
            actions =
                actions.child(small("Sequential writes can span control ticks.").color(C::Warning));
        }
        actions = actions.child(spacer());
        let write = button(format!(
            "Write {count} change{} to target",
            if count == 1 { "" } else { "s" }
        ))
        .key("set-apply")
        .font_size(12.)
        .variant(ButtonVariant::Primary)
        .disabled(count == 0 || hidden > 0 || self.busy())
        .on_click(cx.listener(|app, _, cx| app.apply_set(cx)));
        if review
            .desired
            .compare(Some(&review.active))
            .iter()
            .any(|r| review.compatible(r) && r.id.to_lowercase().contains(&filter))
        {
            actions = actions.child(
                quiet("Select compatible")
                    .key("set-compatible")
                    .padding_x(4.)
                    .on_click(cx.listener(|app, _, _| {
                        let sets = app.sets_mut(false);
                        if let Some(r) = &mut sets.review {
                            r.select_compatible(&sets.search.trim().to_lowercase());
                        }
                    })),
            );
        }
        if count != 0 {
            actions = actions.child(quiet("Clear").key("set-clear").padding_x(4.).on_click(
                cx.listener(|app, _, _| {
                    if let Some(r) = &mut app.sets_mut(false).review {
                        r.selected.clear();
                    }
                }),
            ));
        }
        if hidden > 0 {
            actions = actions.child(
                quiet(format!("Show {hidden} hidden"))
                    .key("set-show-all")
                    .padding_x(4.)
                    .color(C::Warning)
                    .accessibility_label(format!("Show {hidden} hidden selections"))
                    .on_click(cx.listener(|app, _, _| app.sets_mut(false).search.clear())),
            );
        }
        Some(actions.child(write))
    }

    fn results_pane(
        &self,
        mut pane: Element,
        tab: &Tab,
        report: &Report,
        cx: Ui<'_, '_>,
    ) -> Element {
        let n = report.verified();
        let disabled = self.busy() || !tab.connected;
        let failed = |outcome: &Outcome| {
            matches!(
                outcome,
                Outcome::Rejected | Outcome::Conflict | Outcome::Applied | Outcome::Unknown
            )
        };
        let failures = report.rows.iter().filter(|r| failed(&r.outcome)).count();
        let mut summary = wrap()
            .gap(6.)
            .child(small(format!("{n} of {} verified", report.rows.len())).color(C::Text));
        if failures > 0 {
            summary = summary.child(small(format!("{failures} need attention")).color(C::Danger));
        }
        let mut actions = Vec::new();
        if n > 0 {
            actions.push(
                quiet("Undo last apply…")
                    .key("set-undo")
                    .padding_x(4.)
                    .disabled(disabled)
                    .on_click(cx.listener(|app, _, cx| app.read_set(Purpose::Undo, cx))),
            );
        }
        if report.purpose != Purpose::Undo && report.stopped.is_some() {
            actions.push(
                quiet("Review remaining")
                    .key("set-remaining")
                    .padding_x(4.)
                    .disabled(disabled)
                    .on_click(cx.listener(|app, _, cx| app.read_set(Purpose::Remaining, cx))),
            );
        }
        // The last action ends on the edge of the dialog.
        let last = actions.pop().map(|b| flush_end(b, 5.));
        pane = pane.child(summary.child(spacer()).children(actions).children(last));
        if let Some(message) = &report.stopped {
            pane = pane.child(small(message.clone()).color(C::Warning).selectable(true));
        }
        let mut list = grow(column().fill_width().gap(2.).scroll_y());
        // Rows that need a decision lead. The rest keep their apply order.
        let ordered = report
            .rows
            .iter()
            .filter(|r| failed(&r.outcome))
            .chain(report.rows.iter().filter(|r| !failed(&r.outcome)));
        for row in ordered {
            let (label, color) = match row.outcome {
                Outcome::Verified => ("Verified", C::Success),
                Outcome::Unchanged => ("Unchanged", C::TextMuted),
                Outcome::NotSent => ("Not sent", C::TextMuted),
                Outcome::Rejected => ("Rejected", C::Danger),
                Outcome::Conflict => ("Conflict", C::Warning),
                Outcome::Applied => ("Applied · unverified", C::Warning),
                Outcome::Unknown => ("Unknown · may still apply", C::Danger),
                Outcome::Pending => ("Pending", C::TextMuted),
            };
            let id = &row.proposed.id;
            list = list
                .child(
                    line()
                        .fill_width()
                        .gap(6.)
                        .height(22.)
                        .child(grow(rxui::tooltip(
                            cx,
                            mono(id.clone())
                                .selectable(true)
                                .text_overflow(TextOverflow::Ellipsis),
                            id.clone(),
                        )))
                        .child(small(label).color(color).flex_shrink(0.)),
                )
                .child(transition(
                    cx,
                    &row.before.value().to_string(),
                    &row.proposed.value().to_string(),
                    true,
                ));
            // A verified readback equals the request. Anything else is evidence.
            if row.outcome != Outcome::Verified
                && let Some(observed) = &row.observed
            {
                list = list.child(
                    mono(format!("Observed   {observed}"))
                        .selectable(true)
                        .text_overflow(TextOverflow::Ellipsis),
                );
            }
            if let Some(message) = &row.message {
                list = list.child(small(message.clone()).color(color).selectable(true));
            }
            list = list.child(divider());
        }
        pane.child(list)
    }

    fn filter(&self, cx: Ui<'_, '_>, offline: bool, focus: rxui::FocusHandle) -> Element {
        let search = text_input(self.search.clone())
            .key("sets-search")
            .placeholder("Find parameter ID")
            .fill_width()
            .accessibility_label("Search set by parameter ID")
            .on_change(cx.listener(move |app, e: &TextChangeEvent, _| {
                app.sets_mut(offline).search = e.value.clone()
            }));
        // The offline dialog can sit above a live browser with its own search.
        if offline {
            search
        } else {
            search.focus_handle(focus)
        }
    }

    fn selection(
        &self,
        mut pane: Element,
        tab: &Tab,
        cx: Ui<'_, '_>,
        focus: rxui::FocusHandle,
    ) -> Element {
        let count = self.selected.len();
        let busy = self.busy();
        pane = pane
            .child(
                text_input(self.name.clone())
                    .key("sets-name")
                    .fill_width()
                    .accessibility_label("Baseline name")
                    .on_change(cx.listener(|app, e: &TextChangeEvent, _| {
                        app.sets_mut(false).name = e.value.clone()
                    })),
            )
            .child(
                line()
                    .fill_width()
                    .gap(4.)
                    .child(
                        quiet("Back")
                            .key("sets-back")
                            .padding_x(3.)
                            .disabled(busy)
                            .on_click(cx.listener(|app, _, _| {
                                let sets = app.sets_mut(false);
                                sets.selecting = false;
                                sets.search.clear();
                                sets.message = None;
                            })),
                    )
                    .child(spacer())
                    .child(
                        quiet(if busy {
                            "Reading…".into()
                        } else {
                            format!("Capture {count} selected")
                        })
                        .key("sets-confirm")
                        .disabled(
                            busy || !tab.connected
                                || !(1..=MAX_ROWS).contains(&count)
                                || self.name.trim().is_empty(),
                        )
                        .on_click(cx.listener(|app, _, cx| app.read_set(Purpose::Capture, cx))),
                    ),
            );
        if count > MAX_ROWS {
            pane = pane
                .child(small(format!("Select at most {MAX_ROWS} parameters")).color(C::Warning));
        }
        if let Some(p) = &self.partial {
            let n = p.doc.parameters.len();
            pane = pane
                .child(
                    small(format!("{} failed · baseline unchanged", p.errors.len()))
                        .color(C::Warning),
                )
                .child(
                    quiet(format!("Save {n} successful rows…"))
                        .key("sets-save-partial")
                        .disabled(busy || n == 0)
                        .on_click(cx.listener(|app, _, cx| {
                            app.pick_set(false, FileAction::SaveSuccessful, cx)
                        })),
                );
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
        let mut list = grow(column().fill_width().gap(4.).scroll_y());
        if groups.is_empty() {
            list = list.child(small("No matching writable parameters"));
        }
        for (i, (group, ids)) in groups.into_iter().enumerate() {
            if ids.len() > 1 {
                let selected = ids.iter().all(|id| self.selected.contains(*id));
                let items: Vec<_> = ids.iter().map(|s| s.to_string()).collect();
                list = list.child(
                    toggle(group, selected)
                        .key(format!("set-group-{i}"))
                        .disabled(busy)
                        .accessibility_label(format!("Select matching parameters in {group}"))
                        .on_click(cx.listener(move |app, _, _| {
                            let selected_ids = &mut app.sets_mut(false).selected;
                            for id in &items {
                                if selected {
                                    selected_ids.remove(id);
                                } else {
                                    selected_ids.insert(id.clone());
                                }
                            }
                        })),
                );
            }
            for id in ids {
                let selected = self.selected.contains(id);
                let key = id.to_string();
                list = list.child(
                    toggle(id, selected)
                        .key(format!("set-pick-{id}"))
                        .disabled(busy)
                        .on_click(cx.listener(move |app, _, _| {
                            let ids = &mut app.sets_mut(false).selected;
                            if selected {
                                ids.remove(&key);
                            } else {
                                ids.insert(key.clone());
                            }
                        })),
                );
                if let Some(reason) = self.partial.as_ref().and_then(|p| p.errors.get(id)) {
                    list = list.child(small(reason.clone()).color(C::Warning));
                }
            }
        }
        pane.child(self.filter(cx, false, focus)).child(list)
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
const ACTION: f32 = 54.;

/// One row of the review table.
enum Line<'a> {
    Parameter(usize, &'a Diff<'a>),
    /// A field of the expanded parameter: the compared one and the new one.
    Field(Option<&'a Field>, Option<&'a Field>),
}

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

/// The parameter, value, unit, limits and status cells of one field.
fn field_cells(from: Option<&Field>, to: Option<&Field>) -> Vec<Element> {
    let field = to.or(from);
    // Selectable text wraps when it is short of room. Scroll it instead.
    let whole = |text: String, align: TextAlign| {
        grow(line()).scroll_x().child(
            mono(text)
                .selectable(true)
                .text_align(align)
                .flex_grow(1.)
                .flex_shrink(0.),
        )
    };
    let value = |field: Option<&Field>| {
        whole(
            field.map_or_else(|| "—".into(), |f| f.value.to_string()),
            TextAlign::Right,
        )
    };
    let title = field.map_or_else(String::new, |f| {
        format!("{} · {}", f.name.as_deref().unwrap_or("Value"), f.ty)
    });
    let (unit, limits) = facts(field);
    vec![
        whole(title, TextAlign::Left).padding_left(12.),
        value(from),
        value(to),
        whole(unit, TextAlign::Left),
        whole(limits, TextAlign::Left),
        small(""),
    ]
}

fn status(row: &Diff<'_>) -> (String, C) {
    let (status, tone) = match row.decision {
        Decision::Uncompared => ("", C::TextMuted),
        Decision::Unchanged => ("Unchanged", C::TextMuted),
        Decision::Changed => ("Changed", C::Text),
        Decision::Missing => ("Missing", C::Warning),
        Decision::OnlyInComparison => ("Only in comparison", C::TextMuted),
        Decision::Incompatible => ("Incompatible type or fields", C::Warning),
        Decision::UnitChanged => ("Unit changed", C::Warning),
        Decision::OutsideLimits => ("Outside live limits", C::Warning),
        Decision::Unavailable(reason) => (reason, C::Warning),
    };
    if row.bounds_changed {
        (format!("{status} · limits changed"), C::Warning)
    } else {
        (status.to_owned(), tone)
    }
}

/// The parameter ID, which opens its details.
fn name(
    cx: Ui<'_, '_>,
    i: usize,
    row: &Diff<'_>,
    status: &str,
    expanded: bool,
    offline: bool,
) -> Element {
    let id = row.id.to_owned();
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
    let caption = line()
        .fill_width()
        .gap(4.)
        .child(icon(arrow).size(12., 12.).color(C::TextMuted))
        .child(grow(
            small(id.clone())
                .color(C::Text)
                .text_overflow(TextOverflow::Ellipsis),
        ));
    rxui::tooltip(
        cx,
        grow(row_button(24., caption).padding_x(2.))
            .key(format!("set-row-{i}"))
            .accessibility_label(format!("{id} {status}"))
            .accessibility_expanded(expanded)
            .on_click(cx.listener(move |app, _, _| {
                app.sets_mut(offline).expanded = (!expanded).then(|| id.clone())
            })),
        help,
    )
}

/// Selects a changed parameter for the write, or stages it where Verlet
/// cannot write sets.
fn decide(cx: Ui<'_, '_>, i: usize, id: &str, review: &Review) -> Element {
    let key = id.to_owned();
    if review.legacy {
        return quiet("Stage")
            .key(format!("set-stage-{i}"))
            .padding_x(4.)
            .flex_shrink(0.)
            .accessibility_label(format!("Stage {id} in editor"))
            .on_click(cx.listener(move |app, _, _| app.stage_set_entry(&key)));
    }
    let selected = review.selected.contains(id);
    toggle(if selected { "✓" } else { "" }, selected)
        .key(format!("set-select-{i}"))
        .size(20., 20.)
        .padding(0.)
        .flex_shrink(0.)
        .border(1., C::Border)
        .accessibility_label(format!("Select {id}"))
        .on_click(cx.listener(move |app, _, _| {
            if let Some(review) = &mut app.sets_mut(false).review
                && !review.selected.remove(&key)
            {
                review.selected.insert(key.clone());
            }
        }))
}

fn limits(limits: &Limits) -> String {
    match limits {
        Limits::F32(a, b) => format!("{a} to {b}"),
        Limits::U64(a, b) => format!("{a} to {b}"),
        Limits::F32Either(a, b) => format!("{a} or {b}"),
    }
}

fn wrap() -> Element {
    line().fill_width().gap(3.).wrap()
}

fn divider() -> Element {
    row()
        .fill_width()
        .height(1.)
        .flex_shrink(0.)
        .margin_y(3.)
        .background(C::Divider)
}

fn build_note(cx: Ui<'_, '_>, set: Option<&str>, other: Option<&str>, live: bool) -> Element {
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
    rxui::tooltip(
        cx,
        small(text)
            .key("set-build")
            .color(if warn { C::Warning } else { C::TextMuted }),
        help,
    )
}

fn source(doc: &Document, label: &str) -> Element {
    let source = doc.source.as_ref();
    let target = source
        .and_then(|s| s.target.as_deref())
        .unwrap_or("unknown target");
    let build = source.and_then(|s| s.build_id.as_deref());
    // Ten hex digits identify a build. The accessible text keeps all of them.
    let short = build.map_or_else(|| "no build ID".to_owned(), |id| format!("{id:.10}"));
    small(format!("{label} · {target} · {short}"))
        .text_overflow(TextOverflow::Ellipsis)
        .accessibility_description(format!("{target} · {}", build.unwrap_or("no build ID")))
}

/// Both values on one line while they fit a narrow browser pane. Longer values
/// take a line each, so neither is cut short while the other still has room.
fn transition(cx: Ui<'_, '_>, from: &str, to: &str, changed: bool) -> Element {
    let full = format!("{from} → {to}");
    let value = |text: String, tone: C| super::reading(cx, |s| mono(s).color(tone), &text, 26);
    if !changed {
        return row()
            .fill_width()
            .padding_left(2.)
            .child(value(to.to_owned(), C::TextMuted));
    }
    if full.chars().count() <= 26 {
        return line()
            .fill_width()
            .gap(6.)
            .padding_left(2.)
            .child(value(from.to_owned(), C::TextMuted))
            .child(small("→").flex_shrink(0.))
            .child(value(to.to_owned(), C::Text));
    }
    column()
        .fill_width()
        .gap(2.)
        .padding_left(2.)
        .child(value(from.to_owned(), C::TextMuted))
        .child(value(format!("→ {to}"), C::Text))
}

fn values(label: &str, entry: &Entry, expanded: bool) -> Element {
    let mut content = column().fill_width().gap(3.);
    if !expanded {
        let text = format!("{label}   {}", entry.value());
        return mono(text.clone())
            .text_overflow(TextOverflow::Ellipsis)
            .accessibility_label(text);
    }
    content = content.child(small(label));
    for f in entry.fields() {
        let limits = f
            .limits
            .as_ref()
            .map_or_else(String::new, |l| format!(" · {}", limits(l)));
        let name = f.name.as_deref().unwrap_or("Value");
        let unit = f.unit.as_deref().unwrap_or("");
        content = content
            .child(mono(format!("{name}   {} {unit}", f.value)).selectable(true))
            .child(small(format!("{}{limits}", f.ty)));
    }
    content
}
