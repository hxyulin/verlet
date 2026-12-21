use crate::{model::Snapshot, reader::time};
use rxui::{
    CustomElement, CustomPrepare, ElementInfo, UiError,
    drawing::{LineCap, LineDraw, PaintSession},
};
use std::rc::Rc;
use verlet_core::{Value, WatchEvent};

pub type Color = [f32; 4];

#[derive(Clone, Copy, PartialEq)]
pub struct Window {
    pub start: u64,
    pub span: u64,
}

impl Window {
    pub fn new(latest: u64, span: u64, offset: u64) -> Self {
        Self {
            start: latest.saturating_sub(span).saturating_sub(offset),
            span,
        }
    }
    pub fn at(self, fraction: f64) -> u64 {
        self.start
            .saturating_add((self.span as f64 * fraction.clamp(0., 1.)).round() as u64)
    }
    fn x(self, us: u64) -> f32 {
        (us.saturating_sub(self.start) as f64 / self.span as f64) as f32
    }
}

fn number(v: &Value, base: u64) -> Option<f64> {
    Some(match v {
        Value::U64(n) => (i128::from(*n) - i128::from(base)) as f64,
        Value::F32(n) if n.is_finite() => f64::from(*n),
        Value::U8(n) => f64::from(*n),
        Value::U16(n) => f64::from(*n),
        Value::U32(n) => f64::from(*n),
        Value::I8(n) => f64::from(*n),
        Value::I16(n) => f64::from(*n),
        Value::I32(n) => f64::from(*n),
        Value::Bool(b) => f64::from(*b),
        _ => return None,
    })
}

fn value(event: &WatchEvent) -> Option<&Value> {
    match event {
        WatchEvent::Sample(s) => Some(&s.value),
        _ => None,
    }
}

pub fn nearest(events: &[WatchEvent], us: u64) -> Option<&WatchEvent> {
    let idx = events.partition_point(|e| time(e) <= us);
    let left = events.get(idx.checked_sub(1)?)?;
    if time(left) == us || value(left).is_none() {
        return Some(left);
    }
    let right = events.get(idx)?;
    Some(
        if value(right).is_some() && time(right) - us < us - time(left) {
            right
        } else {
            left
        },
    )
}

#[derive(Clone, Copy, PartialEq)]
pub struct Axis {
    pub base: u64,
    pub low: f64,
    pub high: f64,
    step: bool,
}

impl Axis {
    fn from(events: &[WatchEvent]) -> Self {
        let mut values = events.iter().filter_map(value);
        let first = values.next();
        let base = match first {
            Some(Value::U64(n)) => *n,
            _ => 0,
        };
        if matches!(first, Some(Value::Bool(_))) {
            return Self {
                base,
                low: 0.,
                high: 1.,
                step: true,
            };
        }
        let mut low = f64::INFINITY;
        let mut high = f64::NEG_INFINITY;
        for y in first
            .into_iter()
            .chain(values)
            .filter_map(|v| number(v, base))
        {
            low = low.min(y);
            high = high.max(y);
        }
        if !low.is_finite() {
            low = 0.;
            high = 1.;
        }
        let pad = if low == high {
            (low.abs() * 0.05).max(0.5)
        } else {
            (high - low) * 0.1
        };
        Self {
            base,
            low: low - pad,
            high: high + pad,
            step: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Point {
    x: f32,
    y: f32,
}

/// Emit first, extrema and last in acquisition order, once per pixel bucket.
fn reduce(run: &[Point], width: f32, mut emit: impl FnMut(Point)) {
    let mut start = 0;
    while start < run.len() {
        let pixel = (run[start].x * width).floor();
        let (mut low, mut high) = (start, start);
        let mut end = start + 1;
        while end < run.len() && (run[end].x * width).floor() == pixel {
            if run[end].y < run[low].y {
                low = end;
            }
            if run[end].y > run[high].y {
                high = end;
            }
            end += 1;
        }
        let mut last = None;
        for i in [start, low.min(high), low.max(high), end - 1] {
            if last != Some(i) {
                emit(run[i]);
                last = Some(i);
            }
        }
        start = end;
    }
}

pub struct Plot {
    data: Snapshot,
    window: Window,
    pub axis: Axis,
    pub ink: Color,
    pub grid: Color,
    pub warning: Color,
    pub cursor: Option<f64>,
}

impl PartialEq for Plot {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.data.0, &other.data.0)
            && self.window == other.window
            && self.ink == other.ink
            && self.grid == other.grid
            && self.warning == other.warning
            && self.cursor == other.cursor
    }
}

fn visible(data: &Snapshot, window: Window) -> &[WatchEvent] {
    let first = data.0.partition_point(|e| time(e) < window.start);
    let end = data.0.partition_point(|e| time(e) <= window.at(1.));
    &data.0[first..end]
}

impl Plot {
    pub fn last(&self) -> Option<&WatchEvent> {
        visible(&self.data, self.window).last()
    }
    pub fn new(
        data: Snapshot,
        window: Window,
        ink: Color,
        grid: Color,
        warning: Color,
        cursor: Option<f64>,
    ) -> Self {
        let axis = Axis::from(visible(&data, window));
        Self {
            data,
            window,
            axis,
            ink,
            grid,
            warning,
            cursor,
        }
    }
}

#[derive(Default)]
pub struct Geometry {
    lines: Vec<LineDraw>,
    run: Vec<Point>,
}

impl CustomElement for Plot {
    type State = Geometry;

    fn measure_eq(&self, _: &Self) -> bool {
        true
    }

    fn prepare(
        &self,
        state: &mut Geometry,
        element: &ElementInfo<'_>,
        cx: &mut CustomPrepare<'_>,
    ) -> Result<(), UiError> {
        let b = element.content_bounds;
        let lines = &mut state.lines;
        lines.clear();
        for i in 0..=4 {
            let x = b.x + i as f32 * b.width / 4.;
            let y = b.y + i as f32 * b.height / 4.;
            lines.push(LineDraw::new([x, b.y], [x, b.y + b.height], self.grid));
            lines.push(LineDraw::new([b.x, y], [b.x + b.width, y], self.grid));
        }
        let axis = self.axis;
        let draw_run = |run: &mut Vec<Point>, lines: &mut Vec<LineDraw>| {
            let mut prev = None;
            reduce(run, b.width * cx.raster_scale, |p| {
                let end = [b.x + p.x * b.width, b.y + p.y * b.height];
                let mut start = prev.unwrap_or(end);
                if axis.step {
                    let corner = [end[0], start[1]];
                    lines.push(LineDraw::new(start, corner, self.ink).width(1.7));
                    start = corner;
                }
                lines.push(
                    LineDraw::new(start, end, self.ink)
                        .width(1.8)
                        .cap(LineCap::Round),
                );
                prev = Some(end);
            });
            run.clear();
        };
        for event in visible(&self.data, self.window) {
            let x = self.window.x(time(event));
            if let Some(v) = value(event).and_then(|v| number(v, axis.base)) {
                state.run.push(Point {
                    x,
                    y: ((axis.high - v) / (axis.high - axis.low)) as f32,
                });
            } else {
                draw_run(&mut state.run, lines);
                let x = b.x + x * b.width;
                lines.push(LineDraw::new([x, b.y], [x, b.y + b.height], self.warning).width(2.));
            }
        }
        draw_run(&mut state.run, lines);
        if let Some(fraction) = self.cursor {
            let x = b.x + fraction as f32 * b.width;
            lines.push(LineDraw::new([x, b.y], [x, b.y + b.height], element.color));
        }
        Ok(())
    }

    fn paint(
        &self,
        state: &Geometry,
        _: &ElementInfo<'_>,
        paint: &mut PaintSession<'_, '_>,
    ) -> Result<(), UiError> {
        paint.draw_lines(&state.lines)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use verlet_core::{GapReason, Sample};

    #[test]
    fn cursor_respects_gaps_and_large_counters_use_a_local_origin() {
        let sample = |n| {
            WatchEvent::Sample(Sample {
                sequence: n,
                time_us: 10 * n,
                value: Value::U64(u64::MAX - 4 + n),
            })
        };
        let events = [
            sample(0),
            sample(1),
            WatchEvent::Gap {
                sequence: 2,
                time_us: 20,
                count: 2,
                reason: GapReason::BufferOverrun,
            },
            sample(4),
        ];
        let axis = Axis::from(&events);
        assert_eq!(number(value(&events[1]).unwrap(), axis.base), Some(1.));
        assert_eq!(nearest(&events, 6), Some(&events[1]));
        assert_eq!(nearest(&events, 39), Some(&events[2]));
        assert_eq!(nearest(&events, 40), Some(&events[3]));
        assert_eq!(nearest(&events, 41), None);
        assert_eq!(number(&Value::F32(f32::NAN), 0), None);
        assert_eq!(number(&Value::F32(f32::INFINITY), 0), None);
    }

    #[test]
    fn pixel_buckets_keep_extrema_in_time_order() {
        let points = [2., 5., 3., 1., 2., 4.].map(|y| Point { x: 0.1, y });
        let mut out = vec![];
        reduce(&points, 100., |p| out.push(p.y));
        assert_eq!(out, [2., 5., 1., 4.]);
    }
}
