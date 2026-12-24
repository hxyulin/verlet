//! Home is a view over the tab strip. It owns no sessions.
use super::*;
use crate::{
    hardware::ConnectionPage,
    preferences::{Appearance, Kind, Policy},
    updates::{Download, Package, Source},
    workspace::Page,
};

fn section(title: &str) -> Element {
    line()
        .fill_width()
        .height(32.)
        .child(heading(title))
        .child(grow(row()).height(1.).background(C::Divider))
}

impl Desk {
    pub(super) fn welcome(&self, cx: Ui<'_, '_>) -> Element {
        let busy = self.opening.is_some();
        let actions = line()
            .gap(10.)
            .child(
                button("Open file…")
                    .leading_icon(Icon::FOLDER_OPEN)
                    .key("welcome-open")
                    .variant(ButtonVariant::Primary)
                    .disabled(busy)
                    .on_click(cx.listener(|app, _, cx| app.pick_file(cx))),
            )
            .child(
                button("Connect…")
                    .leading_icon(Icon::PLUS)
                    .key("welcome-connect")
                    .disabled(busy)
                    .on_click(cx.listener(|app, _, cx| app.open_connect(ConnectionPage::Swd, cx))),
            );
        #[cfg(any(feature = "mock", test))]
        let actions = actions.child(
            quiet("Try demo")
                .leading_icon(Icon::PLAY)
                .key("welcome-demo")
                .disabled(busy)
                .on_click(cx.listener(|app, _, cx| app.open(false, cx))),
        );
        let mut body = column()
            .width(668.)
            .gap(18.)
            .padding_y(48.)
            .flex_shrink(0.)
            .child(
                line()
                    .gap(12.)
                    .child(icon(style::MARK.clone()).size(34., 34.))
                    .child(heading("Verlet").font_size(28.))
                    .child(spacer())
                    .child(mono(crate::updates::CURRENT).color(C::TextMuted)),
            )
            .child(actions);
        if let Some(error) = &self.error {
            body = body.child(
                line()
                    .fill_width()
                    .child(grow(small(error).color(C::Danger).selectable(true)))
                    .child(self.recovery_button(cx, error).unwrap_or_else(|| {
                        quiet("Locate…")
                            .disabled(busy)
                            .on_click(cx.listener(|app, _, cx| app.pick_file(cx)))
                    }))
                    .child(dismiss_error(cx)),
            );
        }
        if !self.prefs.guided {
            let tip = |title, desc| {
                line()
                    .fill_width()
                    .height(28.)
                    .child(label(title).font_size(13.).width(122.))
                    .child(small(desc))
            };
            let guide = column()
                .fill_width()
                .gap(4.)
                .child(
                    section("Get started").child(
                        quiet("Skip")
                            .key("skip-guide")
                            .on_click(cx.listener(|app, _, _| app.prefs.skip())),
                    ),
                )
                .child(tip(
                    "Open a file",
                    "Replay a recording or open a saved workspace.",
                ))
                .child(tip(
                    "Connect",
                    "Join a running board or select a probe and your firmware file.",
                ));
            #[cfg(any(feature = "mock", test))]
            let guide = guide.child(tip(
                "Try the demo",
                "Drag a signal from Browser onto a chart or into Watches.",
            ));
            let policy = if self.prefs.policy() != Policy::Off {
                "Verlet checks GitHub for updates on later launches."
            } else {
                "Automatic update checks are off."
            };
            body = body.child(
                guide.child(
                    line()
                        .fill_width()
                        .child(small(policy))
                        .child(spacer())
                        .child(super::tools::command_button(cx).key("welcome-command"))
                        .child(
                            quiet("Settings…")
                                .on_click(cx.listener(|app, _, _| app.show_page(Page::Settings))),
                        ),
                ),
            );
        }
        if let Some(layout) = self.prefs.layouts.iter().find(|l| l.path.is_none()) {
            body = body.child(
                line()
                    .fill_width()
                    .child(
                        quiet(format!("Open last layout · {}", layout.title))
                            .key("resume-layout")
                            .disabled(busy)
                            .on_click(cx.listener(|app, _, cx| app.open_last_layout(cx))),
                    )
                    .child(spacer())
                    .child(
                        icon_button(Icon::X)
                            .size(24., 24.)
                            .key("forget-layout")
                            .accessibility_label("Forget last layout")
                            .on_click(cx.listener(|app, _, _| {
                                app.prefs.layouts.retain(|l| l.path.is_some());
                                app.prefs.save();
                            })),
                    ),
            );
        }
        if !self.prefs.recent.is_empty() {
            let mut recent = column().fill_width().gap(3.).child(section("Recent"));
            for (i, entry) in self.prefs.recent.iter().enumerate() {
                let path = entry.path.clone();
                let name = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                let folder = path
                    .parent()
                    .map_or_else(String::new, |p| p.display().to_string());
                let (kind, glyph) = match entry.kind {
                    Kind::Recording => ("Recording", Icon::PLAY),
                    Kind::Workspace => ("Workspace", Icon::FOLDER),
                    Kind::Experiment => ("Experiment", Icon::FILE_TEXT),
                };
                let file_kind = entry.kind;
                let open = button(
                    line()
                        .fill_width()
                        .gap(14.)
                        .child(icon(glyph).size(17., 17.))
                        .child(
                            grow(column().gap(3.))
                                .child(
                                    label(name.clone())
                                        .color(C::Text)
                                        .font_size(14.)
                                        .text_overflow(TextOverflow::Ellipsis),
                                )
                                .child(small(folder).text_overflow(TextOverflow::Ellipsis)),
                        )
                        .child(small(kind)),
                )
                .variant(ButtonVariant::Quiet)
                .height(54.)
                .padding_y(0.)
                .justify_content(JustifyContent::CENTER)
                .key(format!("recent-{i}"))
                .accessibility_label(format!("Open {kind} {}", path.display()))
                .disabled(busy)
                .on_click(
                    cx.listener(move |app, _, cx| app.open_recent(path.clone(), file_kind, cx)),
                );
                let path = entry.path.clone();
                recent = recent.child(
                    line().fill_width().child(grow(open)).child(
                        icon_button(Icon::X)
                            .size(24., 24.)
                            .key(format!("remove-recent-{i}"))
                            .accessibility_label(format!("Remove {name} from Recent"))
                            .on_click(cx.listener(move |app, _, _| {
                                app.prefs.recent.retain(|r| r.path != path);
                                app.prefs.save();
                            })),
                    ),
                );
            }
            body = body.child(recent);
        }
        if self.prefs.guided {
            body = body.child(
                line().child(
                    flush_start(quiet("Get started"), QUIET_INSET)
                        .key("restore-guide")
                        .on_click(cx.listener(|app, _, _| app.prefs.guided = false)),
                ),
            );
        }
        grow(
            column()
                .fill_width()
                .scroll_y()
                .align_items(AlignItems::CENTER),
        )
        .key("home-page")
        .child(body)
    }

    pub(super) fn settings_page(&self, cx: Ui<'_, '_>, content: Element) -> Element {
        let p = &self.prefs;
        let setting = |name: &str| {
            line()
                .fill_width()
                .height(32.)
                .gap(3.)
                .child(label(name).font_size(13.))
                .child(spacer())
        };
        let mut appearance = setting("Appearance");
        for (choice, title) in [
            (Appearance::System, "System"),
            (Appearance::Light, "Light"),
            (Appearance::Dark, "Dark"),
            (Appearance::Contrast, "High contrast"),
        ] {
            appearance = appearance.child(
                toggle(title, p.appearance == choice)
                    .key(format!("appearance-{title}"))
                    .on_click(cx.listener(move |app, _, cx| {
                        let result = match choice.mode() {
                            Some(mode) => cx.set_theme_mode(mode),
                            None => cx.set_theme(rxui::Theme::high_contrast()),
                        };
                        match result {
                            Ok(()) => {
                                app.prefs.appearance = choice;
                                app.prefs.save();
                            }
                            Err(error) => app.dashboard.message = Some(error.to_string()),
                        }
                    })),
            );
        }
        let policy = |title, choice| {
            toggle(title, p.policy() == choice)
                .key(format!("update-{title}"))
                .on_click(cx.listener(move |app, _, cx| app.set_policy(choice, cx)))
        };
        let choices = setting("Update checks")
            .child(policy("Off", Policy::Off))
            .child(policy("Notify", Policy::Notify))
            .children(Package::current().map(|_| policy("Auto download", Policy::AutoDownload)));
        let mut body = column()
            .fill_width()
            .max_height(410.)
            .scroll_y()
            .gap(7.)
            .child(section("General"))
            .child(appearance)
            .child(setting("Language").child(small("English")))
            .child(
                setting("Remember files and layouts")
                    .child(
                        quiet("Clear list")
                            .key("clear-recent")
                            .disabled(p.recent.is_empty() && p.layouts.is_empty())
                            .on_click(cx.listener(|app, _, _| {
                                app.prefs.recent.clear();
                                app.prefs.layouts.clear();
                                app.prefs.save();
                            })),
                    )
                    .child(
                        toggle(if p.remember { "On" } else { "Off" }, p.remember)
                            .width(54.)
                            .border(1., C::InputBorder)
                            .key("remember-files")
                            .accessibility_label("Remember files and layouts")
                            .on_click(
                                cx.listener(|app, _, _| {
                                    app.prefs.set_remember(!app.prefs.remember)
                                }),
                            ),
                    ),
            )
            .child(section("Updates"))
            .child(choices)
            .child(small(match p.policy() {
                Policy::Off => "Only check when you choose Check for updates.",
                Policy::Notify => {
                    "Check GitHub at launch, at most once a day. Install updates manually."
                }
                Policy::AutoDownload => {
                    "Download and verify updates in the background. You choose when to install."
                }
            }))
            .children(p.update().map(|version| {
                let mut row = setting(&format!("Verlet {version} is available"));
                match &self.download {
                    Download::Running { progress, .. } => {
                        cx.request_wakeup_at(
                            cx.frame_time() + std::time::Duration::from_millis(100),
                        );
                        let bytes = progress.bytes.load(std::sync::atomic::Ordering::Relaxed);
                        row = row
                            .child(small(format!("{:.1} MiB", bytes as f64 / 1048576.)))
                            .child(
                                quiet("Cancel")
                                    .key("cancel-update")
                                    .on_click(cx.listener(|app, _, _| app.download.cancel())),
                            );
                    }
                    Download::Ready(file) => {
                        let path = file.clone();
                        row = row.child(small("Verified").color(C::Success)).child(
                            quiet("Show file")
                                .key("reveal-update")
                                .on_click(cx.listener(move |app, _, cx| {
                                    match cx.reveal_file(path.clone(), |app, result, _| {
                                        app.dashboard.tools.message =
                                            result.err().map(|e| e.to_string());
                                    }) {
                                        Ok(task) => task.detach(),
                                        Err(e) => app.dashboard.tools.message = Some(e.to_string()),
                                    }
                                })),
                        );
                    }
                    Download::Idle | Download::Failed(_) if p.policy() == Policy::AutoDownload => {
                        let title = if matches!(self.download, Download::Idle) {
                            "Download"
                        } else {
                            "Retry"
                        };
                        row = row.child(quiet(title).key("retry-update").on_click(cx.listener(
                            |app, _, cx| {
                                app.stage_release(Source::GitHub, cx);
                            },
                        )));
                    }
                    _ => {}
                }
                row.child(super::tools::open_release(
                    cx,
                    "View release",
                    format!("{}/tag/v{version}", crate::updates::RELEASES),
                ))
            }))
            .children(if let Download::Failed(error) = &self.download {
                Some(small(error).color(C::Danger).selectable(true))
            } else {
                None
            })
            .child(section("Advanced"))
            .child(
                setting("Manual RTT addresses").child(
                    toggle(if p.manual_rtt { "On" } else { "Off" }, p.manual_rtt)
                        .width(54.)
                        .border(1., C::InputBorder)
                        .key("manual-rtt")
                        .accessibility_label("Allow manual RTT addresses")
                        .on_click(cx.listener(|app, _, _| {
                            app.prefs.manual_rtt = !app.prefs.manual_rtt;
                            app.prefs.save();
                        })),
                ),
            );
        if let Some(message) = &p.error {
            body = body.child(small(message).color(C::Danger).selectable(true));
        }
        if let Some(message) = &self.dashboard.tools.message {
            body = body.child(small(message).color(C::Danger).selectable(true));
        }
        content.child(body).child(super::tools::actions(cx))
    }
}
