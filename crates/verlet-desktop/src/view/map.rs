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

// RXUI03-STUB E map
impl crate::Desk {
    pub(crate) fn page_map(&self, ui: &mut rxui::Ui<'_, Self>) {
        ui.label("Map · unavailable during migration");
    }
}
