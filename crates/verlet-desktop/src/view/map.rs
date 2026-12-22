//! Details of a session action in the Browser. An action that cannot run
//! stays in the list, and selecting it gives the reason.
use super::{C, Tab, Ui, small};
use crate::actions::{Actions, Entry, Tone, title};
use rxui::{Element, FontWeight, IntoElement, Theme};
use verlet_core::tree::ActionKey;
use verlet_ui::style::{compact_button, contrast, heading};

pub(super) fn ink(theme: &Theme, tone: Tone) -> C {
    let color = match tone {
        Tone::Plain => return C::Text,
        Tone::Good => C::Success,
        Tone::Warn => C::Warning,
        Tone::Bad => C::Danger,
    };
    // Keep the status legible when the pointer moves over the row.
    if [C::Surface, C::ControlHover]
        .into_iter()
        .all(|bg| contrast(theme.color(color), theme.color(bg)) >= 4.5)
    {
        color
    } else {
        C::Text
    }
}

impl Tab {
    pub(super) fn action_details(
        &self,
        cx: Ui<'_, '_>,
        pane: Element,
        key: ActionKey,
        actions: &Actions,
    ) -> Element {
        let entry = Entry::from(key);
        let detail = self.session_detail(entry, actions);
        let mut pane = pane.child(heading(title(key)).font_size(13.));
        if let Some(name) = detail.open {
            pane = pane.child(
                compact_button(name)
                    .key("session-map-open")
                    .on_click(cx.listener(move |app, _, _| app.active().open_entry(entry))),
            );
        }
        if let Some(reason) = detail.refusal {
            pane = pane.child(
                small(reason)
                    .key("session-map-reason")
                    .color(ink(&cx.theme(), Tone::Warn))
                    .font_weight(FontWeight::MEDIUM)
                    .selectable(true),
            );
        }
        for text in detail.lines {
            pane = pane.child(small(text).selectable(true));
        }
        pane
    }
}

#[test]
fn map_text_keeps_contrast_in_each_appearance() {
    let themes = super::themes();
    for theme in [themes.light, themes.dark, Theme::high_contrast()] {
        for background in [C::Surface, C::ControlHover] {
            for tone in [Tone::Plain, Tone::Good, Tone::Warn, Tone::Bad] {
                let color = ink(&theme, tone);
                let ratio = contrast(theme.color(color), theme.color(background));
                assert!(
                    ratio >= 4.5,
                    "{tone:?} on {background:?} has contrast {ratio}"
                );
            }
        }
    }
}
