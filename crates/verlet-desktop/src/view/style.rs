//! Window chrome is neutral. Status and plot colors carry the signal.
use super::{Color, Ui};
use crate::charts::TraceColor;
use rxui::Icon;
use std::sync::LazyLock;
pub(crate) use verlet_ui::style::themes;

// The order follows charts::COLOR_NAMES. Keep the hue of saved traces.
pub(super) fn ink(i: usize, cx: Ui<'_, '_>) -> Color {
    verlet_ui::style::ink(i, &cx.theme())
}

/// Palette entries follow the appearance. A custom color stays as saved.
pub(super) fn trace_ink(color: TraceColor, cx: Ui<'_, '_>) -> Color {
    color.ink(&cx.theme())
}

pub(super) use verlet_ui::style::{
    CHART, CLOCK, MEASURE, PIN, SIGNAL, contrast, name_button, swatch,
};

fn glyph(path: &str) -> Icon {
    Icon::from_svg_path([24., 24.], path).expect("valid built-in icon")
}

pub(super) static MARK: LazyLock<Icon> =
    LazyLock::new(|| glyph("M0 6H3L8 16 16 2H19L8 22Z M13 19 22 3H24L15 21Z").fill());
pub(super) static FORMULA: LazyLock<Icon> =
    LazyLock::new(|| glyph("M4 21q4 1 5-8l1-5q1-7 6-5M5 10h9m0 4 7 7m0-7-7 7"));

#[cfg(test)]
use rxui::{Theme, ThemeColor as C, rgb8};

#[test]
fn system_appearance_keeps_neutral_controls_and_respects_increased_contrast() {
    use rxui::{ColorScheme, SystemPreferences, ThemeMode};
    let set = themes();
    let mut preferences = SystemPreferences {
        accent_color: Some(rgb8(0, 80, 255)),
        ..Default::default()
    };
    for (scheme, theme) in [
        (ColorScheme::Light, &set.light),
        (ColorScheme::Dark, &set.dark),
    ] {
        preferences.color_scheme = Some(scheme);
        let resolved = set.resolve(ThemeMode::System, &preferences);
        assert_eq!(&resolved, theme);
        for role in [C::Background, C::Surface, C::Accent] {
            let [r, g, b, _] = resolved.color(role);
            assert_eq!((r, g), (g, b));
        }
    }
    preferences.high_contrast = true;
    assert_eq!(
        set.resolve(ThemeMode::System, &preferences),
        Theme::high_contrast()
    );
}

#[test]
fn contrast_follows_wcag_for_linear_colors() {
    let (black, white) = (rgb8(0, 0, 0), rgb8(255, 255, 255));
    assert!((contrast(black, white) - 21.).abs() < 1e-4);
    assert_eq!(contrast(white, black), contrast(black, white));
    assert_eq!(contrast(white, white), 1.);
    // #777 on white sits just under the 4.5 text threshold.
    let gray = contrast(rgb8(0x77, 0x77, 0x77), white);
    assert!((4.4..4.5).contains(&gray), "{gray}");
}
