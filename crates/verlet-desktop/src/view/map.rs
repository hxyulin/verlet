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

// RXUI03-STUB E page_map
impl crate::Desk {
    pub(crate) fn page_map(&self, ui: &mut rxui::Ui<'_, Self>) {
        ui.label("Map · unavailable during migration");
    }
}
