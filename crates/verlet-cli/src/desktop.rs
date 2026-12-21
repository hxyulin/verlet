use super::CliError;
use std::io::Write;
use verlet_inspect::{
    Client, ShareId,
    snapshot::{Event, Observation, Source},
};

#[derive(Debug, clap::Subcommand)]
pub enum Action {
    /// List locally shared tabs across running desktops
    List {
        #[arg(long)]
        json: bool,
    },
    /// Inspect a share from desktop list, optionally focusing one chart
    Snapshot {
        share: ShareId,
        #[arg(long)]
        chart: Option<usize>,
        #[arg(long)]
        json: bool,
    },
}

impl Action {
    pub async fn run(&self, out: &mut impl Write) -> Result<(), CliError> {
        match *self {
            Self::List { json } => {
                let list = Client.list().await.map_err(CliError::Inspection)?;
                if json {
                    writeln!(out, "{}", serde_json::json!(list))?;
                    return Ok(());
                }
                if list.partial {
                    writeln!(out, "Some desktop instances did not respond.")?;
                }
                if list.views.is_empty() {
                    writeln!(
                        out,
                        "No shared tabs. Choose Workspace → Share this tab locally."
                    )?;
                }
                for v in list.views {
                    writeln!(
                        out,
                        "{}  {:?}  {:?}  {}{}",
                        v.share_id,
                        v.source,
                        v.page,
                        v.workspace.as_deref().unwrap_or("Untitled"),
                        if v.selected { " (selected)" } else { "" }
                    )?;
                }
            }
            Self::Snapshot { share, chart, json } => {
                let capture = Client
                    .snapshot(share, chart)
                    .await
                    .map_err(CliError::Inspection)?;
                if json {
                    writeln!(out, "{}", serde_json::json!(capture))?;
                    return Ok(());
                }
                let s = capture.snapshot;
                writeln!(
                    out,
                    "{}  {:?}  {}",
                    s.workspace.as_deref().unwrap_or("Untitled"),
                    s.page,
                    if s.selected { "selected" } else { "background" }
                )?;
                match s.source {
                    Source::Live {
                        connected,
                        frozen,
                        watches,
                    } => {
                        writeln!(out, "Live  connected={connected}  frozen={frozen}")?;
                        for w in watches {
                            writeln!(
                                out,
                                "  {}  {}  {} Hz  latest {}",
                                w.key,
                                w.ty,
                                w.rate_hz,
                                event(w.latest.as_ref())
                            )?;
                        }
                    }
                    Source::Replay {
                        position_us,
                        playing,
                        speed,
                    } => writeln!(out, "Replay  {position_us} µs  playing={playing}  {speed}×")?,
                    Source::Offline {
                        chip, ready, total, ..
                    } => writeln!(out, "Offline  {chip}  {ready}/{total} ready")?,
                }
                for c in s.charts {
                    writeln!(
                        out,
                        "Chart {}  {}  {:?}  {}..{} µs",
                        c.id, c.title, c.clock, c.start_us, c.end_us
                    )?;
                    for t in c.traces {
                        let value = match t.window {
                            Some(win) => event(win.displayed.as_ref()),
                            None if t.unavailable.is_some() => "unavailable".into(),
                            None if !t.visible || !c.visible => "hidden".into(),
                            None => "pending".into(),
                        };
                        writeln!(out, "  {}  {}  {value}", t.key, t.label)?;
                    }
                }
                for f in s.formulas {
                    writeln!(out, "{} = {}", f.key, f.expression)?;
                }
                if !capture.omitted.is_empty() {
                    writeln!(out, "Some diagnostics were withheld.")?;
                }
            }
        }
        Ok(())
    }
}

fn event(e: Option<&Observation>) -> String {
    let Some(e) = e else { return "—".into() };
    let text = match &e.event {
        Event::Sample { value, .. } => format!("{value:?}"),
        Event::Gap { count, code, .. } => format!("gap ×{count} ({code})"),
        Event::Invalid { .. } => "invalid".into(),
        Event::WarmingUp => "warming up".into(),
    };
    format!("{text} at {} µs", e.time_us)
}
