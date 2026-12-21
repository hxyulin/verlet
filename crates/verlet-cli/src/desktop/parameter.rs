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
        let reply = Client
            .parameter(tab.share, request)
            .await
            .map_err(CliError::Inspection)?;
        if matches!(&reply.parameter,Reply::Status(a) if a.outcome.failed()) {
            return Err(CliError::Parameter(Box::new(reply)));
        }
        if tab.json {
            writeln!(out, "{}", serde_json::json!(reply))?
        } else {
            writeln!(out, "{}", describe(&reply.parameter))?
        }
        Ok(())
    }
}

pub(crate) fn describe(reply: &Reply) -> String {
    match reply {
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
