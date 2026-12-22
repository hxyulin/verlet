use super::{CliError, Client, commands::Tab};
use std::io::Write;
use verlet_inspect::{Change, EditId, ParameterAction as Request, ParameterResult as Reply};

#[derive(Debug, clap::Subcommand)]
pub enum Action {
    /// List parameters and write constraints
    List(Tab),
    /// Read the current value and obtain an edit ID when writable
    Read {
        #[command(flatten)]
        tab: Tab,
        id: String,
    },
    /// Explicitly apply live changes to the selected tab
    Apply {
        #[command(flatten)]
        tab: Tab,
        id: String,
        #[arg(long)]
        edit: EditId,
        /// Field assignment. Repeat for multiple members of one record
        #[arg(
            long,
            value_name = "FIELD=VALUE",
            required_unless_present = "value",
            conflicts_with = "value"
        )]
        set: Vec<String>,
        /// Complete scalar input
        #[arg(long, allow_negative_numbers = true)]
        value: Option<String>,
    },
    /// Look up an attempt without repeating it
    Status {
        #[command(flatten)]
        tab: Tab,
        edit: EditId,
    },
}

impl Action {
    pub async fn run(&self, out: &mut impl Write) -> Result<(), CliError> {
        let (tab, request) = match self {
            Self::List(tab) => (tab, Request::List {}),
            Self::Read { tab, id } => (tab, Request::Read { id: id.clone() }),
            Self::Status { tab, edit } => (tab, Request::Status { edit_id: *edit }),
            Self::Apply {
                tab,
                id,
                edit,
                set,
                value,
            } => {
                let mut changes = vec![];
                if let Some(value) = value {
                    changes.push(Change {
                        field: None,
                        value: value.clone(),
                    })
                }
                for arg in set {
                    let (name, value) = arg
                        .rsplit_once('=')
                        .ok_or(CliError::Arguments("use --set FIELD=VALUE"))?;
                    changes.push(Change {
                        field: Some(name.to_owned()),
                        value: value.to_owned(),
                    });
                }
                (
                    tab,
                    Request::Apply {
                        id: id.clone(),
                        edit_id: *edit,
                        changes,
                    },
                )
            }
        };
        send(tab, request, out).await
    }
}

#[derive(Debug, clap::Subcommand)]
pub enum SetAction {
    /// Read a local .verlet-params.toml file and compare it with the selected tab
    Preview {
        #[command(flatten)]
        tab: Tab,
        file: std::path::PathBuf,
    },
    /// Preview the tab baseline, or undo verified rows of a previous attempt
    Restore {
        #[command(flatten)]
        tab: Tab,
        #[arg(long)]
        attempt: Option<EditId>,
    },
    /// Start sequential writes of the explicitly selected preview rows
    Apply {
        #[command(flatten)]
        tab: Tab,
        plan: EditId,
        #[arg(long = "id", required = true)]
        ids: Vec<String>,
    },
    /// Query an attempt using the plan ID, even after losing the Apply reply
    Status {
        #[command(flatten)]
        tab: Tab,
        attempt: EditId,
    },
    /// Stop writes that have not been dispatched
    Cancel {
        #[command(flatten)]
        tab: Tab,
        attempt: EditId,
    },
}

impl SetAction {
    pub async fn run(&self, out: &mut impl Write) -> Result<(), CliError> {
        let (tab, request) = match self {
            Self::Preview { tab, file } => {
                let set = verlet_inspect::sets::Document::open(file)
                    .map_err(|message| CliError::Edit("invalid_parameter_set", message))?;
                (tab, Request::PreviewSet { set: Box::new(set) })
            }
            Self::Restore { tab, attempt } => (
                tab,
                Request::RestoreSet {
                    attempt_id: *attempt,
                },
            ),
            Self::Apply { tab, plan, ids } => (
                tab,
                Request::ApplySet {
                    plan_id: *plan,
                    ids: ids.clone(),
                },
            ),
            Self::Status { tab, attempt } => (
                tab,
                Request::SetStatus {
                    attempt_id: *attempt,
                },
            ),
            Self::Cancel { tab, attempt } => (
                tab,
                Request::CancelSet {
                    attempt_id: *attempt,
                },
            ),
        };
        send(tab, request, out).await
    }
}

async fn send(tab: &Tab, request: Request, out: &mut impl Write) -> Result<(), CliError> {
    let reply = Client
        .parameter(tab.share, request)
        .await
        .map_err(CliError::Inspection)?;
    if reply.parameter.failed() {
        return Err(CliError::Parameter(Box::new(reply)));
    }
    if tab.json {
        writeln!(out, "{}", serde_json::json!(reply))?
    } else {
        writeln!(out, "{}", describe(&reply.parameter))?
    }
    Ok(())
}

fn describe_entry(entry: &verlet_inspect::sets::Entry) -> String {
    use verlet_core::Limits;
    entry
        .fields()
        .iter()
        .map(|f| {
            let name = f.name.as_ref().map(|n| format!("{n}=")).unwrap_or_default();
            let unit = f.unit.as_ref().map(|u| format!(" {u}")).unwrap_or_default();
            let bounds = match f.limits {
                None => String::new(),
                Some(Limits::U64(lo, hi)) => format!(" [{lo}..={hi}]"),
                Some(Limits::F32(lo, hi)) => format!(" [{lo}..={hi}]"),
                Some(Limits::F32Either(a, b)) => format!(" [{a} or {b}]"),
            };
            format!("{name}{}{unit} ({}{bounds})", f.value, f.ty)
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) fn describe(reply: &Reply) -> String {
    match reply {
        Reply::SetPreview(p) => {
            let mut lines = vec![
                format!(
                    "{}  plan {}  expires in {}s",
                    p.name, p.plan_id, p.expires_in_seconds
                ),
                format!(
                    "Target  {}  {}  build {}",
                    p.target,
                    p.probe.as_deref().unwrap_or("mock"),
                    p.build_id.as_deref().unwrap_or("unconfirmed")
                ),
            ];
            let source = p.source.as_ref();
            lines.push(format!(
                "Source  {}  build {}",
                source
                    .and_then(|s| s.target.as_deref())
                    .unwrap_or("unknown"),
                source
                    .and_then(|s| s.build_id.as_deref())
                    .unwrap_or("unconfirmed")
            ));
            for row in &p.rows {
                let active = row
                    .active
                    .as_ref()
                    .map_or_else(|| "—".into(), describe_entry);
                let status = row.blocked.as_deref().unwrap_or("selectable");
                let limits = if row.bounds_changed {
                    "  limits changed"
                } else {
                    ""
                };
                lines.push(format!(
                    "{}  {active} -> {}  {status}{limits}",
                    row.proposed.id,
                    describe_entry(&row.proposed)
                ));
            }
            lines.push(
                "No writes sent. Apply selected IDs sequentially. Changes can span control ticks."
                    .into(),
            );
            lines.join("\n")
        }
        Reply::SetStatus(s) => {
            let state = if s.rows.is_some() {
                s.stopped.as_deref().unwrap_or("Finished")
            } else if s.cancelling {
                "Cancelling"
            } else {
                "Pending"
            };
            let mut lines = vec![format!(
                "Attempt {}  {state}  {}/{} complete",
                s.attempt_id, s.completed, s.total
            )];
            if let Some(rows) = &s.rows {
                for row in rows {
                    let observed = row
                        .observed
                        .as_ref()
                        .map(|v| format!("  observed {v}"))
                        .unwrap_or_default();
                    let message = row
                        .message
                        .as_ref()
                        .map(|m| format!("  {m}"))
                        .unwrap_or_default();
                    lines.push(format!(
                        "{}  {:?}  {} -> {}{observed}{message}",
                        row.id, row.outcome, row.before, row.proposed
                    ));
                }
            }
            if s.rows.is_none() {
                lines.push("Use parameter-set status to check the final outcomes.".into());
            }
            lines.join("\n")
        }
        Reply::List { parameters } => parameters
            .iter()
            .map(|p| {
                let fields = p
                    .fields
                    .iter()
                    .map(|f| {
                        let range = f
                            .limits
                            .as_ref()
                            .map(|[lo, hi]| format!(" [{lo}..={hi}]"))
                            .or_else(|| f.choices.as_ref().map(|[a, b]| format!(" [{a} or {b}]")))
                            .unwrap_or_default();
                        let unit = f.unit.as_ref().map(|s| format!(" {s}")).unwrap_or_default();
                        format!(
                            "{} {}{unit}{range}",
                            f.field.as_deref().unwrap_or("value"),
                            f.ty
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(
                    "{}  {}  {fields}",
                    p.id,
                    p.read_only.as_ref().map_or_else(
                        || if p.write_binding.as_deref() == Some("debug-ram") {
                            "direct RAM".into()
                        } else {
                            "writable".into()
                        },
                        |s| format!("read only ({s})")
                    )
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Reply::Read {
            descriptor,
            active,
            edit_id,
        } => {
            let access = edit_id.map_or_else(
                || descriptor.read_only.clone().unwrap_or_default(),
                |id| format!("edit {id}"),
            );
            let mode = if descriptor.write_binding.as_deref() == Some("debug-ram") {
                "  direct RAM"
            } else {
                ""
            };
            format!("{}  {active}  {access}{mode}", descriptor.id)
        }
        Reply::Status(a) => {
            let mut line = format!(
                "{}  {:?}  edit {}\nProposed  {}",
                a.id, a.outcome, a.edit_id, a.proposed
            );
            if let Some(observed) = &a.observed {
                line.push_str(&format!("\nObserved  {observed}"))
            }
            if let Some(message) = &a.message {
                line.push_str(&format!("\n{message}"))
            }
            line
        }
    }
}
