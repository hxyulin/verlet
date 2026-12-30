use crate::actions::Tone;
use rxui::{Color, Theme, theme as C};
use verlet_ui::style::contrast;
pub(super) fn ink(theme: &Theme, tone: Tone) -> Color {
    let color = match tone {
        Tone::Plain => return C::TEXT,
        Tone::Good => C::SUCCESS,
        Tone::Warn => C::WARNING,
        Tone::Bad => C::DANGER,
    };
    // Keep the status legible when the pointer moves over the row.
    if [C::SURFACE, C::CONTROL_HOVER]
        .into_iter()
        .all(|bg| contrast(theme.color(color), theme.color(bg)) >= 4.5)
    {
        color
    } else {
        C::TEXT
    }
}
#[test]
fn map_text_keeps_contrast_in_each_appearance() {
    let themes = super::themes();
    for theme in [
        themes.light().clone(),
        themes.dark().clone(),
        Theme::high_contrast(),
    ] {
        for background in [C::SURFACE, C::CONTROL_HOVER] {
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

impl crate::Desk {
    pub(crate) fn page_map(&self, ui: &mut rxui::Ui<'_, Self>) {
        use crate::actions::{Entry, title};
        use verlet_ui::style::{compact_button, heading, small};
        let Some(tab) = self.tabs.get(self.current) else {
            return;
        };
        let Some(verlet_core::tree::NodeRef::Action(key)) = tab.browse.selected() else {
            return;
        };
        let entry = Entry::from(*key);
        let detail = tab.session_detail(entry, &tab.work.session.actions());
        heading(ui, title(*key)).font_size(13.);
        if let Some(name) = detail.open {
            compact_button(ui, name)
                .key("session-map-open")
                .on_click(move |d, cx| {
                    d.active().open_entry(entry);
                    cx.notify();
                });
        }
        if let Some(reason) = detail.refusal {
            let color = ink(&ui.theme(), Tone::Warn);
            small(ui, reason)
                .wrap()
                .key("session-map-reason")
                .color(color)
                .font_weight(500)
                .selectable();
        }
        for text in detail.lines {
            small(ui, text).wrap().selectable();
        }
    }
}
