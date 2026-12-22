//! Desktop commands and capture analysis shared by the native app, CLI and MCP.
use crate::{
    CaptureId, ShareId,
    snapshot::{Clock, Observation, Time},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use verlet_core::Selector;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisQuery {
    pub share_id: ShareId,
    pub capture_id: CaptureId,
    pub chart_id: usize,
    pub key: String,
    pub start_us: Option<Time>,
    pub end_us: Option<Time>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub share_id: ShareId,
    pub capture_id: CaptureId,
    pub chart_id: usize,
    pub key: String,
    pub clock: Clock,
    pub start_us: Time,
    pub end_us: Time,
    pub truncated: bool,
    pub pending: bool,
    pub stats: Statistics,
    pub frequency: Option<Frequency>,
    pub frequency_unavailable: Option<String>,
    pub spectrum: Option<Spectrum>,
    pub spectrum_unavailable: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Statistics {
    pub valid: usize,
    #[serde(with = "crate::snapshot::decimal")]
    pub missing: u64,
    pub invalid: usize,
    pub warming_up: usize,
    pub partial: bool,
    pub min: Option<Observation>,
    pub max: Option<Observation>,
    pub mean: Option<String>,
    pub rms: Option<String>,
    pub std_dev: Option<String>,
    pub peak_to_peak: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Frequency {
    #[serde(deserialize_with = "crate::json_number")]
    pub hz: f64,
    #[serde(deserialize_with = "crate::json_number")]
    pub period_us: f64,
    pub crossings: usize,
    pub partial: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Spectrum {
    #[serde(deserialize_with = "crate::json_number")]
    pub sample_rate_hz: f64,
    #[serde(deserialize_with = "crate::json_number")]
    pub resolution_hz: f64,
    #[serde(default, deserialize_with = "crate::json_number")]
    pub fundamental_hz: Option<f64>,
    pub peaks: Vec<Peak>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Peak {
    #[serde(deserialize_with = "crate::json_number")]
    pub hz: f64,
    #[serde(deserialize_with = "crate::json_number")]
    pub prominence_db: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signals {
    pub share_id: ShareId,
    pub signals: Vec<Signal>,
    pub next_offset: Option<usize>,
}

/// One typed step below a capability, as `{"field":"speed"}` or `{"index":0}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Step {
    Field(String),
    Index(usize),
}

impl From<&Selector> for Step {
    fn from(s: &Selector) -> Self {
        match s {
            Selector::Field(f) => Self::Field(f.clone()),
            Selector::Index(i) => Self::Index(*i),
        }
    }
}

impl From<&Step> for Selector {
    fn from(s: &Step) -> Self {
        match s {
            Step::Field(f) => Self::Field(f.clone()),
            Step::Index(i) => Self::Index(*i),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signal {
    /// The display path. Several signals can share one.
    pub path: String,
    /// The declaration behind a live signal, which [`Command::Watch`] takes
    /// with `select`. Absent for a recorded track.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability: Option<String>,
    /// Steps below the capability. Empty for the whole value.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub select: Vec<Step>,
    pub key: Option<String>,
    pub ty: String,
    pub unit: Option<String>,
    pub bindings: Vec<String>,
}

/// One native undo step. Keys are workspace keys on the indicated chart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "clap", derive(clap::Subcommand))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ChartEdit {
    /// Rename the chart, or a trace with --key. An empty label resets it.
    Rename {
        label: String,
        #[cfg_attr(feature = "clap", arg(long))]
        key: Option<String>,
    },
    /// Set a trace's palette name, hex, rgb() or hsl() color.
    Color { key: String, color: String },
    /// Show the trace and clear solo mode.
    Show { key: String },
    /// Hide the trace and clear solo mode.
    Hide { key: String },
    /// Show only this trace. Omit the key to restore visibility.
    Solo { key: Option<String> },
    /// Move a trace to another chart or to a new one.
    Move { key: String, target: Option<usize> },
    /// Copy a trace to another chart or to a new one.
    Copy { key: String, target: Option<usize> },
    /// Remove this trace from the chart. Its watch continues.
    Remove { key: String },
    /// Duplicate the chart.
    Duplicate {},
    /// Move the chart one place up.
    Up {},
    /// Move the chart one place down.
    Down {},
    /// Set the chart height from 1 to 4.
    Resize { height: u8 },
    /// Close the chart. Its watches continue.
    Close {},
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
#[serde(rename_all = "snake_case")]
pub enum Destination {
    Browser,
    Watches,
    Charts,
    States,
    Model,
}

/// Only the desktop user can accept a proposal. File names are stems, never paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "clap", derive(clap::Subcommand))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Proposal {
    /// Suggest an MCAP file name for the current live watches.
    Record { name: String },
    /// Suggest a name for Save workspace as.
    SaveWorkspace { name: String },
    /// Restart or retune a watch. Keeps the current binding unless supplied.
    UpdateWatch {
        key: String,
        rate_hz: u32,
        #[cfg_attr(feature = "clap", arg(long))]
        binding: Option<String>,
    },
    /// Prepare a rising or falling edge trigger. Omit level and hysteresis for bool.
    Trigger {
        key: String,
        #[cfg_attr(feature = "clap", arg(long, allow_hyphen_values = true))]
        level: Option<String>,
        #[cfg_attr(feature = "clap", arg(long))]
        hysteresis: Option<String>,
        #[serde(default)]
        #[cfg_attr(feature = "clap", arg(long))]
        falling: bool,
        #[cfg_attr(feature = "clap", arg(long))]
        before_ms: u32,
        #[cfg_attr(feature = "clap", arg(long))]
        after_ms: u32,
    },
    /// Stop a live watch, retaining its history.
    StopWatch { key: String },
    /// Remove a watch and its dependent formulas.
    RemoveWatch { key: String },
}

/// Actions target an existing tab. Only Select can change the active tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Select {},
    Show {
        destination: Destination,
    },
    Seek {
        position_us: Time,
    },
    Edit {
        chart_id: usize,
        edit: ChartEdit,
    },
    Undo {},
    Prepare {
        proposal: Proposal,
    },
    Focus {
        chart_id: Option<usize>,
    },
    Freeze {},
    Resume {},
    Cursors {
        chart_id: usize,
        key: String,
        a_us: Time,
        b_us: Time,
    },
    /// Names a signal by a `path` that no other signal displays, or by
    /// `capability` and `select`, which are always unique.
    Watch {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        capability: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        select: Vec<Step>,
        rate_hz: u32,
        binding: Option<String>,
    },
    Plot {
        key: String,
        chart_id: Option<usize>,
    },
    Formula {
        key: String,
        expression: String,
        chart_id: Option<usize>,
        driver: Option<String>,
        #[serde(default)]
        previous: BTreeMap<String, Time>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Applied {
    /// True when only a proposal was staged. No underlying action has run.
    #[serde(default)]
    pub awaiting_confirmation: bool,
    pub share_id: ShareId,
    pub command: Command,
    /// Chart that received the new trace or focus.
    pub chart_id: Option<usize>,
    /// Workspace key assigned to the new watch or plotted signal.
    pub key: Option<String>,
    /// Actual snapped times, in A/B order.
    pub cursors_us: Option<[Time; 2]>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_watch_by_path_keeps_its_wire_form_and_a_reference_adds_typed_steps() {
        let by_path = json!({"action":"watch","path":"motor.speed","rate_hz":50,"binding":null});
        let command: Command = serde_json::from_value(by_path.clone()).unwrap();
        assert_eq!(serde_json::to_value(&command).unwrap(), by_path);
        let typed = json!({"action":"watch","capability":"bank.motors",
            "select":[{"index":3},{"field":"speed"}],"rate_hz":50,"binding":null});
        let command = Command::Watch {
            path: None,
            capability: Some("bank.motors".into()),
            select: vec![Step::Index(3), Step::Field("speed".into())],
            rate_hz: 50,
            binding: None,
        };
        assert_eq!(serde_json::to_value(&command).unwrap(), typed);
        assert_eq!(serde_json::from_value::<Command>(typed).unwrap(), command);
    }

    #[test]
    fn a_signal_from_an_older_desktop_has_no_reference() {
        let old = json!({"path":"motor.speed","key":null,"ty":"f32","unit":null,"bindings":[]});
        let signal: Signal = serde_json::from_value(old.clone()).unwrap();
        assert!(signal.capability.is_none() && signal.select.is_empty());
        assert_eq!(serde_json::to_value(&signal).unwrap(), old);
    }
}
