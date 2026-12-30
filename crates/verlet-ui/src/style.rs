//! Window chrome is neutral. Status and plot colors carry the signal.
use rxui::{
    Align, Color, Element, FontFamily, Icon, Shadow, Text, Theme, Themes, kinds::*, theme as C,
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

/// WCAG contrast of straight sRGB colors returned by Theme::color.
pub fn contrast(a: [f32; 4], b: [f32; 4]) -> f32 {
    let linear = |x: f32| {
        if x <= 0.04045 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        }
    };
    let luminance =
        |[r, g, b, _]: [f32; 4]| 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b);
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}
/// A count followed by a noun with a regular plural.
pub fn count(n: u64, noun: &str) -> String {
    let suffix = if n == 1 { "" } else { "s" };
    format!("{n} {noun}{suffix}")
}

pub const MONO: FontFamily = FontFamily::MONOSPACE;
pub fn themes() -> Themes {
    Themes::new(paper(), graphite())
}
pub fn dialog(theme: &Theme) -> Color {
    Color::rgb(0, 0, 0).with_alpha(if theme.is_dark() { 0.75 } else { 0.5 })
}
pub fn line<'a, 'u, V: 'static>(ui: &'a mut rxui::Ui<'u, V>) -> Element<'a, rxui::Ui<'u, V>, Line> {
    ui.row().align(Align::Center).gap(8.)
}
pub fn panel<'a, 'u, V: 'static>(
    ui: &'a mut rxui::Ui<'u, V>,
) -> Element<'a, rxui::Ui<'u, V>, Line> {
    ui.column().fill().clip()
}
pub fn dot<'a, 'u, V: 'static>(
    ui: &'a mut rxui::Ui<'u, V>,
    color: Color,
) -> Element<'a, rxui::Ui<'u, V>, Block> {
    ui.block().width(8.).height(8.).radius(4.).background(color)
}
pub fn rule<'a, 'u, V: 'static>(
    ui: &'a mut rxui::Ui<'u, V>,
) -> Element<'a, rxui::Ui<'u, V>, Block> {
    ui.block().width(1.).height(16.).background(C::DIVIDER)
}
pub fn small<'a, 'u, V: 'static>(
    ui: &'a mut rxui::Ui<'u, V>,
    text: impl Into<Text>,
) -> Element<'a, rxui::Ui<'u, V>, Label> {
    ui.label(text).font_size(12.).color(C::TEXT_MUTED)
}
pub fn heading<'a, 'u, V: 'static>(
    ui: &'a mut rxui::Ui<'u, V>,
    text: impl Into<Text>,
) -> Element<'a, rxui::Ui<'u, V>, Label> {
    ui.label(text).font_size(14.).font_weight(600)
}
pub fn mono<'a, 'u, V: 'static>(
    ui: &'a mut rxui::Ui<'u, V>,
    text: impl Into<Text>,
) -> Element<'a, rxui::Ui<'u, V>, Label> {
    ui.label(text).font_family(MONO).font_size(12.)
}
pub fn compact_button<'a, 'u, V: 'static>(
    ui: &'a mut rxui::Ui<'u, V>,
    text: impl Into<Text>,
) -> Element<'a, rxui::Ui<'u, V>, Button> {
    ui.button(text)
        .height(26.)
        .padding_y(0.)
        .font_size(12.)
        .text_align(Align::Center)
}
/// RXUI writes a disabled primary button in the focus color when the accent is light.
pub trait PrimaryUnless {
    /// The most important action, or a plain disabled button.
    fn primary_unless(self, disabled: bool) -> Self;
}
impl<V: 'static> PrimaryUnless for Element<'_, rxui::Ui<'_, V>, Button> {
    fn primary_unless(self, disabled: bool) -> Self {
        if disabled {
            self.disabled(true)
        } else {
            self.primary()
        }
    }
}
pub fn quiet<'a, 'u, V: 'static>(
    ui: &'a mut rxui::Ui<'u, V>,
    text: impl Into<Text>,
) -> Element<'a, rxui::Ui<'u, V>, Button> {
    compact_button(ui, text).quiet()
}
pub fn name_button<'a, 'u, V: 'static>(
    ui: &'a mut rxui::Ui<'u, V>,
    text: impl Into<Text>,
) -> Element<'a, rxui::Ui<'u, V>, Button> {
    quiet(ui, text)
        .height(24.)
        .padding_x(2.)
        .text_align(Align::Start)
}
pub fn toggle<'a, 'u, V: 'static>(
    ui: &'a mut rxui::Ui<'u, V>,
    text: impl Into<Text>,
    selected: bool,
) -> Element<'a, rxui::Ui<'u, V>, Button> {
    let b = quiet(ui, text)
        .height(25.)
        .padding_x(9.)
        .accessibility_checked(selected);
    if selected {
        b.background(C::ROW_SELECTED)
            .color(C::TEXT)
            .font_weight(500)
    } else {
        b
    }
}
pub fn cursor_button<'a, 'u, V: 'static>(
    ui: &'a mut rxui::Ui<'u, V>,
    label: &str,
    color: Color,
    active: bool,
) -> Element<'a, rxui::Ui<'u, V>, Button> {
    let b = compact_button(ui, label)
        .key(format!("handle-{label}"))
        .accessibility_checked(active)
        .width(30.)
        .height(24.)
        .padding_x(0.);
    if active { b } else { b.quiet() }.color(color)
}
pub fn row_button<'a, 'u, V: 'static>(
    ui: &'a mut rxui::Ui<'u, V>,
    height: f32,
) -> Element<'a, rxui::Ui<'u, V>, Line> {
    ui.column()
        .pressable()
        .height(height)
        .padding_x(C::CONTROL_PADDING)
        .justify(rxui::Justify::Center)
}
pub fn swatch<'a, 'u, V: 'static>(
    ui: &'a mut rxui::Ui<'u, V>,
    width: f32,
    color: Color,
) -> Element<'a, rxui::Ui<'u, V>, Area> {
    ui.canvas(move |_, c| {
        let [w, h] = c.size();
        c.fill_rect([(w - 16.) / 2., (h - 3.) / 2., 16., 3.], 1.5, color);
    })
    .pressable()
    .width(width)
    .height(24.)
}
fn gray(n: u8) -> Color {
    Color::rgb(n, n, n)
}

fn graphite() -> Theme {
    Theme::dark()
        .with_color(C::BACKGROUND, gray(2))
        .with_color(C::SURFACE, gray(9))
        .with_color(C::RAISED, gray(22))
        .with_color(C::CONTROL, gray(32))
        .with_color(C::CONTROL_HOVER, gray(48))
        .with_color(C::CONTROL_PRESSED, gray(13))
        .with_color(C::CONTROL_DISABLED, gray(17))
        .with_color(C::TEXT, gray(245))
        .with_color(C::TEXT_MUTED, gray(169))
        .with_color(C::TEXT_DISABLED, gray(128))
        .with_color(C::BORDER, gray(72))
        .with_color(C::BORDER_DISABLED, gray(42))
        .with_color(C::INPUT, gray(5))
        .with_color(C::INPUT_BORDER, gray(100))
        .with_color(C::DIVIDER, gray(40))
        .with_color(C::RAISED_BORDER, C::DIVIDER)
        .with_color(C::ACCENT, gray(235))
        .with_color(C::ACCENT_HOVER, gray(255))
        .with_color(C::ACCENT_PRESSED, gray(209))
        .with_color(C::ACCENT_TEXT, gray(17))
        .with_color(C::FOCUS, Color::rgb(209, 175, 255))
        .with_color(C::SELECTION, gray(82))
        .with_color(C::SELECTION_TEXT, gray(255))
        .with_color(C::CARET, C::TEXT)
        .with_color(C::PREEDIT, C::TEXT)
        .with_color(C::ROW_HOVER, gray(38))
        .with_color(C::ROW_SELECTED, gray(54))
        .with_color(C::ROW_SELECTED_INACTIVE, gray(46))
        .with_color(C::ACCENT_SUBTLE, gray(32))
        .with_color(C::DANGER, Color::rgb(255, 116, 122))
        .with_color(C::WARNING, Color::rgb(255, 189, 82))
        .with_color(C::SUCCESS, Color::rgb(102, 220, 145))
        .with_size(C::RADIUS_LARGE, 12.)
        .with_shadow(C::POPOVER_SHADOW, Shadow::new(C::INPUT_BORDER).spread(1.))
        .with_shadow(C::MODAL_SHADOW, Shadow::new(C::INPUT_BORDER).spread(1.))
}

fn paper() -> Theme {
    Theme::light()
        .with_color(C::BACKGROUND, gray(255))
        .with_color(C::SURFACE, gray(245))
        .with_color(C::RAISED, gray(255))
        .with_color(C::CONTROL, gray(255))
        .with_color(C::CONTROL_HOVER, gray(228))
        .with_color(C::CONTROL_PRESSED, gray(217))
        .with_color(C::CONTROL_DISABLED, gray(234))
        .with_color(C::TEXT, gray(22))
        .with_color(C::TEXT_MUTED, gray(78))
        .with_color(C::TEXT_DISABLED, gray(125))
        .with_color(C::BORDER, gray(168))
        .with_color(C::BORDER_DISABLED, gray(212))
        .with_color(C::INPUT, gray(255))
        .with_color(C::INPUT_BORDER, gray(140))
        .with_color(C::DIVIDER, gray(212))
        .with_color(C::RAISED_BORDER, C::DIVIDER)
        .with_color(C::ACCENT, gray(32))
        .with_color(C::ACCENT_HOVER, gray(50))
        .with_color(C::ACCENT_PRESSED, gray(5))
        .with_color(C::ACCENT_TEXT, gray(255))
        .with_color(C::FOCUS, Color::rgb(112, 50, 174))
        .with_color(C::SELECTION, gray(56))
        .with_color(C::SELECTION_TEXT, gray(255))
        .with_color(C::CARET, C::TEXT)
        .with_color(C::PREEDIT, C::TEXT)
        .with_color(C::ROW_HOVER, gray(231))
        .with_color(C::ROW_SELECTED, gray(206))
        .with_color(C::ROW_SELECTED_INACTIVE, gray(218))
        .with_color(C::ACCENT_SUBTLE, gray(226))
        .with_color(C::DANGER, Color::rgb(184, 23, 50))
        .with_color(C::WARNING, Color::rgb(137, 75, 0))
        .with_color(C::SUCCESS, Color::rgb(0, 105, 55))
        .with_size(C::RADIUS_LARGE, 12.)
        .with_shadow(C::POPOVER_SHADOW, Shadow::new(C::INPUT_BORDER).spread(1.))
        .with_shadow(C::MODAL_SHADOW, Shadow::new(C::INPUT_BORDER).spread(1.))
}

// The order follows color::NAMES. Keep the hue of saved traces.
pub fn ink(i: usize, theme: &Theme) -> Color {
    let palette = if theme.color(C::BACKGROUND)[1] < 0.3 {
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
    Color::rgb(r, g, b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rxui::{
        Entity, TestUi, Ui, View,
        render::text::{Fit, FontStyle, Glyph, TextEngine},
    };
    use std::collections::HashMap;
    struct Samples;
    impl View for Samples {
        fn build(&self, ui: &mut Ui<'_, Self>) {
            ui.column().show(|ui| {
                heading(ui, "Chart");
                toggle(ui, "On", true);
                toggle(ui, "Off", false);
                small(ui, "rad/s");
                cursor_button(ui, "A", Color::rgb(123, 181, 255), true);
                cursor_button(ui, "B", Color::rgb(255, 185, 91), false);
            });
        }
    }
    #[test]
    fn both_cursor_buttons_keep_their_trace_color() {
        let ui = TestUi::new(Samples, [400., 300.]);
        for (label, color) in [
            ("A", Color::rgb(123, 181, 255)),
            ("B", Color::rgb(255, 185, 91)),
        ] {
            assert_eq!(
                ui.find(rxui::Find::key(format!("handle-{label}"))).color,
                color
            );
        }
        assert!(ui.warnings().is_empty());
    }
    #[derive(Default)]
    struct Measure(std::rc::Rc<std::cell::RefCell<HashMap<String, u16>>>);
    impl TextEngine for Measure {
        fn texture_size(&self) -> u32 {
            1
        }
        fn take_uploads(&mut self) -> Vec<rxui::render::scene::GlyphUpload> {
            vec![]
        }
        fn upload_again(&mut self) {}
        fn generation(&self) -> u32 {
            0
        }

        fn measure(&mut self, text: &str, style: &FontStyle, _: Fit) -> [f32; 2] {
            self.0.borrow_mut().insert(text.to_owned(), style.weight);
            [text.len() as f32 * 8., 20.]
        }
        fn glyphs(
            &mut self,
            text: &str,
            style: &FontStyle,
            fit: Fit,
            _: f32,
            _: &mut Vec<Glyph>,
        ) -> [f32; 2] {
            self.measure(text, style, fit)
        }
    }
    #[test]
    fn captions_step_down_from_heading_to_selection_to_plain() {
        let m = Measure::default();
        let weights = m.0.clone();
        let _ui = TestUi::with_engine(&Entity::new(Samples), [400., 300.], m);
        let weights = weights.borrow();
        assert!(weights["Chart"] > weights["On"]);
        assert!(weights["On"] > weights["Off"]);
        assert_eq!(weights["Off"], weights["rad/s"]);
    }
}
