use super::{
    Board, C, ChartId, Desk, History, Plot, Series, Side, SignalId, Ui, Window, fraction, grow,
    heading, ink, labels, line, mono, quiet, small, spacer, tick, trace_ink, unit, visible,
};
use crate::{
    analysis::{Analysis, Spectrum, Timing, analyze},
    charts::TraceColor,
    measure::decimal,
    plot::{Crossings, SpectrumPlot},
};
use rxui::{
    ButtonVariant, Context, Element, HoverEvent, IntoElement, Overlay, PointerInput, Task,
    TextAlign, TextChangeEvent, TextOverflow, column, custom, modal,
    taffy::prelude::JustifyContent, text_input,
};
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
    pub(super) fn analyze(
        &mut self,
        trace: Option<(ChartId, SignalId)>,
        cx: &mut Context<'_, Self>,
    ) {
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
    fn run(&mut self, cx: &mut Context<'_, Desk>) {
        let window = self.window;
        let data = self.data.clone();
        let fields = self.fields.clone();
        self.applied = fields.clone();
        self.result = None;
        self.generation = Arc::new(());
        let generation = self.generation.clone();
        self.task = Some(cx.spawn_blocking(
            move || analyze(visible(&data, window), window.start, &fields),
            move |app, result, _| {
                if let Some(a) = &mut app.analysis
                    && Arc::ptr_eq(&generation, &a.generation)
                {
                    a.task = None;
                    a.result = Some(result.map_err(|e| e.to_string()));
                }
            },
        ));
    }

    pub(crate) fn dialog(&self, cx: Ui<'_, '_>) -> Overlay {
        let mut header = crate::view::dialog_header().child(grow(
            heading(self.title.clone())
                .color(trace_ink(self.color, cx))
                .text_overflow(TextOverflow::Ellipsis),
        ));
        for (spectrum, label) in [(false, "Frequency"), (true, "Spectrum")] {
            header = header.child(
                crate::view::toggle(label, self.spectrum == spectrum)
                    .key(label)
                    .on_click(cx.listener(move |app, _, _| {
                        if let Some(a) = &mut app.analysis {
                            a.spectrum = spectrum;
                        }
                    })),
            );
        }
        header = header.child(
            crate::view::flush_end(quiet("Close"), crate::view::QUIET_INSET)
                .key("close-analysis")
                .on_click(cx.listener(|app, _, _| app.analysis = None)),
        );
        let mut content = column()
            .fill_width()
            .min_height(456.)
            .gap(12.)
            .padding(14.)
            .child(header);
        match &self.result {
            None => content = content.child(small("Analyzing samples…")),
            Some(Err(error)) => content = content.child(small(error.clone()).color(C::Danger)),
            Some(Ok(result)) => {
                let range = if self.selected {
                    "A–B"
                } else {
                    "Visible window"
                };
                content = content.child(small(format!(
                    "{range}    {} – {} µs     ·     {} samples",
                    self.window.start,
                    self.window.at(1.),
                    result.count
                )));
                content = if self.spectrum {
                    match &result.spectrum {
                        Ok(s) => content.child(self.frequency_plot(s, cx)),
                        Err(why) => content.child(self.unavailable(why, cx)),
                    }
                } else {
                    content = content.child(self.settings(cx));
                    match &result.timing {
                        Ok(t) if self.window.span > 0 => content.child(self.waveform(t, cx)),
                        Ok(_) => content.child(self.unavailable("A and B coincide.", cx)),
                        Err(why) => content.child(small(*why).color(C::Danger)),
                    }
                };
            }
        }
        modal(content)
            .accessibility_label(format!("Analyze {}", self.title))
            .width(840.)
            .key("analysis")
            .on_dismiss(cx.listener(|app, _, _| app.analysis = None))
    }

    fn unavailable(&self, why: &str, cx: Ui<'_, '_>) -> Element {
        line()
            .fill_width()
            .child(small(why.to_owned()).color(C::Warning))
            .child(spacer())
            .child(
                quiet(if self.selected {
                    "Adjust A–B"
                } else {
                    "Select interval"
                })
                .key("choose-range")
                .variant(ButtonVariant::Default)
                .on_click(cx.listener(|app, _, _| {
                    if let Some(a) = app.analysis.take()
                        && !a.selected
                    {
                        app.start_measure(Some(a.target), None);
                    }
                })),
            )
    }

    fn settings(&self, cx: Ui<'_, '_>) -> Element {
        let mut controls = line().fill_width();
        for (i, name) in ["Level", "Hysteresis ±", "Min. separation (µs)"]
            .into_iter()
            .enumerate()
        {
            controls = controls.child(grow(
                column().gap(4.).child(small(name)).child(
                    text_input(self.fields[i].clone())
                        .accessibility_label(name)
                        .key(format!("setting-{i}"))
                        .fill_width()
                        .placeholder(if i == 2 { "0" } else { "Auto" })
                        .on_change(cx.listener(move |app, e: &TextChangeEvent, _| {
                            if let Some(a) = &mut app.analysis {
                                a.fields[i] = e.value.clone();
                            }
                        }))
                        .into_element(),
                ),
            ));
        }
        controls
            .child(
                quiet("Apply")
                    .key("apply-settings")
                    .variant(ButtonVariant::Default)
                    .disabled(self.fields == self.applied)
                    .on_click(cx.listener(|app, _, cx| {
                        if let Some(a) = &mut app.analysis {
                            a.run(cx);
                        }
                    })),
            )
            .child(
                quiet("Reset")
                    .key("reset-settings")
                    .on_click(cx.listener(|app, _, cx| {
                        if let Some(a) = &mut app.analysis {
                            a.fields = Default::default();
                            a.run(cx);
                        }
                    })),
            )
    }

    fn waveform(&self, t: &Timing, cx: Ui<'_, '_>) -> Element {
        let mut plot = Plot::new(
            vec![Series {
                data: self.data.clone(),
                ink: trace_ink(self.color, cx),
                side: Side::Left,
                step: t.digital,
            }],
            self.window,
            cx.theme().color(C::Divider),
            cx.theme().color(C::Warning),
            None,
        );
        let axis = plot.left;
        let applied = self.fields == self.applied;
        if applied {
            plot.crossings = Some(Crossings {
                level: t.level,
                offsets: t.crossings.clone(),
                color: ink(2, cx),
            });
        }
        let count = t.crossings.len().saturating_sub(1);
        let mut summary = line().fill_width();
        if !applied {
            summary = summary.child(small("Apply the settings to update the crossings."));
        } else if let Some(p) = &t.periods {
            summary = summary
                .child(if p.stable() {
                    heading(format!("{} Hz", decimal(1e6 / p.median))).key("estimate")
                } else {
                    heading("Unstable timing").color(C::Warning)
                })
                .child(spacer())
                .child(mono(format!(
                    "{count} cycles    Median {}    Range {} – {}",
                    period(p.median),
                    period(p.shortest),
                    period(p.longest)
                )));
        } else {
            summary = summary
                .child(heading(format!("{count} of 3 cycles")))
                .child(small(
                    "Four rising crossings are required in one continuous segment.",
                ));
        }
        let base = if axis.base == 0 {
            String::new()
        } else {
            format!("    ·    Y relative to {}", axis.base)
        };
        let mut view = column()
            .gap(8.)
            .fill_width()
            .child(summary)
            .child(
                line()
                    .height(188.)
                    .fill_width()
                    .child(labels(true, axis, TextAlign::Right))
                    .child(grow(custom(plot).key("crossings")).fill_height().clip()),
            )
            .child(ticks(|f| {
                format!("{} s", decimal(f * self.window.span as f64 / 1e6))
            }))
            .child(small(if applied {
                format!(
                    "Rising at {} ± {}    ·    {} crossings    ·    Time from interval start{base}",
                    t.level_label,
                    decimal(t.hysteresis),
                    t.crossings.len()
                )
            } else {
                format!("Time from interval start{base}")
            }));
        if t.partial && applied {
            view = view.child(
                small(
                    "Interrupted signal. Showing crossings from the segment with the most cycles.",
                )
                .color(C::Warning),
            );
        }
        view
    }

    fn frequency_plot(&self, s: &Spectrum, cx: Ui<'_, '_>) -> Element {
        let first = s.peaks[0].bin;
        let end = s.density.len() - 1;
        let highest = s.peaks.iter().map(|p| p.bin).max().unwrap();
        let fit = (highest + (highest / 10).max(4)).min(end);
        let last = if self.fit_peaks { fit } else { end };
        let cursor = self
            .hover
            .map_or(first, |f| (f * last as f64).round() as usize);
        let hz = |bin: usize| format!("{} Hz", decimal(bin as f64 * s.spacing));
        let fundamental = s.fundamental.map_or_else(|| "Unconfirmed".into(), hz);
        let graph = custom(SpectrumPlot {
            power: s.density.clone(),
            peak: first,
            cursor,
            last,
            ink: trace_ink(self.color, cx),
            grid: cx.theme().color(C::Divider),
            marker: ink(2, cx),
        })
        .key("spectrum-plot")
        .on_pointer_move(cx.listener(|app, e: &PointerInput, _| {
            if let Some(a) = &mut app.analysis {
                a.hover = Some(fraction(e));
            }
        }))
        .on_hover(cx.listener(|app, e: &HoverEvent, _| {
            if !e.hovered
                && let Some(a) = &mut app.analysis
            {
                a.hover = None;
            }
        }));
        let scale = column()
            .width(68.)
            .fill_height()
            .justify_content(JustifyContent::SPACE_BETWEEN)
            .children([0, -20, -40, -60, -80].map(|d| {
                mono(format!("{d} dB"))
                    .color(C::TextMuted)
                    .text_align(TextAlign::Right)
            }));
        let mut view = column()
            .fill_width()
            .gap(6.)
            .child(
                line()
                    .fill_width()
                    .child(heading(format!("Strongest   {}", hz(first))))
                    .child(spacer())
                    .child(small(format!("Possible fundamental   {fundamental}")))
                    .child(
                        quiet(if self.fit_peaks {
                            "Full range"
                        } else {
                            "Fit peaks"
                        })
                        .key("fit-peaks")
                        .variant(ButtonVariant::Default)
                        .disabled(fit == end)
                        .on_click(cx.listener(|app, _, _| {
                            if let Some(a) = &mut app.analysis {
                                a.fit_peaks = !a.fit_peaks;
                                a.hover = None;
                            }
                        })),
                    ),
            )
            .child(
                line()
                    .height(166.)
                    .fill_width()
                    .child(scale)
                    .child(grow(graph).fill_height().clip()),
            )
            .child(ticks(|f| {
                format!("{} Hz", tick(f * last as f64 * s.spacing))
            }))
            .child(
                line()
                    .fill_width()
                    .child(mono(format!(
                        "{}    {:.4e} ({})²/Hz",
                        hz(cursor),
                        s.density[cursor],
                        self.unit
                    )))
                    .child(spacer())
                    .child(small(format!(
                        "Hann   ·   dB relative to peak   ·   {} samples/s   ·   {} Hz/bin",
                        decimal(s.rate),
                        decimal(s.spacing)
                    ))),
            )
            .child(
                line()
                    .fill_width()
                    .child(grow(small("Peak")))
                    .child(grow(small("Power density")))
                    .child(grow(small("Prominence"))),
            );
        for p in &s.peaks {
            view = view.child(
                line()
                    .fill_width()
                    .child(grow(mono(hz(p.bin))))
                    .child(grow(mono(format!("{:.4e}", s.density[p.bin]))))
                    .child(grow(mono(if p.prominence_db >= 120. {
                        "≥120 dB".into()
                    } else {
                        format!("{:.1} dB", p.prominence_db)
                    }))),
            );
        }
        view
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

pub(super) fn ticks(format: impl Fn(f64) -> String) -> Element {
    line()
        .fill_width()
        .padding_left(76.)
        .justify_content(JustifyContent::SPACE_BETWEEN)
        .children((0..=4).map(|i| {
            mono(format(i as f64 / 4.))
                .font_size(11.)
                .color(C::TextMuted)
        }))
}
