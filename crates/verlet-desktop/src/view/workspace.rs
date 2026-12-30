use super::{Desk, Ui, Value};
use crate::workspace::{Active, Destination, Page, Preview};
use rxui::{Ellipsis, controls::switch, theme as C};
use verlet_ui::style::{heading, line, quiet, small};

impl Desk {
    pub(crate) fn page_workspace(&self, ui: &mut Ui<'_, Self>) {
        let state = &self.dashboard;
        if state.tools.is_open() {
            return self.page_tools(ui);
        }
        let busy = self.opening.is_some() || state.saving.is_some();
        let title = if state.disconnect.is_some() {
            "Disconnect session"
        } else if state.rebind.is_some() {
            "Rebind signal"
        } else if state.preview.is_some() {
            "Review bindings"
        } else if state.loaded.is_some() {
            "Choose source"
        } else {
            match state.page {
                Page::Workspace => "Workspace",
                Page::Settings => "Settings",
                Page::Share => "Share",
            }
        };
        ui.column()
            .width(540.)
            .key("dashboard")
            .accessibility_label(title)
            .padding(24.)
            .gap(12.)
            .show(|ui| {
                line(ui)
                    .fill_width()
                    .height(36.)
                    .border_bottom(1.)
                    .border_color(C::BORDER)
                    .show(|ui| {
                        heading(ui, title);
                        ui.spacer();
                        quiet(ui, "Close")
                            .key("cancel-workspace")
                            .margin_right(-13.)
                            .disabled(busy)
                            .on_click(Desk::cancel_dialog);
                    });
                if let Some(sid) = state.disconnect {
                    small(ui, format!("Session {sid} will stop in all of these tabs.")).wrap();
                    for (i, t) in self
                        .tabs
                        .iter()
                        .enumerate()
                        .filter(|(_, t)| t.work.id == sid)
                    {
                        small(
                            ui,
                            format!(
                                "{}   {}",
                                i + 1,
                                t.work.charts.document.name().unwrap_or("Untitled")
                            ),
                        );
                    }
                    ui.button("Disconnect all")
                        .disabled(busy)
                        .on_click(move |app, cx| {
                            if app.dashboard.disconnect == Some(sid)
                                && app.opening.is_none()
                                && app.dashboard.saving.is_none()
                            {
                                app.disconnect(sid);
                                app.close_dashboard();
                                cx.notify();
                            }
                        });
                } else if busy {
                    small(
                        ui,
                        if state.saving.is_some() {
                            "Saving workspace…"
                        } else {
                            "Opening…"
                        },
                    )
                    .wrap();
                } else if let Some(review) = &state.preview {
                    self.binding_review(ui, review);
                } else if let Some(loaded) = &state.loaded {
                    let file = &loaded.file;
                    heading(ui, file.name.clone());
                    small(
                        ui,
                        format!(
                            "{} charts   ·   {} signals   ·   {}",
                            file.charts.len(),
                            file.signals.len(),
                            file.sources[0].target.as_deref().unwrap_or("Any target")
                        ),
                    );
                    if let Some(source) = self.board() {
                        let (name, disabled) = match source {
                            Active::Live(w) => (
                                format!("Session {} / {}", w.session.target().id, w.id),
                                !self.tabs[self.current].connected,
                            ),
                            Active::Replay(p) => (format!("Recording {}", p.name), false),
                        };
                        ui.button(name)
                            .key("bind-active")
                            .disabled(disabled)
                            .on_click(|app, cx| {
                                app.preview_active();
                                cx.notify();
                            });
                    }
                    if let Some(path) = state.suggested.clone() {
                        ui.button(format!(
                            "Open {}",
                            path.file_name().unwrap_or_default().to_string_lossy()
                        ))
                        .on_click(move |app, cx| {
                            app.load_dashboard(path.clone(), true, cx);
                            cx.notify();
                        });
                    }
                    ui.button("Locate recording…")
                        .key("locate-recording")
                        .on_click(|app, cx| {
                            app.locate_recording(cx);
                            cx.notify();
                        });
                    #[cfg(any(feature = "mock", test))]
                    quiet(ui, "New demo session")
                        .key("bind-demo")
                        .on_click(|app, cx| {
                            let result = crate::open_demo(&app.runtime).and_then(|session| {
                                app.dashboard.demo = session.id();
                                crate::Workspace::empty(session).map(Destination::Live)
                            });
                            app.preview_source(result);
                            cx.notify();
                        });
                } else {
                    match state.page {
                        Page::Workspace => self.file_page(ui),
                        Page::Settings => {
                            self.settings_page(ui);
                            self.page_tools(ui);
                        }
                        Page::Share => self.share_page(ui),
                    }
                }
                if let Some(message) = &state.message {
                    small(ui, message.clone())
                        .wrap()
                        .color(C::TEXT)
                        .selectable();
                }
            });
    }
    fn file_page(&self, ui: &mut Ui<'_, Self>) {
        let board = self.board();
        let path = if let Some(b) = self.bench() {
            b.loaded.destination()
        } else if let Some(board) = &board {
            board
                .charts()
                .document
                .loaded
                .as_ref()
                .and_then(|l| l.destination())
        } else {
            small(ui, "Connect a board or open a file first.").wrap();
            return;
        };
        small(
            ui,
            path.as_ref()
                .map_or_else(|| "Untitled".into(), |p| p.display().to_string()),
        )
        .ellipsis(Ellipsis::End);
        line(ui).fill_width().show(|ui| {
            let save = ui.button("Save").key("save-workspace").on_click({
                let path = path.clone();
                move |app, cx| {
                    match &path {
                        Some(p) => app.save_dashboard(p.clone(), cx),
                        None => app.save_dashboard_as(cx),
                    }
                    cx.notify();
                }
            });
            if board.is_some() {
                save.primary();
            }
            quiet(ui, "Save as…").key("save-as").on_click(|app, cx| {
                app.save_dashboard_as(cx);
                cx.notify();
            });
            if let Some(board) = &board {
                if let Some(path) = path {
                    quiet(ui, "Reload").on_click(move |app, cx| {
                        app.load_dashboard(path.clone(), false, cx);
                        cx.notify();
                    });
                    quiet(ui, "Rebind…")
                        .disabled(
                            matches!(board,Active::Live(w) if w.board.is_none())
                                && !self.tabs[self.current].connected,
                        )
                        .on_click(|app, cx| {
                            app.review_workspace(cx);
                            cx.notify();
                        });
                }
            } else {
                quiet(ui, "Use recording…")
                    .key("bench-replay")
                    .on_click(|app, cx| {
                        if let Some(b) = app.bench() {
                            let l = b.loaded.clone();
                            app.dashboard.suggested = l.suggested_recording();
                            app.dashboard.loaded = Some(l);
                            cx.notify();
                        }
                    });
            }
        });
        if let Some(board) = board {
            let span = board.span().clamp(100_000, 10_000_000);
            quiet(
                ui,
                format!("Use {:.3} s as default view", span as f64 / 1e6),
            )
            .key("default-view")
            .margin_left(-13.)
            .on_click(move |app, cx| {
                if let Some(d) = app.document_mut() {
                    d.default_span = Some(span);
                }
                app.dashboard.message = Some("Default view updated. Save to keep it.".into());
                cx.notify();
            });
        }
    }
    fn share_page(&self, ui: &mut Ui<'_, Self>) {
        let shared = self.inspection.is_some();
        let access = "Apps running as you can view all tabs, edit charts, add watches and write parameters to connected targets.";
        if crate::shell::shares() {
            let on = ui.keep("sharing", || Value::new(shared));
            on.set(shared);
            let control =
                switch(&on, "Share all tabs with local apps").on_propose(ui, |app, wanted, cx| {
                    if wanted != app.inspection.is_some() {
                        app.dashboard.message = app.toggle_sharing().err();
                        cx.notify();
                    }
                });
            ui.add(control)
                .key("share-desktop")
                .accessibility_description(access);
            small(ui, access).fill_width().wrap().color(if shared {
                C::WARNING
            } else {
                C::TEXT_MUTED
            });
            small(ui, "Turning this off stops their access at once.").wrap();
        }
        if let Some(id) = self.selected_view_id() {
            ui.button("Copy snapshot")
                .key("copy-snapshot")
                .accessibility_description("Copy this view's chart and watch data as JSON")
                .on_click(move |app, cx| {
                    app.dashboard.message = Some(match app.selected_snapshot_json(id) {
                        Ok(text) if cx.write_clipboard(&text) => "Copy requested".into(),
                        Ok(_) => "Could not copy snapshot.".into(),
                        Err(e) => format!("Could not copy snapshot. {e}"),
                    });
                    cx.notify();
                });
        }
    }
    fn binding_review(&self, ui: &mut Ui<'_, Self>, review: &Preview) {
        heading(ui, review.loaded.file.name.clone());
        small(ui, review.target.name());
        if !review.loaded.file.derived.is_empty() {
            let keys = review
                .loaded
                .file
                .derived
                .keys()
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            small(ui, format!("Formulas · {keys}")).ellipsis(Ellipsis::End);
        }
        if let Some(i) = self.dashboard.rebind {
            let query = ui.keep(("binding", i), || Value::new(self.dashboard.query.clone()));
            query.set(self.dashboard.query.clone());
            let filter = query.get().to_lowercase();
            ui.text_input(&query)
                .key(("query", i))
                .accessibility_label("Search compatible fields")
                .placeholder("Search compatible fields")
                .fill_width()
                .on_propose(move |app, text, _| {
                    query.set(text.clone());
                    app.dashboard.query = text;
                });
            ui.scroll()
                .fill_width()
                .max_height(300.)
                .gap(4.)
                .show(|ui| {
                    if review.matches[i].choice.is_ok() {
                        quiet(ui, "Leave unresolved")
                            .key("unbind")
                            .fill_width()
                            .on_click(move |app, cx| {
                                if let Some(p) = &mut app.dashboard.preview {
                                    p.matches[i].choice = Err("Skipped during binding".into());
                                }
                                app.dashboard.rebind = None;
                                cx.notify();
                            });
                    }
                    let choices = review.alternatives(i, &filter);
                    if choices.is_empty() {
                        small(ui, "No other field matches the type, unit and clock.").wrap();
                    }
                    for c in choices.into_iter().take(64) {
                        quiet(ui, c.label.clone())
                            .fill_width()
                            .on_click(move |app, cx| {
                                if let Some(p) = &mut app.dashboard.preview {
                                    p.matches[i].choice = Ok(c.clone());
                                }
                                app.dashboard.rebind = None;
                                cx.notify();
                            });
                    }
                });
            quiet(ui, "Back").margin_left(-13.).on_click(|app, cx| {
                app.dashboard.rebind = None;
                cx.notify();
            });
            return;
        }
        if let Destination::Replay(p) = &review.target
            && review.loaded.file.sources[0]
                .start_ns
                .is_some_and(|ns| ns != p.recording.start_ns())
        {
            small(
                ui,
                "This recording has a different start time. Apply as a new run.",
            )
            .wrap()
            .color(C::WARNING);
        }
        ui.scroll()
            .fill_width()
            .max_height(300.)
            .gap(4.)
            .show(|ui| {
                for (i, ((name, request), m)) in review
                    .loaded
                    .file
                    .signals
                    .iter()
                    .zip(&review.matches)
                    .enumerate()
                {
                    let (text, color) = match &m.choice {
                        Ok(c) => (c.label.clone(), C::TEXT_MUTED),
                        Err(e) if !m.affected.is_empty() => (
                            format!("{e} · Used by {}", m.affected.join(", ")),
                            C::WARNING,
                        ),
                        Err(e) => (e.clone(), C::WARNING),
                    };
                    line(ui).fill_width().show(|ui| {
                        ui.column().fill_width().gap(2.).show(|ui| {
                            small(
                                ui,
                                format!(
                                    "{name}   ·   {} {}   ·   {}",
                                    request.ty,
                                    request.unit.as_deref().unwrap_or(""),
                                    request.clock
                                ),
                            )
                            .color(C::TEXT);
                            small(ui, text).wrap().color(color);
                        });
                        quiet(ui, "Rebind")
                            .key(format!("rebind-{i}"))
                            .on_click(move |app, cx| {
                                app.dashboard.rebind = Some(i);
                                app.dashboard.query.clear();
                                cx.notify();
                            });
                    });
                }
            });
        let missing = review.matches.iter().filter(|m| m.choice.is_err()).count();
        line(ui).fill_width().show(|ui| {
            quiet(ui, "Back").margin_left(-13.).on_click(|app, cx| {
                app.back_to_sources();
                app.dashboard.message = None;
                cx.notify();
            });
            ui.spacer();
            small(ui, format!("{missing} unresolved"));
            ui.button("Apply in new tab")
                .key("apply-workspace")
                .primary()
                .on_click(|app, cx| {
                    app.apply_workspace();
                    cx.notify();
                });
        });
    }
}
