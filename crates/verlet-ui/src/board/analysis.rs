//! Frequency and spectrum of one trace, over the A/B interval or the
//! visible window.
use super::{Board, Host, Ui, unit};
use crate::{
    Side,
    analysis::{Analysis, Spectrum, Timing, analyze},
    chart::{fraction, labels, tick},
    color::TraceColor,
    history::History,
    layout::{ChartId, SignalId},
    measure::decimal,
    plot::{Crossings, Plot, Series, SpectrumPlot, Window, visible},
    style::{grow, heading, ink, line, mono, quiet, small, spacer, toggle},
};
use rxui::{
    ButtonVariant, Element, HoverEvent, IntoElement, Overlay, PointerInput, TextAlign,
    TextChangeEvent, TextOverflow, ThemeColor as C, column, custom, modal,
    taffy::prelude::JustifyContent, text_input,
};

pub struct Inspection {
    target: (ChartId, SignalId),
    title: String,
    unit: String,
    color: TraceColor,
    data: History,
    window: Window,
    /// The interval is A to B, not the visible window.
    selected: bool,
    fields: [String; 3],
    applied: [String; 3],
    spectrum: bool,
    fit_peaks: bool,
    hover: Option<f64>,
    result: Analysis,
}

impl Board {
    /// Analyze `trace`, or the trace that the measurement focuses.
    pub fn analyze(&mut self, trace: Option<(ChartId, SignalId)>) {
        let selection = self.selection.as_ref();
        let Some(target) = trace.or_else(|| selection.map(|s| (s.focus.chart, s.focus.signal)))
        else {
            return;
        };
        let Some(chart) = self.layout.charts.iter().find(|c| c.id == target.0) else {
            return;
        };
        let Some(t) = chart
            .traces
            .iter()
            .find(|t| t.signal == target.1 && chart.visible(t))
        else {
            return;
        };
        let (window, data) = match selection {
            Some(s) => (Self::interval(s), s.focused().clone()),
            None => {
                let window = self.viewport(chart.clock).window;
                (window, self.data(t.signal, window))
            }
        };
        let fields: [String; 3] = Default::default();
        let inspection = Inspection {
            target,
            title: format!("{}   {}", self.trace_label(t), unit(t)),
            unit: unit(t),
            color: t.color,
            result: analyze(visible(&data, window), window.start, &fields),
            data,
            window,
            selected: selection.is_some(),
            applied: fields.clone(),
            fields,
            spectrum: false,
            fit_peaks: false,
            hover: None,
        };
        self.menu = None;
        self.cursor = None;
        self.analysis = Some(inspection);
    }

    pub fn analysis(&self) -> Option<&Inspection> {
        self.analysis.as_ref()
    }
}

impl Inspection {
    pub fn result(&self) -> &Analysis {
        &self.result
    }

    // At most `HISTORY_LIMIT` samples. The transform takes a few
    // milliseconds, so it runs in the listener.
    fn run(&mut self) {
        self.applied = self.fields.clone();
        self.result = analyze(
            visible(&self.data, self.window),
            self.window.start,
            &self.fields,
        );
    }

    pub(super) fn dialog<V: Host>(&self, cx: &Ui<'_, '_, V>) -> Overlay {
        let theme = cx.theme();
        let mut header = line().fill_width().child(grow(
            heading(self.title.clone())
                .color(self.color.ink(&theme))
                .text_overflow(TextOverflow::Ellipsis),
        ));
        for (spectrum, label) in [(false, "Frequency"), (true, "Spectrum")] {
            header = header.child(
                toggle(label, self.spectrum == spectrum)
                    .key(label)
                    .on_click(cx.on(move |board, _| {
                        if let Some(a) = &mut board.analysis {
                            a.spectrum = spectrum;
                        }
                    })),
            );
        }
        header = header.child(
            quiet("Close")
                .key("close-analysis")
                .on_click(cx.on(|board, _| board.analysis = None)),
        );
        let range = if self.selected {
            "A–B"
        } else {
            "Visible window"
        };
        let mut content = column()
            .fill_width()
            .min_height(456.)
            .gap(12.)
            .padding(12.)
            .child(header)
            .child(small(format!(
                "{range}    {} – {} µs     ·     {} samples",
                self.window.start,
                self.window.at(1.),
                self.result.count
            )));
        content = if self.spectrum {
            match &self.result.spectrum {
                Ok(s) => content.child(self.frequency_plot(s, cx)),
                Err(why) => content.child(self.unavailable(why, cx)),
            }
        } else {
            content = content.child(self.settings(cx));
            match &self.result.timing {
                Ok(t) if self.window.span > 0 => content.child(self.waveform(t, cx)),
                Ok(_) => content.child(self.unavailable("A and B coincide.", cx)),
                Err(why) => content.child(small(*why).color(C::Danger)),
            }
        };
        modal(content)
            .accessibility_label(format!("Analyze {}", self.title))
            .width(840.)
            .key("analysis")
            .on_dismiss(cx.on(|board, _| board.analysis = None))
    }

    fn unavailable<V: Host>(&self, why: &str, cx: &Ui<'_, '_, V>) -> Element {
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
                .on_click(cx.cx.listener(|host: &mut V, _, _| {
                    host.pause();
                    if let Some(board) = host.board()
                        && let Some(a) = board.analysis.take()
                        && !a.selected
                    {
                        board.start_measure(Some(a.target), None);
                    }
                })),
            )
    }

    fn settings<V: Host>(&self, cx: &Ui<'_, '_, V>) -> Element {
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
                        .on_change(cx.on(move |board, e: &TextChangeEvent| {
                            if let Some(a) = &mut board.analysis {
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
                    .on_click(cx.on(|board, _| {
                        if let Some(a) = &mut board.analysis {
                            a.run();
                        }
                    })),
            )
            .child(
                quiet("Reset")
                    .key("reset-settings")
                    .on_click(cx.on(|board, _| {
                        if let Some(a) = &mut board.analysis {
                            a.fields = Default::default();
                            a.run();
                        }
                    })),
            )
    }

    fn waveform<V: Host>(&self, t: &Timing, cx: &Ui<'_, '_, V>) -> Element {
        let theme = cx.theme();
        let mut plot = Plot::new(
            vec![Series {
                data: self.data.clone(),
                ink: self.color.ink(&theme),
                side: Side::Left,
                step: t.digital,
            }],
            self.window,
            theme.color(C::Divider),
            theme.color(C::Warning),
            None,
        );
        let axis = plot.left;
        let applied = self.fields == self.applied;
        if applied {
            plot.crossings = Some(Crossings {
                level: t.level,
                offsets: t.crossings.clone(),
                color: ink(2, &theme),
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

    fn frequency_plot<V: Host>(&self, s: &Spectrum, cx: &Ui<'_, '_, V>) -> Element {
        let theme = cx.theme();
        let first = s.peaks[0].bin;
        let end = s.density.len() - 1;
        let highest = s.peaks.iter().map(|p| p.bin).max().unwrap_or(first);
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
            ink: self.color.ink(&theme),
            grid: theme.color(C::Divider),
            marker: ink(2, &theme),
        })
        .key("spectrum-plot")
        .on_pointer_move(cx.on(|board, e: &PointerInput| {
            if let Some(a) = &mut board.analysis {
                a.hover = Some(fraction(e));
            }
        }))
        .on_hover(cx.on(|board, e: &HoverEvent| {
            if !e.hovered
                && let Some(a) = &mut board.analysis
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
                        .on_click(cx.on(|board, _| {
                            if let Some(a) = &mut board.analysis {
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
                        hz(cursor.min(end)),
                        s.density[cursor.min(end)],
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

/// Five labels under a plot that starts after a 68 px axis.
fn ticks(format: impl Fn(f64) -> String) -> Element {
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
