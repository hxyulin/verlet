use super::{Replay, Trace};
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
    position: f32,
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
        let x = b.x + self.position * b.width;
        paint.draw_line(LineDraw::new(
            [x, b.y],
            [x, b.y + b.height],
            [0.9, 0.9, 0.9, 0.9],
        ))?;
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
        self.0
            .update(|cx| {
                self.0.root().update(cx, |plot, _| {
                    plot.trace = replay.trace.clone();
                    plot.position = (us / replay.duration_us().max(1.)).clamp(0., 1.) as f32;
                })
            })
            .map_err(|e| e.to_string())
    }
}
