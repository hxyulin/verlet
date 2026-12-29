use super::*;
use crate::history::{History, Sample};
use crate::{
    measure::{Annotation, Focus, Marker, Metric, Selection, Stats, compact, decimal},
    plot::{Guides, Plot, Window},
};
use std::collections::HashMap;

impl Desk {
    pub(super) fn start_measure(
        &mut self,
        target: Option<(ChartId, SignalId)>,
        press: Option<u64>,
    ) {
        let board = self.chart_board();
        let Some(selection) = board.start(target, press) else {
            self.charts().error = Some("No finite samples in this window".into());
            return;
        };
        self.install_selection(selection, board.replay_position());
    }
    pub(super) fn install_selection(&mut self, selection: Selection, position: Option<u64>) {
        if let Some(pos) = position {
            self.playback().seek(pos);
        } else {
            self.active().work.freeze();
        }
        let charts = self.charts();
        charts.cursor = None;
        charts.pinned = None;
        charts.error = None;
        charts.menu = None;
        charts.selection = Some(selection);
    }
    pub(super) fn end_drag(&mut self) {
        if let Some(s) = &mut self.charts().selection {
            s.release();
        }
        if self.media.selected.is_none() {
            self.active().work.dragging = None;
        }
    }
}
fn reading(sample: Option<&Sample>) -> String {
    sample.map_or_else(
        || "—".into(),
        |s| format!("{} @ {} µs", compact(s.value), s.time_us),
    )
}
impl<'a> Board<'a> {
    pub(super) fn chart_view(self, c: &Chart, mut view: Viewport) -> Viewport {
        if let Self::Live(w) = self {
            let rows = || {
                c.traces
                    .iter()
                    .filter(|t| c.visible(t))
                    .filter_map(|t| self.charts().driver(t.signal).and_then(|i| w.row(i)))
            };
            if !rows().any(|r| r.running()) {
                view.isolated = Some(c.id);
                view.end = rows()
                    .filter_map(|r| r.visible().latest())
                    .max()
                    .unwrap_or_default();
                view.window = Window::new(view.end, w.span, w.offset(c.clock));
            }
        }
        view
    }
    pub(super) fn shown(self) -> impl Iterator<Item = &'a Chart> {
        let book = self.charts();
        book.list()
            .iter()
            .filter(move |c| book.maximized().is_none_or(|id| id == c.id))
    }
    fn traces(self, c: &'a Chart) -> impl Iterator<Item = &'a Trace> {
        c.traces
            .iter()
            .filter(move |t| c.visible(t) && self.charts().missing(t.signal).is_none())
    }
    pub(super) fn replay_position(self) -> Option<u64> {
        match self {
            Self::Live(_) => None,
            Self::Replay(_, pos) => Some(pos),
        }
    }
    pub(super) fn start(
        self,
        target: Option<(ChartId, SignalId)>,
        press: Option<u64>,
    ) -> Option<Selection> {
        for c in self.shown() {
            if target.is_some_and(|(id, _)| id != c.id) {
                continue;
            }
            let group = self.viewport(c.clock);
            let view = self.chart_view(c, group);
            for t in self.traces(c) {
                if target.is_some_and(|(_, signal)| signal != t.signal) {
                    continue;
                }
                let focus = Focus {
                    chart: c.id,
                    signal: t.signal,
                    clock: c.clock,
                    isolated: view.isolated,
                };
                if !crate::plot::visible(&self.history(t.signal, view.window), view.window)
                    .iter()
                    .any(|e| e.finite().is_some())
                {
                    continue;
                }
                let mut inputs = HashMap::new();
                for other in self.shown().filter(|o| {
                    o.clock == c.clock && self.chart_view(o, group).isolated == view.isolated
                }) {
                    for trace in self.traces(other) {
                        inputs.entry(trace.signal).or_insert_with(|| match self {
                            Self::Live(_) => self.history(trace.signal, view.window),
                            Self::Replay(p, _) => match trace.signal {
                                SignalId::Raw(i) => {
                                    History::Raw(p.measure_history(&p.tracks[i], view.window))
                                }
                                _ => self.history(trace.signal, view.window),
                            },
                        });
                    }
                }
                if let Some(s) = Selection::start(focus, inputs, view.window, press) {
                    return Some(s);
                }
            }
        }
        None
    }
    pub(super) fn linked(self, c: &Chart, view: Viewport) -> Option<&'a Selection> {
        self.charts()
            .selection
            .as_ref()
            .filter(|s| s.focus.clock == c.clock && s.focus.isolated == view.isolated)
    }
    pub(super) fn title(self, t: &Trace) -> String {
        let name = self.trace_label(t);
        format!("{name}   {}", unit(t))
    }
}

// RXUI03-STUB A page_measure
impl crate::Desk {
    pub(crate) fn page_measure(&self, ui: &mut rxui::Ui<'_, Self>) {
        ui.label("Measure · unavailable during migration");
    }
}
