//! One custom-drawn strip per row: polls, waits, lifetimes and losses.
use super::{Lanes, bars};
use crate::plot::{Color, Window};
use rxui::{
    CustomElement, CustomPrepare, ElementInfo, UiError,
    drawing::{LineDraw, PaintSession, Rect, ShapeDraw},
};
use std::sync::Arc;
use verlet_recording::verlet_trace::timeline::SpanKind;

/// Height of a task row.
pub(super) const HEIGHT: f32 = 18.;
/// Vertical extent of a poll, from the top of the strip.
const POLL: [f32; 2] = [2., 11.];
/// Vertical extent of a wait. It shows below a poll that it overlaps.
const WAIT: [f32; 2] = [11., 6.];
/// Horizontal distance between the lines that hatch a loss.
const HATCH: f32 = 6.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Track {
    /// An index into [`Lanes::rows`].
    Row(usize),
    /// The batches of an index into [`Lanes::groups`].
    Batches(usize),
}

/// What the retained geometry depends on.
#[derive(Clone)]
pub(super) struct Body {
    pub lanes: Arc<Lanes>,
    pub track: Track,
    pub window: Window,
    pub ink: Color,
    pub warning: Color,
}

impl PartialEq for Body {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.lanes, &other.lanes)
            && self.track == other.track
            && self.window == other.window
            && self.ink == other.ink
            && self.warning == other.warning
    }
}

#[derive(PartialEq)]
pub(super) struct Strip {
    pub body: Body,
    /// The pointer, as a fraction of the width.
    pub cursor: Option<f64>,
    /// Target time of the replay position.
    pub playhead: Option<u64>,
    pub measure: Option<[u64; 2]>,
    /// Color of the playhead and the measure range.
    pub marker: Color,
}

fn faded(mut color: Color, alpha: f32) -> Color {
    color[3] *= alpha;
    color
}

impl Body {
    /// The draws of this strip inside `[x, y, width, height]`.
    pub(super) fn geometry(&self, b: [f32; 4]) -> (Vec<ShapeDraw>, Vec<LineDraw>) {
        let [left, top, width, height] = b;
        let window = self.window;
        let end = window.start.saturating_add(window.span);
        // Unclamped: a point left of the window is negative.
        let x_at = |us: u64| {
            let offset = us as f64 - window.start as f64;
            left + (offset / window.span.max(1) as f64 * f64::from(width)) as f32
        };
        let mut shapes = Vec::new();
        let mut lines = Vec::new();
        for loss in &self.lanes.losses {
            if loss.end_us < window.start || loss.start_us > end {
                continue;
            }
            let x0 = x_at(loss.start_us).max(left);
            let x1 = x_at(loss.end_us).min(left + width).max(x0 + 1.);
            shapes.push(ShapeDraw::rect(
                Rect::new(x0, top, x1 - x0, height),
                faded(self.warning, 0.16),
            ));
            // Diagonals that rise to the right, cut at both edges of the band.
            let mut x = x0 - height;
            while x < x1 {
                let from = ((x0 - x) / height).max(0.);
                let to = ((x1 - x) / height).min(1.);
                if from < to {
                    lines.push(LineDraw::new(
                        [x + from * height, top + height - from * height],
                        [x + to * height, top + height - to * height],
                        faded(self.warning, 0.55),
                    ));
                }
                x += HATCH;
            }
        }
        let rect = |bar: super::Bar, [y, h]: [f32; 2], alpha: f32| {
            ShapeDraw::rect(
                Rect::new(left + bar.x, top + y, bar.width, h),
                faded(self.ink, alpha),
            )
        };
        match self.track {
            Track::Batches(group) => {
                let batches = self.lanes.groups[group].batches.between(window.start, end);
                for bar in bars(batches, SpanKind::Batch, window, width) {
                    shapes.push(rect(bar, [height / 2. - 2., 4.], bar.alpha));
                }
            }
            Track::Row(row) => {
                let row = &self.lanes.rows[row];
                let base = top + height - 0.5;
                let line = faded(self.ink, 0.5);
                let first = row.lives.partition_point(|l| l.end_us < window.start);
                let count = row.lives[first..].partition_point(|l| l.start_us <= end);
                let lives = &row.lives[first..first + count];
                if lives.len() as f32 > width / 8. {
                    // Too dense to tell lifetimes apart: one baseline.
                    let from = x_at(lives[0].start_us).max(left);
                    let to = x_at(lives[lives.len() - 1].end_us).min(left + width);
                    lines.push(LineDraw::new([from, base], [to, base], line));
                } else {
                    for life in lives {
                        let from = x_at(life.start_us);
                        let to = x_at(life.end_us);
                        lines.push(LineDraw::new(
                            [from.max(left), base],
                            [to.min(left + width), base],
                            line,
                        ));
                        if !life.spawned {
                            // The task started at an unknown earlier time.
                            for dash in 0..3 {
                                let x = from - 3. - 6. * dash as f32;
                                lines.push(LineDraw::new([x - 3., base], [x, base], line));
                            }
                        }
                        if life.ended {
                            lines.push(LineDraw::new([to, base - 6.], [to, base], line));
                        }
                    }
                }
                let spans = row.spans.between(window.start, end);
                for bar in bars(spans, SpanKind::Poll, window, width) {
                    shapes.push(rect(bar, POLL, bar.alpha));
                }
                for bar in bars(spans, SpanKind::Wait, window, width) {
                    shapes.push(rect(bar, WAIT, 0.3 * bar.alpha.max(0.5)));
                }
                let first = row.misses.partition_point(|&at| at < window.start);
                for &at in row.misses[first..].iter().take_while(|&&at| at <= end) {
                    shapes.push(ShapeDraw::rect(
                        Rect::new(x_at(at) - 1.5, top, 3., height - 2.),
                        self.warning,
                    ));
                }
            }
        }
        (shapes, lines)
    }
}

#[derive(Default)]
pub(super) struct Geometry {
    prepared: Option<(Body, [f32; 4])>,
    shapes: Vec<ShapeDraw>,
    lines: Vec<LineDraw>,
}

impl CustomElement for Strip {
    type State = Geometry;

    fn measure_eq(&self, _: &Self) -> bool {
        true
    }

    fn prepare(
        &self,
        state: &mut Geometry,
        element: &ElementInfo<'_>,
        _: &mut CustomPrepare<'_>,
    ) -> Result<(), UiError> {
        let b = element.content_bounds;
        let bounds = [b.x, b.y, b.width, b.height];
        if let Some((body, previous)) = &state.prepared
            && *previous == bounds
            && body == &self.body
        {
            return Ok(());
        }
        (state.shapes, state.lines) = self.body.geometry(bounds);
        state.prepared = Some((self.body.clone(), bounds));
        Ok(())
    }

    fn paint(
        &self,
        state: &Geometry,
        element: &ElementInfo<'_>,
        paint: &mut PaintSession<'_, '_>,
    ) -> Result<(), UiError> {
        let b = element.content_bounds;
        let window = self.body.window;
        let x_at = |us: u64| b.x + window.x(us).min(1.) * b.width;
        if let Some(at) = self.measure {
            let [from, to] = at.map(|us| x_at(us.max(window.start)));
            if from != to {
                paint.draw_shape(ShapeDraw::rect(
                    Rect::new(from.min(to), b.y, (from - to).abs(), b.height),
                    faded(self.marker, 0.1),
                ))?;
            }
        }
        paint.draw_shapes(&state.shapes)?;
        paint.draw_lines(&state.lines)?;
        let vertical = |x: f32, color: Color| LineDraw::new([x, b.y], [x, b.y + b.height], color);
        if let Some(at) = self.measure {
            for us in at {
                if window.contains(us) {
                    paint.draw_line(vertical(x_at(us), faded(self.marker, 0.8)))?;
                }
            }
        }
        if let Some(us) = self.playhead.filter(|&us| window.contains(us)) {
            paint.draw_line(vertical(x_at(us), self.marker).width(1.5))?;
        }
        if let Some(fraction) = self.cursor {
            paint.draw_line(vertical(b.x + fraction as f32 * b.width, element.color))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::tests::lanes;

    fn body(track: Track, start: u64, span: u64) -> Body {
        Body {
            lanes: Arc::new(lanes()),
            track,
            window: Window { start, span },
            ink: [1.; 4],
            warning: [1., 0.5, 0., 1.],
        }
    }

    #[test]
    fn a_row_draws_polls_waits_its_baseline_and_the_missed_deadline() {
        // 10 µs per pixel from 4.9 ms: one activation that misses.
        let (shapes, lines) = body(Track::Row(0), 4_900, 1_000).geometry([10., 20., 100., 18.]);
        let rects: Vec<_> = shapes
            .iter()
            .map(|s| {
                (
                    [s.rect.x, s.rect.y, s.rect.width, s.rect.height],
                    s.color[3],
                )
            })
            .collect();
        // The poll from 5.1 ms to 5.5 ms covers columns 20 to 59.
        assert_eq!(rects[0], ([30., 22., 40., 11.], 1.));
        // Its wait covers columns 10 to 19, at 30 % and half the height.
        assert_eq!(rects[1], ([20., 31., 10., 6.], 0.3));
        // The marker sits on the end of the poll, in the warning color.
        assert_eq!(rects[2].0, [68.5, 20., 3., 16.]);
        assert_eq!(shapes[2].color, [1., 0.5, 0., 1.]);
        assert_eq!(rects.len(), 3);
        // The lifetime runs through the whole window.
        assert_eq!(lines.len(), 1);
        assert_eq!((lines[0].start, lines[0].end), ([10., 37.5], [110., 37.5]));
    }

    #[test]
    fn a_loss_is_hatched_on_every_strip_and_a_late_attach_starts_dashed() {
        let hatched = |track| {
            let (shapes, lines) = body(track, 7_000, 1_000).geometry([0., 0., 100., 18.]);
            // The band from 7.37 ms to 7.6 ms.
            assert_eq!(
                [
                    shapes[0].rect.x,
                    shapes[0].rect.width,
                    shapes[0].rect.height
                ],
                [37., 23., 18.]
            );
            assert!((shapes[0].color[3] - 0.16).abs() < 1e-6);
            let band: Vec<_> = lines
                .iter()
                .filter(|l| l.start[1] != l.end[1] && l.start[0] != l.end[0])
                .collect();
            assert!(band.len() >= 3, "{track:?}");
            for line in band {
                assert!(line.start[0] >= 37. && line.end[0] <= 60.001, "{line:?}");
            }
        };
        hatched(Track::Row(0));
        hatched(Track::Row(2));
        hatched(Track::Batches(0));
        // The unlabelled task was first seen at 0.6 ms without a spawn.
        let (_, lines) = body(Track::Row(2), 0, 2_000).geometry([0., 0., 200., 18.]);
        let dashes = lines.iter().filter(|l| l.end[0] <= 60.).count();
        assert_eq!(dashes, 3);
        // A restarting task ends each lifetime with a tick.
        let (_, lines) = body(Track::Row(1), 0, 2_000).geometry([0., 0., 200., 18.]);
        let ticks = lines.iter().filter(|l| l.start[0] == l.end[0]).count();
        assert_eq!(ticks, 1);
    }

    #[test]
    fn batches_draw_one_thin_bar_and_dense_rows_stay_within_the_width() {
        let (shapes, _) = body(Track::Batches(0), 0, 1_000).geometry([0., 0., 100., 18.]);
        // Poll start at 0.1 ms, idle at 0.37 ms.
        assert_eq!(
            [
                shapes[0].rect.x,
                shapes[0].rect.y,
                shapes[0].rect.width,
                shapes[0].rect.height
            ],
            [10., 7., 27., 4.]
        );
        // The whole trace on 20 pixels: at most one poll and one wait bar
        // per column, plus the loss and the miss.
        let (shapes, _) = body(Track::Row(0), 0, 9_370).geometry([0., 0., 20., 18.]);
        assert!(shapes.len() <= 2 * 20 + 2, "{}", shapes.len());
    }
}
