mod commands;
pub(crate) mod parameter;
use super::CliError;
use std::io::Write;
use verlet_inspect::{
    AnalysisQuery, CaptureId, Client, DEFAULT_LIMIT, HistoryQuery, ShareId,
    snapshot::{Event, Observation, Source, Time},
};

#[derive(Debug, clap::Subcommand)]
pub enum Action {
    /// Inspect or explicitly apply live parameters in a shared tab
    #[command(subcommand)]
    Parameter(parameter::Action),
    /// Preview, apply and restore groups of parameters in a shared tab
    #[command(subcommand)]
    ParameterSet(parameter::SetAction),
    #[command(flatten)]
    Control(commands::Controls),
    /// List available live signals and bindings or recorded tracks
    Signals {
        share: ShareId,
        #[arg(long)]
        search: Option<String>,
        #[arg(long, default_value_t = 0)]
        page_offset: usize,
        #[arg(long)]
        json: bool,
    },
    /// Measure a full capture or interval, including frequency and spectrum peaks
    Analyze {
        share: ShareId,
        capture: CaptureId,
        #[arg(long)]
        chart: usize,
        #[arg(long)]
        key: String,
        #[arg(long)]
        start_us: Option<u64>,
        #[arg(long)]
        end_us: Option<u64>,
        #[arg(long)]
        json: bool,
    },
    /// List locally shared tabs across running desktops
    List {
        #[arg(long)]
        json: bool,
    },
    /// Read the newest events in one captured chart window, in source order
    History {
        share: ShareId,
        capture: CaptureId,
        #[arg(long)]
        chart: usize,
        /// Exact trace key from the focused snapshot
        #[arg(long)]
        key: String,
        /// Inclusive start on the chart clock, in microseconds
        #[arg(long)]
        start_us: Option<u64>,
        /// Inclusive end on the chart clock, in microseconds
        #[arg(long)]
        end_us: Option<u64>,
        /// Maximum number of events (1 to 512)
        #[arg(long,default_value_t=DEFAULT_LIMIT)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// Inspect a shared tab. Use --chart to capture a window for history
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
            Self::ParameterSet(ref action) => return action.run(out).await,
            Self::Parameter(ref action) => return action.run(out).await,
            Self::Control(ref action) => return action.run(out).await,
            Self::Signals {
                share,
                ref search,
                page_offset,
                json,
            } => {
                let page = Client
                    .signals(share, search.clone(), page_offset)
                    .await
                    .map_err(CliError::Inspection)?;
                if json {
                    writeln!(out, "{}", serde_json::json!(page))?;
                    return Ok(());
                }
                for s in page.signals {
                    write!(
                        out,
                        "{}  {}  {}  {}  {}",
                        s.path,
                        s.ty,
                        s.unit.as_deref().unwrap_or(""),
                        s.key.as_deref().unwrap_or("—"),
                        s.bindings.join(", ")
                    )?;
                    // Ready to paste into `desktop watch`.
                    if let Some(id) = &s.capability {
                        write!(out, "  --capability {id}")?;
                        let select: Vec<_> = s.select.iter().map(Into::into).collect();
                        if !select.is_empty() {
                            write!(out, " --select '{}'", crate::output::path_text(&select))?;
                        }
                    }
                    writeln!(out)?;
                }
                if let Some(next) = page.next_offset {
                    writeln!(out, "More signals with --page-offset {next}")?;
                }
            }
            Self::Analyze {
                share,
                capture,
                chart,
                ref key,
                start_us,
                end_us,
                json,
            } => {
                let report = Client
                    .analyze(AnalysisQuery {
                        share_id: share,
                        capture_id: capture,
                        chart_id: chart,
                        key: key.clone(),
                        start_us: start_us.map(Time),
                        end_us: end_us.map(Time),
                    })
                    .await
                    .map_err(CliError::Inspection)?;
                if json {
                    writeln!(out, "{}", serde_json::json!(report))?;
                    return Ok(());
                }
                let s = report.stats;
                writeln!(
                    out,
                    "{}  {:?}  {}–{} µs  {} valid  {} missing  {} invalid  {} warming up{}",
                    key,
                    report.clock,
                    report.start_us.0,
                    report.end_us.0,
                    s.valid,
                    s.missing,
                    s.invalid,
                    s.warming_up,
                    if s.partial { "  partial" } else { "" }
                )?;
                if report.truncated {
                    writeln!(out, "History truncated")?;
                }
                if report.pending {
                    writeln!(out, "Calculation pending")?;
                }
                writeln!(
                    out,
                    "Min {}  Max {}",
                    event(s.min.as_ref()),
                    event(s.max.as_ref())
                )?;
                writeln!(
                    out,
                    "Mean {}  RMS {}  Std dev {}  Peak-to-peak {}",
                    s.mean.as_deref().unwrap_or("—"),
                    s.rms.as_deref().unwrap_or("—"),
                    s.std_dev.as_deref().unwrap_or("—"),
                    s.peak_to_peak.as_deref().unwrap_or("—")
                )?;
                if let Some(t) = report.frequency {
                    writeln!(
                        out,
                        "Frequency {} Hz  Period {} µs  {} crossings{}",
                        t.hz,
                        t.period_us,
                        t.crossings,
                        if t.partial { "  partial" } else { "" }
                    )?;
                } else if let Some(reason) = report.frequency_unavailable {
                    writeln!(out, "Frequency unavailable. {reason}")?;
                }
                if let Some(spectrum) = report.spectrum {
                    writeln!(
                        out,
                        "Spectrum  {} Hz sampling  {} Hz resolution",
                        spectrum.sample_rate_hz, spectrum.resolution_hz
                    )?;
                    if let Some(hz) = spectrum.fundamental_hz {
                        writeln!(out, "Possible fundamental {hz} Hz")?;
                    }
                    for p in spectrum.peaks {
                        writeln!(out, "  {} Hz  {:.2} dB prominence", p.hz, p.prominence_db)?;
                    }
                } else if let Some(reason) = report.spectrum_unavailable {
                    writeln!(out, "Spectrum unavailable. {reason}")?;
                }
            }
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
                        "No shared tabs. Open a tab and turn on Share → Share all tabs with local apps."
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
            Self::History {
                share,
                capture,
                chart,
                ref key,
                start_us,
                end_us,
                limit,
                json,
            } => {
                let h = Client
                    .history(HistoryQuery {
                        share_id: share,
                        capture_id: capture,
                        chart_id: chart,
                        key: key.clone(),
                        start_us: start_us.map(Time),
                        end_us: end_us.map(Time),
                        limit,
                    })
                    .await
                    .map_err(CliError::Inspection)?;
                if json {
                    writeln!(out, "{}", serde_json::json!(h))?;
                    return Ok(());
                }
                writeln!(
                    out,
                    "{}  {:?}  {}..{} µs  {}/{} events{}{}{}",
                    h.key,
                    h.clock,
                    h.start_us.0,
                    h.end_us.0,
                    h.returned,
                    h.matching,
                    if h.limited { "  limited" } else { "" },
                    if h.truncated { "  truncated" } else { "" },
                    if h.pending { "  pending" } else { "" }
                )?;
                for observation in &h.events {
                    writeln!(out, "  {}", event(Some(observation)))?;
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
                if let Some(id) = capture.capture_id {
                    writeln!(out, "Capture {id}  (30 s)")?;
                }
                if let Some(e) = capture.history_unavailable {
                    writeln!(out, "History unavailable. {e}")?;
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
                        recording,
                        trigger,
                        frozen,
                        watches,
                    } => {
                        writeln!(
                            out,
                            "Live  connected={connected}  frozen={frozen}  recording={recording}"
                        )?;
                        if let Some(trigger) = trigger {
                            writeln!(out, "Trigger  {trigger:?}")?;
                        }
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
                        duration_us,
                        playing,
                        speed,
                    } => writeln!(
                        out,
                        "Replay  {position_us}/{duration_us} µs  playing={playing}  {speed}×"
                    )?,
                    Source::Offline {
                        chip, ready, total, ..
                    } => writeln!(out, "Offline  {chip}  {ready}/{total} ready")?,
                }
                if let Some(proposal) = s.pending {
                    writeln!(
                        out,
                        "Awaiting desktop confirmation  {}",
                        serde_json::json!(proposal)
                    )?;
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
                        writeln!(out, "  {}  {}  {}  {value}", t.key, t.label, t.color)?;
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
