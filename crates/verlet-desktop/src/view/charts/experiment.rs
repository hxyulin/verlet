//! The Compare runs dialog. It maps the signals, lists the steps of a
//! recording, overlays the two chosen runs and shows their metrics.
use super::{
    C, Desk, History, Plot, Series, Side, Ui, analysis::ticks, fraction, grow, heading, ink,
    labels, line, mono, nearest, quiet, small, spacer, tick, toggle,
};
use crate::{
    experiment::{Comparison, Experiment, MEASUREMENT, Measured, Metric, Place, Run, Slot, View},
    trigger::Slope,
};
use rxui::{
    ButtonVariant, ChoiceEvent, Element, HoverEvent, IntoElement, Key, Overlay, PointerEvents,
    PointerInput, TextAlign, TextChangeEvent, TextOverflow, button, choice, column, custom, modal,
    row, select_keyed, taffy::prelude::FlexWrap, text_input, virtual_list,
};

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

impl Desk {
    pub(in crate::view) fn experiment_dialog(&self, cx: Ui<'_, '_>) -> Overlay {
        let e = &self.experiment;
        let mut content = column()
            .fill_width()
            .gap(10.)
            .padding(12.)
            .child(e.header(cx));
        if let Some(message) = &e.message {
            content = content.child(
                small(message.clone())
                    .key("experiment-message")
                    .selectable(true),
            );
        }
        if let Some(version) = e.unsupported {
            content = content.child(
                small(format!(
                    "Measured by rules version {version}. This build knows version {MEASUREMENT}, so it shows no results."
                ))
                .color(C::Warning),
            );
        }
        content = if e.files.is_empty() && e.slots.iter().all(Option::is_none) {
            content.child(e.start(cx))
        } else {
            let comparison = e.comparison();
            let mut content = content;
            if e.files.get(e.viewing).is_some() && e.unsupported.is_none() {
                content = content.child(e.mapping(cx));
                if e.draft.trial || e.roles.as_ref().is_some_and(|r| r.command.is_some()) {
                    content = content.child(e.settings(cx)).child(e.steps(cx));
                }
            }
            if let Some(view) = &e.overlay {
                content = content.child(e.overlay(view, cx));
            }
            if e.slots.iter().any(Option::is_some) {
                content = content.child(e.strip(comparison.as_ref(), cx));
                if e.details {
                    content = content.child(e.evidence(comparison.as_ref(), cx));
                }
            }
            content
        };
        modal(content)
            .accessibility_label("Compare runs")
            .width(900.)
            .key("experiment")
            .on_dismiss(cx.listener(|app, _, _| app.experiment.show = false))
    }
}

impl Experiment {
    fn header(&self, cx: Ui<'_, '_>) -> Element {
        let busy = self.busy();
        let mut header = crate::view::dialog_header().child(heading("Compare runs"));
        if self.slots[0].is_some() {
            header = header.child(
                text_input(self.name.clone())
                    .key("experiment-name")
                    .accessibility_label("Experiment name")
                    .placeholder("Name")
                    .width(220.)
                    .on_change(cx.listener(|app, e: &TextChangeEvent, _| {
                        app.experiment.name = e.value.clone();
                        app.experiment.dirty = true;
                    })),
            );
        }
        header = header.child(spacer()).child(
            quiet("Open experiment…")
                .key("open-experiment")
                .disabled(busy)
                .on_click(cx.listener(|app, _, cx| app.pick_experiment(cx))),
        );
        if self.slots[0].is_some() {
            header = header
                .child(
                    toggle("Details", self.details)
                        .key("experiment-details")
                        .on_click(cx.listener(|app, _, _| {
                            app.experiment.details = !app.experiment.details;
                        })),
                )
                .child(
                    quiet("Save")
                        .key("save-experiment")
                        .variant(ButtonVariant::Default)
                        .disabled(busy || (self.saved.is_some() && !self.dirty))
                        .on_click(cx.listener(|app, _, cx| app.save_experiment(false, cx))),
                );
            if self.saved.is_some() {
                header = header.child(
                    quiet("Save as…")
                        .key("save-experiment-as")
                        .disabled(busy)
                        .on_click(cx.listener(|app, _, cx| app.save_experiment(true, cx))),
                );
            }
        }
        header.child(
            crate::view::flush_end(quiet("Close"), crate::view::QUIET_INSET)
                .key("close-experiment")
                .on_click(cx.listener(|app, _, _| app.experiment.show = false)),
        )
    }

    fn start(&self, cx: Ui<'_, '_>) -> Element {
        if self.busy() {
            return small("Reading the recording…");
        }
        line().child(
            button("Open recording…")
                .key("add-recording")
                .font_size(12.)
                .on_click(cx.listener(|app, _, cx| app.add_recording(None, cx))),
        )
    }

    /// The listed recording and the signals that every recording is read by.
    fn mapping(&self, cx: Ui<'_, '_>) -> Element {
        let source = &self.files[self.viewing].source;
        let busy = self.busy();
        let mut mapping = line()
            .fill_width()
            .layout(|style| style.flex_wrap = FlexWrap::Wrap);
        mapping = if self.files.len() > 1 {
            mapping.child(
                select_keyed(cx, "experiment-recording")
                    .key("experiment-recording")
                    .accessibility_label("Recording")
                    .options(
                        self.files
                            .iter()
                            .enumerate()
                            .map(|(i, f)| choice(i, f.source.name.clone())),
                    )
                    .selected(self.viewing)
                    .width(200.)
                    .on_change(cx.listener(|app, e: &ChoiceEvent, _| {
                        if let Key::Integer(i) = e.key {
                            app.experiment.viewing = i as usize;
                        }
                    })),
            )
        } else {
            mapping.child(
                mono(source.name.clone())
                    .max_width(200.)
                    .text_overflow(TextOverflow::Ellipsis),
            )
        };
        mapping = mapping.child(
            quiet("Other recording…")
                .key("add-recording")
                .disabled(busy)
                .on_click(cx.listener(|app, _, cx| app.add_recording(None, cx))),
        );
        let signals = || {
            (0..source.channels.len())
                .filter(|&c| source.measurable(c))
                .map(|c| choice(c, source.channels[c].name.clone()))
        };
        let roles = self.roles.as_ref();
        let mut response = select_keyed(cx, "experiment-response")
            .key("experiment-response")
            .accessibility_label("Response")
            .options(signals())
            .placeholder("Response")
            .width(210.)
            .disabled(busy)
            .on_change(cx.listener(|app, e: &ChoiceEvent, cx| {
                if let Key::Integer(c) = e.key {
                    app.experiment.set_response(c as usize);
                    app.rescan(cx);
                }
            }));
        if let Some(c) = roles.and_then(|r| source.find(&r.response)) {
            response = response.selected(c);
        }
        mapping = mapping
            .child(spacer())
            .child(small("Response"))
            .child(response);
        if !self.draft.trial {
            let mut command = select_keyed(cx, "experiment-command")
                .key("experiment-command")
                .accessibility_label("Command")
                .options(signals())
                .placeholder("Command")
                .width(210.)
                .disabled(busy)
                .on_change(cx.listener(|app, e: &ChoiceEvent, cx| {
                    if let Key::Integer(c) = e.key {
                        app.experiment.set_command(c as usize);
                        app.rescan(cx);
                    }
                }));
            if let Some(c) = roles
                .and_then(|r| r.command.as_ref())
                .and_then(|k| source.find(k))
            {
                command = command.selected(c);
            }
            mapping = mapping.child(small("Command")).child(command);
        }
        mapping
    }

    /// How a step is found. A marked trial needs no settings.
    fn settings(&self, cx: Ui<'_, '_>) -> Element {
        let mut settings = line()
            .fill_width()
            .layout(|style| style.flex_wrap = FlexWrap::Wrap);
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
            return settings.child(small(summary)).child(
                quiet("Adjust…")
                    .key("adjust-steps")
                    .on_click(cx.listener(|app, _, _| {
                        app.experiment.adjusting = true;
                    })),
            );
        }
        if self.marked || self.draft.trial {
            for (trial, name, key) in [
                (false, "Command step", "method-edge"),
                (true, "Marked trial", "method-trial"),
            ] {
                settings =
                    settings.child(toggle(name, self.draft.trial == trial).key(key).on_click(
                        cx.listener(move |app, _, cx| {
                            if app.experiment.draft.trial != trial {
                                app.experiment.draft.trial = trial;
                                app.experiment.dirty = true;
                                app.rescan(cx);
                            }
                        }),
                    ));
            }
        }
        if self.draft.trial {
            return settings.child(spacer()).child(
                quiet("Done")
                    .key("done-adjusting")
                    .on_click(cx.listener(|app, _, _| app.experiment.adjusting = false)),
            );
        }
        let mut fields = line()
            .fill_width()
            .layout(|style| style.flex_wrap = FlexWrap::Wrap);
        for (slope, name) in [(Slope::Rising, "Rising"), (Slope::Falling, "Falling")] {
            fields = fields.child(toggle(name, self.draft.slope == slope).key(name).on_click(
                cx.listener(move |app, _, cx| {
                    if app.experiment.draft.slope != slope {
                        app.experiment.draft.slope = slope;
                        app.experiment.dirty = true;
                        app.rescan(cx);
                    }
                }),
            ));
        }
        for (i, name) in ["Level", "Hysteresis ±", "Before (ms)", "After (ms)"]
            .into_iter()
            .enumerate()
        {
            fields = fields.child(
                line().gap(4.).child(small(name)).child(
                    text_input(self.draft.fields[i].clone())
                        .key(format!("step-setting-{i}"))
                        .accessibility_label(name)
                        .placeholder(if i < 2 { "Auto" } else { "" })
                        .width(72.)
                        .on_change(cx.listener(move |app, e: &TextChangeEvent, _| {
                            app.experiment.draft.fields[i] = e.value.clone();
                        })),
                ),
            );
        }
        let changed = self.applied.as_ref() != Some(&self.draft);
        let fields = fields.child(spacer()).child(
            quiet(if changed { "Apply" } else { "Done" })
                .key("apply-step-settings")
                .variant(ButtonVariant::Default)
                .disabled(self.busy() || (!changed && self.problem.is_some()))
                .on_click(cx.listener(move |app, _, cx| {
                    app.experiment.adjusting = false;
                    if changed {
                        app.experiment.dirty = true;
                        app.rescan(cx);
                    }
                })),
        );
        if self.marked {
            column().fill_width().gap(4.).child(settings).child(fields)
        } else {
            fields
        }
    }

    /// Every step of the listed recording, with why one cannot be measured.
    fn steps(&self, cx: Ui<'_, '_>) -> Element {
        let scan = match (self.scan(), &self.problem) {
            (_, Some(problem)) => return small(problem.clone()).color(C::Danger),
            (None, None) => return small("Finding steps…"),
            (Some(Err(reason)), None) => return small(reason.clone()).color(C::Danger),
            (Some(Ok(scan)), None) => scan,
        };
        if scan.steps.is_empty() {
            return small(if self.draft.trial {
                "No marked trial in this recording."
            } else {
                "The command never crosses this level in this direction."
            })
            .color(C::Warning);
        }
        let chosen = [self.chosen(0), self.chosen(1)];
        let cell = || {
            line()
                .width(76.)
                .justify_content(rxui::taffy::prelude::JustifyContent::CENTER)
        };
        let mut header = line()
            .fill_width()
            .height(20.)
            .padding_x(16.)
            .child(spacer());
        for name in SLOTS {
            header = header.child(cell().child(small(name)));
        }
        let list = virtual_list(scan.steps.len(), ROW, &self.steps, cx, |i| {
            let step = &scan.steps[i];
            let mut item = line()
                .key(i)
                .fill_width()
                .height(ROW)
                .padding_x(6.)
                .child(mono(format!("{:.3} s", step.time_us as f64 / 1e6)).width(92.));
            if let Some(marker) = step.marker {
                item = item.child(small(format!("Trial {marker}")).width(72.));
            }
            item = item.child(match &step.excluded {
                Some(reason) => grow(rxui::tooltip(
                    cx,
                    small(reason.clone())
                        .color(C::Warning)
                        .text_overflow(TextOverflow::Ellipsis),
                    reason.clone(),
                )),
                None => spacer(),
            });
            for (slot, name) in SLOTS.into_iter().enumerate() {
                item = item.child(
                    cell().child(
                        rxui::checkbox(chosen[slot] == Some(i), "")
                            .key(format!("{}-{i}", name.to_lowercase()))
                            .accessibility_label(format!("{name} at {} µs", step.time_us))
                            .width(24.)
                            .on_change(cx.listener(move |app, _, _| app.experiment.choose(slot, i)))
                            .into_element()
                            .height(24.),
                    ),
                );
            }
            item
        });
        column()
            .key("experiment-steps")
            .fill_width()
            .child(header)
            .child(
                list.fill_width()
                    .height(ROW * scan.steps.len().min(5) as f32),
            )
    }

    fn overlay(&self, view: &View, cx: Ui<'_, '_>) -> Element {
        let muted = cx.theme().color(C::TextMuted);
        // The baseline leads so that it alone is dashed.
        let inks = [muted, ink(0, cx), ink(2, cx)];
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
        let plot = Plot::new(
            series,
            view.window,
            cx.theme().color(C::Divider),
            cx.theme().color(C::Warning),
            self.hover,
        )
        .dashed(usize::from(view.traces[0].is_some()));
        let axis = plot.left;
        let span = view.window.span as f64;
        let relative = |fraction: f64| fraction * span - view.pre_us as f64;
        let zero = (view.pre_us as f64 / span) as f32;
        let mut legend = line().fill_width();
        for (i, name) in [SLOTS[0], SLOTS[1], "Command"].into_iter().enumerate() {
            if view.traces[i].is_none() {
                continue;
            }
            legend = legend
                .child(
                    row()
                        .size(if i == 0 { 6. } else { 14. }, 2.)
                        .background(inks[i]),
                )
                .child(small(name));
        }
        legend = legend.child(spacer());
        if let Some(fraction) = self.hover {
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
            legend = legend.child(mono(readout).key("overlay-readout"));
        }
        column()
            .fill_width()
            .gap(4.)
            .child(legend)
            .child(
                line()
                    .height(190.)
                    .fill_width()
                    .child(labels(true, axis, TextAlign::Right))
                    .child(
                        grow(
                            row()
                                .child(custom(plot).key("overlay-plot").fill_width().fill_height())
                                .child(
                                    // Zero: the command edge or the first trial sample.
                                    row()
                                        .absolute()
                                        .inset(0.)
                                        .width_percent(zero)
                                        .border_right(1.)
                                        .border_color(C::Border)
                                        .pointer_events(PointerEvents::None),
                                ),
                        )
                        .key("overlay")
                        .fill_height()
                        .clip()
                        .on_pointer_move(cx.listener(|app, e: &PointerInput, _| {
                            app.experiment.hover = Some(fraction(e));
                        }))
                        .on_hover(cx.listener(|app, e: &HoverEvent, _| {
                            if !e.hovered {
                                app.experiment.hover = None;
                            }
                        })),
                    ),
            )
            .child(ticks(|f| ms(relative(f))))
    }

    /// What a run is, or why it is not measured.
    fn summary(&self, slot: usize, cx: Ui<'_, '_>) -> Element {
        let Some(held) = &self.slots[slot] else {
            return small("Choose a step");
        };
        let file = match &held.place {
            Place::File(file) => &self.files[*file],
            Place::Missing { saved, reason } => {
                return line()
                    .child(
                        small(format!("{}: {reason}", saved.recording))
                            .color(C::Warning)
                            .text_overflow(TextOverflow::Ellipsis),
                    )
                    .child(
                        quiet("Locate…")
                            .key(format!("locate-{slot}"))
                            .disabled(self.busy())
                            .on_click(
                                cx.listener(move |app, _, cx| app.add_recording(Some(slot), cx)),
                            ),
                    );
            }
        };
        let run = match &held.run {
            None if self.problem.is_some() => return small("—"),
            None => return small("Finding steps…"),
            Some(Err(reason)) => return small(reason.clone()).color(C::Danger),
            Some(Ok(run)) => run,
        };
        if let Err(reason) = &run.measured {
            return rxui::tooltip(
                cx,
                small(format!("Excluded. {reason}"))
                    .color(C::Warning)
                    .text_overflow(TextOverflow::Ellipsis),
                reason.clone(),
            );
        }
        let mut parts = Vec::new();
        if self.files.len() > 1 {
            parts.push(file.source.name.clone());
        }
        parts.push(format!("{:.3} s", run.step.time_us as f64 / 1e6));
        parts.extend(run.gains.iter().map(gain));
        small(parts.join("  ·  ")).text_overflow(TextOverflow::Ellipsis)
    }

    /// Baseline, candidate and change, one column per metric.
    fn strip(&self, comparison: Option<&Comparison>, cx: Ui<'_, '_>) -> Element {
        let cell = |text: String| grow(mono(text).text_align(TextAlign::Right));
        let mut head = line().fill_width().child(spacer().flex_grow(2.6));
        for (_, name) in STRIP {
            head = head.child(grow(small(name).text_align(TextAlign::Right)));
        }
        let mut strip = column()
            .key("experiment-strip")
            .fill_width()
            .gap(4.)
            .child(head);
        let rows = comparison.map(|c| c.rows).unwrap_or_default();
        // Why a value is absent, with the metrics it applies to.
        let mut reasons: Vec<(String, Vec<&str>)> = Vec::new();
        for (slot, name) in SLOTS.into_iter().enumerate() {
            let mut line = line().fill_width().child(
                grow(
                    line()
                        .child(heading(name).font_size(12.).width(68.).flex_shrink(0.))
                        .child(grow(self.summary(slot, cx))),
                )
                .flex_grow(2.6),
            );
            let unit = self.run(slot).map(unit).unwrap_or_default();
            for (which, title) in STRIP {
                line = line.child(cell(match rows[slot].map(|m| m.value(which)) {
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
                }));
            }
            strip = strip.child(line.key(name));
        }
        if let Some(c) = comparison.filter(|c| c.rows.iter().all(Option::is_some)) {
            let unit = self.run(1).map(unit).unwrap_or_default();
            let mut line = line()
                .key("Change")
                .fill_width()
                .child(grow(heading("Change").font_size(12.)).flex_grow(2.6));
            for (which, _) in STRIP {
                line = line.child(cell(
                    c.change(which)
                        .map_or_else(|| "—".into(), |value| metric(which, value, &unit, true)),
                ));
            }
            strip = strip.child(line);
            for mismatch in &c.mismatches {
                strip = strip
                    .child(small(format!("{mismatch}. No change is shown.")).color(C::Warning));
            }
            if c.truncated {
                strip = strip.child(
                    small(format!(
                        "The trials differ in length. Both are measured over the first {}.",
                        ms(c.window_us as f64)
                    ))
                    .color(C::Warning),
                );
            }
        }
        for (reason, metrics) in reasons {
            strip = strip.child(small(format!(
                "{reason} ({})",
                metrics.join(", ").to_lowercase()
            )));
        }

        strip
    }

    /// What supports each run: its samples, the note, the provided set and
    /// what the recording says about gains, writes and the firmware.
    fn evidence(&self, comparison: Option<&Comparison>, cx: Ui<'_, '_>) -> Element {
        let mut columns = line()
            .key("experiment-evidence")
            .fill_width()
            .align_items(rxui::taffy::prelude::AlignItems::FLEX_START)
            .gap(16.);
        for (slot, name) in SLOTS.into_iter().enumerate() {
            let Some(held) = &self.slots[slot] else {
                continue;
            };
            let measured = comparison.and_then(|c| c.rows[slot]);
            let mut facts = column().gap(4.).child(heading(name).font_size(12.));
            if let Some(run) = self.run(slot) {
                for text in facts_of(run, measured.as_ref(), comparison) {
                    facts = facts.child(small(text).selectable(true));
                }
                for write in &run.writes {
                    facts = facts.child(small(write.clone()).color(C::Warning));
                }
            }
            facts = facts.child(
                text_input(held.note.clone())
                    .key(format!("note-{slot}"))
                    .accessibility_label(format!("{name} note"))
                    .placeholder("Note")
                    .fill_width()
                    .on_change(cx.listener(move |app, e: &TextChangeEvent, _| {
                        if let Some(held) = &mut app.experiment.slots[slot] {
                            held.note = e.value.clone();
                            app.experiment.dirty = true;
                        }
                    })),
            );
            facts = facts.child(provided(held, slot, cx));
            columns = columns.child(grow(facts));
        }
        let mut evidence = column().fill_width().gap(6.).child(columns);
        if let Some(changes) = self.set_changes() {
            evidence = evidence.child(small(if changes.is_empty() {
                "The provided sets hold the same values.".to_owned()
            } else {
                format!("Provided sets differ: {}", changes.join("    "))
            }));
        }
        evidence
    }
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

/// A set the operator provided for a run. It is not what the target used.
fn provided(held: &Slot, slot: usize, cx: Ui<'_, '_>) -> Element {
    let Some(set) = &held.set else {
        return line().child(
            quiet("Provide set…")
                .key(format!("set-{slot}"))
                .on_click(cx.listener(move |app, _, cx| app.attach_set(slot, cx))),
        );
    };
    line()
        .fill_width()
        .child(grow(match &set.document {
            Ok(_) => {
                small(format!("Provided set  {}", set.hint)).text_overflow(TextOverflow::Ellipsis)
            }
            Err(reason) => small(format!("Provided set  {}: {reason}", set.hint))
                .color(C::Warning)
                .text_overflow(TextOverflow::Ellipsis),
        }))
        .child(
            quiet("Remove")
                .key(format!("remove-set-{slot}"))
                .on_click(cx.listener(move |app, _, _| {
                    if let Some(held) = &mut app.experiment.slots[slot] {
                        held.set = None;
                        app.experiment.dirty = true;
                    }
                })),
        )
}
