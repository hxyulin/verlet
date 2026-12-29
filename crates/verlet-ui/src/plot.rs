//! The time-series plot and its window, axes and cursors.
use crate::{
    Side, Snapshot,
    history::{Event, Events, History, Sample, Scalar},
};
pub use rxui::Color;
use rxui::{Canvas, Stroke, Ui, theme};
use std::sync::Arc;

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
    /// Fraction of the span, unclamped past the right edge.
    pub fn x(self, us: u64) -> f32 {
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

/// Keep paths in RXUI's analytic renderer. Short bounds also limit the
/// pixels tested against each segment. Share one endpoint for a round join.
fn polyline(c: &mut Canvas<'_>, points: &[[f32; 2]], stroke: Stroke) {
    const SEGMENTS: usize = 16;
    for start in (0..points.len().saturating_sub(1)).step_by(SEGMENTS) {
        let end = (start + SEGMENTS + 1).min(points.len());
        c.polyline(&points[start..end], stroke);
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

#[derive(Clone, PartialEq)]
pub struct Guides {
    pub at: [u64; 2],
    pub active: usize,
    pub colors: [Color; 2],
    pub points: Vec<(usize, u64)>,
    pub levels: Vec<(f32, Color)>,
}

#[derive(Clone, PartialEq)]
pub struct Crossings {
    pub level: f64,
    pub offsets: Arc<[f64]>,
    pub color: Color,
}

#[derive(Clone, PartialEq)]
pub struct Plot {
    pub crossings: Option<Crossings>,
    paths: Paths,
    pub left: Axis,
    pub right: Axis,
    cursor: Option<f64>,
    pub guides: Option<Guides>,
}

/// The last event at or before `us`, as a paused replay holds it.
pub fn held(events: Events<'_>, us: u64) -> Option<Event<'_>> {
    events
        .partition(|t| t <= us)
        .checked_sub(1)
        .and_then(|i| events.get(i))
}

pub fn visible(data: &History, window: Window) -> Events<'_> {
    let events = data.events();
    let first = events.partition(|t| t < window.start);
    let end = events.partition(|t| t <= window.at(1.));
    events.slice(first..end)
}

/// Use the same time span for all watch rows, ending at each reader's
/// latest event. These values keep advancing when the chart is frozen.
pub fn trend<'a, 'u, V: 'static>(
    ui: &'a mut Ui<'u, V>,
    snapshot: &Snapshot,
    span: u64,
    ink: Color,
    warning: Color,
) -> rxui::Element<'a, Ui<'u, V>, rxui::kinds::Area> {
    let Some(last) = snapshot.events.last() else {
        return ui.canvas(|_, _| {}).height(18.);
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
    ui.canvas(move |_, c| plot.traces(c))
        .height(18.)
        .clip()
        .pointer_events(false)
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

#[cfg(test)]
thread_local! {
pub(crate) static TRACE_DRAWS: std::cell::Cell<usize> = const {std::cell::Cell::new(0)};
}
fn grid(c: &mut Canvas<'_>, ink: Color) {
    let [w, h] = c.size();
    for i in 0..=4 {
        let f = i as f32 / 4.;
        c.line([w * f, 0.], [w * f, h], Stroke::new(1., ink));
        c.line([0., h * f], [w, h * f], Stroke::new(1., ink));
    }
}
impl Plot {
    /// The layers share immutable samples, but only the overlay reads the cursor.
    pub fn show<'a, 'u, V: 'static>(
        self,
        ui: &'a mut Ui<'u, V>,
        key: impl std::hash::Hash,
    ) -> rxui::Element<'a, Ui<'u, V>, rxui::kinds::CanvasLayers> {
        self.show_following(ui, rxui::derive(|| None)).key(key)
    }
    pub fn show_following<'a, 'u, V: 'static>(
        self,
        ui: &'a mut Ui<'u, V>,
        hover: rxui::Derived<Option<f64>>,
    ) -> rxui::Element<'a, Ui<'u, V>, rxui::kinds::CanvasLayers> {
        let plot = std::rc::Rc::new(self);
        let fill = plot.clone();
        let grid = plot.clone();
        let traces = plot.clone();
        ui.canvas_layers()
            .fill()
            .layer(move |_, c| {
                if let Some(g) = &fill.guides {
                    fill.range(c, g);
                }
            })
            .layer(move |_, c| grid.grid(c))
            .layer(move |_, c| traces.traces(c))
            .layer(move |_, c| {
                plot.overlay(
                    c,
                    plot.guides.as_ref(),
                    plot.crossings.as_ref(),
                    hover.get().or(plot.cursor),
                )
            })
    }

    /// Keep the grid and interaction layers mounted while samples arrive.
    /// The playhead is independent of the recording window and the trace geometry.
    pub(crate) fn live<V: 'static>(
        ui: &mut Ui<'_, V>,
        data: rxui::Value<std::rc::Rc<Self>>,
        cursor: rxui::Derived<Option<f64>>,
    ) {
        let grid = data.derive(|p| (p.paths.grid, p.zero_line()));
        let fill = data.derive(|p| p.guides.as_ref().map(|g| (g.at, p.paths.window)));
        let base = data.clone();
        let traces = data.clone();
        ui.canvas_layers()
            .fill()
            .layer(move |_, c| {
                if let Some((at, window)) = fill.get() {
                    Self::range_at(c, at, window);
                }
            })
            .layer(move |_, c| {
                let (ink, zero) = grid.get();
                Self::draw_grid(c, ink, zero);
            })
            .layer(move |_, c| traces.with(|p| p.traces(c)))
            .layer(move |_, c| {
                base.with(|p| {
                    p.overlay(
                        c,
                        p.guides.as_ref(),
                        p.crossings.as_ref(),
                        cursor.get().or(p.cursor),
                    )
                })
            });
    }
    fn range(&self, c: &mut Canvas<'_>, g: &Guides) {
        Self::range_at(c, g.at, self.paths.window);
    }
    fn range_at(c: &mut Canvas<'_>, at: [u64; 2], window: Window) {
        let [w, h] = c.size();
        let [a, b] = at.map(|t| window.x(t.clamp(window.start, window.at(1.))) * w);
        let alpha = if c.theme().is_dark() { 0.035 } else { 0.085 };
        if a != b {
            c.fill_rect(
                [a.min(b), 0., (a - b).abs(), h],
                0.,
                theme::TEXT.with_alpha(alpha),
            );
        }
    }
    fn grid(&self, c: &mut Canvas<'_>) {
        Self::draw_grid(c, self.paths.grid, self.zero_line());
    }
    fn zero_line(&self) -> Option<f32> {
        let left = self.left;
        (left.base == 0 && left.low < 0. && left.high > 0.)
            .then(|| (left.high / (left.high - left.low)) as f32)
    }
    fn draw_grid(c: &mut Canvas<'_>, ink: Option<Color>, zero: Option<f32>) {
        if let Some(ink) = ink {
            grid(c, ink);
            if let Some(zero) = zero {
                let [w, h] = c.size();
                let y = h * zero;
                let alpha = if c.theme().is_dark() { 0.06 } else { 0.20 };
                c.line(
                    [0., y],
                    [w, y],
                    Stroke::new(1., theme::TEXT.with_alpha(alpha)),
                );
            }
        }
    }
    fn traces(&self, c: &mut Canvas<'_>) {
        let [w, h] = c.size();
        #[cfg(test)]
        TRACE_DRAWS.set(TRACE_DRAWS.get() + 1);
        let pixels = w * c.scale_factor();
        let width = if self.paths.grid.is_some() { 1.8 } else { 1.2 };
        let window = self.paths.window;
        let mut run = Vec::new();
        let mut points = Vec::new();
        for (index, series) in self.paths.series.iter().enumerate() {
            let dashed = index < self.paths.dashed;
            let axis = if series.side == Side::Left {
                self.left
            } else {
                self.right
            };
            let stroke = Stroke::new(width, series.ink).preserve_points();
            let mut draw_run = |run: &mut Vec<Point>, c: &mut Canvas<'_>| {
                points.clear();
                let mut phase = 0.;
                let mut prev = None;
                reduce(run, pixels, |p| {
                    let end = [p.x * w, p.y * h];
                    let mut start = prev.unwrap_or(end);
                    if series.step {
                        let corner = [end[0], start[1]];
                        if dashed {
                            c.line(start, corner, stroke.flat());
                        } else {
                            points.push(corner);
                        }
                        start = corner;
                    }
                    if dashed {
                        dash(start, end, &mut phase, |a, b| c.line(a, b, stroke.flat()));
                    } else {
                        points.push(end);
                    }
                    prev = Some(end);
                });
                if !dashed {
                    if run.len() == 1 {
                        c.fill_circle(points[0], width / 2., series.ink);
                    } else if !points.is_empty() {
                        polyline(c, &points, stroke);
                    }
                }
                run.clear();
            };
            let events = visible(&series.data, window);
            for (i, event) in events.iter().enumerate() {
                if events.break_before(i) {
                    draw_run(&mut run, c);
                }
                let x = window.x(event.time());
                if let Some(v) = event.sample().and_then(|s| s.value.number(axis.base)) {
                    run.push(Point {
                        x,
                        y: ((axis.high - v) / (axis.high - axis.low)) as f32,
                    });
                } else {
                    draw_run(&mut run, c);
                    if !matches!(event, Event::WarmingUp { .. }) {
                        c.line(
                            [x * w, 0.],
                            [x * w, h],
                            Stroke::new(2., self.paths.warning).flat(),
                        );
                    }
                }
            }
            draw_run(&mut run, c);
        }
    }
    fn overlay(
        &self,
        c: &mut Canvas<'_>,
        guides: Option<&Guides>,
        crossings: Option<&Crossings>,
        cursor: Option<f64>,
    ) {
        let [w, h] = c.size();
        let window = self.paths.window;
        let x_at = |t| window.x(t) * w;
        let contains = |t| window.contains(t);
        if let Some(m) = crossings {
            let f = (self.left.high - m.level) / (self.left.high - self.left.low);
            if (0.0..=1.0).contains(&f) {
                let y = f as f32 * h;
                let wash = m.color.with_alpha(0.55);
                c.line([0., y], [w, y], Stroke::new(1., wash));
                for &offset in m.offsets.iter() {
                    let x = (offset / window.span as f64) as f32 * w;
                    c.fill_circle([x, y], 3., m.color);
                }
            }
        }
        let mut dot = |index: usize, us: u64, r: f32| {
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
                let y = ((axis.high - v) / (axis.high - axis.low)) as f32 * h;
                c.fill_circle([x_at(e.time()), y], r, s.ink);
            }
        };
        for i in 0..self.paths.series.len() {
            if let Some(g) = guides {
                for us in g.at {
                    if contains(us) {
                        dot(i, us, 3.5);
                    }
                }
                for &(which, us) in &g.points {
                    if which == i && contains(us) {
                        dot(i, us, 5.);
                    }
                }
            } else if let Some(f) = cursor {
                dot(i, window.at(f), 3.);
            } else if self.paths.grid.is_some()
                && let Some(sample) = visible(&self.paths.series[i].data, window)
                    .iter()
                    .next_back()
                    .and_then(Event::finite)
            {
                dot(i, sample.time_us, 3.);
            }
        }
        if let Some(g) = guides {
            for i in [1 - g.active, g.active] {
                let us = g.at[i];
                if !contains(us) {
                    continue;
                }
                let x = x_at(us);
                let color = g.colors[i];
                let width = if i == g.active { 2. } else { 1. };
                c.line([x, 0.], [x, h], Stroke::new(width, color));
                c.fill_rect([x - 6., 0., 12., 7.], 2., color);
            }
            for &(_, us) in &g.points {
                if !contains(us) {
                    continue;
                }
                let x = x_at(us);
                c.line([x, 0.], [x, h], Stroke::new(1., theme::TEXT));
            }
            for &(f, color) in &g.levels {
                if !(0.0..=1.0).contains(&f) {
                    continue;
                }
                let y = f * h;
                c.line([0., y], [w, y], Stroke::new(1., color));
            }
        }
        if let Some(fraction) = cursor {
            let x = fraction as f32 * w;
            c.line([x, 0.], [x, h], Stroke::new(1., theme::TEXT));
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct SpectrumPlot {
    pub power: Arc<[f64]>,
    pub peak: usize,
    pub last: usize,
    pub ink: Color,
    pub grid: Color,
    pub marker: Color,
}

impl SpectrumPlot {
    pub fn show<'a, 'u, V: 'static>(
        self,
        ui: &'a mut Ui<'u, V>,
        cursor: rxui::Derived<usize>,
    ) -> rxui::Element<'a, Ui<'u, V>, rxui::kinds::CanvasLayers> {
        let color = self.grid;
        let trace = self.clone();
        ui.canvas_layers()
            .fill()
            .layer(move |_, c| grid(c, color))
            .layer(move |_, c| trace.trace(c))
            .layer(move |_, c| self.marker(c, cursor.get()))
    }

    fn point(&self, i: usize) -> Point {
        let relative = self.power[i] / self.power[self.peak];
        Point {
            x: i as f32 / self.last as f32,
            y: (relative.log10() / -8.).clamp(0., 1.) as f32,
        }
    }

    fn trace(&self, c: &mut Canvas<'_>) {
        let [w, h] = c.size();
        let points: Vec<_> = (0..=self.last).map(|i| self.point(i)).collect();
        let position = |p: Point| [p.x * w, p.y * h];
        let mut path = Vec::new();
        reduce(&points, w, |p| path.push(position(p)));
        polyline(c, &path, Stroke::new(1.6, self.ink).preserve_points());
    }

    fn marker(&self, c: &mut Canvas<'_>, cursor: usize) {
        let [w, h] = c.size();
        let point = self.point(cursor.min(self.last));
        let [x, y] = [point.x * w, point.y * h];
        c.line([x, 0.], [x, h], Stroke::new(1., self.marker));
        c.fill_circle([x, y], 4., self.marker);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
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
            ink: Color::hex(0xffffff),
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
            Color::NONE,
            Color::NONE,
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
