//! A pinned step trial and its comparison with newer ones. Tab-local view
//! state over the watch rows' snapshots. It sends nothing to the target and
//! is never saved or shared.
use crate::{
    model::{Index, Snapshot, Workspace},
    reader::Pump,
};
use std::{cell::RefCell, sync::Arc};
use verlet_core::{Sample, Value, WatchEvent};
use verlet_desktop::trials::{Columns, State, Trial, extract};

/// Discovery paths of the tuning demo's trial evidence.
const RESPONSE: &str = "motor.state.speed";
const COMMAND: &str = "motor.state.command";
const MARKER: &str = "motor.state.trial";
const GAINS: [(&str, &str); 2] = [
    ("kp", "motor.state.trial_kp"),
    ("ki", "motor.state.trial_ki"),
];
const CHANGED: &str = "motor.state.gains_changed";

/// Watched nodes, in the order [`trials`] takes their snapshots.
struct Fields {
    response: Index,
    rest: Vec<Index>,
}

#[derive(Default)]
pub struct Compare {
    fields: Option<Fields>,
    pinned: Option<Arc<Trial>>,
    cache: RefCell<Option<(Vec<Snapshot>, Arc<Found>)>>,
}

/// Trials in the visible histories of one tab.
#[derive(Default)]
pub struct Found {
    /// The newest complete trial.
    pub latest: Option<Arc<Trial>>,
    /// A newer trial that cannot be compared, with its marker.
    pub skipped: Option<(u64, State)>,
    /// The reference, repeated from every observed trial start.
    pub overlay: Vec<Snapshot>,
}

/// Inputs are the response, command, marker, each gain and the changed flag.
fn trials(inputs: &[Snapshot]) -> Vec<Arc<Trial>> {
    let [response, command, marker, gains @ .., changed] = inputs else {
        return Vec::new();
    };
    let gains: Vec<&[WatchEvent]> = gains.iter().map(|s| &*s.events).collect();
    extract(&Columns {
        response: &response.events,
        command: &command.events,
        marker: &marker.events,
        gains: &gains,
        changed: &changed.events,
    })
    .into_iter()
    .map(Arc::new)
    .collect()
}

impl Found {
    fn build(inputs: &[Snapshot], pinned: Option<&Trial>) -> Self {
        let all = trials(inputs);
        let newest = all.iter().rposition(|t| t.state == State::Complete);
        let skipped = all[newest.map_or(0, |i| i + 1)..]
            .iter()
            .rev()
            .find(|t| !matches!(t.state, State::Running | State::Partial))
            .map(|t| (t.marker, t.state));
        let now = inputs.first().and_then(|s| s.latest()).unwrap_or_default();
        Self {
            overlay: pinned.map(|p| overlay(p, &all, now)).unwrap_or_default(),
            latest: newest.map(|i| all[i].clone()),
            skipped,
        }
    }
}

/// Copies of the reference on the visible time axis. Each starts at a trial's
/// first sample and stops where the next trial begins or at the latest
/// response. Contiguous copies form one history. A trial with an unobserved
/// start gets none.
fn overlay(reference: &Trial, trials: &[Arc<Trial>], now: u64) -> Vec<Snapshot> {
    let mut histories = Vec::new();
    let mut events: Vec<WatchEvent> = Vec::new();
    for (index, trial) in trials.iter().enumerate() {
        if trial.uncertainty_us.is_none() {
            if !events.is_empty() {
                histories.push(Snapshot::new(std::mem::take(&mut events).into()));
            }
            continue;
        }
        let end = trials.get(index + 1).map(|next| next.start_us);
        for point in &reference.points {
            let time_us = trial.start_us.saturating_add(point.offset_us);
            if time_us > now || end.is_some_and(|end| time_us >= end) {
                break;
            }
            events.push(WatchEvent::Sample(Sample {
                sequence: events.len() as u64,
                time_us,
                value: Value::F32(point.value as f32),
            }));
        }
    }
    if !events.is_empty() {
        histories.push(Snapshot::new(events.into()));
    }
    histories
}

impl Compare {
    /// Watches the trial evidence beside the plotted response, without
    /// plotting it. Targets without a trial marker are left alone.
    pub fn watch(work: &mut Workspace, pump: &Pump) -> Result<(), String> {
        // Check every path before allocating a slot for any of them.
        let paths = [RESPONSE, COMMAND, MARKER, CHANGED]
            .into_iter()
            .chain(GAINS.iter().map(|(_, path)| *path));
        let Some(nodes) = paths
            .map(|path| work.signals_at(path).into_iter().next())
            .collect::<Option<Vec<_>>>()
        else {
            return Ok(());
        };
        let Some(nodes) = nodes
            .iter()
            .map(|at| work.ensure_signal(at))
            .collect::<Option<Vec<_>>>()
        else {
            return Ok(());
        };
        let [response, command, marker, changed] = nodes[..4] else {
            return Ok(());
        };
        let gains = nodes[4..].to_vec();
        // The same binding and rate keep every field on one subscription.
        let Some(options) = work.row(response).map(|r| r.options.clone()) else {
            return Ok(());
        };
        let mut rest = vec![command, marker];
        rest.extend(gains);
        rest.push(changed);
        for &index in &rest {
            work.watch(index, options.clone(), false, pump)?;
        }
        work.compare.fields = Some(Fields { response, rest });
        Ok(())
    }

    /// The plotted response that trials are cut from.
    pub fn response(&self) -> Option<Index> {
        self.fields.as_ref().map(|f| f.response)
    }

    pub fn gain_names(&self) -> impl Iterator<Item = &'static str> {
        GAINS.iter().map(|(name, _)| *name)
    }

    pub fn pinned(&self) -> Option<&Arc<Trial>> {
        self.pinned.as_ref()
    }

    /// Trials in the histories the charts show, including a frozen view.
    /// Absent while any evidence row is not watched.
    pub fn found(&self, work: &Workspace) -> Option<Arc<Found>> {
        let fields = self.fields.as_ref()?;
        let response = work.row(fields.response)?;
        let inputs = std::iter::once(&fields.response)
            .chain(&fields.rest)
            .map(|&index| {
                let row = work.row(index)?;
                (row.binding == response.binding
                    && row.clock == response.clock
                    && row.options.rate_hz == response.options.rate_hz)
                    .then(|| row.visible().clone())
            })
            .collect::<Option<Vec<_>>>()?;
        let mut cache = self.cache.borrow_mut();
        if let Some((cached, found)) = &*cache
            && *cached == inputs
        {
            return Some(found.clone());
        }
        let found = Arc::new(Found::build(&inputs, self.pinned.as_deref()));
        *cache = Some((inputs, found.clone()));
        Some(found)
    }

    /// Keeps a private copy of the newest complete trial. False if there is none.
    pub fn pin(work: &mut Workspace) -> bool {
        let Some(latest) = work.compare.found(work).and_then(|f| f.latest.clone()) else {
            return false;
        };
        work.compare.pinned = Some(latest);
        *work.compare.cache.get_mut() = None;
        true
    }

    pub fn unpin(&mut self) {
        self.pinned = None;
        *self.cache.get_mut() = None;
    }
}

#[cfg(test)]
mod tests;
