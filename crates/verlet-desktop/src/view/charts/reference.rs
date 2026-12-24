//! The reference overlay and the comparison strip under the response chart.
use super::{Board, C, Chart, Desk, SignalId, Trace, Ui, line, mono, quiet, small};
use crate::{history::History, model::Workspace, plot::Series, reference::Compare};
use rxui::{Element, IntoElement, column};
use verlet_desktop::trials::{State, Trial};

/// Height the strip adds below the time axis.
pub(super) const STRIP: f32 = 82.;

const COLUMNS: [(&str, f32); 10] = [
    ("", 58.),
    ("Trial", 32.),
    ("Gains", 102.),
    ("Rise", 48.),
    ("Overshoot", 58.),
    ("Peak", 110.),
    ("Settling", 52.),
    ("Steady error", 70.),
    ("RMS error", 60.),
    ("IAE", 44.),
];
const GAINS: usize = 2;
const GAP: f32 = 4.;
/// Advance of the monospace cells.
const CHAR: f32 = 7.25;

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
    pub(super) fn reference_series(self, c: &'a Chart, cx: Ui<'_, '_>) -> Vec<Series> {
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
        let mut ink = cx.theme().color(C::TextMuted);
        ink[3] *= 0.8;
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

    pub(super) fn trial_strip(self, c: &'a Chart, cx: Ui<'_, '_>) -> Option<Element> {
        let (work, _) = self.compared(c)?;
        let found = work.compare.found(work)?;
        let pinned = work.compare.pinned();
        let names: Vec<_> = work.compare.gain_names().collect();
        let button = if pinned.is_some() {
            quiet("Unpin")
                .key("unpin-trial")
                .accessibility_label("Unpin the reference trial")
                .on_click(cx.listener(|app, _, _| app.unpin_trial()))
        } else {
            quiet("Pin trial")
                .key("pin-trial")
                .accessibility_label("Pin the latest complete trial as the reference")
                .disabled(found.latest.is_none())
                .on_click(cx.listener(|app, _, _| app.pin_trial()))
        };
        let row = |cells: [String; 10], header: bool| {
            let mut row = line().fill_width().gap(GAP).height(16.).flex_shrink(0.);
            let name = cells[0].clone();
            for (index, (text, (_, width))) in cells.into_iter().zip(COLUMNS).enumerate() {
                let size = |cell: Element| {
                    let cell = cell.flex_shrink(0.);
                    // Wide windows give the gains the spare room.
                    if index == GAINS {
                        cell.flex_basis(width).min_width(width).flex_grow(1.)
                    } else {
                        cell.width(width)
                    }
                };
                row = row.child(if header || index == 0 {
                    size(small(text))
                } else {
                    let cell = |text: &str| size(mono(text)).key(format!("trial-{name}-{index}"));
                    super::super::reading(cx, cell, &text, (width / CHAR) as usize)
                });
            }
            row
        };
        let mut table = column()
            .key("trial-table")
            .gap(1.)
            .fill_width()
            .min_width(
                COLUMNS.iter().map(|(_, width)| width).sum::<f32>()
                    + GAP * (COLUMNS.len() - 1) as f32,
            )
            .flex_shrink(0.)
            .child(row(COLUMNS.map(|(name, _)| name.to_owned()), true));
        let shared = pinned
            .zip(found.latest.as_ref())
            .map(|(p, latest)| p.shared_window(latest));
        let window = |trial: &Trial| shared.map_or(trial.duration_us(), |(us, _)| us);
        if let Some(p) = pinned {
            table = table.child(row(cells("Reference", p, window(p), &names), false));
        }
        table = table.child(match &found.latest {
            Some(latest) => row(cells("Latest", latest, window(latest), &names), false),
            None => small("Waiting for a complete trial").height(16.),
        });
        // The controls sit above the table, which needs the whole width of a
        // small window. A note never moves it.
        let mut control = line()
            .height(24.)
            .flex_shrink(0.)
            .child(super::super::flush_start(
                button.height(22.).padding_x(6.),
                7.,
            ));
        let note = match (found.skipped, shared) {
            (Some((marker, state)), _) => Some((format!("Trial {marker} skipped"), reason(state))),
            (None, Some((us, false))) => Some(("Compared over".into(), ms(us as f64))),
            _ => None,
        };
        if let Some((first, second)) = note {
            control = control.child(small(format!("{first} · {second}")).color(C::Warning));
        }
        let strip = column()
            .key("trial-strip")
            .fill_width()
            .height(STRIP - 4.)
            .flex_shrink(0.)
            .scroll_x()
            .gap(2.)
            .border_top(1.)
            .border_color(C::Divider)
            .child(control)
            .child(table);
        Some(strip)
    }
}
