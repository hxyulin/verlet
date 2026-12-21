use super::{C, Ui, grow, heading, line, quiet, small, spacer};
use crate::{
    Desk,
    workspace::{Active, Destination, Preview},
};
use rxui::{
    ButtonVariant, Element, IntoElement, Overlay, TextChangeEvent, TextOverflow, button, column,
    modal, text_input,
};

impl Desk {
    pub(super) fn workspace_dialog(&self, cx: Ui<'_, '_>) -> Overlay {
        let state = &self.dashboard;
        let busy = self.opening.is_some() || state.saving.is_some();
        let title = if state.confirm_share.is_some() {
            "Share this tab locally?"
        } else if state.disconnect.is_some() {
            "Disconnect session"
        } else if state.rebind.is_some() {
            "Rebind signal"
        } else if state.preview.is_some() {
            "Review bindings"
        } else if state.loaded.is_some() {
            "Choose source"
        } else {
            "Workspace"
        };
        let mut content = column().fill_width().padding(12.).gap(12.).child(
            super::dialog_header()
                .child(heading(title))
                .child(spacer())
                .child(
                    quiet("Close")
                        .key("cancel-workspace")
                        .disabled(busy)
                        .on_click(cx.listener(|app, _, _| app.close_dashboard())),
                ),
        );
        if let Some(id) = state.confirm_share {
            content = content
                .child(small(
                    "Local apps running as you can read this tab’s formulas,",
                ))
                .child(small(
                    "visible chart history and live watches, even while frozen.",
                ))
                .child(small("An assistant may send this data to its provider."))
                .child(
                    button("Start sharing")
                        .key("confirm-share")
                        .on_click(cx.listener(move |app, _, _| {
                            app.dashboard.confirm_share = None;
                            if let Err(e) = app.start_sharing(id) {
                                app.dashboard.message = Some(e)
                            } else {
                                app.close_dashboard();
                            }
                        })),
                );
        } else if let Some(sid) = state.disconnect {
            content = content.child(small(format!(
                "Session {sid} will stop in all of these tabs."
            )));
            for (i, t) in self
                .tabs
                .iter()
                .enumerate()
                .filter(|(_, t)| t.work.id == sid)
            {
                content = content.child(small(format!(
                    "{}   {}",
                    i + 1,
                    t.work.charts.document.name().unwrap_or("Untitled")
                )));
            }
            content = content.child(button("Disconnect all").on_click(cx.listener(
                move |app, _, _| {
                    app.disconnect(sid);
                    app.close_dashboard();
                },
            )));
        } else if busy {
            content = content.child(small(if state.saving.is_some() {
                "Saving workspace…"
            } else {
                "Opening…"
            }));
        } else if let Some(review) = &state.preview {
            content = content.child(self.review(cx, review));
        } else if let Some(loaded) = &state.loaded {
            let file = &loaded.file;
            content = content
                .child(heading(file.name.clone()))
                .child(small(format!(
                    "{} charts   ·   {} signals   ·   {}",
                    file.charts.len(),
                    file.signals.len(),
                    file.sources[0].target.as_deref().unwrap_or("Any target")
                )));
            if let Some(source) = self.board() {
                let (name, disabled) = match source {
                    Active::Live(w) => (
                        format!("Session {} / {}", w.session.target().id, w.id),
                        !self.tabs[self.current].connected,
                    ),
                    Active::Replay(p) => (format!("Recording {}", p.name), false),
                };
                content = content.child(
                    button(name)
                        .key("bind-active")
                        .disabled(disabled)
                        .on_click(cx.listener(|app, _, _| app.preview_active())),
                );
            }
            if let Some(path) = state.suggested.clone() {
                content = content.child(
                    button(format!(
                        "Open {}",
                        path.file_name().unwrap_or_default().to_string_lossy()
                    ))
                    .on_click(
                        cx.listener(move |app, _, cx| app.load_dashboard(path.clone(), true, cx)),
                    ),
                );
            }
            content = content.child(
                button("Locate recording…")
                    .key("locate-recording")
                    .on_click(cx.listener(|app, _, cx| app.choose_dashboard(true, cx))),
            );
            #[cfg(any(feature = "mock", test))]
            {
                content = content.child(quiet("New demo session").key("bind-demo").on_click(
                    cx.listener(|app, _, _| {
                        let result = crate::open_demo(&app.runtime).and_then(|session| {
                            app.dashboard.demo = session.id();
                            crate::Workspace::empty(session).map(Destination::Live)
                        });
                        app.preview_source(result);
                    }),
                ));
            }
        } else {
            let mut appearance = line()
                .fill_width()
                .child(small("Appearance"))
                .child(spacer());
            use rxui::ThemeMode;
            for (mode, title) in [
                (Some(ThemeMode::System), "System"),
                (Some(ThemeMode::Light), "Light"),
                (Some(ThemeMode::Dark), "Dark"),
                (None, "High contrast"),
            ] {
                appearance = appearance.child(
                    super::toggle(title, self.appearance == mode)
                        .key(format!("appearance-{title}"))
                        .on_click(cx.listener(move |app, _, cx| {
                            let result = match mode {
                                Some(mode) => cx.set_theme_mode(mode),
                                None => cx.set_theme(rxui::Theme::high_contrast()),
                            };
                            match result {
                                Ok(()) => app.appearance = mode,
                                Err(error) => app.dashboard.message = Some(error.to_string()),
                            }
                        })),
                );
            }
            content = content.child(appearance);
            if let Some(b) = self.bench() {
                let path = b.loaded.path.clone();
                content = content
                    .child(small(path.display().to_string()).text_overflow(TextOverflow::Ellipsis))
                    .child(
                        line()
                            .child(button("Save").key("save-workspace").on_click(
                                cx.listener(move |app, _, cx| app.save_dashboard(path.clone(), cx)),
                            ))
                            .child(
                                quiet("Save as…")
                                    .key("save-as")
                                    .on_click(cx.listener(|app, _, cx| app.save_dashboard_as(cx))),
                            )
                            .child(quiet("Use recording…").key("bench-replay").on_click(
                                cx.listener(|app, _, _| {
                                    if let Some(b) = app.bench() {
                                        let l = b.loaded.clone();
                                        app.dashboard.suggested = l.suggested_recording();
                                        app.dashboard.loaded = Some(l);
                                    }
                                }),
                            )),
                    );
            }
            if let Some(board) = self.board() {
                let doc = &board.charts().document;
                let path = doc.loaded.as_ref().map(|l| l.path.clone());
                content = content.child(
                    small(
                        path.as_ref()
                            .map_or_else(|| "Untitled".into(), |p| p.display().to_string()),
                    )
                    .text_overflow(TextOverflow::Ellipsis),
                );
                let mut controls = line()
                    .fill_width()
                    .child(
                        button("Save")
                            .key("save-workspace")
                            .variant(ButtonVariant::Primary)
                            .on_click(cx.listener({
                                let path = path.clone();
                                move |app, _, cx| {
                                    if let Some(p) = &path {
                                        app.save_dashboard(p.clone(), cx)
                                    } else {
                                        app.save_dashboard_as(cx)
                                    }
                                }
                            })),
                    )
                    .child(
                        quiet("Save as…")
                            .key("save-as")
                            .on_click(cx.listener(|app, _, cx| app.save_dashboard_as(cx))),
                    );
                if let Some(path) = path {
                    controls = controls
                        .child(quiet("Reload").on_click(cx.listener(move |app, _, cx| {
                            app.load_dashboard(path.clone(), false, cx)
                        })))
                        .child(
                            quiet("Rebind…")
                                .disabled(
                                    matches!(board, Active::Live(w) if w.board.is_none())
                                        && !self.tabs[self.current].connected,
                                )
                                .on_click(cx.listener(|app, _, cx| app.review_workspace(cx))),
                        );
                }
                let span = board.span().clamp(100_000, 10_000_000);
                content = content.child(controls).child(
                    quiet(format!("Use {:.3} s as default view", span as f64 / 1e6))
                        .key("default-view")
                        .on_click(cx.listener(move |app, _, _| {
                            if let Some(d) = app.document_mut() {
                                d.default_span = Some(span);
                            }
                            app.dashboard.message =
                                Some("Default view updated. Save to keep it.".into());
                        })),
                );
            }
            let mut actions = line().fill_width().child(
                button("Open workspace…")
                    .key("open-workspace")
                    .on_click(cx.listener(|app, _, cx| app.choose_dashboard(false, cx))),
            );
            if let Some(id) = self.selected_view_id() {
                let shared = self.selected_grant().is_some();
                actions = actions
                    .child(spacer())
                    .child(
                        quiet(if shared {
                            "Stop sharing"
                        } else {
                            "Share this tab locally"
                        })
                        .key("share-tab")
                        .on_click(cx.listener(move |app, _, _| {
                            if app.selected_view_id() != Some(id) {
                                return;
                            }
                            if shared {
                                app.stop_sharing();
                            } else {
                                app.dashboard.confirm_share = Some(id);
                            }
                        })),
                    )
                    .child(
                        quiet("Copy snapshot")
                            .key("copy-snapshot")
                            .accessibility_description(
                                "Copy this view's chart and watch data as JSON",
                            )
                            .on_click(cx.listener(move |app, _, cx| {
                                let result = app.selected_snapshot_json(id).and_then(|text| {
                                    cx.write_clipboard_text(text).map_err(|e| e.to_string())
                                });
                                app.dashboard.message = Some(match result {
                                    Ok(()) => "Copied snapshot as JSON".into(),
                                    Err(e) => format!("Could not copy snapshot. {e}"),
                                });
                            })),
                    );
            }
            content = content.child(actions);
        }
        if let Some(message) = &state.message {
            content = content.child(small(message.clone()).color(C::Text).selectable(true));
        }
        modal(content)
            .accessibility_label(title)
            .key("dashboard")
            .width(540.)
            .on_dismiss(cx.listener(|app, _, _| {
                if app.opening.is_none() && app.dashboard.saving.is_none() {
                    app.close_dashboard();
                }
            }))
    }

    fn review(&self, cx: Ui<'_, '_>, review: &Preview) -> Element {
        let mut body = column()
            .fill_width()
            .gap(8.)
            .child(heading(review.loaded.file.name.clone()))
            .child(small(review.target.name()));
        if !review.loaded.file.derived.is_empty() {
            let keys = review
                .loaded
                .file
                .derived
                .keys()
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            body = body
                .child(small(format!("Formulas · {keys}")).text_overflow(TextOverflow::Ellipsis));
        }
        let mut list = column().fill_width().max_height(300.).scroll_y().gap(4.);
        if let Some(i) = self.dashboard.rebind {
            let query = self.dashboard.query.to_lowercase();
            body = body.child(
                text_input(self.dashboard.query.clone())
                    .accessibility_label("Search compatible fields")
                    .placeholder("Search compatible fields")
                    .fill_width()
                    .on_change(cx.listener(|app, e: &TextChangeEvent, _| {
                        app.dashboard.query = e.value.clone()
                    })),
            );
            if review.matches[i].choice.is_ok() {
                list = list.child(
                    quiet("Leave unresolved")
                        .key("unbind")
                        .fill_width()
                        .on_click(cx.listener(move |app, _, _| {
                            if let Some(p) = &mut app.dashboard.preview {
                                p.matches[i].choice = Err("Skipped during binding".into());
                            }
                            app.dashboard.rebind = None;
                        })),
                );
            }
            let choices = review.alternatives(i);
            if choices.is_empty() {
                list = list.child(small("No other field matches the type, unit and clock."));
            }
            for c in choices
                .into_iter()
                .filter(|c| c.label.to_lowercase().contains(&query))
                .take(64)
            {
                list = list.child(
                    quiet(c.label.clone())
                        .fill_width()
                        .flex_shrink(0.)
                        .on_click(cx.listener(move |app, _, _| {
                            if let Some(p) = &mut app.dashboard.preview {
                                p.matches[i].choice = Ok(c.clone());
                            }
                            app.dashboard.rebind = None;
                        })),
                );
            }
            return body.child(list).child(
                quiet("Back").on_click(cx.listener(|app, _, _| app.dashboard.rebind = None)),
            );
        }
        if let Destination::Replay(p) = &review.target
            && review.loaded.file.sources[0]
                .start_ns
                .is_some_and(|ns| ns != p.recording.start_ns())
        {
            body = body.child(
                small("This recording has a different start time. Apply as a new run.")
                    .color(C::Warning),
            );
        }
        for (i, ((name, request), m)) in review
            .loaded
            .file
            .signals
            .iter()
            .zip(&review.matches)
            .enumerate()
        {
            let (text, color) = match &m.choice {
                Ok(c) => (c.label.clone(), C::TextMuted),
                Err(e) if !m.affected.is_empty() => (
                    format!("{e} · Used by {}", m.affected.join(", ")),
                    C::Warning,
                ),
                Err(e) => (e.clone(), C::Warning),
            };
            list = list.child(
                line()
                    .fill_width()
                    .flex_shrink(0.)
                    .child(grow(
                        column()
                            .gap(2.)
                            .child(
                                small(format!(
                                    "{name}   ·   {} {}   ·   {}",
                                    request.ty,
                                    request.unit.as_deref().unwrap_or(""),
                                    request.clock
                                ))
                                .color(C::Text),
                            )
                            .child(small(text).color(color)),
                    ))
                    .child(
                        quiet("Rebind")
                            .key(format!("rebind-{i}"))
                            .on_click(cx.listener(move |app, _, _| {
                                app.dashboard.rebind = Some(i);
                                app.dashboard.query.clear();
                            })),
                    ),
            );
        }
        let missing = review.matches.iter().filter(|m| m.choice.is_err()).count();
        body.child(list).child(
            line()
                .fill_width()
                .child(quiet("Back").on_click(cx.listener(|app, _, _| {
                    app.back_to_sources();
                    app.dashboard.message = None;
                })))
                .child(spacer())
                .child(small(format!("{missing} unresolved")))
                .child(
                    button("Apply in new tab")
                        .key("apply-workspace")
                        .variant(ButtonVariant::Primary)
                        .on_click(cx.listener(|app, _, _| app.apply_workspace())),
                ),
        )
    }
}
