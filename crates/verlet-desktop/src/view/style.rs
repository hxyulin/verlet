//! Window chrome is neutral. Status and plot colors carry the signal.
use super::{Color, Ui};
use crate::charts::TraceColor;
use rxui::Icon;
use std::sync::LazyLock;
#[cfg(test)]
use verlet_ui::style::contrast;
pub(crate) use verlet_ui::style::themes;

// The order follows color::NAMES. Keep the hue of saved traces.
pub(super) fn ink(i: usize, cx: Ui<'_, '_>) -> Color {
    verlet_ui::style::ink(i, &cx.theme())
}

/// Palette entries follow the appearance. A custom color stays as saved.
pub(super) fn trace_ink(color: TraceColor, cx: Ui<'_, '_>) -> Color {
    color.ink(&cx.theme())
}

pub(super) use verlet_ui::style::{CHART, CLOCK, MEASURE, SIGNAL, dialog, name_button, swatch};

fn glyph(path: &str) -> Icon {
    Icon::from_svg_path([24., 24.], path).expect("valid built-in icon")
}

pub(super) static MARK: LazyLock<Icon> =
    LazyLock::new(|| glyph("M0 6H3L8 16 16 2H19L8 22Z M13 19 22 3H24L15 21Z").fill());
/// The pointer that acts out a task of the guide.
#[cfg(any(feature = "mock", test))]
pub(super) static POINTER: LazyLock<Icon> = LazyLock::new(|| {
    Icon::from_svg_path([25., 29.], "M3 2v20l5.4-4.8 3.6 8 4.2-1.9-3.6-7.8H20z")
        .expect("valid built-in icon")
        .fill()
});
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

/// Each pair has to stay apart on the panel and on a popup.
#[test]
fn popups_fields_and_rows_stand_out_from_what_is_behind_them() {
    let set = themes();
    for (name, theme) in [("dark", &set.dark), ("light", &set.light)] {
        let ratio = |a, b| contrast(theme.color(a), theme.color(b));
        for under in [C::Background, C::Surface, C::Raised] {
            for (role, least) in [
                (C::InputBorder, 3.),
                (C::Focus, 4.5),
                (C::Text, 4.5),
                (C::TextMuted, 4.5),
                (C::Danger, 4.5),
                (C::Warning, 4.5),
                (C::Success, 4.5),
                (C::RowHover, 1.1),
                (C::RowSelectedInactive, 1.25),
                (C::RowSelected, 1.4),
            ] {
                let got = ratio(role, under);
                assert!(got >= least, "{name}: {role:?} on {under:?} is {got:.2}");
            }
        }
        for row in [C::RowHover, C::RowSelectedInactive, C::RowSelected] {
            assert!(ratio(C::TextMuted, row) >= 4.5, "{name}: {row:?}");
        }
        for level in [rxui::Elevation::Popover, rxui::Elevation::Modal] {
            let ring = theme.shadow(level).unwrap();
            assert_eq!(ring.color, C::InputBorder.into());
            assert_eq!((ring.blur, ring.spread), (0., 1.));
        }
    }
}

/// Renders the connect dialog in every appearance and samples the window behind it.
#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_dialog_dims_the_window_and_shows_its_edge() {
    use crate::hardware::{ConnectionPage, Setup};
    let graphics = pollster::block_on(rxui::drawing::GraphicsContext::headless()).unwrap();
    let size = [960, 660];
    let set = themes();
    for (name, theme) in [
        ("dark", set.dark),
        ("light", set.light),
        ("high-contrast", Theme::high_contrast()),
    ] {
        let mut ui = rxui::TestUi::new(&graphics, size, crate::tests::demo_desk()).unwrap();
        ui.painter_mut().fonts_mut().load_system_fonts();
        ui.parts().1.set_theme(theme).unwrap();
        crate::tests::frame(&mut ui, &format!("{name}-window"), size);
        let clear = ui.render().unwrap();
        assert!(ui.click("open-menu").unwrap());
        crate::tests::frame(&mut ui, &format!("{name}-menu"), size);
        let root = ui.entity().clone();
        ui.runtime().update(|cx| {
            root.update(cx, |d, _| {
                d.menu = None;
                d.setup = Some(Setup::for_connection(ConnectionPage::Swd));
            })
        });
        crate::tests::frame(&mut ui, &format!("{name}-dialog"), size);
        let dimmed = ui.render().unwrap();
        let sum = |p: &[u8]| {
            p[..size[0] as usize * 40 * 4]
                .iter()
                .map(|&v| u64::from(v))
                .sum::<u64>()
        };
        // Alpha adds 255 to every pixel in both sums.
        let alpha = u64::from(size[0]) * 40 * 255;
        let (clear, dimmed) = (sum(&clear) - alpha, sum(&dimmed) - alpha);
        assert!(dimmed * 100 <= clear * 55, "{name}: {dimmed} of {clear}");
    }
}
