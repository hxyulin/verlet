//! The Compare runs dialog. It maps the signals, lists the steps of a
//! recording, overlays the two chosen runs and shows their metrics.
use super::*;
use crate::{
    experiment::{Comparison, Experiment, MEASUREMENT, Measured, Metric, Place, Run, Slot, View},
    trigger::Slope,
};
use rxui::controls::{checkbox, select};
use verlet_ui::chart::tick;
const SLOTS: [&str; 2] = ["Baseline", "Candidate"];
const STRIP: [(Metric, &str); 4] = [
    (Metric::Rise, "Rise"),
    (Metric::Overshoot, "Overshoot"),
    (Metric::Settling, "Settling"),
    (Metric::SteadyError, "Steady error"),
];
const ROW: f32 = 26.;

/// At most `places` decimals, without trailing zeros.
fn fixed(value: f64, places: usize) -> String {
    let text = format!("{value:.places$}");
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').into()
    } else {
        text
    }
}

fn ms(us: f64) -> String {
    format!("{} ms", fixed(us / 1000., 1))
}

/// A metric or a change in it. A change in overshoot is in percentage points.
fn metric(metric: Metric, value: f64, unit: &str, change: bool) -> String {
    let sign = if change && value > 0. { "+" } else { "" };
    match metric {
        Metric::Rise | Metric::Settling => format!("{sign}{}", ms(value)),
        Metric::Overshoot => format!(
            "{sign}{} {}",
            fixed(value, 2),
            if change { "pp" } else { "%" }
        ),
        Metric::SteadyError | Metric::Rms => format!("{sign}{}{unit}", tick(value)),
        Metric::AbsoluteError => format!("{sign}{}{unit}·s", tick(value)),
    }
}

fn unit(run: &Run) -> String {
    run.facts
        .response
        .unit
        .as_ref()
        .map_or_else(String::new, |unit| format!(" {unit}"))
}

fn gain((name, value): &(String, f64)) -> String {
    let single = *value as f32;
    if f64::from(single) == *value {
        format!("{name} {single}")
    } else {
        format!("{name} {value}")
    }
}

fn facts_of(
    run: &Run,
    measured: Option<&Measured>,
    comparison: Option<&Comparison>,
) -> Vec<String> {
    let unit = unit(run);
    let mut facts = Vec::new();
    if let Some(us) = run.step.uncertainty_us {
        facts.push(format!("Step within {} before zero", ms(us as f64)));
    }
    if let (Some(m), Some(c)) = (measured, comparison) {
        let command = match run.from {
            Some(from) => format!("{} → {}", tick(from), tick(m.command)),
            None => tick(m.command),
        };
        facts.push(format!(
            "Command {command}{unit}    Start {}{unit}",
            tick(m.start)
        ));
        facts.push(format!(
            "{} samples over {}",
            m.samples,
            ms(c.window_us as f64)
        ));
        if let Some(peak) = m.metrics.peak {
            facts.push(format!(
                "Peak {}{unit} at {}",
                tick(peak.value),
                ms(peak.offset_us as f64)
            ));
        }
        for (which, name) in [
            (Metric::Rms, "RMS error"),
            (Metric::AbsoluteError, "Absolute error"),
        ] {
            if let Ok(value) = m.value(which) {
                facts.push(format!("{name} {}", metric(which, value, &unit, false)));
            }
        }
    }
    if !run.gains.is_empty() {
        let gains: Vec<_> = run.gains.iter().map(gain).collect();
        facts.push(format!("Target reported {}", gains.join(", ")));
    }
    for (name, id) in ["Build", "Boot"].into_iter().zip(&run.identity) {
        if let Some(id) = id {
            facts.push(format!("{name} {id}"));
        }
    }
    facts
}

fn field(
    ui: &mut Ui<'_, Desk>,
    key: &str,
    label: &str,
    hint: &str,
    text: &str,
    change: impl Fn(&mut Experiment, String) + 'static,
) {
    let value = ui.keep(key, || Value::new(text.to_owned()));
    value.set(text.to_owned());
    // Follow the draft in this popup or dialog, independently of the dock.
    value.with(|_| ());
    ui.text_input(&value)
        .key(key)
        .accessibility_label(label.to_owned())
        .placeholder(hint)
        .fill_width()
        .on_propose(move |app, v, _| {
            value.set(v.clone());
            change(&mut app.experiment, v);
        });
}
impl Desk {
    pub(crate) fn page_experiment(&self, ui: &mut Ui<'_, Desk>) {
        let e = &self.experiment;
        ui.column().fill_width().gap(10.).show(|ui| e.content(ui));
    }
}
impl Experiment {
    fn content(&self, ui: &mut Ui<'_, Desk>) {
        let e = self;
        e.header(ui);
        if let Some(message) = &e.message {
            small(ui, message.clone())
                .wrap()
                .key("experiment-message")
                .selectable();
        }
        if let Some(version) = e.unsupported {
            let rules = format!(
                "Measured by rules version {version}. This build knows version {MEASUREMENT}, so it shows no results."
            );
            small(ui, rules).color(C::WARNING);
        }
        if e.files.is_empty() && e.slots.iter().all(Option::is_none) {
            if e.busy() {
                small(ui, "Reading the recording…").wrap();
            } else {
                ui.button("Open recording…")
                    .key("add-recording")
                    .font_size(12.)
                    .on_click(|app, cx| {
                        app.add_recording(None, cx);
                        cx.notify();
                    });
            }
            return;
        }
        if e.files.get(e.viewing).is_some() && e.unsupported.is_none() {
            e.mapping(ui);
            if e.draft.trial || e.roles.as_ref().is_some_and(|r| r.command.is_some()) {
                e.settings(ui);
                e.steps(ui);
            }
        }
        if let Some(view) = &e.overlay {
            e.overlay(view, ui);
        }
        if e.slots.iter().any(Option::is_some) {
            let comparison = e.comparison();
            e.strip(comparison.as_ref(), ui);
            if e.details {
                e.evidence(comparison.as_ref(), ui);
            }
        }
    }
    fn header(&self, ui: &mut Ui<'_, Desk>) {
        let busy = self.busy();
        line(ui).fill_width().show(|ui| {
            heading(ui, "Compare runs");
            if self.slots[0].is_some() {
                ui.column().width(220.).show(|ui| {
                    field(
                        ui,
                        "experiment-name",
                        "Experiment name",
                        "Name",
                        &self.name,
                        |e, v| {
                            e.name = v;
                            e.dirty = true;
                        },
                    )
                });
            }
            ui.spacer();
            quiet(ui, "Open experiment…")
                .key("open-experiment")
                .disabled(busy)
                .on_click(|app, cx| {
                    app.pick_experiment(cx);
                    cx.notify();
                });
            if self.slots[0].is_some() {
                toggle(ui, "Details", self.details)
                    .key("experiment-details")
                    .on_click(|app, cx| {
                        app.experiment.details = !app.experiment.details;
                        cx.notify();
                    });
                ui.button("Save")
                    .key("save-experiment")
                    .disabled(busy || (self.saved.is_some() && !self.dirty))
                    .on_click(|app, cx| {
                        app.save_experiment(false, cx);
                        cx.notify();
                    });
                if self.saved.is_some() {
                    quiet(ui, "Save as…")
                        .key("save-experiment-as")
                        .disabled(busy)
                        .on_click(|app, cx| {
                            app.save_experiment(true, cx);
                            cx.notify();
                        });
                }
            }
            quiet(ui, "Close")
                .key("close-experiment")
                .on_click(|app, cx| {
                    app.experiment.show = false;
                    cx.notify();
                });
        });
    }
    fn mapping(&self, ui: &mut Ui<'_, Desk>) {
        let source = &self.files[self.viewing].source;
        let busy = self.busy();
        line(ui).fill_width().show(|ui| {
            if self.files.len() > 1 {
                let pick = select(Value::new(self.viewing))
                    .options(
                        self.files
                            .iter()
                            .enumerate()
                            .map(|(i, f)| (i, f.source.name.clone())),
                    )
                    .on_propose(ui, |app, i, cx| {
                        app.experiment.viewing = i;
                        cx.notify();
                    });
                ui.add(pick)
                    .key("experiment-recording")
                    .accessibility_label("Recording")
                    .width(200.);
            } else {
                mono(ui, source.name.clone()).max_width(200.);
            }
            quiet(ui, "Other recording…")
                .key("add-recording")
                .disabled(busy)
                .on_click(|app, cx| {
                    app.add_recording(None, cx);
                    cx.notify();
                });
            ui.spacer();
            for (command, name, key) in [
                (false, "Response", "experiment-response"),
                (true, "Command", "experiment-command"),
            ] {
                if command && self.draft.trial {
                    continue;
                }
                let selected = self
                    .roles
                    .as_ref()
                    .and_then(|r| {
                        if command {
                            r.command.as_ref()
                        } else {
                            Some(&r.response)
                        }
                    })
                    .and_then(|k| source.find(k));
                let pick = select(Value::new(selected))
                    .options(
                        (0..source.channels.len())
                            .filter(|&c| source.measurable(c))
                            .map(|c| (Some(c), source.channels[c].name.clone())),
                    )
                    .placeholder(name)
                    .on_propose(ui, move |app, value, cx| {
                        if let Some(c) = value {
                            if command {
                                app.experiment.set_command(c);
                            } else {
                                app.experiment.set_response(c);
                            }
                            app.rescan(cx);
                            cx.notify();
                        }
                    });
                small(ui, name);
                ui.add_keyed(key, pick)
                    .accessibility_label(name)
                    .width(210.)
                    .disabled(busy);
            }
        });
    }
    fn settings(&self, ui: &mut Ui<'_, Desk>) {
        if !self.adjusting && self.problem.is_none() && self.applied.as_ref() == Some(&self.draft) {
            let summary = if self.draft.trial {
                "Aligned by trial".to_owned()
            } else {
                let [level, _, before, after] = &self.draft.fields;
                let slope = if self.draft.slope == Slope::Rising {
                    "Rising"
                } else {
                    "Falling"
                };
                format!("{slope} at {level}   ·   {before} ms before, {after} ms after")
            };

            line(ui).show(|ui| {
                small(ui, summary);
                quiet(ui, "Adjust…")
                    .key("adjust-steps")
                    .on_click(|app, cx| {
                        app.experiment.adjusting = true;
                        cx.notify();
                    });
            });
            return;
        }
        if self.marked || self.draft.trial {
            line(ui).fill_width().show(|ui| {
                for (trial, name, key) in [
                    (false, "Command step", "method-edge"),
                    (true, "Marked trial", "method-trial"),
                ] {
                    toggle(ui, name, self.draft.trial == trial)
                        .key(key)
                        .on_click(move |app, cx| {
                            if app.experiment.draft.trial != trial {
                                app.experiment.draft.trial = trial;
                                app.experiment.dirty = true;
                                app.rescan(cx);
                                cx.notify();
                            }
                        });
                }
                if self.draft.trial {
                    ui.spacer();
                    quiet(ui, "Done").key("done-adjusting").on_click(|app, cx| {
                        app.experiment.adjusting = false;
                        cx.notify();
                    });
                }
            });
        }
        if self.draft.trial {
            return;
        }
        line(ui).fill_width().show(|ui| {
            for (slope, name) in [(Slope::Rising, "Rising"), (Slope::Falling, "Falling")] {
                toggle(ui, name, self.draft.slope == slope)
                    .key(name)
                    .on_click(move |app, cx| {
                        if app.experiment.draft.slope != slope {
                            app.experiment.draft.slope = slope;
                            app.experiment.dirty = true;
                            app.rescan(cx);
                            cx.notify();
                        }
                    });
            }
            for (i, name) in ["Level", "Hysteresis ±", "Before (ms)", "After (ms)"]
                .into_iter()
                .enumerate()
            {
                small(ui, name);
                ui.column().width(64.).show(|ui| {
                    field(
                        ui,
                        &format!("step-setting-{i}"),
                        name,
                        if i < 2 { "Auto" } else { "" },
                        &self.draft.fields[i],
                        move |e, v| e.draft.fields[i] = v,
                    )
                });
            }
            let changed = self.applied.as_ref() != Some(&self.draft);
            ui.spacer();
            ui.button(if changed { "Apply" } else { "Done" })
                .key("apply-step-settings")
                .disabled(self.busy() || (!changed && self.problem.is_some()))
                .on_click(move |app, cx| {
                    app.experiment.adjusting = false;
                    if changed {
                        app.experiment.dirty = true;
                        app.rescan(cx);
                    }
                    cx.notify();
                });
        });
    }
    fn steps(&self, ui: &mut Ui<'_, Desk>) {
        let scan = match (self.scan(), &self.problem) {
            (_, Some(reason)) | (Some(Err(reason)), None) => {
                small(ui, reason.clone()).wrap().color(C::DANGER);
                return;
            }
            (None, None) => {
                small(ui, "Finding steps…");
                return;
            }
            (Some(Ok(scan)), None) => scan,
        };
        if scan.steps.is_empty() {
            small(
                ui,
                if self.draft.trial {
                    "No marked trial in this recording."
                } else {
                    "The command never crosses this level in this direction."
                },
            )
            .wrap()
            .color(C::WARNING);
            return;
        }
        let chosen = [self.chosen(0), self.chosen(1)];
        ui.column().key("experiment-steps").fill_width().show(|ui| {
            line(ui).height(20.).fill_width().padding_x(16.).show(|ui| {
                ui.spacer();
                for name in SLOTS {
                    small(ui, name).width(76.);
                }
            });
            let count = scan.steps.len();
            let start = (self.steps.offset()[1] as usize / ROW as usize)
                .saturating_sub(1)
                .min(count);
            let end = (start + 8).min(count);
            ui.scroll()
                .scroll_handle(&self.steps)
                .fill_width()
                .height(ROW * count.min(5) as f32)
                .show(|ui| {
                    ui.column().fill_width().show(|ui| {
                        ui.row().height(ROW * start as f32);
                        for (i, step) in scan.steps.iter().enumerate().take(end).skip(start) {
                            line(ui)
                                .key(i)
                                .fill_width()
                                .height(ROW)
                                .padding_x(6.)
                                .show(|ui| {
                                    mono(ui, format!("{:.3} s", step.time_us as f64 / 1e6))
                                        .width(92.);
                                    if let Some(marker) = step.marker {
                                        small(ui, format!("Trial {marker}")).width(72.);
                                    }
                                    if let Some(reason) = &step.excluded {
                                        small(ui, reason.clone())
                                            .tooltip(reason.clone())
                                            .fill_width()
                                            .color(C::WARNING);
                                    } else {
                                        ui.spacer();
                                    }
                                    for (slot, name) in SLOTS.into_iter().enumerate() {
                                        line(ui).width(76.).justify(rxui::Justify::Center).show(
                                            |ui| {
                                                let check = checkbox(
                                                    Value::new(chosen[slot] == Some(i)),
                                                    "",
                                                )
                                                .on_propose(ui, move |app, _, cx| {
                                                    app.experiment.choose(slot, i);
                                                    cx.notify();
                                                });
                                                ui.add_keyed(
                                                    format!("{}-{i}", name.to_lowercase()),
                                                    check,
                                                )
                                                .accessibility_label(format!(
                                                    "{name} at {} µs",
                                                    step.time_us
                                                ))
                                                .width(24.)
                                                .height(24.);
                                            },
                                        );
                                    }
                                });
                        }
                        ui.row().height(ROW * (count - end) as f32);
                    });
                });
        });
    }
    fn overlay(&self, view: &View, ui: &mut Ui<'_, Desk>) {
        let theme = ui.theme();
        let muted = C::TEXT_MUTED;
        // The baseline leads so that it alone is dashed.
        let inks = [muted, style::ink(0, &theme), style::ink(2, &theme)];
        let series: Vec<Series> = [0, 2, 1]
            .into_iter()
            .filter_map(|i| {
                Some(Series {
                    data: History::Raw(view.traces[i].clone()?),
                    ink: inks[i],
                    side: Side::Left,
                    step: i == 2,
                })
            })
            .collect();
        let plot = Plot::new(series, view.window, C::DIVIDER, C::WARNING, None)
            .dashed(usize::from(view.traces[0].is_some()));
        let axis = plot.left;
        let span = view.window.span as f64;
        let pre = view.pre_us;
        let relative = move |fraction: f64| fraction * span - pre as f64;
        let zero = (view.pre_us as f64 / span) as f32;

        let hover = ui.keep("experiment-pointer", || Value::new(self.hover));
        line(ui).fill_width().show(|ui| {
            for (i, name) in [SLOTS[0], SLOTS[1], "Command"].into_iter().enumerate() {
                if view.traces[i].is_some() {
                    ui.row()
                        .width(if i == 0 { 6. } else { 14. })
                        .height(2.)
                        .background(inks[i]);
                    small(ui, name);
                }
            }
            ui.spacer();
            let h = hover.clone();
            ui.part(move |app, ui| {
                if let Some(view) = &app.experiment.overlay
                    && let Some(fraction) = h.get()
                {
                    let us = view.window.at(fraction);
                    let mut readout = ms(relative(fraction));
                    for (i, name) in [SLOTS[0], SLOTS[1], "Command"].into_iter().enumerate() {
                        let value = view.traces[i]
                            .as_ref()
                            .and_then(|trace| {
                                nearest(History::Raw(trace.clone()).events(), us)?
                                    .sample()
                                    .map(|s| s.value.to_string())
                            })
                            .unwrap_or_else(|| "—".into());
                        if view.traces[i].is_some() {
                            readout.push_str(&format!("    {name} {value}"));
                        }
                    }

                    mono(ui, readout).key("overlay-readout");
                }
            });
        });
        line(ui).fill_width().height(190.).show(|ui| {
            chart::labels(ui, true, axis, rxui::Align::End);
            let moving = hover.clone();
            ui.stack()
                .fill()
                .key("overlay")
                .on_pointer_move(move |app, e, cx| {
                    let x = chart::fraction(e, cx);
                    app.experiment.hover = Some(x);
                    moving.set(Some(x));
                })
                .on_hover({
                    let hover = hover.clone();
                    move |app, over, _| {
                        if !over {
                            app.experiment.hover = None;
                            hover.set(None);
                        }
                    }
                })
                .show(|ui| {
                    plot.show_following(ui, hover.derive(|x| *x))
                        .key("overlay-plot");
                    ui.canvas(move |_, c| {
                        let [w, h] = c.size();
                        c.line(
                            [w * zero, 0.],
                            [w * zero, h],
                            rxui::Stroke::new(1., C::BORDER),
                        );
                    })
                    .fill()
                    .pointer_events(false);
                });
        });
        analysis::ticks(ui, move |f| ms(relative(f)));
    }
    fn summary(&self, slot: usize, ui: &mut Ui<'_, Desk>) {
        let Some(held) = &self.slots[slot] else {
            small(ui, "Choose a step");
            return;
        };
        let file = match &held.place {
            Place::File(i) => &self.files[*i],
            Place::Missing { saved, reason } => {
                small(ui, format!("{}: {reason}", saved.recording))
                    .wrap()
                    .color(C::WARNING)
                    .fill_width();
                quiet(ui, "Locate…")
                    .key(format!("locate-{slot}"))
                    .disabled(self.busy())
                    .on_click(move |app, cx| {
                        app.add_recording(Some(slot), cx);
                        cx.notify();
                    });
                return;
            }
        };
        let run = match &held.run {
            None => {
                small(
                    ui,
                    if self.problem.is_some() {
                        "—"
                    } else {
                        "Finding steps…"
                    },
                );
                return;
            }
            Some(Err(reason)) => {
                small(ui, reason.clone()).wrap().color(C::DANGER);
                return;
            }
            Some(Ok(run)) => run,
        };
        if let Err(reason) = &run.measured {
            small(ui, format!("Excluded. {reason}"))
                .color(C::WARNING)
                .tooltip(reason.clone());
            return;
        }
        let mut parts = Vec::new();
        if self.files.len() > 1 {
            parts.push(file.source.name.clone());
        }
        parts.push(format!("{:.3} s", run.step.time_us as f64 / 1e6));
        parts.extend(run.gains.iter().map(gain));
        small(ui, parts.join("  ·  ")).fill_width();
    }
    fn strip(&self, comparison: Option<&Comparison>, ui: &mut Ui<'_, Desk>) {
        ui.column()
            .key("experiment-strip")
            .fill_width()
            .gap(4.)
            .show(|ui| {
                line(ui).fill_width().show(|ui| {
                    ui.row().width(320.);
                    for (_, name) in STRIP {
                        small(ui, name).fill_width();
                    }
                });
                let rows = comparison.map(|c| c.rows).unwrap_or_default();
                let mut reasons: Vec<(String, Vec<&str>)> = Vec::new();
                for (slot, name) in SLOTS.into_iter().enumerate() {
                    line(ui).fill_width().key(name).show(|ui| {
                        line(ui).width(320.).show(|ui| {
                            heading(ui, name).font_size(12.).width(68.);
                            self.summary(slot, ui);
                        });
                        let unit = self.run(slot).map(unit).unwrap_or_default();
                        for (which, title) in STRIP {
                            let text = match rows[slot].map(|m| m.value(which)) {
                                Some(Ok(value)) => metric(which, value, &unit, false),
                                Some(Err(reason)) => {
                                    let reason = format!("{name}: {reason}");
                                    match reasons.iter_mut().find(|(r, _)| *r == reason) {
                                        Some((_, metrics)) => metrics.push(title),
                                        None => reasons.push((reason, vec![title])),
                                    }
                                    "—".into()
                                }
                                None => "—".into(),
                            };
                            mono(ui, text).fill_width();
                        }
                    });
                }
                if let Some(c) = comparison.filter(|c| c.rows.iter().all(Option::is_some)) {
                    let unit = self.run(1).map(unit).unwrap_or_default();
                    line(ui).key("Change").fill_width().show(|ui| {
                        heading(ui, "Change").font_size(12.).width(320.);
                        for (which, _) in STRIP {
                            mono(
                                ui,
                                c.change(which)
                                    .map_or_else(|| "—".into(), |v| metric(which, v, &unit, true)),
                            )
                            .fill_width();
                        }
                    });
                    for mismatch in &c.mismatches {
                        small(ui, format!("{mismatch}. No change is shown."))
                            .wrap()
                            .color(C::WARNING);
                    }
                    if c.truncated {
                        small(
                            ui,
                            format!(
                                "The trials differ in length. Both are measured over the first {}.",
                                ms(c.window_us as f64)
                            ),
                        )
                        .wrap()
                        .color(C::WARNING);
                    }
                }
                for (reason, metrics) in reasons {
                    small(
                        ui,
                        format!("{reason} ({})", metrics.join(", ").to_lowercase()),
                    )
                    .wrap();
                }
            });
    }
    fn evidence(&self, comparison: Option<&Comparison>, ui: &mut Ui<'_, Desk>) {
        ui.row()
            .key("experiment-evidence")
            .fill_width()
            .gap(12.)
            .show(|ui| {
                for (slot, name) in SLOTS.into_iter().enumerate() {
                    let Some(held) = &self.slots[slot] else {
                        continue;
                    };
                    let measured = comparison.and_then(|c| c.rows[slot]);
                    ui.column().fill_width().gap(4.).show(|ui| {
                        heading(ui, name).font_size(12.);
                        if let Some(run) = self.run(slot) {
                            for text in facts_of(run, measured.as_ref(), comparison) {
                                small(ui, text).wrap().selectable();
                            }
                            for write in &run.writes {
                                small(ui, write.clone()).wrap().color(C::WARNING);
                            }
                        }
                        field(
                            ui,
                            &format!("note-{slot}"),
                            &format!("{name} note"),
                            "Note",
                            &held.note,
                            move |e, v| {
                                if let Some(held) = &mut e.slots[slot] {
                                    held.note = v;
                                    e.dirty = true;
                                }
                            },
                        );
                        provided(held, slot, ui);
                    });
                }
            });
        if let Some(changes) = self.set_changes() {
            small(
                ui,
                if changes.is_empty() {
                    "The provided sets hold the same values.".to_owned()
                } else {
                    format!("Provided sets differ: {}", changes.join("    "))
                },
            )
            .wrap();
        }
    }
}
fn provided(held: &Slot, slot: usize, ui: &mut Ui<'_, Desk>) {
    let Some(set) = &held.set else {
        quiet(ui, "Provide set…")
            .key(format!("set-{slot}"))
            .on_click(move |app, cx| {
                app.attach_set(slot, cx);
                cx.notify();
            });
        return;
    };
    line(ui).fill_width().show(|ui| {
        match &set.document {
            Ok(_) => {
                small(ui, format!("Provided set  {}", set.hint))
                    .wrap()
                    .fill_width();
            }
            Err(reason) => {
                small(ui, format!("Provided set  {}: {reason}", set.hint))
                    .wrap()
                    .color(C::WARNING)
                    .fill_width();
            }
        }
        quiet(ui, "Remove")
            .key(format!("remove-set-{slot}"))
            .on_click(move |app, cx| {
                if let Some(held) = &mut app.experiment.slots[slot] {
                    held.set = None;
                    app.experiment.dirty = true;
                    cx.notify();
                }
            });
    });
}
