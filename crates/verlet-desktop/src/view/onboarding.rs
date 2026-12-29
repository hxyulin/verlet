#[cfg(any(feature = "mock", test))]
mod guide;
#[cfg(any(feature = "mock", test))]
pub(crate) mod pointer;

use super::{Desk, Ui, style};
use crate::{
    hardware::ConnectionPage,
    onboarding::{Lesson, Page},
    preferences::Policy,
    workspace::Page as Dialog,
};
use rxui::{Align, Icon, Justify, Live, theme as C};
use verlet_ui::style::{heading, line, mono, panel, quiet, small};
fn page(ui: &mut Ui<'_, Desk>, body: impl FnOnce(&mut Ui<'_, Desk>)) {
    let [w, h] = ui.window_size();
    ui.scroll().fill().show(|ui| {
        ui.column()
            .fill_width()
            .min_height(h)
            .align(Align::Center)
            .justify(Justify::Center)
            .show(|ui| {
                ui.column()
                    .width((w - 32.).clamp(0., 580.))
                    .gap(20.)
                    .show(body);
            });
    });
}
impl Desk {
    pub(crate) fn page_onboarding(&self, ui: &mut Ui<'_, Self>) {
        let Some(intro) = &self.intro else { return };
        panel(ui)
            .key("intro")
            .background(C::BACKGROUND)
            .reference(&intro.focus)
            .on_pointer_down_capture(|d, _, cx| d.intro_input(false, cx))
            .on_key_capture(|d, e, cx| {
                if e.key != rxui::Key::Other {
                    d.intro_input(true, cx);
                }
            })
            .show(|ui| {
                match &intro.page {
                    Page::Welcome => self.welcome_page(ui),
                    #[cfg(any(feature = "mock", test))]
                    Page::Guide(guide) => self.guide_page(ui, guide),
                    #[cfg(any(feature = "mock", test))]
                    Page::Done(peak) => self.done_page(ui, *peak),
                }
                if self.file_hover && self.drop_target() == Some(crate::files::Target::Replay) {
                    ui.label("Drop an MCAP to open a recording");
                }
            });
    }
    fn ways_in(&self, ui: &mut Ui<'_, Self>, first: bool) {
        let busy = self.opening.is_some();
        let connect = ui
            .button("Connect a board…")
            .leading_icon(Icon::PLUS)
            .key("intro-connect")
            .disabled(busy)
            .on_click(|d, cx| {
                d.open_connect(ConnectionPage::Swd, cx);
                cx.notify();
            });
        if first {
            connect.primary();
        }
        ui.button("Open a file…")
            .leading_icon(Icon::FOLDER_OPEN)
            .key("intro-open")
            .disabled(busy)
            .on_click(|d, cx| {
                d.pick_file(cx);
                cx.notify();
            });
        if busy {
            small(ui, "Opening…").key("opening");
        }
    }
    fn intro_news(&self, ui: &mut Ui<'_, Self>) {
        if let Some(error) = self.intro_error() {
            self.open_error(ui, error);
        } else if let Some(text) = self.interruption() {
            small(ui, text)
                .key("intro-news")
                .color(C::WARNING)
                .accessibility_live(Live::Polite);
        }
    }
    fn welcome_page(&self, ui: &mut Ui<'_, Self>) {
        page(ui, |ui| {
            line(ui).fill_width().gap(12.).show(|ui| {
                ui.icon(*style::MARK).size(30.);
                heading(ui, "Welcome to Verlet").font_size(24.);
                ui.spacer();
                mono(ui, crate::updates::CURRENT).color(C::TEXT_MUTED);
            });
            #[cfg(any(feature = "mock", test))]
            self.guide_card(ui);
            line(ui).fill_width().gap(10.).show(|ui| {
                self.ways_in(ui, !cfg!(any(feature = "mock", test)));
                ui.spacer();
                quiet(
                    ui,
                    if self.on_home() {
                        "Skip to Home"
                    } else {
                        "Close"
                    },
                )
                .key("intro-skip")
                .on_click(|d, cx| {
                    d.close_intro(cx);
                    cx.notify();
                });
            });
            self.intro_news(ui);
            let policy = if cfg!(not(feature = "native")) {
                ""
            } else if self.prefs.policy() == Policy::Off {
                "Automatic update checks are off."
            } else if self.prefs.guided {
                "Verlet checks GitHub for updates."
            } else {
                "Verlet checks GitHub for updates on later launches."
            };
            line(ui)
                .fill_width()
                .padding_y(12.)
                .border_top(1.)
                .border_color(C::DIVIDER)
                .show(|ui| {
                    small(ui, policy);
                    ui.spacer();
                    super::tools::command_button(ui);
                    quiet(ui, "Settings…")
                        .key("intro-settings")
                        .on_click(|d, cx| {
                            d.show_page(Dialog::Settings);
                            cx.notify();
                        });
                });
        });
    }
}
impl Lesson {
    /// Marks the measured peak on the chart that shows it.
    pub(super) fn guides(&self, series: usize) -> Option<crate::plot::Guides> {
        let peak = self.peak?;
        Some(crate::plot::Guides {
            // Only the point shows. Both cursors stay outside every window.
            at: [u64::MAX; 2],
            active: 0,
            colors: [rxui::Color::rgba(0, 0, 0, 0); 2],
            points: vec![(series, peak.time_us)],
            levels: vec![],
        })
    }
}
