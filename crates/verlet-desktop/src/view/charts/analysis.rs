use super::*;
use crate::{
    analysis::{Analysis, Spectrum, Timing, analyze},
    charts::TraceColor,
    measure::decimal,
    plot::{Crossings, SpectrumPlot},
};
use rxui::{Cx, Task};
use std::sync::Arc;

pub(crate) struct Inspection {
    target: (ChartId, SignalId),
    title: String,
    unit: String,
    color: TraceColor,
    data: History,
    window: Window,
    selected: bool,
    fields: [String; 3],
    applied: [String; 3],
    spectrum: bool,
    fit_peaks: bool,
    hover: Option<f64>,
    generation: Arc<()>,
    task: Option<Task>,
    result: Option<Result<Analysis, String>>,
}

impl Desk {
    pub(super) fn analyze(&mut self, trace: Option<(ChartId, SignalId)>, cx: &mut Cx<'_, Self>) {
        let board = self.chart_board();
        let selection = board.charts().selection.as_ref();
        let Some(target) = trace.or_else(|| selection.map(|s| (s.focus.chart, s.focus.signal)))
        else {
            return;
        };
        let Some(chart) = board.charts().list().iter().find(|c| c.id == target.0) else {
            return;
        };
        let Some(t) = chart
            .traces
            .iter()
            .find(|t| t.signal == target.1 && chart.visible(t))
        else {
            return;
        };
        if board.charts().missing(t.signal).is_some() {
            return;
        }
        let (window, data) = if let Some(s) = selection {
            let [a, b] = s.at;
            (
                Window {
                    start: a.min(b),
                    span: a.abs_diff(b),
                },
                s.focused().clone(),
            )
        } else {
            let view = board.chart_view(chart, board.viewport(chart.clock));
            (view.window, board.history(t.signal, view.window))
        };
        let mut inspection = Inspection {
            target,
            title: board.title(t),
            unit: unit(t),
            color: t.color,
            data,
            window,
            selected: selection.is_some(),
            fields: Default::default(),
            applied: Default::default(),
            spectrum: false,
            fit_peaks: false,
            hover: None,
            generation: Arc::new(()),
            task: None,
            result: None,
        };
        if selection.is_none() {
            match board {
                Board::Live(_) => self.active().work.freeze(),
                Board::Replay(_, pos) => self.playback().seek(pos),
            }
        }
        self.charts().menu = None;
        self.charts().cursor = None;
        inspection.run(cx);
        self.analysis = Some(inspection);
    }
}
impl Inspection {
    fn run(&mut self, cx: &mut Cx<'_, Desk>) {
        let window = self.window;
        let data = self.data.clone();
        let fields = self.fields.clone();
        self.applied = fields.clone();
        self.result = None;
        self.generation = Arc::new(());
        let generation = self.generation.clone();
        self.task = Some(cx.spawn_blocking(
            move || analyze(visible(&data, window), window.start, &fields),
            move |app, result, cx| {
                cx.notify();
                if let Some(a) = &mut app.analysis
                    && Arc::ptr_eq(&generation, &a.generation)
                {
                    a.task = None;
                    a.result = Some(result.map_err(|e| e.to_string()));
                }
            },
        ));
    }
}
fn period(us: f64) -> String {
    if us >= 1_000_000. {
        format!("{} s", decimal(us / 1e6))
    } else if us >= 1000. {
        format!("{} ms", decimal(us / 1e3))
    } else {
        format!("{} µs", decimal(us))
    }
}

// RXUI03-STUB A page_analysis
impl crate::Desk {
    pub(crate) fn page_analysis(&self, ui: &mut rxui::Ui<'_, Self>) {
        ui.label("Analysis · unavailable during migration");
    }
}
