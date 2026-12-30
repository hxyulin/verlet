//! Frequency and spectrum of one trace, over the A/B interval or the
//! visible window.
use super::{Board, Host, Ui, input, on, unit};
use crate::{
    Side,
    analysis::{Analysis, Spectrum, Timing, analyze},
    chart::{fraction, labels, tick},
    color::TraceColor,
    history::History,
    layout::{ChartId, SignalId},
    measure::decimal,
    plot::{Crossings, Plot, Series, SpectrumPlot, Window, visible},
    style::{compact_button, heading, ink, line, mono, quiet, small, toggle},
};
use rxui::{Align, Justify, theme as C};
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
    hover: rxui::Value<Option<f64>>,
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
            hover: Default::default(),
        };
        self.menu = None;
        self.cursor.set(None);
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

    pub(super) fn dialog<V: Host>(&self, ui: &mut Ui<'_, V>) {
        let theme = ui.theme();
        ui.column()
            .raised()
            .accessibility_label(format!("Analyze {}", self.title))
            .width(840.)
            .key("analysis")
            .min_height(456.)
            .gap(12.)
            .padding(12.)
            .show(|ui| {
                line(ui).show(|ui| {
                    heading(ui, self.title.clone())
                        .color(self.color.ink(&theme))
                        .fill_width();
                    for (spectrum, label) in [(false, "Frequency"), (true, "Spectrum")] {
                        toggle(ui, label, self.spectrum == spectrum)
                            .key(label)
                            .on_click(on(move |b| {
                                if let Some(a) = &mut b.analysis {
                                    a.spectrum = spectrum;
                                }
                            }));
                    }
                    quiet(ui, "Close")
                        .key("close-analysis")
                        .on_click(on(|b| b.analysis = None));
                });
                let range = if self.selected {
                    "A–B"
                } else {
                    "Visible window"
                };
                small(
                    ui,
                    format!(
                        "{range}    {} – {} µs     ·     {} samples",
                        self.window.start,
                        self.window.at(1.),
                        self.result.count
                    ),
                );
                if self.spectrum {
                    match &self.result.spectrum {
                        Ok(s) => self.frequency_plot(s, ui),
                        Err(why) => self.unavailable(why, ui),
                    }
                } else {
                    self.settings(ui);
                    match &self.result.timing {
                        Ok(t) if self.window.span > 0 => self.waveform(t, ui),
                        Ok(_) => self.unavailable("A and B coincide.", ui),
                        Err(why) => {
                            small(ui, *why).color(C::DANGER);
                        }
                    }
                }
            });
    }
    fn unavailable<V: Host>(&self, why: &str, ui: &mut Ui<'_, V>) {
        line(ui).show(|ui| {
            small(ui, why.to_owned()).color(C::WARNING);
            ui.spacer();
            compact_button(
                ui,
                if self.selected {
                    "Adjust A–B"
                } else {
                    "Select interval"
                },
            )
            .key("choose-range")
            .on_click(|host, cx| {
                host.pause();
                if let Some(b) = host.board()
                    && let Some(a) = b.analysis.take()
                    && !a.selected
                {
                    b.start_measure(Some(a.target), None);
                }
                cx.notify();
            });
        });
    }
    fn settings<V: Host>(&self, ui: &mut Ui<'_, V>) {
        line(ui).show(|ui| {
            for (i, name) in ["Level", "Hysteresis ±", "Min. separation (µs)"]
                .into_iter()
                .enumerate()
            {
                ui.column().fill_width().gap(4.).show(|ui| {
                    small(ui, name);
                    input(
                        ui,
                        &format!("setting-{i}"),
                        name,
                        if i == 2 { "0" } else { "Auto" },
                        &self.fields[i],
                        move |b, t| {
                            if let Some(a) = &mut b.analysis {
                                a.fields[i] = t;
                            }
                        },
                    );
                });
            }
            compact_button(ui, "Apply")
                .key("apply-settings")
                .disabled(self.fields == self.applied)
                .on_click(on(|b| {
                    if let Some(a) = &mut b.analysis {
                        a.run();
                    }
                }));
            quiet(ui, "Reset").key("reset-settings").on_click(on(|b| {
                if let Some(a) = &mut b.analysis {
                    a.fields = Default::default();
                    a.run();
                }
            }));
        });
    }
    fn waveform<V: Host>(&self, t: &Timing, ui: &mut Ui<'_, V>) {
        let theme = ui.theme();
        let mut plot = Plot::new(
            vec![Series {
                data: self.data.clone(),
                ink: self.color.ink(&theme),
                side: Side::Left,
                step: t.digital,
            }],
            self.window,
            C::DIVIDER,
            C::WARNING,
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

        ui.column().gap(8.).show(|ui| {
            line(ui).show(|ui| {
                if !applied {
                    small(ui, "Apply the settings to update the crossings.").wrap();
                } else if let Some(p) = &t.periods {
                    if p.stable() {
                        heading(ui, format!("{} Hz", decimal(1e6 / p.median))).key("estimate");
                    } else {
                        heading(ui, "Unstable timing").color(C::WARNING);
                    }
                    ui.spacer();
                    let median = period(p.median);
                    let shortest = period(p.shortest);
                    let longest = period(p.longest);
                    mono(ui, format!("{count} cycles    Median {median}    Range {shortest} – {longest}"));
                } else {
                    heading(ui, format!("{count} of 3 cycles"));
                    small(ui, "Four rising crossings are required in one continuous segment.").wrap();
                }
            });
            let base = if axis.base == 0 {
                String::new()
            } else {
                format!("    ·    Y relative to {}", axis.base)
            };
            line(ui).height(188.).show(|ui| {
                labels(ui, true, axis, Align::End);
                plot.show(ui, "crossings");
            });
            ticks(ui, |f| format!("{} s", decimal(f * self.window.span as f64 / 1e6)));
            let origin = format!("Time from interval start{base}");
            if applied {
                let level = &t.level_label;
                let hysteresis = decimal(t.hysteresis);
                let crossings = t.crossings.len();
                small(ui, format!("Rising at {level} ± {hysteresis}    ·    {crossings} crossings    ·    {origin}"));
            } else {
                small(ui, origin);
            }
            if t.partial && applied {
                small(ui, "Interrupted signal. Showing crossings from the segment with the most cycles.").wrap()
                    .color(C::WARNING);
            }
        });
    }

    fn frequency_plot<V: Host>(&self, s: &Spectrum, ui: &mut Ui<'_, V>) {
        let theme = ui.theme();
        let first = s.peaks[0].bin;
        let end = s.density.len() - 1;
        let highest = s.peaks.iter().map(|p| p.bin).max().unwrap_or(first);
        let fit = (highest + (highest / 10).max(4)).min(end);
        let last = if self.fit_peaks { fit } else { end };
        let cursor = self
            .hover
            .derive(move |x| x.map_or(first, |f| (f * last as f64).round() as usize));
        let hz = |bin: usize| format!("{} Hz", decimal(bin as f64 * s.spacing));
        let fundamental = s.fundamental.map_or_else(|| "Unconfirmed".into(), hz);

        let graph = SpectrumPlot {
            power: s.density.clone(),
            peak: first,
            last,
            ink: self.color.ink(&theme),
            grid: C::DIVIDER,
            marker: ink(2, &theme),
        };
        ui.column().gap(6.).show(|ui| {
            line(ui).show(|ui| {
                heading(ui, format!("Strongest   {}", hz(first)));
                ui.spacer();
                small(ui, format!("Possible fundamental   {fundamental}"));
                compact_button(
                    ui,
                    if self.fit_peaks {
                        "Full range"
                    } else {
                        "Fit peaks"
                    },
                )
                .key("fit-peaks")
                .disabled(fit == end)
                .on_click(on(|b| {
                    if let Some(a) = &mut b.analysis {
                        a.fit_peaks = !a.fit_peaks;
                        a.hover.set(None);
                    }
                }));
            });
            line(ui).height(166.).show(|ui| {
                ui.column()
                    .width(68.)
                    .fill_height()
                    .justify(Justify::SpaceBetween)
                    .show(|ui| {
                        for d in [0, -20, -40, -60, -80] {
                            mono(ui, format!("{d} dB"))
                                .color(C::TEXT_MUTED)
                                .text_align(Align::End);
                        }
                    });
                graph
                    .show(ui, cursor.clone())
                    .clip()
                    .key("spectrum-plot")
                    .on_pointer_move(|host, e, cx| {
                        if let Some(a) = host.board().and_then(|b| b.analysis.as_mut()) {
                            a.hover.set(Some(fraction(e, cx)));
                        }
                    })
                    .on_hover(|host, hover, _| {
                        if !hover && let Some(a) = host.board().and_then(|b| b.analysis.as_mut()) {
                            a.hover.set(None);
                        }
                    });
            });
            ticks(ui, |f| format!("{} Hz", tick(f * last as f64 * s.spacing)));
            line(ui).show(|ui| {
                let density = s.density.clone();
                let spacing = s.spacing;
                let unit = self.unit.clone();
                ui.part(move |_, ui| {
                    let bin = cursor.get().min(end);
                    let frequency = decimal(bin as f64 * spacing);
                    mono(
                        ui,
                        format!("{frequency} Hz    {:.4e} ({unit})²/Hz", density[bin]),
                    );
                });
                ui.spacer();
                small(
                    ui,
                    format!(
                        "Hann   ·   dB relative to peak   ·   {} samples/s   ·   {} Hz/bin",
                        decimal(s.rate),
                        decimal(s.spacing)
                    ),
                );
            });
            line(ui).show(|ui| {
                for label in ["Peak", "Power density", "Prominence"] {
                    small(ui, label).fill_width();
                }
            });
            for p in &s.peaks {
                line(ui).show(|ui| {
                    mono(ui, hz(p.bin)).fill_width();
                    mono(ui, format!("{:.4e}", s.density[p.bin])).fill_width();
                    mono(
                        ui,
                        if p.prominence_db >= 120. {
                            "≥120 dB".into()
                        } else {
                            format!("{:.1} dB", p.prominence_db)
                        },
                    )
                    .fill_width();
                });
            }
        });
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
fn ticks<V: 'static>(ui: &mut Ui<'_, V>, format: impl Fn(f64) -> String) {
    line(ui)
        .padding_left(76.)
        .justify(Justify::SpaceBetween)
        .show(|ui| {
            for i in 0..=4 {
                mono(ui, format(i as f64 / 4.))
                    .font_size(11.)
                    .color(C::TEXT_MUTED);
            }
        });
}
