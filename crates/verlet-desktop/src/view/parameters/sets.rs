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
                .height(490.),
        )
        .key("compare-sets")
        .accessibility_label("Compare parameter sets")
        .width(520.)
        .on_dismiss(cx.listener(|app, _, _| app.offline_sets.show = false))
    }
}

impl Sets {
    pub(super) fn pane(
        &self,
        tab: Option<&Tab>,
        cx: Ui<'_, '_>,
        focus: rxui::FocusHandle,
    ) -> Element {
        let offline = tab.is_none();
        let busy = self.busy();
        let reviewing = self.review.is_some() || self.results;
        let mut pane = panel().background(C::Surface).padding(10.).gap(6.).child(
            line()
                .fill_width()
                .child(heading("Parameter sets"))
                .child(spacer())
                .child(
                    quiet(if reviewing {
                        "Back"
                    } else if offline {
                        "Close"
                    } else {
                        "Editor"
                    })
                    .key("sets-close")
                    .disabled(busy)
                    .on_click(cx.listener(move |app, _, _| {
                        let sets = app.sets_mut(offline);
                        if reviewing {
                            sets.results = false;
                            sets.review = None;
                            sets.message = None;
                            sets.changed_only = false;
                            sets.search.clear();
                            sets.expanded = None;
                        } else {
                            sets.show = false;
                        }
                    })),
                ),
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
                        "Applying · {} of {} complete",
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
                return self.differences(pane, &review.desired, false, cx, focus);
            }
            if self.selecting {
                return self.selection(pane, tab, cx, focus);
            }
        }
        let mut actions = line().fill_width().gap(3.).child(
            quiet("Open set…")
                .key("sets-open")
                .padding_x(3.)
                .disabled(busy)
                .on_click(
                    cx.listener(move |app, _, cx| app.pick_set(offline, FileAction::Open, cx)),
                ),
        );
        if let Some(t) = tab {
            actions = actions.child(
                quiet("Capture baseline")
                    .key("sets-capture")
                    .padding_x(3.)
                    .disabled(busy || !t.connected)
                    .on_click(cx.listener(|app, _, _| {
                        let s = app.sets_mut(false);
                        s.selecting = true;
                        s.message = None;
                        s.search.clear();
                        if s.name.is_empty() {
                            s.name = "Baseline".to_owned();
                        }
                    })),
            );
        }
        pane = pane.child(actions);
        let Some(doc) = self.current() else {
            return pane.child(small(if offline {
                "Open two sets to compare their values."
            } else {
                "Capture active values or open a saved set."
            }));
        };
        let mut title = line()
            .fill_width()
            .gap(4.)
            .child(grow(
                heading(doc.name.clone()).text_overflow(TextOverflow::Ellipsis),
            ))
            .child(
                quiet("Save as…")
                    .key("sets-save")
                    .padding_x(3.)
                    .disabled(busy)
                    .on_click(
                        cx.listener(move |app, _, cx| app.pick_set(offline, FileAction::Save, cx)),
                    ),
            );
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
        let mut compare = line().fill_width().gap(3.);
        if let Some(t) = tab {
            compare = compare.child(
                quiet(if busy { "Reading…" } else { "Read active" })
                    .key("sets-read")
                    .padding_x(3.)
                    .disabled(busy || !t.connected)
                    .on_click(cx.listener(|app, _, cx| app.read_set(Purpose::Compare, cx))),
            );
        }
        compare = compare.child(
            quiet("Compare file…")
                .key("sets-compare")
                .padding_x(3.)
                .disabled(busy)
                .on_click(
                    cx.listener(move |app, _, cx| app.pick_set(offline, FileAction::Compare, cx)),
                ),
        );
        pane = pane.child(compare);
        if let Some(t) = tab {
            let mut row = line().fill_width().gap(3.);
            if self.opened.is_some() {
                row = row.child(
                    quiet("Review set")
                        .key("set-review")
                        .disabled(busy || !t.connected)
                        .on_click(cx.listener(|app, _, cx| app.read_set(Purpose::Apply, cx))),
                );
            }
            if self.baseline.is_some() {
                row = row.child(
                    quiet("Restore baseline…")
                        .key("set-restore")
                        .disabled(busy || !t.connected)
                        .on_click(cx.listener(|app, _, cx| app.read_set(Purpose::Restore, cx))),
                );
            }
            pane = pane.child(row);
            if self.report.is_some() {
                pane = pane.child(
                    quiet("Last apply")
                        .key("set-results")
                        .disabled(busy)
                        .on_click(cx.listener(|app, _, _| app.sets_mut(false).results = true)),
                );
            }
        }
        if let Some(other) = &self.comparison {
            let label = other.elapsed.map_or_else(
                || other.doc.name.clone(),
                |d| format!("Last read · {} ms", d.as_millis()),
            );
            pane = pane.child(source(&other.doc, &label));
            let a = doc.source.as_ref();
            let b = other.doc.source.as_ref();
            let target = a.and_then(|s| s.target.as_ref()) != b.and_then(|s| s.target.as_ref());
            let (build, same_build) = match (
                a.and_then(|s| s.build_id.as_ref()),
                b.and_then(|s| s.build_id.as_ref()),
            ) {
                (Some(a), Some(b)) if a == b => ("Same build", true),
                (Some(_), Some(_)) => ("Different build", false),
                _ => ("Build unconfirmed", false),
            };
            let note = if target {
                format!("Target differs · {build}")
            } else {
                build.into()
            };
            pane = pane.child(small(note).color(if target || !same_build {
                C::Warning
            } else {
                C::TextMuted
            }));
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
        if comparison.is_some() {
            let changed = rows.iter().filter(|row| !row.unchanged()).count();
            pane = pane.child(
                line()
                    .gap(3.)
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
                    ),
            );
        }
        pane = pane.child(self.filter(cx, offline, focus));
        let mut list = grow(column().fill_width().gap(4.).scroll_y());
        let filter = self.search.trim().to_lowercase();
        let mut visible = false;
        for (i, row) in rows.iter().enumerate() {
            if (self.changed_only && row.unchanged()) || !row.id.to_lowercase().contains(&filter) {
                continue;
            }
            visible = true;
            let expanded = self.expanded.as_deref() == Some(row.id);
            let id = row.id.to_owned();
            let status = match row.decision {
                Decision::Uncompared => "",
                Decision::Unchanged => "Unchanged",
                Decision::Changed => "Changed",
                Decision::Missing => "Missing",
                Decision::OnlyInComparison => "Only in comparison",
                Decision::Incompatible => "Incompatible type or fields",
                Decision::UnitChanged => "Unit changed",
                Decision::OutsideLimits => "Outside live limits",
                Decision::Unavailable(reason) => reason,
            };
            let status = if row.bounds_changed {
                format!("{status} · limits changed")
            } else {
                status.to_owned()
            };
            if let Some(review) = &self.review
                && row.decision == Decision::Changed
            {
                let key = id.clone();
                if review.legacy {
                    list = list.child(
                        quiet("Stage in editor")
                            .key(format!("set-stage-{i}"))
                            .accessibility_label(format!("Stage {id} in editor"))
                            .on_click(cx.listener(move |app, _, _| app.stage_set_entry(&key))),
                    );
                } else {
                    let selected = review.selected.contains(row.id);
                    list = list.child(
                        toggle(if selected { "Selected" } else { "Select" }, selected)
                            .key(format!("set-select-{i}"))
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
            }
            list = list.child(
                quiet(row.id)
                    .key(format!("set-row-{i}"))
                    .fill_width()
                    .accessibility_label(format!("{} {status}", row.id))
                    .accessibility_expanded(expanded)
                    .on_click(cx.listener(move |app, _, _| {
                        app.sets_mut(offline).expanded = (!expanded).then(|| id.clone())
                    })),
            );
            if !status.is_empty() {
                list = list.child(small(status).color(if row.unchanged() {
                    C::TextMuted
                } else {
                    C::Text
                }));
            }
            if let Some(other) = row.other {
                let live = comparison.is_some_and(|c| c.elapsed.is_some());
                list = list.child(values(
                    if live { "Active" } else { "Other" },
                    other,
                    expanded,
                ));
            }
            if let Some(saved) = row.saved {
                list = list.child(values("Set", saved, expanded));
            }
            list = list.child(rule());
        }
        if !visible {
            list = list.child(small(if filter.is_empty() {
                "No changes"
            } else {
                "No matching parameters"
            }));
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
        pane =
            pane.child(heading(review.desired.name.clone()).text_overflow(TextOverflow::Ellipsis));
        if let Some(board) = &tab.work.board {
            pane = pane.child(small(format!("{target} · {}", board.selector)).selectable(true));
        } else {
            pane = pane.child(small(format!("{target} · mock")));
        }
        let duration = review.active.elapsed.unwrap_or_default().as_millis();
        let build = if review.legacy {
            "Legacy SWD · stage only"
        } else if review.same_build {
            "Same build"
        } else if session.firmware_identity().is_some()
            && review
                .desired
                .source
                .as_ref()
                .is_some_and(|s| s.build_id.is_some())
        {
            "Different build"
        } else {
            "Build unconfirmed"
        };
        pane = pane.child(small(format!("{build} · read in {duration} ms")).color(
            if review.same_build {
                C::TextMuted
            } else {
                C::Warning
            },
        ));
        if review.target_changed {
            pane = pane.child(source(&review.desired, "Different target").color(C::Warning));
        }
        if !tab.connected || !review.current(session) {
            return pane.child(small("Attachment changed. Start a new review.").color(C::Danger));
        }
        if review.legacy {
            return pane;
        }
        let count = review.selected.len();
        let filter = self.search.trim().to_lowercase();
        let hidden = review
            .selected
            .iter()
            .filter(|id| !id.to_lowercase().contains(&filter))
            .count();
        let mut actions = line().fill_width().gap(3.);
        if review
            .desired
            .compare(Some(&review.active))
            .iter()
            .any(|r| review.compatible(r) && r.id.to_lowercase().contains(&filter))
        {
            actions = actions.child(
                quiet("Select compatible")
                    .key("set-compatible")
                    .padding_x(3.)
                    .on_click(cx.listener(|app, _, _| {
                        let sets = app.sets_mut(false);
                        if let Some(r) = &mut sets.review {
                            r.select_compatible(&sets.search.trim().to_lowercase());
                        }
                    })),
            );
        }
        if count != 0 {
            actions = actions.child(quiet("Clear").key("set-clear").padding_x(3.).on_click(
                cx.listener(|app, _, _| {
                    if let Some(r) = &mut app.sets_mut(false).review {
                        r.selected.clear();
                    }
                }),
            ));
        }
        if hidden > 0 {
            pane = pane.child(
                quiet(format!("Show {hidden} hidden selections"))
                    .key("set-show-all")
                    .on_click(cx.listener(|app, _, _| app.sets_mut(false).search.clear())),
            );
        }
        if count > 1 {
            pane = pane.child(small("Sequential writes can span control ticks.").color(C::Warning));
        }
        pane.child(actions).child(
            button(format!(
                "Apply {count} change{}",
                if count == 1 { "" } else { "s" }
            ))
            .key("set-apply")
            .disabled(count == 0 || hidden > 0 || self.busy())
            .on_click(cx.listener(|app, _, cx| app.apply_set(cx))),
        )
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
        pane = pane.child(heading(format!("{n} of {} verified", report.rows.len())));
        if let Some(message) = &report.stopped {
            pane = pane.child(small(message.clone()).color(C::Warning));
        }
        if n > 0 {
            pane = pane.child(
                quiet("Undo last apply…")
                    .key("set-undo")
                    .disabled(disabled)
                    .on_click(cx.listener(|app, _, cx| app.read_set(Purpose::Undo, cx))),
            );
        }
        if report.purpose != Purpose::Undo && report.stopped.is_some() {
            pane = pane.child(
                quiet("Review remaining")
                    .key("set-remaining")
                    .disabled(disabled)
                    .on_click(cx.listener(|app, _, cx| app.read_set(Purpose::Remaining, cx))),
            );
        }
        let mut list = grow(column().fill_width().gap(4.).scroll_y());
        for row in &report.rows {
            let (label, color) = match row.outcome {
                Outcome::Verified => ("Verified", C::Success),
                Outcome::Unchanged => ("Unchanged", C::TextMuted),
                Outcome::NotSent => ("Not sent", C::TextMuted),
                Outcome::Rejected => ("Rejected", C::Warning),
                Outcome::Conflict => ("Conflict", C::Warning),
                Outcome::Applied => ("Applied · unverified", C::Warning),
                Outcome::Unknown => ("Unknown · may still apply", C::Danger),
                Outcome::Pending => ("Pending", C::TextMuted),
            };
            list = list
                .child(mono(row.proposed.id.clone()).selectable(true))
                .child(small(label).color(color))
                .child(values("Before", &row.before, false))
                .child(values("Requested", &row.proposed, false));
            if let Some(observed) = &row.observed {
                list = list.child(mono(format!("Observed   {observed}")).selectable(true));
            }
            if let Some(message) = &row.message {
                list = list.child(small(message.clone()).selectable(true));
            }
            list = list.child(rule());
        }
        pane.child(list)
    }

    fn filter(&self, cx: Ui<'_, '_>, offline: bool, focus: rxui::FocusHandle) -> Element {
        text_input(self.search.clone())
            .key("sets-search")
            .placeholder("Find parameter ID")
            .focus_handle(focus)
            .fill_width()
            .accessibility_label("Search set by parameter ID")
            .on_change(cx.listener(move |app, e: &TextChangeEvent, _| {
                app.sets_mut(offline).search = e.value.clone()
            }))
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

fn source(doc: &Document, label: &str) -> Element {
    let source = doc.source.as_ref();
    let target = source
        .and_then(|s| s.target.as_deref())
        .unwrap_or("Unknown target");
    let build = source
        .and_then(|s| s.build_id.as_deref())
        .unwrap_or("unverified");
    small(format!("{label} · {target} · {build:.10}"))
        .text_overflow(TextOverflow::Ellipsis)
        .accessibility_description(format!("{target} · {build}"))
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
        let limits = match f.limits {
            Some(Limits::F32(a, b)) => format!(" · {a} to {b}"),
            Some(Limits::U64(a, b)) => format!(" · {a} to {b}"),
            Some(Limits::F32Either(a, b)) => format!(" · {a} or {b}"),
            None => String::new(),
        };
        let name = f.name.as_deref().unwrap_or("Value");
        let unit = f.unit.as_deref().unwrap_or("");
        content = content
            .child(mono(format!("{name}   {} {unit}", f.value)).selectable(true))
            .child(small(format!("{}{limits}", f.ty)));
    }
    content
}
