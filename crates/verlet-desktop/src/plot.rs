use crate::{
    charts::Side,
    history::{Event, Events, History, Sample, Scalar},
    states::{Kind, Timeline},
};
use rxui::{
    CustomElement, CustomPrepare, ElementInfo, UiError,
    drawing::{LineCap, LineDraw, PaintSession, Rect, ShapeDraw},
};
use std::sync::Arc;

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
    pub fn contains(self, us: u64) -> bool {
        us >= self.start && us <= self.at(1.)
    }
    fn x(self, us: u64) -> f32 {
        (us.saturating_sub(self.start) as f64 / self.span as f64) as f32
    }
}

pub fn nearest(events: Events<'_>, us: u64) -> Option<Event<'_>> {
    let idx = events.partition(|t| t <= us);
    let left = events.get(idx.checked_sub(1)?)?;
    if idx == events.len() && left.time() != us {
        return None;
    }
    if left.time() == us || left.sample().is_none() {
        return Some(left);
    }
    let right = events.get(idx)?;
    Some(
        if right.sample().is_some() && right.time() - us < us - left.time() {
            right
        } else {
            left
        },
    )
}

#[derive(Clone, Copy, PartialEq)]
pub struct Axis {
    pub base: i128,
    pub low: f64,
    pub high: f64,
}

impl Axis {
    fn from<'a>(events: impl Iterator<Item = Event<'a>>) -> Self {
        let mut values = events.filter_map(Event::finite).map(|s| s.value);
        let first = values.next();
        let base = first.map_or(0, Scalar::origin);
        let mut digital = first.is_some();
        let mut low = f64::INFINITY;
        let mut high = f64::NEG_INFINITY;
        for v in first.into_iter().chain(values) {
            if let Some(y) = v.number(base) {
                digital &= matches!(v, Scalar::Bool(_));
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

/// The drawn parts of a segment under a dash pattern that continues from
/// `phase`, the distance already travelled along the run.
fn dash(start: [f32; 2], end: [f32; 2], phase: &mut f32, mut emit: impl FnMut([f32; 2], [f32; 2])) {
    const ON: f32 = 6.;
    const PERIOD: f32 = 10.;
    let (dx, dy) = (end[0] - start[0], end[1] - start[1]);
    let length = dx.hypot(dy);
    let at = |d: f32| [start[0] + dx * d / length, start[1] + dy * d / length];
    let mut done = 0.;
    while done < length {
        let position = *phase % PERIOD;
        let drawn = position < ON;
        // A step too small for f32 to add would never finish the segment.
        let step = if drawn {
            ON - position
        } else {
            PERIOD - position
        }
        .max(0.01);
        let next = (done + step).min(length);
        if drawn {
            emit(at(done), at(next));
        }
        *phase += next - done;
        done = next;
    }
}

#[derive(Clone)]
pub struct Series {
    pub data: History,
    pub ink: Color,
    pub side: Side,
    pub step: bool,
}

impl PartialEq for Series {
    fn eq(&self, other: &Self) -> bool {
        self.data == other.data
            && self.ink == other.ink
            && self.side == other.side
            && self.step == other.step
    }
}

#[derive(Clone, PartialEq)]
struct Paths {
    series: Vec<Series>,
    /// This many leading series are dashed, six pixels of every ten.
    dashed: usize,
    window: Window,
    grid: Option<Color>,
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

pub fn visible(data: &History, window: Window) -> Events<'_> {
    let events = data.events();
    let first = events.partition(|t| t < window.start);
    let end = events.partition(|t| t <= window.at(1.));
    events.slice(first..end)
}

/// Use the same time span for all watch rows, ending at each reader's
/// latest event. These values keep advancing when the chart is frozen.
pub fn trend(
    snapshot: &crate::model::Snapshot,
    span: u64,
    ink: Color,
    warning: Color,
) -> rxui::Element {
    let Some(last) = snapshot.events.last() else {
        return rxui::row();
    };
    let window = Window::new(last.time_us(), span.max(1), 0);
    let series = Series {
        data: History::Raw(snapshot.clone()),
        ink,
        side: Side::Left,
        step: matches!(
            Event::from(last).sample().map(|s| s.value),
            Some(Scalar::Bool(_))
        ),
    };
    let plot = Plot::new(vec![series], window, None, warning, None);
    rxui::custom(plot)
        .height(18.)
        .clip()
        .accessibility_hidden(true)
}

impl Plot {
    pub fn endpoints(&self) -> impl Iterator<Item = (Sample, Color)> {
        self.paths.series.iter().filter_map(|s| {
            let end = visible(&s.data, self.paths.window)
                .iter()
                .next_back()?
                .finite()?;
            Some((end, s.ink))
        })
    }

    pub fn new(
        series: Vec<Series>,
        window: Window,
        grid: impl Into<Option<Color>>,
        warning: Color,
        cursor: Option<f64>,
    ) -> Self {
        let axis = |side| {
            Axis::from(
                series
                    .iter()
                    .filter(|s| s.side == side)
                    .flat_map(|s| visible(&s.data, window).iter()),
            )
        };
        Self {
            left: axis(Side::Left),
            right: axis(Side::Right),
            paths: Paths {
                series,
                dashed: 0,
                window,
                grid: grid.into(),
                warning,
            },
            cursor,
            guides: None,
            crossings: None,
        }
    }
}

impl Plot {
    /// Dashes the first series, for references drawn under solid traces.
    pub fn dashed(mut self, leading: usize) -> Self {
        self.paths.dashed = leading;
        self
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
        let width = if let Some(grid) = self.paths.grid {
            for i in 0..=4 {
                let x = b.x + i as f32 * b.width / 4.;
                let y = b.y + i as f32 * b.height / 4.;
                lines.push(LineDraw::new([x, b.y], [x, b.y + b.height], grid));
                lines.push(LineDraw::new([b.x, y], [b.x + b.width, y], grid));
            }
            if self.left.base == 0 && self.left.low < 0. && self.left.high > 0. {
                let y = b.y + b.height * (self.left.high / (self.left.high - self.left.low)) as f32;
                let mut zero = element.color;
                zero[3] = if zero[0] > 0.5 { 0.06 } else { 0.20 };
                lines.push(LineDraw::new([b.x, y], [b.x + b.width, y], zero));
            }
            1.8
        } else {
            1.2
        };
        let window = self.paths.window;
        for (index, series) in self.paths.series.iter().enumerate() {
            let dashed = index < self.paths.dashed;
            let axis = match series.side {
                Side::Left => self.left,
                Side::Right => self.right,
            };
            let draw_run = |run: &mut Vec<Point>, lines: &mut Vec<LineDraw>| {
                let mut prev = None;
                let mut phase = 0.;
                reduce(run, b.width * cx.raster_scale, |p| {
                    let end = [b.x + p.x * b.width, b.y + p.y * b.height];
                    let mut start = prev.unwrap_or(end);
                    if series.step {
                        let corner = [end[0], start[1]];
                        lines.push(LineDraw::new(start, corner, series.ink).width(width));
                        start = corner;
                    }
                    if dashed {
                        dash(start, end, &mut phase, |from, to| {
                            lines.push(LineDraw::new(from, to, series.ink).width(width));
                        });
                    } else {
                        lines.push(
                            LineDraw::new(start, end, series.ink)
                                .width(width)
                                .cap(LineCap::Round),
                        );
                    }
                    prev = Some(end);
                });
                run.clear();
            };
            let events = visible(&series.data, window);
            for (index, event) in events.iter().enumerate() {
                if events.break_before(index) {
                    draw_run(&mut state.run, lines);
                }
                let x = window.x(event.time());
                if let Some(v) = event.sample().and_then(|s| s.value.number(axis.base)) {
                    state.run.push(Point {
                        x,
                        y: ((axis.high - v) / (axis.high - axis.low)) as f32,
                    });
                } else {
                    draw_run(&mut state.run, lines);
                    if matches!(event, Event::WarmingUp { .. }) {
                        continue;
                    }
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
        let contains = |t| window.contains(t);
        if let Some(g) = &self.guides {
            let [a, d] = g.at.map(|t| x_at(t.clamp(window.start, window.at(1.))));
            let mut fill = element.color;
            fill[3] = if fill[0] > 0.5 { 0.035 } else { 0.085 };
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
            if let Some(e) = nearest(s.data.events(), us)
                && contains(e.time())
                && let Some(v) = e.sample().and_then(|s| s.value.number(axis.base))
            {
                let y = b.y + ((axis.high - v) / (axis.high - axis.low)) as f32 * b.height;
                paint.draw_shape(ShapeDraw::ellipse(
                    Rect::new(x_at(e.time()) - r, y - r, 2. * r, 2. * r),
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
            } else if self.paths.grid.is_some()
                && let Some(sample) = visible(&self.paths.series[i].data, window)
                    .iter()
                    .next_back()
                    .and_then(Event::finite)
            {
                dot(i, sample.time_us, 3.)?;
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
    use crate::model::Snapshot;
    use verlet_core::{GapReason, Sample, Value, WatchEvent};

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
        let events = Events::Raw(&events);
        let axis = Axis::from(events.iter());
        assert_eq!(
            events
                .get(1)
                .unwrap()
                .sample()
                .unwrap()
                .value
                .number(axis.base),
            Some(1.)
        );
        assert_eq!(nearest(events, 6), events.get(1));
        assert_eq!(nearest(events, 39), events.get(2));
        assert_eq!(nearest(events, 40), events.get(3));
        assert_eq!(nearest(events, 41), None);
        assert_eq!(Scalar::Single(f32::NAN).number(0), None);
        assert_eq!(Scalar::Single(f32::INFINITY).number(0), None);
    }

    #[test]
    fn overlays_share_a_counter_origin_and_keep_other_scales_independent() {
        let series = |side, values: Vec<Value>| Series {
            data: History::Raw(Snapshot::new(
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
            )),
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
        // Only mark the final visible event. Never fall back past a NaN.
        assert_eq!(
            plot.endpoints()
                .map(|(sample, _)| sample.value)
                .collect::<Vec<_>>(),
            [
                Scalar::Integer(i128::from(origin) + 1),
                Scalar::Integer(i128::from(origin) + 8),
                Scalar::Single(-100.),
            ]
        );
        assert_eq!(plot.left.base, i128::from(origin));
        assert_eq!((plot.left.low, plot.left.high), (-3., 9.));
        assert_eq!((plot.right.low, plot.right.high), (-120., 120.));
    }

    #[test]
    fn dashes_continue_across_segments_and_cover_six_of_ten_pixels() {
        let mut phase = 0.;
        let mut drawn = Vec::new();
        for [from, to] in [[0., 4.], [4., 13.], [13., 25.], [25., 37.]] {
            dash([from, 0.], [to, 0.], &mut phase, |a, b| {
                drawn.push((a[0], b[0]))
            });
        }
        // One pattern over 0..37, whatever the segment boundaries.
        assert_eq!(
            drawn,
            [
                (0., 4.),
                (4., 6.),
                (10., 13.),
                (13., 16.),
                (20., 25.),
                (25., 26.),
                (30., 36.)
            ]
        );
        // A point draws nothing and does not loop.
        dash([1., 1.], [1., 1.], &mut phase, |_, _| panic!());
    }

    #[test]
    fn pixel_buckets_keep_extrema_in_time_order() {
        let points = [2., 5., 3., 1., 2., 4.].map(|y| Point { x: 0.1, y });
        let mut out = vec![];
        reduce(&points, 100., |p| out.push(p.y));
        assert_eq!(out, [2., 5., 1., 4.]);
    }
}
