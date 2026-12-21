//! Desktop commands and capture analysis shared by the native app, CLI and MCP.
use crate::{
    CaptureId, ShareId,
    snapshot::{Clock, Observation, Time},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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
    pub hz: f64,
    pub period_us: f64,
    pub crossings: usize,
    pub partial: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Spectrum {
    pub sample_rate_hz: f64,
    pub resolution_hz: f64,
    pub fundamental_hz: Option<f64>,
    pub peaks: Vec<Peak>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Peak {
    pub hz: f64,
    pub prominence_db: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signals {
    pub share_id: ShareId,
    pub signals: Vec<Signal>,
    pub next_offset: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signal {
    pub path: String,
    pub key: Option<String>,
    pub ty: String,
    pub unit: Option<String>,
    pub bindings: Vec<String>,
}

/// Actions target an existing tab. Only Select can change the active tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Select {},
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
    Watch {
        path: String,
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
    pub share_id: ShareId,
    pub command: Command,
    /// Chart that received the new trace or focus.
    pub chart_id: Option<usize>,
    /// Workspace key assigned to the new watch or plotted signal.
    pub key: Option<String>,
    /// Actual snapped times, in A/B order.
    pub cursors_us: Option<[Time; 2]>,
}
