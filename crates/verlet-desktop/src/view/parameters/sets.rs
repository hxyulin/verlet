use super::*;
use crate::parameters::sets::{
    Compare, Decision, Document, Entry, FileAction, MAX_ROWS, Purpose, Report, Review, Sets,
};
use std::collections::BTreeMap;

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
    /// A review decides about writes, so it takes the whole window. Its rows
    /// are wide enough to compare every value on one line.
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
        .width(760.)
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
        (230. + details + 44. * rows as f32).clamp(300., 480.)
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
        let mut list = grow(
            column()
                .fill_width()
                .gap(if wide { 0. } else { 2. })
                .scroll_y(),
        );
        let filter = self.search.trim().to_lowercase();
        let mut visible = false;
        for (i, row) in rows.iter().enumerate() {
            if (self.changed_only && row.unchanged()) || !row.id.to_lowercase().contains(&filter) {
                continue;
            }
            visible = true;
            let expanded = self.expanded.as_deref() == Some(row.id);
            let id = row.id.to_owned();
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
            let (status, tone) = if row.bounds_changed {
                (format!("{status} · limits changed"), C::Warning)
            } else {
                (status.to_owned(), tone)
            };
            let mut head = line()
                .fill_width()
                .gap(if wide { 8. } else { 4. })
                .height(if wide { 28. } else { 24. });
            let selectable = |review: &&Review| row.decision == Decision::Changed && !review.legacy;
            if wide && !self.review.as_ref().is_some_and(|r| selectable(&r)) {
                head = head.child(row_space(20.));
            }
            if let Some(review) = self.review.as_ref().filter(selectable) {
                let key = id.clone();
                let selected = review.selected.contains(row.id);
                head = head.child(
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
                        })),
                );
            }
            head = head.child(rxui::tooltip(
                cx,
                grow(style::name_button(row.id))
                    .key(format!("set-row-{i}"))
                    .color(C::Text)
                    .accessibility_label(format!("{} {status}", row.id))
                    .accessibility_expanded(expanded)
                    .on_click(cx.listener({
                        let id = id.clone();
                        move |app, _, _| {
                            app.sets_mut(offline).expanded = (!expanded).then(|| id.clone())
                        }
                    })),
                if status.is_empty() {
                    id.clone()
                } else {
                    format!("{id}\n{status}")
                },
            ));
            if wide {
                head = head.child(columns(cx, row.other, row.saved, &status, tone));
            }
            if self.review.as_ref().is_some_and(|r| r.legacy) && row.decision == Decision::Changed {
                let key = id.clone();
                head = head.child(
                    quiet("Stage")
                        .key(format!("set-stage-{i}"))
                        .padding_x(4.)
                        .flex_shrink(0.)
                        .accessibility_label(format!("Stage {id} in editor"))
                        .on_click(cx.listener(move |app, _, _| app.stage_set_entry(&key))),
                );
            }
            list = list.child(head);
            if wide {
                if expanded {
                    for (name, entry) in [(other, row.other), ("New", row.saved)] {
                        list = list.children(entry.map(|e| values(name, e, true).padding(8.)));
                    }
                }
                list = list.child(thin_rule());
                continue;
            }
            // The arrow already says Changed and a lone value says Unchanged.
            let plain = matches!(
                row.decision,
                Decision::Uncompared | Decision::Unchanged | Decision::Changed
            ) && !row.bounds_changed;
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
        if !visible {
            list = list.child(small(if filter.is_empty() {
                "No changes"
            } else {
                "No matching parameters"
            }));
        }
        if wide {
            // The head and its rows form one table without a gap.
            list = grow(column().fill_width())
                .child(table_head(other))
                .child(thin_rule())
                .child(list);
        }
        pane.child(list)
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

/// Column widths of the review table.
const NUMBER: f32 = 128.;
const UNIT: f32 = 72.;
const LIMITS: f32 = 104.;
const STATUS: f32 = 104.;

fn row_space(width: f32) -> Element {
    row().width(width).flex_shrink(0.)
}

fn thin_rule() -> Element {
    row()
        .fill_width()
        .height(1.)
        .flex_shrink(0.)
        .background(C::Divider)
}

fn table_head(other: &str) -> Element {
    let cell = |text: &str, width: f32| small(text).font_size(11.).width(width).flex_shrink(0.);
    line()
        .fill_width()
        .gap(8.)
        .flex_shrink(0.)
        .child(row_space(20.))
        .child(grow(small("Parameter").font_size(11.).padding_left(3.)))
        .child(cell(other, NUMBER).text_align(TextAlign::Right))
        .child(cell("New", NUMBER).text_align(TextAlign::Right))
        .child(cell("Unit", UNIT))
        .child(cell("Limits", LIMITS))
        .child(cell("Status", STATUS))
}

/// The value columns of one review row.
fn columns(
    cx: Ui<'_, '_>,
    from: Option<&Entry>,
    to: Option<&Entry>,
    status: &str,
    tone: C,
) -> Element {
    let clipped = |element: Element, width: f32, text: String| {
        let cell = element
            .width(width)
            .flex_shrink(0.)
            .text_overflow(TextOverflow::Ellipsis);
        if text.chars().count() as f32 * 8. > width {
            rxui::tooltip(cx, cell, text)
        } else {
            cell
        }
    };
    let value = |entry: Option<&Entry>, tone: C| {
        let text = entry.map_or_else(|| "—".into(), |e| e.value().to_string());
        clipped(
            mono(text.clone()).color(tone).text_align(TextAlign::Right),
            NUMBER,
            text,
        )
    };
    let field = to.or(from).and_then(|e| match e.fields() {
        [only] => Some(only),
        _ => None,
    });
    let unit = field.and_then(|f| f.unit.clone()).unwrap_or_default();
    let limits = field
        .and_then(|f| f.limits.as_ref())
        .map_or_else(String::new, limits);
    line()
        .gap(8.)
        .flex_shrink(0.)
        .child(value(from, C::TextMuted))
        .child(value(to, C::Text))
        .child(clipped(small(unit.clone()), UNIT, unit))
        .child(clipped(small(limits.clone()), LIMITS, limits))
        .child(clipped(small(status).color(tone), STATUS, status.into()))
}

fn limits(limits: &Limits) -> String {
    match limits {
        Limits::F32(a, b) => format!("{a} to {b}"),
        Limits::U64(a, b) => format!("{a} to {b}"),
        Limits::F32Either(a, b) => format!("{a} or {b}"),
    }
}

fn wrap() -> Element {
    line()
        .fill_width()
        .gap(3.)
        .layout(|style| style.flex_wrap = rxui::taffy::prelude::FlexWrap::Wrap)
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
