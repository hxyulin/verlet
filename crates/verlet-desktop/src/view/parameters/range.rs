//! Where a parameter sits between its limits.
use rxui::{Role, Ui, theme as C};

pub(super) fn bar(
    ui: &mut Ui<'_, crate::Desk>,
    limits: [f64; 2],
    baseline: Option<&str>,
    active: &str,
    draft: Option<&str>,
    said: String,
    tip: String,
) {
    let at = |text: &str| {
        let value: f64 = text.parse().ok()?;
        let [low, high] = limits;
        (value.is_finite() && high > low)
            .then(|| ((value - low) / (high - low)).clamp(0., 1.) as f32)
    };

    let baseline = baseline.and_then(at);
    let active = at(active);
    let draft = draft.and_then(at);
    let bar = ui
        .canvas(move |_, c| {
            let [w, h] = c.size();
            let x = |at: f32| 4. + at * (w - 8.);
            let mid = h / 2.;
            c.fill_rect([0., mid - 1., w, 2.], 1., C::INPUT_BORDER);
            if let Some(at) = baseline {
                c.fill_rect([x(at) - 1., mid - 5., 2., 10.], 0., C::TEXT_MUTED);
            }
            for (at, color) in [(active, C::TEXT), (draft, C::WARNING)] {
                if let Some(at) = at {
                    c.fill_circle([x(at), mid], 4., color);
                }
            }
        })
        .fill_width()
        .height(12.)
        .key("param-range")
        .accessibility_role(Role::Image)
        .accessibility_label(said);
    if !tip.is_empty() {
        bar.tooltip(tip);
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
