//! The shared time-series plot, with the state ribbon that only the desktop draws.
use crate::states::{Kind, Timeline};
use std::sync::Arc;
pub use verlet_ui::plot::*;

/// Discrete values over time. Fills cover sampled intervals only. A line spans
/// the time between two samples, where the value is unknown.
pub struct Ribbon {
    pub timeline: Arc<Timeline>,
    pub window: Window,
    pub inks: [Color; 5],
    pub warning: Color,
    pub marks: Vec<(u64, Color)>,
}

impl PartialEq for Ribbon {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.timeline, &other.timeline)
            && self.window == other.window
            && self.inks == other.inks
            && self.warning == other.warning
            && self.marks == other.marks
    }
}

impl Ribbon {
    pub fn paint(&self, paint: &mut rxui::Canvas) {
        let [w, h] = paint.size();
        let window = self.window;
        let x_at = |us: u64| window.x(us.min(window.at(1.))) * w;
        let mut block = |from: f32, to: f32, height: f32, color| {
            paint.fill_rect([from, (h - height) / 2., to - from, height], 0., color)
        };
        let faint = rxui::theme::TEXT.with_alpha(0.45);
        // Merge spans too narrow to see. Isolated edges become ticks.
        let mut dense: Option<(f32, f32)> = None;
        let mut losses = Vec::new();
        for span in self.timeline.visible(window) {
            let (from, to) = (x_at(span.start), x_at(span.end));
            let lost = matches!(span.kind, Kind::Gap { .. });
            if !lost && to - from < 1.5 {
                dense = Some((dense.map_or(from, |(start, _)| start), to));
                continue;
            }
            if let Some((start, end)) = dense.take() {
                block(start, end.max(start + 1.5), h, faint);
            }
            match span.kind {
                Kind::Held(value) => {
                    let code = value.integer().unwrap_or_default().rem_euclid(5);
                    let fill = self.inks[code as usize];
                    let fill = fill.with_alpha(0.34);
                    block(from, to, h, fill);
                }
                Kind::Change { .. } => block(from, to, 2., faint),
                Kind::Gap { .. } => losses.push((from, to.max(from + 2.))),
            }
        }
        if let Some((start, end)) = dense {
            block(start, end.max(start + 1.5), h, faint);
        }
        for (from, to) in losses {
            block(from, to, 4., self.warning);
        }
        for &(us, color) in &self.marks {
            if window.contains(us) {
                let x = x_at(us);
                paint.line([x, 0.], [x, h], rxui::Stroke::new(1., color));
            }
        }
    }
}
