use super::{CliError, Client, ShareId, Time};
use std::{collections::BTreeMap, io::Write};
use verlet_inspect::{ChartEdit, Command, Destination, Proposal};

#[derive(Debug, clap::Args)]
pub struct Tab {
    pub(super) share: ShareId,
    #[arg(long, global = true)]
    pub(super) json: bool,
}

#[derive(Debug, clap::Subcommand)]
pub enum Controls {
    /// Select an open tab in the desktop
    Select(Tab),
    /// Show a panel or analysis page
    Show {
        #[command(flatten)]
        tab: Tab,
        #[arg(value_enum)]
        destination: Destination,
    },
    /// Pause replay at a file-relative position in microseconds
    Seek {
        #[command(flatten)]
        tab: Tab,
        position_us: u64,
    },
    /// Make one undoable chart or trace edit
    Edit {
        #[command(flatten)]
        tab: Tab,
        #[arg(long)]
        chart: usize,
        #[command(subcommand)]
        edit: ChartEdit,
    },
    /// Undo the last chart edit, including edits made at the desktop
    Undo(Tab),
    /// Prefill a request for the desktop user to review. File names omit the extension.
    Prepare {
        #[command(flatten)]
        tab: Tab,
        #[command(subcommand)]
        proposal: Proposal,
    },
    /// Maximize one chart, or omit --chart to show the whole stack
    Focus {
        #[command(flatten)]
        tab: Tab,
        #[arg(long)]
        chart: Option<usize>,
    },
    /// Freeze live charts or pause replay
    Freeze(Tab),
    /// Follow live data or play the recording
    Resume(Tab),
    /// Set A and B on a visible trace, freezing the display
    Cursors {
        #[command(flatten)]
        tab: Tab,
        #[arg(long)]
        chart: usize,
        #[arg(long)]
        key: String,
        #[arg(long)]
        a_us: u64,
        #[arg(long)]
        b_us: u64,
    },
    /// Subscribe to a catalog signal in the selected live tab and plot it
    #[command(group(clap::ArgGroup::new("signal").required(true).args(["path", "capability"])))]
    Watch {
        #[command(flatten)]
        tab: Tab,
        /// Display path, if no other signal shares it
        #[arg(long)]
        path: Option<String>,
        /// Capability ID as listed by `desktop signals`
        #[arg(long, value_name = "ID")]
        capability: Option<String>,
        /// Field or element below the capability, such as speed or [0].speed
        #[arg(long, value_name = "PATH", value_parser = crate::parse_path, requires = "capability", conflicts_with = "path")]
        select: Option<crate::FieldPath>,
        #[arg(long)]
        hz: u32,
        #[arg(long)]
        binding: Option<String>,
    },
    /// Plot a workspace key on a new chart or overlay it on --chart
    Plot {
        #[command(flatten)]
        tab: Tab,
        #[arg(long)]
        key: String,
        #[arg(long)]
        chart: Option<usize>,
    },
    /// Define and plot a typed expression. Multiple inputs require a driver.
    Formula {
        #[command(flatten)]
        tab: Tab,
        #[arg(long)]
        key: String,
        #[arg(long, allow_hyphen_values = true)]
        expression: String,
        #[arg(long)]
        chart: Option<usize>,
        #[arg(long)]
        driver: Option<String>,
        /// Allow a secondary to use an older sample. Repeat for more inputs.
        #[arg(long, value_name="KEY=MAX_AGE_US", requires="driver", value_parser=age)]
        previous: Vec<(String, Time)>,
    },
}

fn age(input: &str) -> Result<(String, Time), String> {
    let (key, us) = input
        .rsplit_once('=')
        .filter(|(key, _)| !key.is_empty())
        .ok_or("Expected KEY=MAX_AGE_US")?;
    Ok((
        key.into(),
        Time(
            us.parse()
                .map_err(|_| "Expected an integer age in microseconds")?,
        ),
    ))
}

impl Controls {
    pub async fn run(&self, out: &mut impl Write) -> Result<(), CliError> {
        let (tab, cmd) = match self {
            Self::Select(t) => (t, Command::Select {}),
            Self::Focus { tab, chart } => (tab, Command::Focus { chart_id: *chart }),
            Self::Show { tab, destination } => (
                tab,
                Command::Show {
                    destination: *destination,
                },
            ),
            Self::Seek { tab, position_us } => (
                tab,
                Command::Seek {
                    position_us: Time(*position_us),
                },
            ),
            Self::Edit { tab, chart, edit } => (
                tab,
                Command::Edit {
                    chart_id: *chart,
                    edit: edit.clone(),
                },
            ),
            Self::Undo(tab) => (tab, Command::Undo {}),
            Self::Prepare { tab, proposal } => (
                tab,
                Command::Prepare {
                    proposal: proposal.clone(),
                },
            ),
            Self::Freeze(t) => (t, Command::Freeze {}),
            Self::Resume(t) => (t, Command::Resume {}),
            Self::Cursors {
                tab,
                chart,
                key,
                a_us,
                b_us,
            } => (
                tab,
                Command::Cursors {
                    chart_id: *chart,
                    key: key.clone(),
                    a_us: Time(*a_us),
                    b_us: Time(*b_us),
                },
            ),
            Self::Watch {
                tab,
                path,
                capability,
                select,
                hz,
                binding,
            } => (
                tab,
                Command::Watch {
                    path: path.clone(),
                    capability: capability.clone(),
                    select: select
                        .iter()
                        .flat_map(|path| &path.0)
                        .map(Into::into)
                        .collect(),
                    rate_hz: *hz,
                    binding: binding.clone(),
                },
            ),
            Self::Plot { tab, key, chart } => (
                tab,
                Command::Plot {
                    key: key.clone(),
                    chart_id: *chart,
                },
            ),
            Self::Formula {
                tab,
                key,
                expression,
                chart,
                driver,
                previous,
            } => {
                let ages = previous.iter().cloned().collect::<BTreeMap<_, _>>();
                if ages.len() != previous.len() {
                    return Err(CliError::Arguments("Specify each secondary input once"));
                }
                (
                    tab,
                    Command::Formula {
                        key: key.clone(),
                        expression: expression.clone(),
                        chart_id: *chart,
                        driver: driver.clone(),
                        previous: ages,
                    },
                )
            }
        };
        let result = Client
            .control(tab.share, cmd)
            .await
            .map_err(CliError::Inspection)?;
        if tab.json {
            writeln!(out, "{}", serde_json::json!(result))?;
        } else {
            let label = match self {
                Self::Show { .. } => "Panel shown",
                Self::Seek { .. } => "Replay positioned and paused",
                Self::Edit { .. } => "Edited",
                Self::Undo(_) => "Undid chart edit",
                Self::Prepare { .. } => "Awaiting confirmation in Verlet",
                Self::Select(_) => "Selected tab",
                Self::Focus { chart: None, .. } => "Showing all charts",
                Self::Focus { .. } => "Focused",
                Self::Freeze(_) => "Display paused",
                Self::Resume(_) => "Display resumed",
                Self::Cursors { .. } => "Cursors set",
                Self::Watch { .. } => "Watching",
                Self::Plot { .. } => "Plotted",
                Self::Formula { .. } => "Defined",
            };
            write!(out, "{label}")?;
            if let Some(key) = result.key {
                write!(out, " {key}")?;
            }
            if let Some(id) = result.chart_id {
                write!(out, "  chart {id}")?;
            }
            if let Some([a, b]) = result.cursors_us {
                write!(out, "  A {} µs  B {} µs", a.0, b.0)?;
            }
            writeln!(out)?;
        }
        Ok(())
    }
}
