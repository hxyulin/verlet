//! Where a parameter sits between its limits.
use rxui::{
    CustomElement, ElementInfo, ThemeColor as C, UiError,
    drawing::{PaintSession, Rect, ShapeDraw},
};
use verlet_ui::plot::Color;

/// Positions from 0 at the lower limit to 1 at the upper one.
#[derive(PartialEq)]
pub(super) struct Range {
    pub baseline: Option<f32>,
    pub active: Option<f32>,
    pub draft: Option<f32>,
    pub track: Color,
    pub tick: Color,
    pub edit: Color,
}

impl Range {
    pub fn new(
        limits: [f64; 2],
        baseline: &str,
        active: &str,
        draft: Option<&str>,
        theme: &rxui::Theme,
    ) -> Self {
        let at = |text: &str| {
            let value: f64 = text.parse().ok()?;
            let [low, high] = limits;
            (value.is_finite() && high > low)
                .then(|| ((value - low) / (high - low)).clamp(0., 1.) as f32)
        };
        Self {
            baseline: at(baseline),
            active: at(active),
            draft: draft.and_then(at),
            track: theme.color(C::InputBorder),
            tick: theme.color(C::TextMuted),
            edit: theme.color(C::Warning),
        }
    }
}

impl CustomElement for Range {
    type State = ();

    fn measure_eq(&self, _: &Self) -> bool {
        true
    }

    fn paint(
        &self,
        _: &(),
        element: &ElementInfo<'_>,
        paint: &mut PaintSession<'_, '_>,
    ) -> Result<(), UiError> {
        const DOT: f32 = 8.;
        let b = element.content_bounds;
        let middle = b.y + b.height / 2.;
        // Both ends keep the whole dot inside the bar.
        let x = |at: f32| b.x + DOT / 2. + at * (b.width - DOT);
        paint.draw_shape(ShapeDraw::rounded_rect(
            Rect::new(b.x, middle - 1., b.width, 2.),
            1.,
            self.track,
        ))?;
        if let Some(at) = self.baseline {
            let tick = Rect::new(x(at) - 1., middle - 5., 2., 10.);
            paint.draw_shape(ShapeDraw::rect(tick, self.tick))?;
        }
        for (at, color) in [(self.active, element.color), (self.draft, self.edit)] {
            if let Some(at) = at {
                let dot = Rect::new(x(at) - DOT / 2., middle - DOT / 2., DOT, DOT);
                paint.draw_shape(ShapeDraw::ellipse(dot, color))?;
            }
        }
        Ok(())
    }
}

/// One step of a typed number. A step is a tenth of the leading digit of the
/// active value, or 1 for an integer. `None` leaves the text alone.
pub(super) fn step(
    text: &str,
    active: &str,
    limits: Option<[f64; 2]>,
    integer: bool,
    steps: f64,
) -> Option<String> {
    let value: f64 = text.trim().parse().ok()?;
    if !value.is_finite() {
        return None;
    }
    let scale = active
        .parse::<f64>()
        .ok()
        .map(f64::abs)
        .filter(|v| *v > 0. && v.is_finite())
        .or_else(|| limits.map(|[low, high]| (high - low) / 10.))
        .filter(|v| *v > 0. && v.is_finite())
        .unwrap_or(1.);
    let power = if integer {
        0
    } else {
        (scale.log10().floor() as i32 - 1).clamp(-9, 9)
    };
    let mut next = value + steps * 10f64.powi(power);
    if let Some([low, high]) = limits {
        // A limit that the step would pass is itself a valid value.
        if next <= low {
            return Some(low.to_string());
        }
        if next >= high {
            return Some(high.to_string());
        }
    }
    if integer {
        next = next.round();
    }
    // Keep digits that the user typed beyond the size of a step.
    let typed = text.trim().split_once('.').map_or(0, |(_, d)| d.len());
    let decimals = if integer {
        0
    } else {
        typed.max((-power).max(0) as usize).min(12)
    };
    let mut out = format!("{next:.decimals$}");
    if out.contains('.') {
        out.truncate(out.trim_end_matches('0').trim_end_matches('.').len());
    }
    Some(out)
}

#[test]
fn a_step_follows_the_size_of_the_active_value_and_stops_at_the_limits() {
    let limits = Some([0., 2.4]);
    assert_eq!(step("1.2", "1.2", limits, false, 1.).unwrap(), "1.3");
    assert_eq!(step("1.2", "1.2", limits, false, -10.).unwrap(), "0.2");
    assert_eq!(step("2.35", "1.2", limits, false, 1.).unwrap(), "2.4");
    assert_eq!(step("0.05", "1.2", limits, false, -1.).unwrap(), "0");
    assert_eq!(step("1.25", "1.2", limits, false, 1.).unwrap(), "1.35");
    assert_eq!(step("180", "180", None, false, 1.).unwrap(), "190");
    assert_eq!(step("0", "0", Some([-1., 1.]), false, 1.).unwrap(), "0.01");
    assert_eq!(step("7", "7", Some([0., 8.]), true, 10.).unwrap(), "8");
    assert_eq!(step("fast", "1", None, false, 1.), None);
}
