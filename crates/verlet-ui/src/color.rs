//! A trace color is a theme palette name or one fixed sRGB value.
use std::{fmt, str::FromStr};

/// Palette names in swatch order. Workspace files store these.
pub const NAMES: [&str; 5] = ["blue", "teal", "amber", "purple", "pink"];

const FORMS: &str = "Use a palette name, #rgb, #rrggbb, rgb(r, g, b) or hsl(h, s%, l%)";
const HEX: &str = "Hex colors need 3 or 6 digits";
const OPAQUE: &str = "Trace colors are opaque. Remove the alpha value";
const RGB: &str = "rgb() needs three values from 0 to 255 or 0% to 100%";
const HSL: &str = "hsl() needs a hue, then saturation and lightness from 0% to 100%";

/// Parses names and CSS forms. Displays the name or lowercase `#rrggbb`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TraceColor(Kind);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// An index into [`NAMES`]. The shade follows the appearance.
    Palette(usize),
    /// sRGB bytes, the same in every appearance.
    Rgb([u8; 3]),
}

impl TraceColor {
    /// The palette entry at `index`, wrapping past the last name.
    pub const fn palette(index: usize) -> Self {
        Self(Kind::Palette(index % NAMES.len()))
    }

    pub const fn rgb(rgb: [u8; 3]) -> Self {
        Self(Kind::Rgb(rgb))
    }

    pub const fn kind(self) -> Kind {
        self.0
    }

    /// Palette entries follow the appearance. A custom color stays as saved.
    pub fn ink(self, theme: &rxui::Theme) -> crate::plot::Color {
        match self.0 {
            Kind::Palette(i) => crate::style::ink(i, theme),
            Kind::Rgb([r, g, b]) => rxui::Color::rgb(r, g, b),
        }
    }
}

impl fmt::Display for TraceColor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Kind::Palette(i) => f.write_str(NAMES[i]),
            Kind::Rgb([r, g, b]) => write!(f, "#{r:02x}{g:02x}{b:02x}"),
        }
    }
}

impl FromStr for TraceColor {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let text = text.trim().to_ascii_lowercase();
        if text.is_empty() {
            return Err("Enter a color");
        }
        if let Some(i) = NAMES.iter().position(|name| *name == text) {
            return Ok(Self::palette(i));
        }
        if let Some(digits) = text.strip_prefix('#') {
            return hex(digits).map(Self::rgb);
        }
        if let Some(rest) = text.strip_prefix("rgb") {
            let [r, g, b] = arguments(rest, RGB)?;
            return Ok(Self::rgb([channel(r)?, channel(g)?, channel(b)?]));
        }
        if let Some(rest) = text.strip_prefix("hsl") {
            let [h, s, l] = arguments(rest, HSL)?;
            let hue = number(h.strip_suffix("deg").unwrap_or(h)).ok_or(HSL)?;
            return Ok(Self::rgb(hsl(hue, fraction(s)?, fraction(l)?)));
        }
        Err(FORMS)
    }
}

fn hex(digits: &str) -> Result<[u8; 3], &'static str> {
    let nibbles: Vec<u8> = digits
        .chars()
        .map(|c| c.to_digit(16).map(|d| d as u8).ok_or(HEX))
        .collect::<Result<_, _>>()?;
    match nibbles[..] {
        [r, g, b] => Ok([r * 17, g * 17, b * 17]),
        [r, r2, g, g2, b, b2] => Ok([r << 4 | r2, g << 4 | g2, b << 4 | b2]),
        [_, _, _, _] | [_, _, _, _, _, _, _, _] => Err(OPAQUE),
        _ => Err(HEX),
    }
}

/// Splits `(a, b, c)` or `(a b c)` without dropping empty channels.
fn arguments<'a>(rest: &'a str, form: &'static str) -> Result<[&'a str; 3], &'static str> {
    if rest.starts_with('a') || rest.contains('/') {
        return Err(OPAQUE);
    }
    let inner = rest
        .trim_start()
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .ok_or(form)?;
    let parts: Vec<_> = if inner.contains(',') {
        inner.split(',').map(str::trim).collect()
    } else {
        inner.split_whitespace().collect()
    };
    if parts.contains(&"") {
        return Err(form);
    }
    match parts[..] {
        [a, b, c] => Ok([a, b, c]),
        [_, _, _, _] => Err(OPAQUE),
        _ => Err(form),
    }
}

fn number(text: &str) -> Option<f64> {
    // `f64::from_str` also accepts `inf` and `nan`.
    text.parse().ok().filter(|v: &f64| v.is_finite())
}

fn channel(text: &str) -> Result<u8, &'static str> {
    let (value, full) = match text.strip_suffix('%') {
        Some(percent) => (number(percent), 100.),
        None => (number(text), 255.),
    };
    let value = value.filter(|v| (0. ..=full).contains(v)).ok_or(RGB)?;
    Ok((value / full * 255.).round() as u8)
}

fn fraction(text: &str) -> Result<f64, &'static str> {
    number(text.strip_suffix('%').unwrap_or(text))
        .filter(|v| (0. ..=100.).contains(v))
        .map(|v| v / 100.)
        .ok_or(HSL)
}

fn hsl(hue: f64, saturation: f64, lightness: f64) -> [u8; 3] {
    let spread = saturation * lightness.min(1. - lightness);
    [0., 8., 4.].map(|offset| {
        let k = (offset + hue.rem_euclid(360.) / 30.) % 12.;
        let value = lightness - spread * (k - 3.).min(9. - k).clamp(-1., 1.);
        (value * 255.).round() as u8
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(text: &str) -> String {
        text.parse::<TraceColor>().unwrap().to_string()
    }

    #[test]
    fn names_and_css_forms_share_one_canonical_text() {
        for (i, name) in NAMES.iter().enumerate() {
            assert_eq!(name.parse(), Ok(TraceColor::palette(i)));
            assert_eq!(TraceColor::palette(i).to_string(), *name);
        }
        assert_eq!(parsed(" Teal "), "teal");
        assert_eq!(TraceColor::palette(7), TraceColor::palette(2));
        for text in [
            "#f80",
            "#FF8800",
            "rgb(255, 136, 0)",
            "rgb(255 136 0)",
            "RGB( 100%, 53.4%, 0% )",
            "hsl(32, 100%, 50%)",
            "hsl(32deg 100% 50%)",
            "hsl(-328 100 50)",
        ] {
            assert_eq!(parsed(text), "#ff8800", "{text}");
        }
        assert_eq!(parsed("hsl(0, 0%, 100%)"), "#ffffff");
        assert_eq!(parsed("hsl(210, 50%, 40%)"), "#336699");
        let custom: TraceColor = "#336699".parse().unwrap();
        assert_eq!(custom.kind(), Kind::Rgb([0x33, 0x66, 0x99]));
        assert_eq!(custom.to_string().parse(), Ok(custom));
    }

    #[test]
    fn rejected_text_names_the_problem() {
        for (text, error) in [
            ("", "Enter a color"),
            ("red", FORMS),
            ("ff8800", FORMS),
            ("#ff88", OPAQUE),
            ("#ff880080", OPAQUE),
            ("rgba(255, 136, 0, 0.5)", OPAQUE),
            ("rgba(255, 136, 0)", OPAQUE),
            ("rgb(255 136 / 0)", OPAQUE),
            ("rgb(255,,136,0)", RGB),
            ("rgb(255 136,0)", RGB),
            ("hsl(32 100% 50% / 50%)", OPAQUE),
            ("#ff", HEX),
            ("#ff880", HEX),
            ("#ff88zz", HEX),
            ("#ｆｆ８", HEX),
            ("rgb(255, 136)", RGB),
            ("rgb(256, 0, 0)", RGB),
            ("rgb(-1, 0, 0)", RGB),
            ("rgb(nan, 0, 0)", RGB),
            ("rgb(255, 136, 0", RGB),
            ("hsl(32, 101%, 50%)", HSL),
            ("hsl(inf, 100%, 50%)", HSL),
            ("hsl(red, 100%, 50%)", HSL),
        ] {
            assert_eq!(text.parse::<TraceColor>(), Err(error), "{text}");
        }
    }
}
