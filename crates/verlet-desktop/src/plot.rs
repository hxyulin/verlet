use crate::{charts::Side, model::Snapshot, reader::time};
use rxui::{
    CustomElement, CustomPrepare, ElementInfo, UiError,
    drawing::{LineCap, LineDraw, PaintSession, Rect, ShapeDraw},
};
use std::sync::Arc;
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

pub fn number(v: &Value, base: u64) -> Option<f64> {
    let n = match v {
        Value::U64(n) => return Some((i128::from(*n) - i128::from(base)) as f64),
        Value::F32(n) if n.is_finite() => f64::from(*n),
        Value::U8(n) => f64::from(*n),
        Value::U16(n) => f64::from(*n),
        Value::U32(n) => f64::from(*n),
        Value::I8(n) => f64::from(*n),
        Value::I16(n) => f64::from(*n),
        Value::I32(n) => f64::from(*n),
        Value::Bool(b) => f64::from(*b),
        _ => return None,
    };
    Some(n - base as f64)
}

fn value(event: &WatchEvent) -> Option<&Value> {
    match event {
        WatchEvent::Sample(s) => Some(&s.value),
        _ => None,
    }
}

pub fn nearest(events: &[WatchEvent], us: u64) -> Option<&WatchEvent> {
    if us > time(events.last()?) {
        return None;
    }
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
}

impl Axis {
    fn from<'a>(events: impl Iterator<Item = &'a WatchEvent>) -> Self {
        let mut values = events.filter_map(value);
        let first = values.find(|v| number(v, 0).is_some());
        let base = match first {
            Some(Value::U64(n)) => *n,
            _ => 0,
        };
        let mut digital = first.is_some();
        let mut low = f64::INFINITY;
        let mut high = f64::NEG_INFINITY;
        for v in first.into_iter().chain(values) {
            if let Some(y) = number(v, base) {
                digital &= matches!(v, Value::Bool(_));
                low = low.min(y);
                high = high.max(y);
            }
        }
        if digital || !low.is_finite() {
            return Self {
                base,
                low: 0.,
                high: 1.,
            };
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

#[derive(Clone)]
pub struct Series {
    pub data: Snapshot,
    pub ink: Color,
    pub side: Side,
    pub step: bool,
}

impl PartialEq for Series {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.data.0, &other.data.0)
            && self.ink == other.ink
            && self.side == other.side
            && self.step == other.step
    }
}

#[derive(Clone, PartialEq)]
struct Paths {
    series: Vec<Series>,
    window: Window,
    grid: Color,
    warning: Color,
}

#[derive(PartialEq)]
pub struct Guides {
    pub at: [u64; 2],
    pub active: usize,
    pub colors: [Color; 2],
    pub points: Vec<(usize, u64)>,
    pub levels: Vec<(f32, Color)>,
}

#[derive(PartialEq)]
pub struct Crossings {
    pub level: f64,
    pub offsets: Arc<[f64]>,
    pub color: Color,
}

#[derive(PartialEq)]
pub struct Plot {
    pub crossings: Option<Crossings>,
    paths: Paths,
    pub left: Axis,
    pub right: Axis,
    cursor: Option<f64>,
    pub guides: Option<Guides>,
}

pub fn visible(data: &Snapshot, window: Window) -> &[WatchEvent] {
    let first = data.0.partition_point(|e| time(e) < window.start);
    let end = data.0.partition_point(|e| time(e) <= window.at(1.));
    &data.0[first..end]
}

impl Plot {
    pub fn new(
        series: Vec<Series>,
        window: Window,
        grid: Color,
        warning: Color,
        cursor: Option<f64>,
    ) -> Self {
        let axis = |side| {
            Axis::from(
                series
                    .iter()
                    .filter(|s| s.side == side)
                    .flat_map(|s| visible(&s.data, window)),
            )
        };
        Self {
            left: axis(Side::Left),
            right: axis(Side::Right),
            paths: Paths {
                series,
                window,
                grid,
                warning,
            },
            cursor,
            guides: None,
            crossings: None,
        }
    }
}

#[derive(Default)]
pub struct Geometry {
    prepared: Option<(Paths, [f32; 5])>,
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
        let bounds = [b.x, b.y, b.width, b.height, cx.raster_scale];
        if let Some((paths, previous)) = &state.prepared
            && *previous == bounds
            && paths == &self.paths
        {
            return Ok(());
        }
        state.prepared = Some((self.paths.clone(), bounds));
        let lines = &mut state.lines;
        lines.clear();
        for i in 0..=4 {
            let x = b.x + i as f32 * b.width / 4.;
            let y = b.y + i as f32 * b.height / 4.;
            lines.push(LineDraw::new(
                [x, b.y],
                [x, b.y + b.height],
                self.paths.grid,
            ));
            lines.push(LineDraw::new([b.x, y], [b.x + b.width, y], self.paths.grid));
        }
        let window = self.paths.window;
        for series in &self.paths.series {
            let axis = match series.side {
                Side::Left => self.left,
                Side::Right => self.right,
            };
            let draw_run = |run: &mut Vec<Point>, lines: &mut Vec<LineDraw>| {
                let mut prev = None;
                reduce(run, b.width * cx.raster_scale, |p| {
                    let end = [b.x + p.x * b.width, b.y + p.y * b.height];
                    let mut start = prev.unwrap_or(end);
                    if series.step {
                        let corner = [end[0], start[1]];
                        lines.push(LineDraw::new(start, corner, series.ink).width(1.7));
                        start = corner;
                    }
                    lines.push(
                        LineDraw::new(start, end, series.ink)
                            .width(1.8)
                            .cap(LineCap::Round),
                    );
                    prev = Some(end);
                });
                run.clear();
            };
            for event in visible(&series.data, window) {
                let x = window.x(time(event));
                if let Some(v) = value(event).and_then(|v| number(v, axis.base)) {
                    state.run.push(Point {
                        x,
                        y: ((axis.high - v) / (axis.high - axis.low)) as f32,
                    });
                } else {
                    draw_run(&mut state.run, lines);
                    let x = b.x + x * b.width;
                    lines.push(
                        LineDraw::new([x, b.y], [x, b.y + b.height], self.paths.warning).width(2.),
                    );
                }
            }
            draw_run(&mut state.run, lines);
        }
        Ok(())
    }

    fn paint(
        &self,
        state: &Geometry,
        element: &ElementInfo<'_>,
        paint: &mut PaintSession<'_, '_>,
    ) -> Result<(), UiError> {
        let b = element.content_bounds;
        let window = self.paths.window;
        let x_at = |t| b.x + window.x(t) * b.width;
        let contains = |t| t >= window.start && t <= window.at(1.);
        if let Some(g) = &self.guides {
            let [a, d] = g.at.map(|t| x_at(t.clamp(window.start, window.at(1.))));
            let mut fill = g.colors[0];
            fill[3] = 0.11;
            if a != d {
                paint.draw_shape(ShapeDraw::rect(
                    Rect::new(a.min(d), b.y, (a - d).abs(), b.height),
                    fill,
                ))?;
            }
        }
        paint.draw_lines(&state.lines)?;
        if let Some(m) = &self.crossings {
            let f = (self.left.high - m.level) / (self.left.high - self.left.low);
            if (0.0..=1.0).contains(&f) {
                let y = b.y + f as f32 * b.height;
                let mut wash = m.color;
                wash[3] = 0.55;
                paint.draw_line(LineDraw::new([b.x, y], [b.x + b.width, y], wash))?;
                for &offset in m.offsets.iter() {
                    let x = b.x + (offset / window.span as f64) as f32 * b.width;
                    paint.draw_shape(ShapeDraw::ellipse(
                        Rect::new(x - 3., y - 3., 6., 6.),
                        m.color,
                    ))?;
                }
            }
        }
        let mut dot = |index: usize, us: u64, r: f32| -> Result<(), UiError> {
            let s = &self.paths.series[index];
            let axis = if s.side == Side::Left {
                self.left
            } else {
                self.right
            };
            if let Some(e) = nearest(&s.data.0, us)
                && contains(time(e))
                && let Some(v) = value(e).and_then(|v| number(v, axis.base))
            {
                let y = b.y + ((axis.high - v) / (axis.high - axis.low)) as f32 * b.height;
                paint.draw_shape(ShapeDraw::ellipse(
                    Rect::new(x_at(time(e)) - r, y - r, 2. * r, 2. * r),
                    s.ink,
                ))?;
            }
            Ok(())
        };
        for i in 0..self.paths.series.len() {
            if let Some(g) = &self.guides {
                for us in g.at {
                    if contains(us) {
                        dot(i, us, 3.5)?;
                    }
                }
                for &(which, us) in &g.points {
                    if which == i && contains(us) {
                        dot(i, us, 5.)?;
                    }
                }
            } else if let Some(f) = self.cursor {
                dot(i, window.at(f), 3.)?;
            }
        }
        if let Some(g) = &self.guides {
            for i in [1 - g.active, g.active] {
                let us = g.at[i];
                if !contains(us) {
                    continue;
                }
                let x = x_at(us);
                let color = g.colors[i];
                let width = if i == g.active { 2. } else { 1. };
                paint
                    .draw_line(LineDraw::new([x, b.y], [x, b.y + b.height], color).width(width))?;
                paint.draw_shape(ShapeDraw::rounded_rect(
                    Rect::new(x - 6., b.y, 12., 7.),
                    2.,
                    color,
                ))?;
            }
            for &(_, us) in &g.points {
                if !contains(us) {
                    continue;
                }
                let x = x_at(us);
                paint.draw_line(LineDraw::new([x, b.y], [x, b.y + b.height], element.color))?;
            }
            for &(f, color) in &g.levels {
                if !(0.0..=1.0).contains(&f) {
                    continue;
                }
                let y = b.y + f * b.height;
                paint.draw_line(LineDraw::new([b.x, y], [b.x + b.width, y], color))?;
            }
        }
        if let Some(fraction) = self.cursor {
            let b = element.content_bounds;
            let x = b.x + fraction as f32 * b.width;
            paint.draw_lines(&[LineDraw::new([x, b.y], [x, b.y + b.height], element.color)])?;
        }
        Ok(())
    }
}

#[derive(PartialEq)]
pub struct SpectrumPlot {
    pub power: Arc<[f64]>,
    pub peak: usize,
    pub last: usize,
    pub cursor: usize,
    pub ink: Color,
    pub grid: Color,
    pub marker: Color,
}

impl CustomElement for SpectrumPlot {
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
        let mut lines = Vec::new();
        for i in 0..=4 {
            let x = b.x + b.width * i as f32 / 4.;
            let y = b.y + b.height * i as f32 / 4.;
            lines.push(LineDraw::new([x, b.y], [x, b.y + b.height], self.grid));
            lines.push(LineDraw::new([b.x, y], [b.x + b.width, y], self.grid));
        }
        let top = self.power[self.peak];
        let points: Vec<_> = self.power[..=self.last]
            .iter()
            .enumerate()
            .map(|(i, p)| Point {
                x: i as f32 / self.last as f32,
                y: ((p / top).log10() / -8.).clamp(0., 1.) as f32,
            })
            .collect();
        let position = |p: Point| [b.x + p.x * b.width, b.y + p.y * b.height];
        let mut prev = None;
        reduce(&points, b.width, |p| {
            let end = position(p);
            if let Some(start) = prev {
                lines.push(LineDraw::new(start, end, self.ink).width(1.6));
            }
            prev = Some(end);
        });
        let [x, y] = position(points[self.cursor]);
        lines.push(LineDraw::new([x, b.y], [x, b.y + b.height], self.marker));
        paint.draw_lines(&lines)?;
        paint.draw_shape(ShapeDraw::ellipse(
            Rect::new(x - 4., y - 4., 8., 8.),
            self.marker,
        ))?;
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
        let axis = Axis::from(events.iter());
        assert_eq!(number(value(&events[1]).unwrap(), axis.base), Some(1.));
        assert_eq!(nearest(&events, 6), Some(&events[1]));
        assert_eq!(nearest(&events, 39), Some(&events[2]));
        assert_eq!(nearest(&events, 40), Some(&events[3]));
        assert_eq!(nearest(&events, 41), None);
        assert_eq!(number(&Value::F32(f32::NAN), 0), None);
        assert_eq!(number(&Value::F32(f32::INFINITY), 0), None);
    }

    #[test]
    fn overlays_share_a_counter_origin_and_keep_other_scales_independent() {
        let series = |side, values: Vec<Value>| Series {
            data: Snapshot(
                values
                    .into_iter()
                    .enumerate()
                    .map(|(i, value)| {
                        WatchEvent::Sample(Sample {
                            sequence: i as u64,
                            time_us: i as u64,
                            value,
                        })
                    })
                    .collect(),
            ),
            ink: [1.; 4],
            side,
            step: false,
        };
        let origin = u64::MAX - 50;
        let plot = Plot::new(
            vec![
                series(
                    Side::Left,
                    vec![Value::U64(origin), Value::U64(origin + 1), Value::U64(0)],
                ),
                series(
                    Side::Left,
                    vec![Value::U64(origin - 2), Value::U64(origin + 8)],
                ),
                series(
                    Side::Right,
                    vec![Value::F32(f32::INFINITY), Value::F32(-100.)],
                ),
                series(Side::Right, vec![Value::F32(100.), Value::F32(f32::NAN)]),
            ],
            Window::new(1, 1, 0),
            [0.; 4],
            [0.; 4],
            None,
        );
        assert_eq!(plot.left.base, origin);
        assert_eq!((plot.left.low, plot.left.high), (-3., 9.));
        assert_eq!((plot.right.low, plot.right.high), (-120., 120.));
    }

    #[test]
    fn pixel_buckets_keep_extrema_in_time_order() {
        let points = [2., 5., 3., 1., 2., 4.].map(|y| Point { x: 0.1, y });
        let mut out = vec![];
        reduce(&points, 100., |p| out.push(p.y));
        assert_eq!(out, [2., 5., 1., 4.]);
    }
}
