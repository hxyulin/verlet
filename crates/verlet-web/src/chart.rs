use super::{Live, Replay, Trace};
use rxui::{
    CustomElement, CustomPrepare, ElementInfo, UiError, custom,
    drawing::{LineCap, LineDraw, PaintSession},
    prelude::*,
    web::{WebApp, WebCanvas},
};
use std::rc::Rc;
use wasm_bindgen::prelude::*;

#[derive(Clone, Default)]
struct Plot {
    trace: Rc<Trace>,
    // The replay cursor. A live trace has none.
    position: Option<f32>,
}

impl PartialEq for Plot {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.trace, &other.trace) && self.position == other.position
    }
}

impl View for Plot {
    fn view(&self, _: &mut ViewContext<'_, Self>) -> impl IntoElement {
        custom(self.clone()).fill_width().fill_height()
    }
}

#[derive(Default)]
struct Geometry {
    prepared: Option<(Rc<Trace>, [f32; 4])>,
    lines: Vec<LineDraw>,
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
        _: &mut CustomPrepare<'_>,
    ) -> Result<(), UiError> {
        let b = element.content_bounds;
        let bounds = [b.x, b.y, b.width, b.height];
        if let Some((trace, old)) = &state.prepared
            && Rc::ptr_eq(trace, &self.trace)
            && *old == bounds
        {
            return Ok(());
        }
        let lines = &mut state.lines;
        lines.clear();
        let grid = [0.042, 0.042, 0.045, 1.];
        for i in 1..8 {
            let x = b.x + b.width * i as f32 / 8.;
            lines.push(LineDraw::new([x, b.y], [x, b.y + b.height], grid));
        }
        for i in 0..=4 {
            let y = b.y + b.height * (0.9 - 0.2 * i as f32);
            lines.push(LineDraw::new([b.x, y], [b.x + b.width, y], grid));
        }
        // Ticks below the trace mark missing observations.
        for gap in &self.trace.gaps {
            let x = b.x + gap * b.width;
            lines.push(
                LineDraw::new(
                    [x, b.y + 0.94 * b.height],
                    [x, b.y + b.height],
                    [1., 0.52, 0.17, 1.],
                )
                .width(2.),
            );
        }
        let mut previous = None;
        for point in &self.trace.points {
            let Some([x, y]) = point else {
                previous = None;
                continue;
            };
            let next = [b.x + x * b.width, b.y + (0.9 - y * 0.8) * b.height];
            lines.push(
                LineDraw::new(previous.unwrap_or(next), next, [0.15, 0.75, 0.5, 1.])
                    .width(2.)
                    .cap(LineCap::Round),
            );
            previous = Some(next);
        }
        state.prepared = Some((self.trace.clone(), bounds));
        Ok(())
    }

    fn paint(
        &self,
        state: &Geometry,
        element: &ElementInfo<'_>,
        paint: &mut PaintSession<'_, '_>,
    ) -> Result<(), UiError> {
        let b = element.content_bounds;
        paint.draw_lines(&state.lines)?;
        if let Some(position) = self.position {
            let x = b.x + position * b.width;
            paint.draw_line(LineDraw::new(
                [x, b.y],
                [x, b.y + b.height],
                [0.9, 0.9, 0.9, 0.9],
            ))?;
        }
        Ok(())
    }
}

#[wasm_bindgen]
pub struct Chart(WebApp<Plot>);

#[wasm_bindgen]
pub async fn mount() -> Result<Chart, String> {
    let app = WebCanvas::new("chart")
        .theme(Theme::dark().colors(|p| p.background = [0.009, 0.009, 0.011, 1.]))
        .mount(|cx| cx.new(|_| Plot::default()))
        .await
        .map_err(|e| e.to_string())?;
    Ok(Chart(app))
}

#[wasm_bindgen]
impl Chart {
    pub fn draw(&self, replay: &Replay, us: f64) -> Result<(), String> {
        let position = (us / replay.duration_us().max(1.)).clamp(0., 1.) as f32;
        self.show(replay.trace.clone(), Some(position))
    }

    /// Draw the live window. Call [`Live::refresh`] first.
    pub fn draw_live(&self, live: &Live) -> Result<(), String> {
        self.show(live.trace(), None)
    }

    fn show(&self, trace: Rc<Trace>, position: Option<f32>) -> Result<(), String> {
        self.0
            .update(|cx| {
                self.0.root().update(cx, |plot, _| {
                    plot.trace = trace;
                    plot.position = position;
                })
            })
            .map_err(|e| e.to_string())
    }
}
