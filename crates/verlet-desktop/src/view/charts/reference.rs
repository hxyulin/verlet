use super::*;
use crate::trials::{State, Trial};
use crate::{history::History, model::Workspace, plot::Series, reference::Compare};

/// Height the strip adds below the time axis.
pub(super) const STRIP: f32 = 82.;

const COLUMNS: [(&str, f32); 10] = [
    ("", 58.),
    ("Trial", 32.),
    ("Gains", 102.),
    ("Rise", 46.),
    ("Overshoot", 64.),
    ("Peak", 110.),
    ("Settling", 50.),
    ("Steady error", 78.),
    ("RMS error", 64.),
    ("IAE", 44.),
];
const GAINS: usize = 2;
const GAP: f32 = 3.;

impl Desk {
    fn pin_trial(&mut self) {
        Compare::pin(&mut self.active().work);
    }

    fn unpin_trial(&mut self) {
        self.active().work.compare.unpin();
    }
}

fn ms(us: f64) -> String {
    format!("{:.0} ms", us / 1000.)
}

fn absent() -> String {
    "—".into()
}

/// One table row. Both rows of a comparison measure the same window.
fn cells(label: &str, trial: &Trial, window_us: u64, names: &[&str]) -> [String; 10] {
    let m = trial.metrics(window_us);
    let gains = names
        .iter()
        .zip(&trial.gains)
        // The target reports single-precision gains.
        .map(|(name, value)| format!("{name} {}", *value as f32))
        .collect::<Vec<_>>()
        .join(" · ");
    [
        label.into(),
        trial.marker.to_string(),
        gains,
        m.rise_us.map_or_else(absent, ms),
        m.overshoot_percent
            .map_or_else(absent, |p| format!("{p:.2}%")),
        m.peak.map_or_else(absent, |p| {
            format!("{:.3} @ {}", p.value, ms(p.offset_us as f64))
        }),
        m.settling_us.map_or_else(absent, |us| ms(us as f64)),
        m.steady_error.map_or_else(absent, |e| format!("{e:+.3}")),
        format!("{:.3}", m.rms_error),
        format!("{:.3}", m.absolute_error),
    ]
}

fn reason(state: State) -> String {
    match state {
        State::Mixed => "gains changed",
        State::Retargeted => "command changed",
        _ => "samples missing",
    }
    .into()
}

impl<'a> Board<'a> {
    /// The live workspace and this chart's visible response trace.
    fn compared(self, c: &'a Chart) -> Option<(&'a Workspace, &'a Trace)> {
        let Self::Live(work) = self else { return None };
        let response = SignalId::Raw(work.compare.response()?);
        let trace = c
            .traces
            .iter()
            .find(|t| t.signal == response && c.visible(t))?;
        Some((work, trace))
    }

    /// The pinned trial, drawn from each visible trial start on the response's axis.
    pub(super) fn reference_series(self, c: &'a Chart) -> Vec<Series> {
        let Some((work, trace)) = self.compared(c) else {
            return Vec::new();
        };
        // The guide has no trial strip. Avoid extracting trials on every
        // frame just to draw an empty overlay.
        if work.compare.pinned().is_none() {
            return Vec::new();
        }
        let Some(found) = work.compare.found(work) else {
            return Vec::new();
        };
        let ink = C::TEXT_MUTED.with_alpha(0.8);
        found
            .overlay
            .iter()
            .map(|history| Series {
                data: History::Raw(history.clone()),
                ink,
                side: trace.side,
                step: false,
            })
            .collect()
    }

    pub(super) fn has_trial(self, c: &'a Chart) -> bool {
        self.lesson().is_none()
            && self
                .compared(c)
                .is_some_and(|(w, _)| w.compare.found(w).is_some())
    }
    pub(super) fn trial_strip(self, c: &'a Chart, ui: &mut Ui<'_, Desk>) {
        let Some((work, _)) = self.compared(c) else {
            return;
        };
        let Some(found) = work.compare.found(work) else {
            return;
        };

        let pinned = work.compare.pinned();
        let names: Vec<_> = work.compare.gain_names().collect();
        let shared = pinned
            .zip(found.latest.as_ref())
            .map(|(p, latest)| p.shared_window(latest));
        let window = |trial: &Trial| shared.map_or(trial.duration_us(), |(us, _)| us);
        let note = match (found.skipped, shared) {
            (Some((marker, state)), _) => Some((format!("Trial {marker} skipped"), reason(state))),
            (None, Some((us, false))) => Some(("Compared over".into(), ms(us as f64))),
            _ => None,
        };

        ui.scroll()
            .axes(rxui::ScrollAxes::Horizontal)
            .key("trial-strip")
            .fill_width()
            .height(STRIP - 4.)
            .show(|ui| {
                ui.column()
                    .gap(2.)
                    .min_width(COLUMNS.iter().map(|x| x.1).sum::<f32>() + 9. * GAP)
                    .show(|ui| {
                        line(ui).height(24.).show(|ui| {
                            if pinned.is_some() {
                                quiet(ui, "Unpin")
                                    .key("unpin-trial")
                                    .accessibility_label("Unpin the reference trial")
                                    .on_click(|app, cx| {
                                        app.unpin_trial();
                                        cx.notify();
                                    });
                            } else {
                                quiet(ui, "Pin trial")
                                    .padding_x(4.)
                                    .key("pin-trial")
                                    .accessibility_label(
                                        "Pin the latest complete trial as the reference",
                                    )
                                    .disabled(found.latest.is_none())
                                    .on_click(|app, cx| {
                                        app.pin_trial();
                                        cx.notify();
                                    });
                            }
                            if let Some((first, second)) = note {
                                small(ui, format!("{first} · {second}")).color(C::WARNING);
                            }
                        });
                        ui.column()
                            .key("trial-table")
                            .gap(1.)
                            .fill_width()
                            .show(|ui| {
                                let mut row = |cells: [String; 10], header: bool| {
                                    let name = cells[0].clone();
                                    line(ui).gap(GAP).height(16.).fill_width().show(|ui| {
                                        for (index, (text, (_, width))) in
                                            cells.into_iter().zip(COLUMNS).enumerate()
                                        {
                                            let cell = if header || index == 0 {
                                                small(ui, text)
                                            } else {
                                                mono(ui, text.clone())
                                                    .tooltip(text)
                                                    .key(format!("trial-{name}-{index}"))
                                            };
                                            if index == GAINS {
                                                cell.min_width(width).fill_width();
                                            } else {
                                                cell.width(width);
                                            }
                                        }
                                    });
                                };
                                row(COLUMNS.map(|(name, _)| name.to_owned()), true);
                                if let Some(p) = pinned {
                                    row(cells("Reference", p, window(p), &names), false);
                                }
                                if let Some(latest) = &found.latest {
                                    row(cells("Latest", latest, window(latest), &names), false);
                                } else {
                                    small(ui, "Waiting for a complete trial").height(16.);
                                }
                            });
                    });
            });
    }
}
