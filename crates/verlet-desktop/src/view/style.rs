use rxui::Icon;
use std::sync::LazyLock;
#[cfg(test)]
use verlet_ui::style::contrast;
pub(crate) use verlet_ui::style::themes;
pub(super) use verlet_ui::style::{CHART, SIGNAL, dialog, name_button};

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
use rxui::{Color, Theme, theme as C};

#[test]
fn system_appearance_keeps_neutral_controls_and_respects_increased_contrast() {
    use rxui::{ColorScheme, SystemState, ThemeMode};
    let set = themes();
    let mut ui = rxui::TestUi::new(crate::tests::demo_desk(), [960., 660.]);
    ui.update(|_, cx| {
        cx.set_themes(themes());
        cx.set_theme_mode(ThemeMode::System);
    });
    let mut preferences = SystemState {
        accent_color: Some(Color::rgb(0, 80, 255)),
        ..Default::default()
    };
    for (scheme, theme) in [
        (ColorScheme::Light, set.light()),
        (ColorScheme::Dark, set.dark()),
    ] {
        preferences.color_scheme = Some(scheme);
        ui.set_system(preferences);
        let resolved = ui.window().theme();
        assert_eq!(&resolved, theme);
        for role in [C::BACKGROUND, C::SURFACE, C::ACCENT] {
            let [r, g, b, _] = resolved.color(role);
            assert_eq!((r, g), (g, b));
        }
    }
    preferences.high_contrast = true;
    assert_eq!(
        {
            ui.set_system(preferences);
            ui.window().theme()
        },
        Theme::high_contrast()
    );
}

#[test]
fn contrast_follows_wcag_for_linear_colors() {
    let color = |r, g, b| Theme::light().color(Color::rgb(r, g, b));
    let (black, white) = (color(0, 0, 0), color(255, 255, 255));
    assert!((contrast(black, white) - 21.).abs() < 1e-4);
    assert_eq!(contrast(white, black), contrast(black, white));
    assert_eq!(contrast(white, white), 1.);
    // #777 on white sits just under the 4.5 text threshold.
    let gray = contrast(color(0x77, 0x77, 0x77), white);
    assert!((4.4..4.5).contains(&gray), "{gray}");
}

/// Each pair has to stay apart on the panel and on a popup.
#[test]
fn popups_fields_and_rows_stand_out_from_what_is_behind_them() {
    let set = themes();
    for (name, theme) in [("dark", set.dark()), ("light", set.light())] {
        let ratio = |a, b| contrast(theme.color(a), theme.color(b));
        for under in [C::BACKGROUND, C::SURFACE, C::RAISED] {
            for (role, least) in [
                (C::INPUT_BORDER, 3.),
                (C::FOCUS, 4.5),
                (C::TEXT, 4.5),
                (C::TEXT_MUTED, 4.5),
                (C::DANGER, 4.5),
                (C::WARNING, 4.5),
                (C::SUCCESS, 4.5),
                (C::ROW_HOVER, 1.1),
                (C::ROW_SELECTED_INACTIVE, 1.25),
                (C::ROW_SELECTED, 1.4),
            ] {
                let got = ratio(role, under);
                assert!(got >= least, "{name}: {role:?} on {under:?} is {got:.2}");
            }
        }
        for row in [C::ROW_HOVER, C::ROW_SELECTED_INACTIVE, C::ROW_SELECTED] {
            assert!(ratio(C::TEXT_MUTED, row) >= 4.5, "{name}: {row:?}");
        }
        // Shadow fields are private. Reapply both rings in definition order,
        // since Theme equality also compares the order of size overrides.
        let ring = rxui::Shadow::new(C::INPUT_BORDER).spread(1.);
        assert_eq!(
            theme
                .clone()
                .with_shadow(C::POPOVER_SHADOW, ring)
                .with_shadow(C::MODAL_SHADOW, ring),
            *theme
        );
    }
}

/// Renders the connect dialog in every appearance and samples the window behind it.
#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_dialog_dims_the_window_and_shows_its_edge() {
    use crate::hardware::{ConnectionPage, Setup};

    let size = [960, 660];
    let set = themes();
    for (name, theme) in [
        ("dark", set.dark().clone()),
        ("light", set.light().clone()),
        ("high-contrast", Theme::high_contrast()),
    ] {
        let mut ui = crate::tests::rendered(crate::tests::demo_desk(), [960., 660.]);

        ui.window().set_theme(theme);
        ui.settle();
        crate::tests::frame(&mut ui, &format!("{name}-window"), size);
        let clear = ui.picture(1.).pixels;
        ui.click(rxui::Find::key("open-menu"));
        crate::tests::frame(&mut ui, &format!("{name}-menu"), size);
        ui.update(|d, cx| {
            d.menu = None;
            d.setup = Some(Setup::for_connection(ConnectionPage::Swd));
            cx.notify();
        });
        crate::tests::frame(&mut ui, &format!("{name}-dialog"), size);
        let dimmed = ui.picture(1.).pixels;
        // Pictures hold sRGB values. The backdrop scales linear light.
        let light = |p: &[u8]| {
            p[..size[0] as usize * 40 * 4]
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|p| &p[..3])
                .map(|&v| (f64::from(v) / 255.).powf(2.2))
                .sum::<f64>()
        };
        let (clear, dimmed) = (light(&clear), light(&dimmed));
        assert!(dimmed <= clear * 0.55, "{name}: {dimmed} of {clear}");
    }
}
