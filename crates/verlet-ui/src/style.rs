//! Window chrome is neutral. Status and plot colors carry the signal.
use crate::plot::Color;
use rxui::{
    BoxShadow, ButtonVariant, Element, FontFamily, FontWeight, Icon, IntoElement, Overlay,
    TextAlign, TextOverflow, Theme, ThemeColor as C, ThemeSet, ThemeShadows, button, column, label,
    rgb8, row,
    taffy::prelude::{AlignItems, JustifyContent},
};
use std::sync::LazyLock;

fn glyph(path: &str) -> Icon {
    Icon::from_svg_path([24., 24.], path).expect("valid built-in icon")
}

pub static SIGNAL: LazyLock<Icon> = LazyLock::new(|| glyph("M2 12h5l3-9 4 18 3-9h5"));
pub static MEASURE: LazyLock<Icon> =
    LazyLock::new(|| glyph("M5 19 19 5m-14 8-3 3 6 6 3-3M13 5l3-3 6 6-3 3M11 9l4 4"));
pub static CHART: LazyLock<Icon> = LazyLock::new(|| glyph("M3 3v17h18M7 14l4-5 4 3 6-8"));
pub static PIN: LazyLock<Icon> =
    LazyLock::new(|| glyph("M14 3l7 7m-1-1-6 7v4L4 10h4l7-6M3 21l6-6"));
pub static CLOCK: LazyLock<Icon> =
    LazyLock::new(|| glyph("M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0ZM12 6v6l4 2"));

/// WCAG contrast ratio of two opaque linear colors, from 1 to 21.
pub fn contrast(a: Color, b: Color) -> f32 {
    let luminance = |[r, g, b, _]: Color| 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// A filled circle that marks a row.
pub fn dot(color: impl Into<rxui::StyleColor>) -> Element {
    row()
        .size(8., 8.)
        .radius(4.)
        .background(color)
        .flex_shrink(0.)
}

/// A count followed by a noun with a regular plural.
pub fn count(n: u64, noun: &str) -> String {
    let suffix = if n == 1 { "" } else { "s" };
    format!("{n} {noun}{suffix}")
}

pub fn line() -> Element {
    row().align_items(AlignItems::CENTER).gap(8.)
}
pub fn grow(e: Element) -> Element {
    e.min_width(0.).min_height(0.).flex_basis(0.).flex_grow(1.)
}
pub fn spacer() -> Element {
    grow(row())
}
pub fn small(text: impl Into<String>) -> Element {
    label(text).font_size(12.).color(C::TextMuted)
}
pub fn heading(text: impl Into<String>) -> Element {
    label(text).font_size(14.).font_weight(FontWeight::SEMIBOLD)
}
/// Prefer platform fonts for readings and formula inputs. A generic medium
/// monospace request can pick a different developer font on every machine.
pub static MONO: LazyLock<FontFamily> = LazyLock::new(|| match std::env::consts::OS {
    "macos" => "Menlo".into(),
    "windows" => "Consolas".into(),
    "linux" => "DejaVu Sans Mono".into(),
    _ => FontFamily::Monospace,
});
pub fn mono(text: impl Into<String>) -> Element {
    label(text).font_family(MONO.clone()).font_size(12.)
}
pub fn panel() -> Element {
    column()
        .fill_width()
        .fill_height()
        .min_height(0.)
        .min_width(0.)
        .clip()
}
/// A single-line action. RXUI centers the measured caption in the available
/// height. Leave that height to the font, even in a shorter toolbar.
pub fn compact_button(text: impl Into<String>) -> Element {
    button(text.into())
        .height(26.)
        .padding_y(0.)
        .font_size(12.)
        .text_align(TextAlign::Center)
        .text_overflow(TextOverflow::Ellipsis)
}

pub fn quiet(text: impl Into<String>) -> Element {
    compact_button(text).variant(ButtonVariant::Quiet)
}

/// Keep names aligned to the start of a column even when the column grows.
pub fn name_button(text: impl Into<String>) -> Element {
    quiet(text)
        .height(24.)
        .padding_x(2.)
        .text_align(TextAlign::Left)
}

/// A and B have narrow, equal hit targets. Reserve the full width for the glyph.
pub fn cursor_button(label: &str, color: Color, active: bool) -> Element {
    compact_button(label)
        .key(format!("handle-{label}"))
        .variant(if active {
            ButtonVariant::Default
        } else {
            ButtonVariant::Quiet
        })
        .accessibility_checked(active)
        .color(color)
        .size(30., 24.)
        .padding_x(0.)
        .flex_shrink(0.)
}

/// A clickable row with custom content. RXUI lays its children out in a
/// column, so center the whole block vertically and let it use the full width.
pub fn row_button(height: f32, content: Element) -> Element {
    button(content)
        .variant(ButtonVariant::Quiet)
        .height(height)
        .padding_y(0.)
        .justify_content(JustifyContent::CENTER)
}

/// The trace visibility button in chart legends and watch rows.
pub fn swatch(width: f32, color: Color) -> Element {
    row_button(24., row().size(16., 3.).radius(1.5).background(color))
        .width(width)
        .padding_x(0.)
        .align_items(AlignItems::CENTER)
        .flex_shrink(0.)
}
/// The fill marks the selection. Its caption stays lighter than a heading.
pub fn toggle(text: impl Into<String>, selected: bool) -> Element {
    let button = quiet(text)
        .height(25.)
        .padding_x(9.)
        .accessibility_checked(selected);
    if selected {
        button
            .background(C::RowSelected)
            .color(C::Text)
            .font_weight(FontWeight::MEDIUM)
    } else {
        button
    }
}

pub fn rule() -> Element {
    row().width(1.).height(16.).background(C::Divider)
}

/// A dialog over a dimmed window. RXUI blends its scrim in linear light,
/// which leaves dark content almost as bright as before.
pub fn dialog(overlay: Overlay, theme: &Theme) -> Element {
    let dark = theme.color(C::Background)[1] < 0.3;
    overlay
        .into_element()
        .background([0., 0., 0., if dark { 0.75 } else { 0.5 }])
}

/// Graphite and paper. A system high contrast preference overrides both.
pub fn themes() -> ThemeSet {
    ThemeSet {
        dark: graphite(),
        light: paper(),
        follow_accent: false,
        ..ThemeSet::default() // Keep the system high contrast override.
    }
}

/// Match raised borders to plot grids in both themes.
/// A hard ring gives popups and dialogs a stronger edge without a brighter grid.
/// A drop shadow does not show on black.
fn outline(s: &mut ThemeShadows) {
    let ring = Some(BoxShadow::new(C::InputBorder).spread(1.));
    s.control = None;
    s.popover = ring;
    s.modal = ring;
}

fn gray(n: u8) -> Color {
    rgb8(n, n, n)
}

fn graphite() -> Theme {
    Theme::dark()
        .colors(|c| {
            c.background = gray(2);
            c.surface = gray(9);
            c.raised = gray(22);
            c.control = gray(32);
            c.control_hover = gray(48);
            c.control_pressed = gray(13);
            c.control_disabled = gray(17);
            c.text = gray(245);
            c.text_muted = gray(169);
            c.text_disabled = gray(128);
            c.border = gray(72);
            c.border_disabled = gray(42);
            c.input = gray(5);
            c.input_border = gray(100);
            c.divider = gray(40);
            c.raised_border = c.divider;
            c.accent = gray(235);
            c.accent_hover = gray(255);
            c.accent_pressed = gray(209);
            c.accent_text = gray(17);
            c.focus = rgb8(209, 175, 255);
            c.selection = gray(82);
            c.selection_text = gray(255);
            c.caret = c.text;
            c.preedit = c.text;
            c.row_hover = gray(38);
            c.row_selected = gray(54);
            c.row_selected_inactive = gray(46);
            c.accent_subtle = gray(32);
            c.danger = rgb8(255, 116, 122);
            c.warning = rgb8(255, 189, 82);
            c.success = rgb8(102, 220, 145);
        })
        .metrics(|m| m.radius_large = 12.)
        .shadows(outline)
}

fn paper() -> Theme {
    Theme::light()
        .colors(|c| {
            c.background = gray(255);
            c.surface = gray(245);
            c.raised = gray(255);
            c.control = gray(255);
            c.control_hover = gray(228);
            c.control_pressed = gray(217);
            c.control_disabled = gray(234);
            c.text = gray(22);
            c.text_muted = gray(78);
            c.text_disabled = gray(125);
            c.border = gray(168);
            c.border_disabled = gray(212);
            c.input = gray(255);
            c.input_border = gray(140);
            c.divider = gray(212);
            c.raised_border = c.divider;
            c.accent = gray(32);
            c.accent_hover = gray(50);
            c.accent_pressed = gray(5);
            c.accent_text = gray(255);
            c.focus = rgb8(112, 50, 174);
            c.selection = gray(56);
            c.selection_text = gray(255);
            c.caret = c.text;
            c.preedit = c.text;
            c.row_hover = gray(231);
            c.row_selected = gray(206);
            c.row_selected_inactive = gray(218);
            c.accent_subtle = gray(226);
            c.danger = rgb8(184, 23, 50);
            c.warning = rgb8(137, 75, 0);
            c.success = rgb8(0, 105, 55);
        })
        .metrics(|m| m.radius_large = 12.)
        .shadows(outline)
}

// The order follows color::NAMES. Keep the hue of saved traces.
pub fn ink(i: usize, theme: &Theme) -> Color {
    let palette = if theme.color(C::Background)[1] < 0.3 {
        [
            (123, 181, 255),
            (83, 224, 215),
            (255, 185, 91),
            (200, 162, 255),
            (245, 147, 201),
        ]
    } else {
        [
            (33, 79, 190),
            (0, 106, 100),
            (152, 71, 0),
            (112, 50, 171),
            (166, 27, 99),
        ]
    };
    let (r, g, b) = palette[i % palette.len()];
    rgb8(r, g, b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rxui::{ElementId, Runtime, TextMeasure, TextRequest, Ui, UiError, View, ViewContext};

    struct Samples;
    impl View for Samples {
        fn view(&self, _: &mut ViewContext<'_, Self>) -> impl IntoElement {
            column()
                .child(heading("Chart").key("heading"))
                .child(toggle("On", true).key("on"))
                .child(toggle("Off", false).key("off"))
                .child(small("rad/s").key("small"))
        }
    }

    struct Measure;
    impl TextMeasure for Measure {
        fn measure(&mut self, _: ElementId, r: TextRequest<'_>) -> Result<[f32; 2], UiError> {
            Ok([r.text.len() as f32 * 8., 20.])
        }
    }

    #[test]
    fn captions_step_down_from_heading_to_selection_to_plain() {
        let mut runtime = Runtime::new();
        let root = runtime.update(|cx| cx.new(|_| Samples));
        let mut ui = Ui::new(&mut runtime, root).unwrap();
        ui.prepare(&mut runtime, [400., 300.], &mut Measure)
            .unwrap();
        let weight = |key: &'static str| {
            ui.elements()
                .find(|e| e.key == Some(&key.into()))
                .unwrap_or_else(|| panic!("{key}"))
                .text_style
                .weight
        };
        assert!(weight("heading") > weight("on"));
        assert!(weight("on") > weight("off"));
        assert_eq!(weight("off"), weight("small"));
    }
}
