//! Home owns no sessions. It uses the same file and connection actions as the bar.
use super::{Desk, Ui, style};
use crate::{
    hardware::ConnectionPage,
    preferences::{Appearance, Kind, Policy},
    shell,
    updates::{Download, Package, Source},
};
use rxui::{Align, Ellipsis, Icon, theme as C};
use verlet_ui::style::PrimaryUnless as _;
use verlet_ui::style::{heading, line, mono, quiet, row_button, small, toggle};

fn section(ui: &mut Ui<'_, Desk>, title: &'static str) {
    line(ui).fill_width().height(32.).show(|ui| {
        heading(ui, title);
        ui.block().fill_width().height(1.).background(C::DIVIDER);
    });
}
fn setting(
    ui: &mut Ui<'_, Desk>,
    name: impl Into<String>,
    controls: impl FnOnce(&mut Ui<'_, Desk>),
) {
    line(ui).fill_width().height(32.).gap(3.).show(|ui| {
        ui.label(name.into()).font_size(13.);
        ui.spacer();
        controls(ui);
    });
}

impl Desk {
    pub(super) fn open_error(&self, ui: &mut Ui<'_, Self>, error: &str) {
        line(ui).fill_width().key("open-error").show(|ui| {
            small(ui, error.to_owned())
                .color(C::DANGER)
                .wrap()
                .fill_width()
                .selectable();
            if self
                .media
                .interrupted
                .as_ref()
                .is_some_and(|(message, _)| message == error)
            {
                quiet(ui, "Recover copy…")
                    .key("recover-copy")
                    .disabled(self.opening.is_some() || self.media.save_dialog.is_some())
                    .on_click(|d, cx| {
                        d.recover_recording(cx);
                        cx.notify();
                    });
            } else {
                quiet(ui, "Locate…")
                    .disabled(self.opening.is_some())
                    .on_click(|d, cx| {
                        d.pick_file(cx);
                        cx.notify();
                    });
            }
            ui.icon_button(Icon::X, "Dismiss error")
                .width(22.)
                .height(22.)
                .key("dismiss-error")
                .on_click(|d, cx| {
                    d.dismiss_error();
                    cx.notify();
                });
        });
    }
    pub(crate) fn page_startup(&self, ui: &mut Ui<'_, Self>) {
        if self.intro.as_ref().is_some_and(|intro| !intro.reopened) {
            return;
        }
        let busy = self.opening.is_some();
        ui.scroll().fill().key("home-page").show(|ui| {
            ui.column().fill_width().align(Align::Center).show(|ui| {
                let width = (ui.window_size()[0] - 32.).max(0.);
                ui.column()
                    .width(668.)
                    .max_width(width)
                    .gap(18.)
                    .padding_y(48.)
                    .show(|ui| {
                        line(ui).gap(12.).fill_width().show(|ui| {
                            ui.icon(*style::MARK).size(34.);
                            heading(ui, "Verlet").font_size(28.);
                            ui.spacer();
                            mono(ui, crate::updates::CURRENT).color(C::TEXT_MUTED);
                        });
                        line(ui).gap(10.).show(|ui| {
                            ui.button("Open file…")
                                .leading_icon(Icon::FOLDER_OPEN)
                                .key("welcome-open")
                                .primary_unless(busy)
                                .on_click(|d, cx| {
                                    d.pick_file(cx);
                                    cx.notify();
                                });
                            ui.button("Connect…")
                                .leading_icon(Icon::PLUS)
                                .key("welcome-connect")
                                .disabled(busy)
                                .on_click(|d, cx| {
                                    d.open_connect(ConnectionPage::Swd, cx);
                                    cx.notify();
                                });
                            #[cfg(any(feature = "mock", test))]
                            quiet(ui, "Try demo")
                                .leading_icon(Icon::PLAY)
                                .key("welcome-demo")
                                .disabled(busy)
                                .on_click(|d, cx| {
                                    d.open(false, cx);
                                    cx.notify();
                                });
                        });
                        if let Some(error) = &self.error {
                            self.open_error(ui, error);
                        }
                        if let Some(layout) = self.prefs.layouts.iter().find(|l| l.path.is_none()) {
                            line(ui).fill_width().show(|ui| {
                                quiet(ui, format!("Open last layout · {}", layout.title))
                                    .key("resume-layout")
                                    .disabled(busy)
                                    .on_click(|d, cx| {
                                        d.open_last_layout(cx);
                                        cx.notify();
                                    });
                                ui.spacer();
                                ui.icon_button(Icon::X, "Forget last layout")
                                    .width(24.)
                                    .height(24.)
                                    .key("forget-layout")
                                    .on_click(|d, cx| {
                                        d.prefs.layouts.retain(|l| l.path.is_some());
                                        d.prefs.save();
                                        cx.notify();
                                    });
                            });
                        }
                        if !self.prefs.recent.is_empty() {
                            ui.column().fill_width().gap(3.).show(|ui| {
                                section(ui, "Recent");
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
                                    line(ui).fill_width().show(|ui| {
                                        row_button(ui, 54.)
                                            .fill_width()
                                            .key(format!("recent-{i}"))
                                            .accessibility_label(format!(
                                                "Open {kind} {}",
                                                path.display()
                                            ))
                                            .disabled(busy)
                                            .on_click(move |d, cx| {
                                                d.open_recent(path.clone(), file_kind, cx);
                                                cx.notify();
                                            })
                                            .show(|ui| {
                                                line(ui).fill_width().gap(14.).show(|ui| {
                                                    ui.icon(glyph).size(17.);
                                                    ui.column().fill_width().gap(3.).show(|ui| {
                                                        ui.label(name.clone())
                                                            .color(C::TEXT)
                                                            .font_size(14.)
                                                            .ellipsis(Ellipsis::End);
                                                        small(ui, folder).ellipsis(Ellipsis::End);
                                                    });
                                                    small(ui, kind);
                                                });
                                            });
                                        let path = entry.path.clone();
                                        ui.icon_button(
                                            Icon::X,
                                            format!("Remove {name} from Recent"),
                                        )
                                        .width(24.)
                                        .height(24.)
                                        .key(format!("remove-recent-{i}"))
                                        .on_click(
                                            move |d, cx| {
                                                d.prefs.recent.retain(|r| r.path != path);
                                                d.prefs.save();
                                                cx.notify();
                                            },
                                        );
                                    });
                                }
                            });
                        }
                        line(ui).show(|ui| {
                            quiet(ui, "Welcome to Verlet")
                                .key("open-welcome")
                                .on_click(|d, cx| {
                                    d.open_welcome(cx);
                                    cx.notify();
                                });
                        });
                    });
            });
        });
    }
    pub(crate) fn settings_page(&self, ui: &mut Ui<'_, Self>) {
        let p = &self.prefs;
        ui.scroll().fill_width().max_height(410.).show(|ui| {
            ui.column().fill_width().gap(7.).show(|ui| {
                section(ui, "General");
                setting(ui, "Appearance", |ui| {
                    for (choice, title) in [
                        (Appearance::System, "System"),
                        (Appearance::Light, "Light"),
                        (Appearance::Dark, "Dark"),
                        (Appearance::Contrast, "High contrast"),
                    ] {
                        toggle(ui, title, p.appearance == choice)
                            .key(format!("appearance-{title}"))
                            .on_click(move |d, cx| {
                                cx.set_theme_mode(
                                    choice.mode().unwrap_or(rxui::ThemeMode::HighContrast),
                                );
                                d.prefs.appearance = choice;
                                d.prefs.save();
                                cx.notify();
                            });
                    }
                });
                setting(ui, "Open live tabs in Table", |ui| {
                    toggle(ui, if p.table_first { "On" } else { "Off" }, p.table_first)
                        .width(54.)
                        .key("table-first")
                        .on_click(|d, cx| {
                            d.prefs.table_first = !d.prefs.table_first;
                            d.prefs.save();
                            cx.notify();
                        });
                });
                setting(ui, "Language", |ui| {
                    small(ui, "English");
                });
                setting(ui, "Remember files and layouts", |ui| {
                    quiet(ui, "Clear list")
                        .key("clear-recent")
                        .disabled(p.recent.is_empty() && p.layouts.is_empty())
                        .on_click(|d, cx| {
                            d.prefs.recent.clear();
                            d.prefs.layouts.clear();
                            d.prefs.save();
                            cx.notify();
                        });
                    toggle(ui, if p.remember { "On" } else { "Off" }, p.remember)
                        .width(54.)
                        .border(1.)
                        .border_color(C::INPUT_BORDER)
                        .key("remember-files")
                        .accessibility_label("Remember files and layouts")
                        .on_click(|d, cx| {
                            d.prefs.set_remember(!d.prefs.remember);
                            cx.notify();
                        });
                });
                if cfg!(feature = "native") {
                    self.update_settings(ui);
                }
                section(ui, "Advanced");
                if p.flash_shortcut.is_some() {
                    setting(ui, "Saved flash review", |ui| {
                        quiet(ui, "Always review")
                            .key("clear-flash-shortcut")
                            .on_click(|d, cx| {
                                d.prefs.flash_shortcut = None;
                                d.prefs.save();
                                cx.notify();
                            });
                    });
                }
                setting(ui, "Manual RTT addresses", |ui| {
                    toggle(ui, if p.manual_rtt { "On" } else { "Off" }, p.manual_rtt)
                        .width(54.)
                        .border(1.)
                        .border_color(C::INPUT_BORDER)
                        .key("manual-rtt")
                        .accessibility_label("Allow manual RTT addresses")
                        .on_click(|d, cx| {
                            d.prefs.manual_rtt = !d.prefs.manual_rtt;
                            d.prefs.save();
                            cx.notify();
                        });
                });
                for message in [&p.error, &self.dashboard.tools.message]
                    .into_iter()
                    .flatten()
                {
                    small(ui, message.clone())
                        .wrap()
                        .color(C::DANGER)
                        .selectable();
                }
            });
        });
    }
    fn update_settings(&self, ui: &mut Ui<'_, Self>) {
        let p = &self.prefs;
        section(ui, "Updates");
        setting(ui, "Update checks", |ui| {
            for (title, choice) in [
                ("Off", Policy::Off),
                ("Notify", Policy::Notify),
                ("Auto download", Policy::AutoDownload),
            ] {
                if choice == Policy::AutoDownload && Package::current().is_none() {
                    continue;
                }
                toggle(ui, title, p.policy() == choice)
                    .key(format!("update-{title}"))
                    .on_click(move |d, cx| {
                        d.set_policy(choice, cx);
                        cx.notify();
                    });
            }
        });
        small(
            ui,
            match p.policy() {
                Policy::Off => "Only check when you choose Check for updates.",
                Policy::Notify => {
                    "Check GitHub at launch, at most once a day. Install updates manually."
                }
                Policy::AutoDownload => {
                    "Download and verify updates in the background. You choose when to install."
                }
            },
        )
        .wrap();
        if let Some(version) = p.update() {
            setting(ui, format!("Verlet {version} is available"), |ui| {
                match &self.download {
                    Download::Running { .. } => {
                        ui.part(|d, ui| {
                            if let Download::Running { progress, .. } = &d.download {
                                interval(ui, 100);
                                let bytes =
                                    progress.bytes.load(std::sync::atomic::Ordering::Relaxed);
                                small(ui, format!("{:.1} MiB", bytes as f64 / 1048576.));
                            }
                        });
                        quiet(ui, "Cancel").key("cancel-update").on_click(|d, cx| {
                            d.download.cancel();
                            cx.notify();
                        });
                    }
                    Download::Ready(file) => {
                        let path = file.clone();
                        small(ui, "Verified").color(C::SUCCESS);
                        quiet(ui, "Show file")
                            .key("reveal-update")
                            .on_click(move |d, cx| {
                                match shell::reveal_file(cx, path.clone(), |d, result, cx| {
                                    d.dashboard.tools.message = result.err().map(|e| e.to_string());
                                    cx.notify();
                                }) {
                                    Ok(task) => task.detach(),
                                    Err(e) => d.dashboard.tools.message = Some(e.to_string()),
                                }
                                cx.notify();
                            });
                    }
                    Download::Idle | Download::Failed(_) if p.policy() == Policy::AutoDownload => {
                        quiet(
                            ui,
                            if matches!(self.download, Download::Idle) {
                                "Download"
                            } else {
                                "Retry"
                            },
                        )
                        .key("retry-update")
                        .on_click(|d, cx| {
                            d.stage_release(Source::GitHub, cx);
                            cx.notify();
                        });
                    }
                    _ => {}
                }
                let url = format!("{}/tag/v{version}", crate::updates::RELEASES);
                ui.button("View release")
                    .key("open-releases")
                    .on_click(move |d, cx| {
                        match shell::open_url(cx, url.clone(), |d, result, cx| {
                            d.dashboard.tools.message = result.err().map(|e| e.to_string());
                            cx.notify();
                        }) {
                            Ok(task) => task.detach(),
                            Err(e) => d.dashboard.tools.message = Some(e.to_string()),
                        }
                        cx.notify();
                    });
            });
        }
        if let Download::Failed(error) = &self.download {
            small(ui, error.clone())
                .wrap()
                .color(C::DANGER)
                .selectable();
        }
    }
}
/// Only the part reading the clock runs at this interval. Removing it cancels the task.
pub(super) fn interval(ui: &Ui<'_, Desk>, millis: u64) {
    let delay = std::time::Duration::from_millis(millis);
    let timer = ui.keep(("interval", millis), || {
        rxui::Entity::new_with(|cx| {
            Interval(rxui::Value::new(0), delay, cx.after(delay, Interval::tick))
        })
    });
    timer.read(|v| v.0.get());
}
struct Interval(rxui::Value<u64>, std::time::Duration, rxui::Task);
impl Interval {
    fn tick(&mut self, cx: &mut rxui::Cx<'_, Self>) {
        self.0.update(|n| *n += 1);
        self.2 = cx.after(self.1, Self::tick);
    }
}
