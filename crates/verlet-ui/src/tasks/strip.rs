//! One custom-drawn strip per row: polls, waits, lifetimes and losses.
use super::{Lanes, bars};
use crate::plot::{Color, Window};
use rxui::{Canvas, Stroke, theme};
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

struct Band {
    rect: [f32; 4],
    color: Color,
    alpha: f32,
}
#[derive(Debug)]
struct Line {
    start: [f32; 2],
    end: [f32; 2],
    color: Color,
}
impl Line {
    fn new(start: [f32; 2], end: [f32; 2], color: Color) -> Self {
        Self { start, end, color }
    }
}
impl Body {
    /// The draws of this strip inside `[x, y, width, height]`.
    fn geometry(&self, b: [f32; 4]) -> (Vec<Band>, Vec<Line>) {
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
            shapes.push(Band {
                rect: [x0, top, x1 - x0, height],
                color: self.warning,
                alpha: 0.16,
            });
            // Diagonals that rise to the right, cut at both edges of the band.
            let mut x = x0 - height;
            while x < x1 {
                let from = ((x0 - x) / height).max(0.);
                let to = ((x1 - x) / height).min(1.);
                if from < to {
                    lines.push(Line::new(
                        [x + from * height, top + height - from * height],
                        [x + to * height, top + height - to * height],
                        self.warning.with_alpha(0.55),
                    ));
                }
                x += HATCH;
            }
        }
        let rect = |bar: super::Bar, [y, h]: [f32; 2], alpha: f32| Band {
            rect: [left + bar.x, top + y, bar.width, h],
            color: self.ink,
            alpha,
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
                let line = self.ink.with_alpha(0.5);
                let first = row.lives.partition_point(|l| l.end_us < window.start);
                let count = row.lives[first..].partition_point(|l| l.start_us <= end);
                let lives = &row.lives[first..first + count];
                if lives.len() as f32 > width / 8. {
                    // Too dense to tell lifetimes apart: one baseline.
                    let from = x_at(lives[0].start_us).max(left);
                    let to = x_at(lives[lives.len() - 1].end_us).min(left + width);
                    lines.push(Line::new([from, base], [to, base], line));
                } else {
                    for life in lives {
                        let from = x_at(life.start_us);
                        let to = x_at(life.end_us);
                        lines.push(Line::new(
                            [from.max(left), base],
                            [to.min(left + width), base],
                            line,
                        ));
                        if !life.spawned {
                            // The task started at an unknown earlier time.
                            for dash in 0..3 {
                                let x = from - 3. - 6. * dash as f32;
                                lines.push(Line::new([x - 3., base], [x, base], line));
                            }
                        }
                        if life.ended {
                            lines.push(Line::new([to, base - 6.], [to, base], line));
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
                    shapes.push(Band {
                        rect: [x_at(at) - 1.5, top, 3., height - 2.],
                        color: self.warning,
                        alpha: 1.,
                    });
                }
            }
        }
        (shapes, lines)
    }
}

impl Strip {
    pub(super) fn draw(&self, c: &mut Canvas<'_>) {
        let [w, h] = c.size();
        let window = self.body.window;
        let x_at = |us: u64| window.x(us).min(1.) * w;
        if let Some(at) = self.measure {
            let [from, to] = at.map(|us| x_at(us.max(window.start)));
            if from != to {
                c.fill_rect(
                    [from.min(to), 0., (from - to).abs(), h],
                    0.,
                    self.marker.with_alpha(0.1),
                );
            }
        }
        let (shapes, lines) = self.body.geometry([0., 0., w, h]);
        for shape in shapes {
            c.fill_rect(shape.rect, 0., shape.color.with_alpha(shape.alpha));
        }
        for l in lines {
            c.line(l.start, l.end, Stroke::new(1., l.color).flat());
        }
        let mut vertical = |x, color, width| c.line([x, 0.], [x, h], Stroke::new(width, color));
        if let Some(at) = self.measure {
            for us in at {
                if window.contains(us) {
                    vertical(x_at(us), self.marker.with_alpha(0.8), 1.);
                }
            }
        }
        if let Some(us) = self.playhead.filter(|&us| window.contains(us)) {
            vertical(x_at(us), self.marker, 1.5);
        }
        if let Some(f) = self.cursor {
            vertical(f as f32 * w, theme::TEXT, 1.);
        }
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
            ink: Color::hex(0xffffff),
            warning: Color::rgb(255, 128, 0),
        }
    }

    #[test]
    fn a_row_draws_polls_waits_its_baseline_and_the_missed_deadline() {
        // 10 µs per pixel from 4.9 ms: one activation that misses.
        let (shapes, lines) = body(Track::Row(0), 4_900, 1_000).geometry([10., 20., 100., 18.]);
        let rects: Vec<_> = shapes
            .iter()
            .map(|s| ([s.rect[0], s.rect[1], s.rect[2], s.rect[3]], s.alpha))
            .collect();
        // The poll from 5.1 ms to 5.5 ms covers columns 20 to 59.
        assert_eq!(rects[0], ([30., 22., 40., 11.], 1.));
        // Its wait covers columns 10 to 19, at 30 % and half the height.
        assert_eq!(rects[1], ([20., 31., 10., 6.], 0.3));
        // The marker sits on the end of the poll, in the warning color.
        assert_eq!(rects[2].0, [68.5, 20., 3., 16.]);
        assert_eq!(shapes[2].color, Color::rgb(255, 128, 0));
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
                [shapes[0].rect[0], shapes[0].rect[2], shapes[0].rect[3]],
                [37., 23., 18.]
            );
            assert!((shapes[0].alpha - 0.16).abs() < 1e-6);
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
                shapes[0].rect[0],
                shapes[0].rect[1],
                shapes[0].rect[2],
                shapes[0].rect[3]
            ],
            [10., 7., 27., 4.]
        );
        // The whole trace on 20 pixels: at most one poll and one wait bar
        // per column, plus the loss and the miss.
        let (shapes, _) = body(Track::Row(0), 0, 9_370).geometry([0., 0., 20., 18.]);
        assert!(shapes.len() <= 2 * 20 + 2, "{}", shapes.len());
    }
}
