//! The editor of one complete record, inside the Browser details. Typing
//! changes a local draft. Only Apply sends a value.
mod sets;
use super::*;
use verlet_inspect::Outcome;

impl Tab {
    pub(super) fn parameter_editor(
        &self,
        cx: Ui<'_, '_>,
        mut list: Element,
        index: usize,
    ) -> Element {
        let r = &self.parameters.rows[index];
        let info = &r.spec.info;
        if let Some(reason) = &info.read_only {
            list = list.child(small(format!("Read only · {reason}")));
        }
        let editable = info.read_only.is_none();
        let stale = r.needs_refresh(&self.work.session);
        let blocked = !self.connected || r.busy();
        if r.open && self.work.frozen {
            list = list.child(small("Live parameters · plot frozen").color(C::Warning))
        }
        if r.open && editable && info.write_binding.as_deref() == Some("debug-ram") {
            list = list.child(small("Direct RAM · bypasses firmware validation").color(C::Warning));
        }
        if r.open && !r.draft.is_empty() {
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
                                .accessibility_label(format!("{} {name} draft {value}", info.id))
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
                    list = list.child(small(format!("{name} changed on target")).color(C::Warning));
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
        }
        if r.open {
            let mut actions = line().fill_width().gap(4.);
            if editable && r.conflict() {
                actions = actions.child(
                    grow(button("Rebase"))
                        .key("param-rebase")
                        .disabled(blocked || (0..r.draft.len()).any(|i| r.overlapping(i)))
                        .on_click(cx.listener(move |app, _, _| {
                            app.active().parameters.rows[index].rebase()
                        })),
                );
            } else if editable {
                actions = actions.child(
                    grow(button("Apply"))
                        .key("param-apply")
                        .variant(ButtonVariant::Primary)
                        .disabled(blocked || stale || !r.can_apply())
                        .on_click(cx.listener(move |app, _, cx| app.apply_parameter(index, cx))),
                );
            }
            actions = actions
                .child(
                    quiet("Refresh")
                        .padding_x(4.)
                        .key("param-refresh")
                        .disabled(blocked || info.fields.is_empty())
                        .on_click(cx.listener(move |app, _, cx| app.read_parameter(index, cx))),
                )
                .child(
                    // Both leave the editor. Only a draft has something to lose.
                    quiet(if r.edits() > 0 { "Discard" } else { "Close" })
                        .padding_x(4.)
                        .key("param-discard")
                        .disabled(r.busy())
                        .on_click(cx.listener(move |app, _, cx| {
                            let row = &mut app.active().parameters.rows[index];
                            row.discard();
                            row.open = false;
                            let _ = app.active().details_focus.clone().focus(cx);
                        })),
                );
            list = list.child(actions);
            if editable && r.can_restore() {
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
        if r.open && stale && editable && self.connected {
            list = list.child(small("Refresh before applying again."))
        }
        list
    }
}
