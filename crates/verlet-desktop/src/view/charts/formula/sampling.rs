use super::*;
use crate::charts::Sampling;
use crate::derived::{Alignment, duration_us};
use indexmap::IndexMap;

enum Mode {
    Exact,
    Previous(String),
}

#[derive(Default)]
pub(super) struct Controls {
    pub timelines: Vec<String>,
    driver: Option<String>,
    modes: IndexMap<String, Mode>,
}

impl Controls {
    pub fn new(sampling: Option<&Sampling>) -> Self {
        let Some(s) = sampling else {
            return Self::default();
        };
        let modes = s
            .align
            .iter()
            .map(|(key, policy)| {
                let mode = match policy {
                    Alignment::Exact => Mode::Exact,
                    Alignment::Previous { max_age_us } => {
                        Mode::Previous(if max_age_us.is_multiple_of(1000) {
                            format!("{}ms", max_age_us / 1000)
                        } else {
                            format!("{max_age_us}us")
                        })
                    }
                };
                (key.clone(), mode)
            })
            .collect();
        Self {
            driver: Some(s.driver.clone()),
            modes,
            ..Self::default()
        }
    }
    pub fn sampling(&self) -> Result<Option<Sampling>, String> {
        let Some(driver) = &self.driver else {
            if self.timelines.len() > 1 {
                return Err("Choose which signal supplies the sample times".into());
            }
            return Ok(None);
        };
        if self.stale() {
            return Err("The expression changed. Reset alignment to choose new inputs.".into());
        }
        let mut align = Vec::new();
        for (key, mode) in &self.modes {
            let policy = match mode {
                Mode::Exact => Alignment::Exact,
                Mode::Previous(age) => {
                    let age = age.trim();
                    if age.is_empty() {
                        return Err(format!("Enter a maximum age for {key}"));
                    }
                    let value = if age.ends_with('s') {
                        age.to_owned()
                    } else {
                        format!("{age}ms")
                    };
                    let max_age_us =
                        duration_us(&value).map_err(|e| format!("{key} maximum age · {e}"))?;
                    Alignment::Previous { max_age_us }
                }
            };
            align.push((key.clone(), policy));
        }
        Ok(Some(Sampling {
            driver: driver.clone(),
            align,
        }))
    }
    fn stale(&self) -> bool {
        self.driver
            .as_ref()
            .is_some_and(|d| self.timelines.len() < 2 || !self.timelines.contains(d))
            || self.modes.keys().any(|k| !self.timelines.contains(k))
    }
}
pub(super) fn summary(
    result: &super::History,
    driver: &[verlet_core::WatchEvent],
    window: super::Window,
) -> Vec<String> {
    use crate::derived::Match;
    use crate::history::History;
    let History::Derived(data) = result else {
        return vec![];
    };
    let first = driver.partition_point(|e| e.time_us() < window.start);
    let end = driver.partition_point(|e| e.time_us() <= window.at(1.));
    data.series.matches.iter().map(|m| {
        let (mut exact, mut held, mut missed, mut pending, mut oldest) = (0,0,0,0,0);
        for decision in &m.positions[first..end] {
            match decision {
                Match::Sample {age_us: 0, ..} => exact += 1,
                Match::Sample {age_us, ..} => {
                    held += 1;
                    oldest = oldest.max(*age_us);
                }
                Match::Missing(_) => missed += 1,
                Match::Pending => pending += 1,
            }
        }
        let age = if held > 0 { format!(" (oldest {oldest} µs)") } else { String::new() };
        format!("{}  ·  {exact} exact  ·  {held} held{age}  ·  {missed} missed  ·  {pending} pending", m.input)
    }).collect()
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::derived::{Domain, Run};
    use crate::{
        charts::{Definition, Frame, Input, Inputs, Plan, SignalId},
        model::Snapshot,
        plot::Window,
    };
    use std::sync::Arc;
    use verlet_core::{ClockSource, Descriptor, Sample, ScalarType, Unit, Value, WatchEvent};

    #[test]
    fn preview_counts_only_visible_positions_and_keeps_pending_samples() {
        let domain = Domain {
            run: Run::Recording(1),
            clock: ClockSource::Target,
        };
        let inputs: Inputs = ["command", "measured"]
            .into_iter()
            .enumerate()
            .map(|(i, key)| {
                (
                    key.into(),
                    Input {
                        id: SignalId::Raw(i),
                        run: domain.run,
                        clock: domain.clock,
                        descriptor: Descriptor::scalar(ScalarType::U64).with_unit(Unit::Count),
                    },
                )
            })
            .collect();
        let mut controls = Controls {
            timelines: inputs.keys().cloned().collect(),
            ..Controls::default()
        };
        assert!(controls.sampling().is_err());
        controls.driver = Some("measured".into());
        assert!(controls.sampling().unwrap().unwrap().align.is_empty());
        for age in ["", "0", "10.1s", "15.0001ms", "1ms+1"] {
            controls
                .modes
                .insert("command".into(), Mode::Previous(age.into()));
            assert!(controls.sampling().is_err(), "{age}");
        }
        controls
            .modes
            .insert("command".into(), Mode::Previous("15".into()));
        let plan = Plan::compile(
            &inputs,
            vec![Definition {
                key: "error".into(),
                id: SignalId::Derived(0),
                expression: "command - measured".into(),
                sampling: controls.sampling().unwrap(),
            }],
        )
        .unwrap();
        let frame = |i| {
            let times: &[u64] = if i == 0 {
                &[0, 10, 30]
            } else {
                &[0, 10, 17, 26, 30, 40]
            };
            let events: Arc<[_]> = times
                .iter()
                .enumerate()
                .map(|(j, t)| {
                    WatchEvent::Sample(Sample {
                        sequence: j as u64,
                        time_us: t * 1000,
                        value: Value::U64(*t),
                    })
                })
                .collect();
            Frame::Live(domain, Snapshot::new(events))
        };
        let batch = plan.preview_batch("error", frame).unwrap();
        let (driver, range, history) = batch.preview(&plan.program, "measured").unwrap();
        let window = Window {
            start: 10_000,
            span: 20_000,
        };
        assert_eq!(
            summary(&history, &driver.events[range], window),
            ["command  ·  1 exact  ·  1 held (oldest 7000 µs)  ·  1 missed  ·  1 pending"]
        );
        assert_eq!(
            history.matched_inputs(17_000),
            ["command  10 @ 10000 µs  ·  age 7000 µs"]
        );
    }
}

impl Controls {
    pub fn view(&self, ui: &mut Ui<'_, Desk>, choices: &[(String, String)]) {
        if self.timelines.len() < 2 && self.driver.is_none() {
            return;
        }
        ui.column()
            .fill_width()
            .key("alignment-controls")
            .show(|ui| {
                line(ui).fill_width().gap(5.).show(|ui| {
                    small(ui, "Input").width(115.);
                    small(ui, "Source").fill_width();
                    small(ui, "Alignment").width(140.);
                    small(ui, "Max age").width(84.);
                    if self.driver.is_some() {
                        ui.icon_button(Icon::ROTATE_CCW, "Reset alignment")
                            .key("reset-alignment")
                            .tooltip("Reset alignment")
                            .on_click(|app, cx| {
                                app.change_formula(|e| e.sampling = Self::default(), cx)
                            });
                    } else {
                        ui.row().width(28.);
                    }
                });
                ui.scroll().fill_width().max_height(110.).show(|ui| {
                    ui.column().fill_width().show(|ui| {
                        for name in &self.timelines {
                            let driver = self.driver.as_ref() == Some(name);
                            let source = choices
                                .iter()
                                .find(|(k, _)| k == name)
                                .map_or("—", |(_, p)| p.as_str());
                            let previous = match self.modes.get(name) {
                                Some(Mode::Previous(age)) => Some(age),
                                _ => None,
                            };
                            line(ui).fill_width().gap(5.).height(36.).show(|ui| {
                                mono(ui, name.clone()).width(115.);
                                small(ui, source.to_owned()).fill_width();
                                let choose = driver || self.stale() || self.driver.is_none();
                                if !choose {
                                    line(ui).gap(2.).width(140.).show(|ui| {
                                        for (label, hold) in [("Exact", false), ("Previous", true)]
                                        {
                                            let key = name.clone();
                                            let selected = previous.is_some() == hold;
                                            toggle(ui, label, selected)
                                                .key(format!("{}-{name}", label.to_lowercase()))
                                                .accessibility_label(format!("{label} for {name}"))
                                                .on_click(move |app, cx| {
                                                    if !selected {
                                                        app.change_formula(
                                                            |e| {
                                                                if hold {
                                                                    e.sampling.modes.insert(
                                                                        key.clone(),
                                                                        Mode::Previous(
                                                                            String::new(),
                                                                        ),
                                                                    );
                                                                } else {
                                                                    e.sampling
                                                                        .modes
                                                                        .shift_remove(&key);
                                                                }
                                                            },
                                                            cx,
                                                        );
                                                    }
                                                });
                                        }
                                    });
                                    if let Some(age) = previous {
                                        let key = name.clone();
                                        let value = ui.keep(format!("age-{name}"), || {
                                            Value::new(age.clone())
                                        });
                                        ui.text_input(&value)
                                            .key(format!("age-{name}"))
                                            .accessibility_label(format!("Maximum age for {name}"))
                                            .width(84.)
                                            .placeholder("15ms")
                                            .on_propose(move |app, text, cx| {
                                                value.set(text.clone());
                                                app.change_formula(
                                                    |e| {
                                                        e.sampling.modes.insert(
                                                            key.clone(),
                                                            Mode::Previous(text),
                                                        );
                                                    },
                                                    cx,
                                                );
                                            });
                                    } else {
                                        small(ui, "—").width(84.);
                                    }
                                }
                                let key = name.clone();
                                let button = if choose {
                                    toggle(
                                        ui,
                                        if driver { "Driver" } else { "Use as driver" },
                                        driver,
                                    )
                                    .width(140.)
                                } else {
                                    ui.icon_button(*style::CLOCK, format!("Sample at {name}"))
                                        .tooltip(format!("Use {name} as driver"))
                                };
                                button
                                    .key(format!("driver-{name}"))
                                    .accessibility_label(format!("Sample at {name}"))
                                    .on_click(move |app, cx| {
                                        app.change_formula(
                                            |e| {
                                                e.sampling.driver = Some(key.clone());
                                                e.sampling.modes.shift_remove(&key);
                                            },
                                            cx,
                                        )
                                    });
                            });
                        }
                    });
                });
            });
    }
}
