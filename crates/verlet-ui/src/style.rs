//! Window chrome is neutral. Status and plot colors carry the signal.
use crate::plot::Color;
use rxui::{
    ButtonVariant, Element, FontFamily, FontWeight, Theme, ThemeColor as C, ThemeSet, button,
    column, label, rgb8, row, taffy::prelude::AlignItems,
};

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
pub fn mono(text: impl Into<String>) -> Element {
    label(text)
        .font_weight(FontWeight::MEDIUM)
        .font_family(FontFamily::Monospace)
        .font_size(12.)
}
pub fn panel() -> Element {
    column()
        .fill_width()
        .fill_height()
        .min_height(0.)
        .min_width(0.)
        .clip()
}
pub fn quiet(text: impl Into<String>) -> Element {
    button(text.into())
        .variant(ButtonVariant::Quiet)
        .font_size(12.)
}
pub fn toggle(text: impl Into<String>, selected: bool) -> Element {
    let button = quiet(text)
        .height(25.)
        .padding_x(9.)
        .accessibility_checked(selected);
    if selected {
        button
            .background(C::RowSelected)
            .color(C::Text)
            .font_weight(FontWeight::SEMIBOLD)
    } else {
        button
    }
}

pub fn rule() -> Element {
    row().width(1.).height(16.).background(C::Divider)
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

fn gray(n: u8) -> Color {
    rgb8(n, n, n)
}

fn graphite() -> Theme {
    Theme::dark()
        .colors(|c| {
            c.background = gray(16);
            c.surface = gray(25);
            c.raised = gray(35);
            c.control = gray(40);
            c.control_hover = gray(51);
            c.control_pressed = gray(24);
            c.control_disabled = gray(38);
            c.text = gray(245);
            c.text_muted = gray(181);
            c.text_disabled = gray(128);
            c.border = gray(67);
            c.border_disabled = gray(54);
            c.input = gray(18);
            c.input_border = gray(68);
            c.divider = gray(51);
            c.accent = gray(235);
            c.accent_hover = gray(255);
            c.accent_pressed = gray(209);
            c.accent_text = gray(17);
            c.focus = rgb8(209, 175, 255);
            c.selection = gray(82);
            c.selection_text = gray(255);
            c.caret = c.text;
            c.preedit = c.text;
            c.row_hover = gray(44);
            c.row_selected = gray(61);
            c.row_selected_inactive = gray(48);
            c.accent_subtle = gray(55);
            c.danger = rgb8(255, 116, 122);
            c.warning = rgb8(255, 189, 82);
            c.success = rgb8(102, 220, 145);
        })
        .metrics(|m| m.radius_large = 12.)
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
            c.border = gray(197);
            c.border_disabled = gray(212);
            c.input = gray(255);
            c.input_border = gray(184);
            c.divider = gray(220);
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
            c.row_selected_inactive = gray(226);
            c.accent_subtle = gray(226);
            c.danger = rgb8(184, 23, 50);
            c.warning = rgb8(137, 75, 0);
            c.success = rgb8(0, 105, 55);
        })
        .metrics(|m| m.radius_large = 12.)
        .shadows(|s| s.control = None)
}

// The order follows charts::COLOR_NAMES. Keep the hue of saved traces.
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
