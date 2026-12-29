//! Local inspection, analysis and control of a shared desktop.
//!
//! The `ipc` feature adds the local endpoint and its `Client`. A desktop in a
//! browser has no endpoint, so another process holds it and carries the
//! messages, see [`Server::carried`] and `relay`.
#[cfg(feature = "ipc")]
mod client;
mod history;
#[cfg(all(feature = "ipc", unix))]
#[path = "unix.rs"]
mod local;
#[cfg(all(feature = "ipc", windows))]
#[path = "windows.rs"]
mod local;
mod operations;
mod parameters;
mod protocol;
#[cfg(feature = "ipc")]
mod relay;
mod server;
pub mod sets;
pub mod snapshot;

/// Fixed-name local endpoints for other Verlet services. They live beside the
/// desktop sockets and use the same per-user checks. Desktop discovery lists
/// only UUID names, so it never sees one.
#[cfg(feature = "ipc")]
pub mod endpoint {
    pub use crate::local::{Endpoint, connect_endpoint as connect};

    /// Location for a service log beside the desktop registry.
    ///
    /// # Errors
    /// Rejects invalid endpoint names and inaccessible registry directories.
    pub fn log_path(name: &str) -> std::io::Result<std::path::PathBuf> {
        crate::local::named(name)?;
        Ok(crate::local::directory()?.join(format!("{name}.log")))
    }
}

#[cfg(feature = "ipc")]
pub use client::Client;
pub use history::{
    CaptureId, ChartHistory, DEFAULT_LIMIT, History, HistoryQuery, HistoryStore, Interval,
    MAX_LIMIT,
};
pub use operations::{
    AnalysisQuery, Applied, ChartEdit, Command, Destination, Frequency, Peak, Proposal, Report,
    Signal, Signals, Spectrum, Statistics, Step,
};
pub use parameters::{
    Attempt, Change, EditId, Outcome, Parameter, ParameterAction, ParameterField, ParameterReply,
    ParameterResult, ParameterValue,
};
#[cfg(feature = "ipc")]
pub use relay::{MAX_CARRIED, relay};
pub use server::{Carrier, Request, Server};

use protocol::{MAX_REPLY, Message, Reply, VERSION, invalid, version};
#[cfg(feature = "ipc")]
use protocol::{MAX_REQUEST, TIMEOUT, internal, read_line, timeout};

use serde::{Deserialize, Serialize};
use std::fmt;

// defmt-decoder enables serde_json/arbitrary_precision for the whole build.
// Serde buffers numbers inside tagged and untagged enums as private maps.
// Let serde_json interpret that representation before decoding f64 or Option<f64>.
fn json_number<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned>(
    input: D,
) -> Result<T, D::Error> {
    serde_json::from_value(serde_json::Value::deserialize(input)?).map_err(serde::de::Error::custom)
}

/// A tab's address for one desktop sharing interval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ShareId(uuid::Uuid);

impl fmt::Display for ShareId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
impl std::str::FromStr for ShareId {
    type Err = uuid::Error;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.parse().map(Self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Live,
    Replay,
    Offline,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct View {
    pub share_id: ShareId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<Owner>,
    /// Only joined user sessions are discoverable through the daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    pub workspace: Option<String>,
    pub source: Kind,
    pub page: snapshot::Page,
    pub selected: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Owner {
    Desktop,
    PrivateService,
    JoinedService,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listing {
    pub views: Vec<View>,
    pub partial: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Scope {
    Full,
    Chart { chart_id: usize },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Capture {
    pub share_id: ShareId,
    pub scope: Scope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_id: Option<CaptureId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_unavailable: Option<Error>,
    pub omitted: Vec<String>,
    pub snapshot: snapshot::Snapshot,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Output {
    List(Listing),
    Snapshot(Box<Capture>),
    History(History),
    Analysis(Box<Report>),
    Signals(Signals),
    Applied(Applied),
    Parameter(Box<ParameterReply>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Query {
    Parameter {
        share_id: ShareId,
        request: ParameterAction,
    },
    List {},
    History(HistoryQuery),
    Analyze(AnalysisQuery),
    Signals {
        share_id: ShareId,
        search: Option<String>,
        #[serde(default)]
        offset: usize,
    },
    Control {
        share_id: ShareId,
        command: Command,
    },
    Snapshot {
        share_id: ShareId,
        chart_id: Option<usize>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    InvalidRequest,
    UnsupportedVersion,
    ShareUnavailable,
    ChartUnavailable,
    TraceUnavailable,
    CaptureExpired,
    EditExpired,
    TooLarge,
    Busy,
    Timeout,
    Internal,
}
impl Code {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidRequest => "invalid_request",
            Self::UnsupportedVersion => "unsupported_version",
            Self::ShareUnavailable => "share_unavailable",
            Self::ChartUnavailable => "chart_unavailable",
            Self::TraceUnavailable => "trace_unavailable",
            Self::CaptureExpired => "capture_expired",
            Self::EditExpired => "edit_expired",
            Self::TooLarge => "too_large",
            Self::Busy => "busy",
            Self::Timeout => "timeout",
            Self::Internal => "internal",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Error {
    pub code: Code,
    pub message: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chart_ids: Vec<usize>,
}
impl Error {
    pub fn new(code: Code, message: &str) -> Self {
        Self {
            code,
            message: message.into(),
            chart_ids: vec![],
        }
    }
    pub fn too_large(output: &Output) -> Self {
        if let Output::Parameter(reply) = output {
            let message = match &reply.parameter {
                ParameterResult::SetStatus(_) => {
                    "Report too large. Query this attempt with the CLI."
                }
                ParameterResult::SetPreview(_) => {
                    "Preview too large. Use a smaller set or the CLI."
                }
                _ => "Parameter result exceeds the reply limit",
            };
            return Self::new(Code::TooLarge, message);
        }
        if matches!(output, Output::History(_)) {
            return Self::new(Code::TooLarge, "Request fewer events with a smaller limit");
        }
        if matches!(output, Output::Signals(_)) {
            return Self::new(Code::TooLarge, "Narrow the signal search");
        }
        let mut e = Self::new(Code::TooLarge, "Result too large. Request a single chart.");
        if let Output::Snapshot(c) = output {
            e.chart_ids = c.snapshot.charts.iter().take(64).map(|c| c.id).collect();
        }
        e
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Error {}

fn unavailable() -> Error {
    Error::new(
        Code::ShareUnavailable,
        "Share unavailable. List shared tabs again.",
    )
}

/// Every test that lists the desktops of this user finds the others' too.
#[cfg(all(test, feature = "ipc"))]
static LISTENING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
