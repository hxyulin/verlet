//! The shared time-series plot, with the state ribbon that only the desktop draws.
use crate::states::{Kind, Timeline};
use rxui::{
    CustomElement, ElementInfo, UiError,
    drawing::{LineDraw, PaintSession, Rect, ShapeDraw},
};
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

impl CustomElement for Ribbon {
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
        let b = element.content_bounds;
        let window = self.window;
        let x_at = |us: u64| b.x + window.x(us.min(window.at(1.))) * b.width;
        let block = |from: f32, to: f32, height: f32, color| {
            let y = b.y + (b.height - height) / 2.;
            ShapeDraw::rect(Rect::new(from, y, to - from, height), color)
        };
        let mut faint = element.color;
        faint[3] = 0.45;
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
                paint.draw_shape(block(start, end.max(start + 1.5), b.height, faint))?;
            }
            match span.kind {
                Kind::Held(value) => {
                    let code = value.integer().unwrap_or_default().rem_euclid(5);
                    let mut fill = self.inks[code as usize];
                    fill[3] = 0.34;
                    paint.draw_shape(block(from, to, b.height, fill))?;
                }
                Kind::Change { .. } => paint.draw_shape(block(from, to, 2., faint))?,
                Kind::Gap { .. } => losses.push((from, to.max(from + 2.))),
            }
        }
        if let Some((start, end)) = dense {
            paint.draw_shape(block(start, end.max(start + 1.5), b.height, faint))?;
        }
        for (from, to) in losses {
            paint.draw_shape(block(from, to, 4., self.warning))?;
        }
        for &(us, color) in &self.marks {
            if window.contains(us) {
                let x = x_at(us);
                paint.draw_line(LineDraw::new([x, b.y], [x, b.y + b.height], color))?;
            }
        }
        Ok(())
    }
}
