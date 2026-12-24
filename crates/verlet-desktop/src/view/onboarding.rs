//! Welcome, the guided motor demo and its end. Each covers the window.
use super::*;
use crate::{
    hardware::ConnectionPage,
    onboarding::{Intro, Lesson, Page},
    preferences::Policy,
    workspace::Page as Dialog,
};

#[cfg(any(feature = "mock", test))]
mod guide;
#[cfg(any(feature = "mock", test))]
pub(crate) mod pointer;

/// Width of the column in the middle of a page.
const WIDTH: f32 = 580.;

fn page(body: Element) -> Element {
    column()
        .fill_width()
        .fill_height()
        .scroll_y()
        .align_items(AlignItems::CENTER)
        .child(body.width(WIDTH).flex_shrink(0.).margin_y(48.).layout(|s| {
            s.margin.top = rxui::taffy::prelude::auto();
            s.margin.bottom = rxui::taffy::prelude::auto();
        }))
}

impl Desk {
    pub(super) fn intro_view(&self, cx: Ui<'_, '_>, intro: &Intro) -> Element {
        let content = match &intro.page {
            Page::Welcome => self.welcome_page(cx),
            #[cfg(any(feature = "mock", test))]
            Page::Guide(guide) => self.guide_page(cx, guide),
            #[cfg(any(feature = "mock", test))]
            Page::Done(peak) => self.done_page(cx, *peak),
        };
        panel()
            .absolute()
            .inset(0.)
            .z_index(1)
            .key("intro")
            .background(C::Background)
            .focus_handle(intro.focus.clone())
            .on_pointer_down_capture(
                cx.listener(|app, _: &rxui::PointerInput, cx| app.intro_input(false, cx)),
            )
            .on_key_down_capture(cx.listener(|app, e: &KeyInput, cx| {
                use KeyboardKey::{Alt, Control, Meta, Shift, Super};
                if matches!(e.event.key, Alt | Control | Meta | Shift | Super) {
                    cx.unchanged();
                } else {
                    app.intro_input(true, cx);
                }
            }))
            .child(content)
            .children(
                (self.file_hover && self.drop_target() == Some(crate::files::Target::Replay))
                    .then(|| file_hint("Drop an MCAP to open a recording")),
            )
    }

    /// The two ways into the app without the guide.
    fn ways_in(&self, cx: Ui<'_, '_>, first: bool) -> Element {
        let busy = self.opening.is_some();
        line()
            .fill_width()
            .gap(10.)
            .child(
                button("Connect a board…")
                    .leading_icon(Icon::PLUS)
                    .key("intro-connect")
                    .variant(if first {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Default
                    })
                    .disabled(busy)
                    .on_click(cx.listener(|app, _, cx| app.open_connect(ConnectionPage::Swd, cx))),
            )
            .child(
                button("Open a file…")
                    .leading_icon(Icon::FOLDER_OPEN)
                    .key("intro-open")
                    .disabled(busy)
                    .on_click(cx.listener(|app, _, cx| app.pick_file(cx))),
            )
            .children(busy.then(|| small("Opening…").key("opening")))
    }

    /// Bad news about an opening, or about real work below the page.
    fn intro_news(&self, cx: Ui<'_, '_>) -> Option<Element> {
        match self.intro_error() {
            Some(error) => Some(self.open_error(cx, error)),
            None => self.interruption().map(|text| {
                small(text)
                    .key("intro-news")
                    .color(C::Warning)
                    .accessibility_live(rxui::LivePoliteness::Polite)
            }),
        }
    }

    fn welcome_page(&self, cx: Ui<'_, '_>) -> Element {
        let mut body = column().gap(20.).child(
            line()
                .gap(12.)
                .child(icon(style::MARK.clone()).size(30., 30.))
                .child(heading("Welcome to Verlet").font_size(24.))
                .child(spacer())
                .child(mono(crate::updates::CURRENT).color(C::TextMuted)),
        );
        #[cfg(any(feature = "mock", test))]
        {
            body = body.child(self.guide_card(cx));
        }
        let guided = cfg!(any(feature = "mock", test));
        body = body
            .child(
                self.ways_in(cx, !guided).child(spacer()).child(flush_end(
                    quiet(if self.on_home() {
                        "Skip to Home"
                    } else {
                        "Close"
                    })
                    .key("intro-skip")
                    .on_click(cx.listener(|app, _, cx| app.close_intro(cx))),
                    QUIET_INSET,
                )),
            )
            .children(self.intro_news(cx));
        let policy = if self.prefs.policy() == Policy::Off {
            "Automatic update checks are off."
        } else if self.prefs.guided {
            "Verlet checks GitHub for updates."
        } else {
            "Verlet checks GitHub for updates on later launches."
        };
        page(
            body.child(
                line()
                    .fill_width()
                    .padding_y(12.)
                    .border_top(1.)
                    .border_color(C::Divider)
                    .child(small(policy))
                    .child(spacer())
                    .child(super::tools::command_button(cx).key("intro-command"))
                    .child(flush_end(
                        quiet("Settings…")
                            .key("intro-settings")
                            .on_click(cx.listener(|app, _, _| app.show_page(Dialog::Settings))),
                        QUIET_INSET,
                    )),
            ),
        )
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
            colors: [[0.; 4]; 2],
            points: vec![(series, peak.time_us)],
            levels: vec![],
        })
    }
}
