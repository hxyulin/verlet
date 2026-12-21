//! Keep incomplete age edits out of the compiled graph.
use super::{Ui, line, mono, quiet, small, spacer};
use crate::charts::Sampling;
use indexmap::IndexMap;
use rxui::{
    ButtonVariant, Element, IntoElement, TextChangeEvent, TextOverflow, column, text_input,
};
use verlet_desktop::derived::{Alignment, duration_us};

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

    pub fn view(&self, cx: Ui<'_, '_>) -> Option<Element> {
        if self.timelines.len() < 2 && self.driver.is_none() {
            return None;
        }
        let mut choices = line().scroll_x().height(30.).min_width(0.).flex_grow(1.);
        for name in &self.timelines {
            let key = name.clone();
            let selected = self.driver.as_ref() == Some(name);
            choices = choices.child(
                quiet(name)
                    .key(format!("driver-{name}"))
                    .flex_shrink(0.)
                    .variant(variant(selected))
                    .on_click(cx.listener(move |app, _, cx| {
                        app.change_formula(
                            |e| {
                                e.sampling.driver = Some(key.clone());
                                e.sampling.modes.shift_remove(&key);
                            },
                            cx,
                        )
                    })),
            );
        }
        let mut header = line().fill_width().child(small("Sample at")).child(choices);
        if self.driver.is_some() {
            header = header.child(quiet("Reset alignment").key("reset-alignment").on_click(
                cx.listener(|app, _, cx| app.change_formula(|e| e.sampling = Self::default(), cx)),
            ));
        }
        let mut body = column()
            .key("alignment-controls")
            .fill_width()
            .gap(4.)
            .child(header);
        let Some(driver) = &self.driver else {
            return Some(body);
        };
        if self.stale() {
            return Some(body);
        }
        let mut policies = column().fill_width().max_height(88.).scroll_y().gap(3.);
        for name in self.timelines.iter().filter(|key| *key != driver) {
            let previous = match self.modes.get(name) {
                Some(Mode::Previous(age)) => Some(age),
                _ => None,
            };
            let mut row = line()
                .fill_width()
                .height(32.)
                .flex_shrink(0.)
                .child(mono(name).width(145.).text_overflow(TextOverflow::Ellipsis));
            for (label, hold) in [("Exact", false), ("Previous", true)] {
                let key = name.clone();
                let selected = previous.is_some() == hold;
                row = row.child(
                    quiet(label)
                        .key(format!("{}-{name}", label.to_lowercase()))
                        .variant(variant(selected))
                        .on_click(cx.listener(move |app, _, cx| {
                            if selected {
                                return;
                            }
                            app.change_formula(
                                |e| {
                                    if hold {
                                        e.sampling
                                            .modes
                                            .insert(key.clone(), Mode::Previous(String::new()));
                                    } else {
                                        e.sampling.modes.shift_remove(&key);
                                    }
                                },
                                cx,
                            )
                        })),
                );
            }
            if let Some(age) = previous {
                let key = name.clone();
                row = row.child(spacer()).child(small("Max age")).child(
                    text_input(age.clone())
                        .width(114.)
                        .key(format!("age-{name}"))
                        .placeholder("15ms")
                        .on_change(cx.listener(move |app, event: &TextChangeEvent, cx| {
                            app.change_formula(
                                |e| {
                                    e.sampling
                                        .modes
                                        .insert(key.clone(), Mode::Previous(event.value.clone()));
                                },
                                cx,
                            )
                        })),
                );
            }
            policies = policies.child(row);
        }
        body = body.child(policies);
        Some(body)
    }
}

fn variant(selected: bool) -> ButtonVariant {
    if selected {
        ButtonVariant::Primary
    } else {
        ButtonVariant::Quiet
    }
}

// Match positions include pending driver samples, whereas observations only
// include the decided prefix. Exclude replay brackets and off-screen history.
pub(super) fn summary(
    result: &super::History,
    driver: &[verlet_core::WatchEvent],
    window: super::Window,
) -> Vec<String> {
    use crate::{history::History, reader::time};
    use verlet_desktop::derived::Match;
    let History::Derived(data) = result else {
        return vec![];
    };
    let first = driver.partition_point(|e| time(e) < window.start);
    let end = driver.partition_point(|e| time(e) <= window.at(1.));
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
    use crate::{
        charts::{Definition, Frame, Input, Inputs, Plan, SignalId},
        model::Snapshot,
        plot::Window,
    };
    use std::sync::Arc;
    use verlet_core::{ClockSource, Descriptor, Sample, ScalarType, Unit, Value, WatchEvent};
    use verlet_desktop::derived::{Domain, Run};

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
