//! Wire types for typed live parameter edits. Input text is parsed at the target width.
use crate::{ShareId, snapshot::Scalar};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EditId(uuid::Uuid);

impl Default for EditId {
    fn default() -> Self {
        Self(uuid::Uuid::new_v4())
    }
}
impl std::fmt::Display for EditId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}
impl std::str::FromStr for EditId {
    type Err = uuid::Error;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.parse().map(Self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    /// Omit for the scalar root.
    pub field: Option<String>,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ParameterAction {
    PreviewSet {
        set: Box<crate::sets::Document>,
    },
    /// Without an attempt ID, review the baseline captured in the tab.
    RestoreSet {
        attempt_id: Option<EditId>,
    },
    ApplySet {
        plan_id: EditId,
        ids: Vec<String>,
    },
    SetStatus {
        attempt_id: EditId,
    },
    CancelSet {
        attempt_id: EditId,
    },
    List {},
    Read {
        id: String,
    },
    Apply {
        id: String,
        edit_id: EditId,
        changes: Vec<Change>,
    },
    Status {
        edit_id: EditId,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParameterField {
    pub field: Option<String>,
    pub ty: String,
    pub unit: Option<String>,
    pub limits: Option<[Scalar; 2]>,
    /// Exact alternatives, mutually exclusive with an inclusive range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choices: Option<[Scalar; 2]>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Parameter {
    pub id: String,
    pub path: String,
    pub fields: Vec<ParameterField>,
    pub read_only: Option<String>,
    /// The route Apply uses. A debug-ram store bypasses firmware validation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write_binding: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParameterValue {
    Scalar(Scalar),
    Record(BTreeMap<String, Scalar>),
}

impl std::fmt::Display for ParameterValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Scalar(value) => value.fmt(f),
            Self::Record(fields) => {
                for (i, (name, value)) in fields.iter().enumerate() {
                    if i > 0 {
                        f.write_str("  ")?;
                    }
                    write!(f, "{name}={value}")?;
                }
                Ok(())
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Pending,
    Unchanged,
    Conflict,
    NotSent,
    Rejected,
    Unknown,
    Applied,
    Verified,
}

impl Outcome {
    pub fn failed(self) -> bool {
        matches!(
            self,
            Self::Conflict | Self::NotSent | Self::Rejected | Self::Unknown
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Attempt {
    pub edit_id: EditId,
    pub id: String,
    pub proposed: ParameterValue,
    pub outcome: Outcome,
    pub observed: Option<ParameterValue>,
    pub code: Option<String>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum ParameterResult {
    List {
        parameters: Vec<Parameter>,
    },
    Read {
        descriptor: Parameter,
        active: ParameterValue,
        edit_id: Option<EditId>,
    },
    Status(Attempt),
    SetPreview(Box<crate::sets::Preview>),
    SetStatus(crate::sets::Status),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParameterReply {
    pub share_id: ShareId,
    pub parameter: ParameterResult,
}

impl ParameterResult {
    pub fn failed(&self) -> bool {
        match self {
            Self::Status(a) => a.outcome.failed(),
            Self::SetStatus(s) => s.stopped.is_some(),
            _ => false,
        }
    }
}
