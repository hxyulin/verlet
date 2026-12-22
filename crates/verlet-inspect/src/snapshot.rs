//! The read-only desktop snapshot exchanged by **Workspace → Copy snapshot**.
//!
//! A capture contains the displayed readout and window counts, not a sample stream.
//! Times belong to a source clock unless explicitly marked as Unix or replay time.
//! Wide counters, timestamps and floats use decimal strings in JSON so ordinary
//! JSON readers preserve all digits, signed zero and non-finite readings.
//!
//! ```
//! use verlet_inspect::snapshot::{Snapshot, Source};
//!
//! fn frozen(text: &str) -> serde_json::Result<bool> {
//!     let snapshot: Snapshot = serde_json::from_str(text)?;
//!     Ok(matches!(snapshot.source, Source::Live { frozen: true, .. }))
//! }
//! ```
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Opaque identity of an open tab. Reopening the same file creates a new ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ViewId(uuid::Uuid);

impl Default for ViewId {
    fn default() -> Self {
        Self(uuid::Uuid::new_v4())
    }
}

/// Unknown schema versions fail to deserialize.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Schema {
    #[serde(rename = "verlet.desktop.v1")]
    V1,
}

/// One consistent view of the desktop model, without connection credentials or file paths.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub schema: Schema,
    pub view_id: ViewId,
    /// Background tabs can retain the last published watch values.
    pub selected: bool,
    #[serde(with = "decimal")]
    pub captured_unix_us: u64,
    pub workspace: Option<String>,
    pub source: Source,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firmware: Option<Firmware>,
    pub page: Page,
    pub charts: Vec<Chart>,
    pub formulas: Vec<Formula>,
    pub selection: Option<Selection>,
    pub chart_error: Option<String>,
    /// Awaiting a decision on this desktop. No remote confirmation operation exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<crate::Proposal>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FirmwareHealth {
    Matched,
    Unavailable,
    Restarted,
    WrongFirmware,
    Disconnected,
}

/// Last confirmed publication. A terminal status refers to the previous boot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Firmware {
    pub health: FirmwareHealth,
    pub expected_build_id: String,
    pub confirmed_build_id: Option<String>,
    pub boot_id: Option<String>,
    pub last_confirmed_ms_ago: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Page {
    Charts,
    States,
    Model,
    Offline,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Source {
    Live {
        connected: bool,
        /// A desktop recording job is running or finishing for this session.
        #[serde(default)]
        recording: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        trigger: Option<TriggerStatus>,
        frozen: bool,
        watches: Vec<Watch>,
    },
    Replay {
        /// File-relative receipt time. Each chart has its own source playhead.
        #[serde(with = "decimal")]
        position_us: u64,
        #[serde(default, with = "decimal")]
        duration_us: u64,
        playing: bool,
        #[serde(deserialize_with = "crate::json_number")]
        speed: f64,
    },
    Offline {
        chip: String,
        indexed: bool,
        ready: usize,
        total: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerStatus {
    Armed,
    Collecting,
    Captured,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Watch {
    pub key: String,
    pub path: String,
    #[serde(rename = "type")]
    pub ty: String,
    pub unit: Option<String>,
    pub clock: Clock,
    pub binding: String,
    pub rate_hz: u32,
    pub running: bool,
    pub failure: Option<String>,
    #[serde(with = "decimal")]
    pub missing: u64,
    /// Most recent observation in the Watches table, even while frozen.
    pub latest: Option<Observation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Clock {
    Host,
    Target,
}

impl From<verlet_core::ClockSource> for Clock {
    fn from(value: verlet_core::ClockSource) -> Self {
        match value {
            verlet_core::ClockSource::Host => Self::Host,
            verlet_core::ClockSource::Target => Self::Target,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Chart {
    pub id: usize,
    pub title: String,
    #[serde(default)]
    pub height: u8,
    pub visible: bool,
    pub clock: Clock,
    #[serde(with = "decimal")]
    pub start_us: u64,
    #[serde(with = "decimal")]
    pub end_us: u64,
    pub playhead_us: Option<Time>,
    pub cursor_us: Option<Time>,
    pub traces: Vec<Trace>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Time(#[serde(with = "decimal")] pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Axis {
    Left,
    Right,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Trace {
    /// Theme palette name or canonical custom color.
    #[serde(default)]
    pub color: String,
    pub key: String,
    pub label: String,
    pub path: Option<String>,
    pub unit: Option<String>,
    pub axis: Axis,
    /// Effective visibility in the chart, including solo mode.
    pub visible: bool,
    pub unavailable: Option<String>,
    /// Absent when hidden, unbound or awaiting a calculation.
    pub window: Option<Window>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Window {
    /// Earlier or later raw observations in this window exceeded the history budget.
    pub truncated: bool,
    pub samples: usize,
    pub gaps: usize,
    #[serde(with = "decimal")]
    pub missing: u64,
    pub invalid: usize,
    pub warming_up: usize,
    pub pending: bool,
    /// The chart readout at the cursor, playhead or live edge.
    pub displayed: Option<Observation>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Selection {
    pub chart: usize,
    pub signal: String,
    pub clock: Clock,
    pub cursors_us: [Time; 2],
    pub active: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Formula {
    pub key: String,
    pub expression: String,
    pub driver: Option<String>,
    pub alignment: BTreeMap<String, Alignment>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum Alignment {
    Exact,
    Previous {
        #[serde(with = "decimal")]
        max_age_us: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Observation {
    /// A calculated input was interrupted immediately before this event.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub break_before: bool,
    #[serde(with = "decimal")]
    pub time_us: u64,
    #[serde(flatten)]
    pub event: Event,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    Sample {
        #[serde(with = "decimal")]
        sequence: u64,
        value: Scalar,
    },
    Gap {
        #[serde(with = "decimal")]
        count: u64,
        code: String,
        reason: String,
    },
    Invalid {
        reason: String,
    },
    WarmingUp,
}

/// The original scalar width for raw signals. Calculations produce i128 or f64.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "lowercase")]
pub enum Scalar {
    Bool(bool),
    U8(u8),
    U16(u16),
    U32(u32),
    U64(#[serde(with = "decimal")] u64),
    I8(i8),
    I16(i16),
    I32(i32),
    I128(#[serde(with = "decimal")] i128),
    F32(#[serde(with = "decimal")] f32),
    F64(#[serde(with = "decimal")] f64),
}

impl std::fmt::Display for Scalar {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Bool(v) => v.fmt(f),
            Self::U8(v) => v.fmt(f),
            Self::U16(v) => v.fmt(f),
            Self::U32(v) => v.fmt(f),
            Self::U64(v) => v.fmt(f),
            Self::I8(v) => v.fmt(f),
            Self::I16(v) => v.fmt(f),
            Self::I32(v) => v.fmt(f),
            Self::I128(v) => v.fmt(f),
            Self::F32(v) => v.fmt(f),
            Self::F64(v) => v.fmt(f),
        }
    }
}

pub(crate) mod decimal {
    use serde::{Deserialize, Deserializer, Serializer};
    use std::{fmt::Display, str::FromStr};

    pub(crate) fn serialize<S: Serializer>(n: &impl Display, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(n)
    }

    pub(crate) fn deserialize<'de, T: FromStr, D: Deserializer<'de>>(d: D) -> Result<T, D::Error>
    where
        T::Err: Display,
    {
        String::deserialize(d)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}
