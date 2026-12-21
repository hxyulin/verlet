mod sets;
use super::*;
use verlet_inspect::Outcome;

impl Tab {
    pub(super) fn parameter_browser(&self, cx: Ui<'_, '_>, focus: rxui::FocusHandle) -> Element {
        let p = &self.parameters;
        if p.sets.show {
            return p.sets.pane(Some(self), cx, focus);
        }
        let search = p.search.trim().to_lowercase();
        let mut list = grow(column().fill_width().gap(6.).scroll_y());
        let mut found = false;
        for (index, r) in p.rows.iter().enumerate() {
            let info = &r.spec.info;
            if !info.path.to_lowercase().contains(&search)
                && !info.id.to_lowercase().contains(&search)
                && !info.fields.iter().any(|f| {
                    f.field
                        .as_ref()
                        .is_some_and(|n| n.to_lowercase().contains(&search))
                })
            {
                continue;
            }
            found = true;
            let expanded = p.expanded == Some(index);
            let count = (0..r.draft.len()).filter(|&i| r.dirty(i)).count();
            let mut title = line().fill_width().gap(3.).child(grow(
                quiet(info.path.clone())
                    .key(format!("param-{index}"))
                    .padding_x(1.)
                    .accessibility_label(format!("Parameter {}", info.id))
                    .on_click(cx.listener(move |app, _, cx| {
                        if expanded {
                            app.active().parameters.expanded = None
                        } else {
                            app.read_parameter(index, cx)
                        }
                    })),
            ));
            if expanded {
                title = title.child(
                    quiet("Refresh")
                        .padding_x(1.)
                        .key("param-refresh")
                        .disabled(!self.connected || r.busy() || info.fields.is_empty())
                        .on_click(cx.listener(move |app, _, cx| app.read_parameter(index, cx))),
                );
            } else if count > 0 {
                title = title.child(small(format!("{count} edits")).color(C::Warning));
            } else if !r.draft.is_empty() {
                title = title.child(grow(
                    mono(
                        (0..r.draft.len())
                            .map(|i| r.active(i))
                            .collect::<Vec<_>>()
                            .join(", "),
                    )
                    .text_overflow(TextOverflow::Ellipsis),
                ));
            }
            list = list.child(title);
            if !expanded {
                continue;
            }
            let editable = info.read_only.is_none();
            let stale = r.needs_refresh(&self.work.session);
            let blocked = !self.connected || r.busy();
            if editable && info.write_binding.as_deref() == Some("debug-ram") {
                list = list
                    .child(small("Direct RAM · bypasses firmware validation").color(C::Warning));
            }
            if let Some(reason) = &info.read_only {
                list = list.child(small(format!("Read only · {reason}")));
            }
            if !r.draft.is_empty() {
                let mut header = line()
                    .fill_width()
                    .gap(4.)
                    .child(spacer())
                    .child(small(if stale { "Last read" } else { "Active" }).width(58.));
                if editable {
                    header = header.child(small("Draft").width(78.))
                }
                list = list.child(header);
                for (i, f) in info.fields.iter().enumerate() {
                    let name = f.field.as_deref().unwrap_or("Value");
                    let tag = if r.changed(i) || r.dirty(i) {
                        C::Warning
                    } else {
                        C::Text
                    };
                    let mut values = line()
                        .gap(4.)
                        .fill_width()
                        .child(grow(
                            mono(name).color(tag).text_overflow(TextOverflow::Ellipsis),
                        ))
                        .child(rxui::tooltip(
                            cx,
                            mono(r.active(i))
                                .width(58.)
                                .selectable(true)
                                .text_overflow(TextOverflow::Ellipsis),
                            r.active(i),
                        ));
                    let mut detail = f.ty.clone();
                    if let Some(unit) = &f.unit {
                        detail.push_str(&format!(" · {unit}"));
                    }
                    if let Some([a, b]) = &f.limits {
                        detail.push_str(&format!(" · {a} to {b}"))
                    }
                    if let Some([a, b]) = &f.choices {
                        detail.push_str(&format!(" · {a} or {b}"));
                    }
                    if let Some(choices) = f.choices.as_ref().filter(|_| editable) {
                        let mut options = line().width(78.).gap(2.);
                        for (n, choice) in choices.iter().enumerate() {
                            let value = choice.to_string();
                            options = options.child(grow(
                                toggle(&value, r.draft[i] == value)
                                    .key(format!("param-{index}-{i}-{n}"))
                                    .padding_x(2.)
                                    .disabled(blocked)
                                    .accessibility_label(format!(
                                        "{} {name} draft {value}",
                                        info.id
                                    ))
                                    .accessibility_description(detail.clone())
                                    .on_click(cx.listener(move |app, _, _| {
                                        let row = &mut app.active().parameters.rows[index];
                                        row.draft[i].clone_from(&value);
                                        row.error = None;
                                    })),
                            ));
                        }
                        values = values.child(options);
                    } else if editable {
                        values = values.child(
                            text_input(r.draft[i].clone())
                                .key(format!("param-{index}-{i}"))
                                .width(78.)
                                .disabled(blocked)
                                .accessibility_label(format!("{} {name} draft", info.id))
                                .accessibility_description(detail.clone())
                                .on_change(cx.listener(move |app, e: &TextChangeEvent, _| {
                                    let row = &mut app.active().parameters.rows[index];
                                    row.draft[i] = e.value.clone();
                                    row.error = None;
                                })),
                        );
                    }
                    list = list.child(values);
                    list = if editable && !r.valid(i) {
                        list.child(small(format!("Expected {detail}")).color(C::Danger))
                    } else {
                        list.child(small(detail).font_size(11.))
                    };
                    if r.changed(i) {
                        list = list
                            .child(small(format!("{name} changed on target")).color(C::Warning));
                    }
                    if r.overlapping(i) {
                        let mut choices = line().gap(2.);
                        for (keep, title) in [(true, "Keep draft"), (false, "Use active")] {
                            choices = choices.child(
                                quiet(title)
                                    .padding_x(3.)
                                    .disabled(blocked)
                                    .key(format!("param-resolve-{i}-{keep}"))
                                    .on_click(cx.listener(move |app, _, _| {
                                        app.active().parameters.rows[index].resolve(i, keep)
                                    })),
                            );
                        }
                        list = list.child(choices);
                    }
                }
                if editable {
                    let submit = if r.conflict() {
                        button("Rebase")
                            .key("param-rebase")
                            .disabled(blocked || (0..r.draft.len()).any(|i| r.overlapping(i)))
                            .on_click(cx.listener(move |app, _, _| {
                                app.active().parameters.rows[index].rebase()
                            }))
                    } else {
                        button("Apply")
                            .key("param-apply")
                            .disabled(blocked || stale || !r.can_apply())
                            .on_click(cx.listener(move |app, _, cx| app.apply_parameter(index, cx)))
                    };
                    list = list.child(
                        line().fill_width().child(grow(submit)).child(
                            quiet("Discard")
                                .key("param-discard")
                                .disabled(blocked || count == 0)
                                .on_click(cx.listener(move |app, _, _| {
                                    app.active().parameters.rows[index].discard()
                                })),
                        ),
                    );
                    if r.can_restore() {
                        list = list.child(
                            quiet("Restore previous")
                                .key("param-restore")
                                .disabled(blocked || stale)
                                .on_click(cx.listener(move |app, _, _| {
                                    app.active().parameters.rows[index].restore()
                                })),
                        );
                    }
                }
            }
            if let Some(error) = &r.error {
                list = list.child(small(error.clone()).color(C::Danger));
            } else if let Some(a) = r.last().filter(|a| a.outcome == Outcome::Pending) {
                list = list.child(small(format!("Applying {}", a.proposed)).color(C::Warning));
            } else if r.busy() {
                list = list.child(small("Pending…"));
            } else if let Some(a) = r.last() {
                let (message, color) = match a.outcome {
                    Outcome::Pending => ("Pending…", C::TextMuted),
                    Outcome::Verified => ("Verified", C::Success),
                    Outcome::Applied if a.observed.is_none() => {
                        ("Applied · readback failed", C::Warning)
                    }
                    Outcome::Applied => ("Applied · readback differs", C::Warning),
                    Outcome::NotSent => ("Not sent", C::Warning),
                    Outcome::Conflict => ("Not sent · conflict", C::Warning),
                    Outcome::Rejected => ("Rejected", C::Danger),
                    Outcome::Unknown => ("Outcome unknown", C::Warning),
                    Outcome::Unchanged => ("Unchanged", C::TextMuted),
                };
                list = list.child(small(format!("Last apply · {message}")).color(color));
                if matches!(a.outcome, Outcome::Applied | Outcome::Unknown) {
                    list = list.child(small(format!("Requested {}", a.proposed)));
                }
                if let Some(reason) = &a.message {
                    list = list.child(small(reason.clone()))
                }
            }
            if stale && editable && self.connected {
                list = list.child(small("Refresh before applying again."))
            }
        }
        if !found {
            list = list.child(small("No matching parameters"))
        }
        let mut header = line()
            .gap(4.)
            .fill_width()
            .child(heading("Parameters"))
            .child(
                quiet("Sets")
                    .key("parameter-sets")
                    .padding_x(2.)
                    .accessibility_label("Parameter sets")
                    .on_click(cx.listener(|app, _, _| app.active().parameters.sets.show = true)),
            )
            .child(spacer())
            .child(
                quiet("Signals")
                    .key("param-signals")
                    .padding_x(2.)
                    .on_click(cx.listener(|app, _, _| app.active().parameters.show = false)),
            );
        header = header.child(browser_button(cx));
        let mut pane = panel()
            .background(C::Surface)
            .padding(10.)
            .gap(7.)
            .child(header);
        if !self.connected {
            pane = pane.child(small("Disconnected"))
        } else if self.work.frozen {
            pane = pane.child(small("Live parameters · plot frozen").color(C::Warning))
        }
        pane.child(
            text_input(p.search.clone())
                .key("param-search")
                .placeholder("Find parameter")
                .focus_handle(focus)
                .fill_width()
                .accessibility_label("Search parameters")
                .on_change(cx.listener(|app, e: &TextChangeEvent, _| {
                    app.active().parameters.search = e.value.clone()
                })),
        )
        .child(list)
    }
}
