use super::{CliError, FieldPath, INTERRUPTED, WatchArgs, output, path, symbols::Origins};
use serde_json::json;
use std::{
    io::Write,
    num::NonZeroU64,
    path::PathBuf,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};
use verlet_core::{CapabilityId, Session};
use verlet_daemon::{RecordingJob, RecordingState, SessionId, Uuid};
use verlet_recording::{Capture, Change, DiagnosticRecord, RecordedDiagnostic, Recording, Request};

#[derive(Debug, clap::Args)]
pub(super) struct Record {
    /// First capability to record
    pub id: CapabilityId,
    /// More capabilities using the same subscription options
    #[arg(value_name = "ID", conflicts_with = "select")]
    pub additional: Vec<CapabilityId>,
    /// Field or array path within a single capability
    #[arg(long,value_parser=super::parse_path,value_name="PATH")]
    pub select: Option<FieldPath>,
    #[command(flatten)]
    pub options: WatchArgs,
    /// Start a background job on this shared session and return its ID
    #[arg(long)]
    pub session: Option<SessionId>,
    /// New MCAP file to create
    #[arg(short, long, value_name = "FILE")]
    pub output: PathBuf,
    /// Stop after N sample or gap events per stream
    #[arg(long)]
    count: Option<NonZeroU64>,
    /// Save one window around a crossing on a recorded capability or field
    #[arg(long, value_name="PATH", conflicts_with_all=["session","count"])]
    pub trigger: Option<String>,
    /// Numeric threshold (omit for bool)
    #[arg(long, requires = "trigger", allow_negative_numbers = true)]
    level: Option<String>,
    /// Distance from the threshold needed to arm
    #[arg(long, requires = "trigger", allow_negative_numbers = true)]
    hysteresis: Option<String>,
    /// Trigger on a falling edge
    #[arg(long, requires = "trigger")]
    falling: bool,
    /// History in milliseconds (default 1000)
    #[arg(long, requires = "trigger")]
    before_ms: Option<u64>,
    /// Tail in milliseconds (default 1000)
    #[arg(long, requires = "trigger")]
    after_ms: Option<u64>,
    /// Print final counts or the new background job as JSON
    #[arg(long)]
    json: bool,
}

impl Record {
    fn condition(&self, name: &str) -> Result<verlet_recording::Trigger<'_>, CliError> {
        use verlet_recording::{Edge, Slope, Trigger};
        let mut matches = std::iter::once(&self.id)
            .chain(&self.additional)
            .enumerate()
            .filter_map(|(index, id)| {
                let tail = name.strip_prefix(id.as_str())?;
                (tail.is_empty() || tail.starts_with(['.', '['])).then_some((index, tail))
            });
        let (stream, tail) = matches.next().ok_or(CliError::Arguments(
            "trigger must name a recorded capability",
        ))?;
        if matches.next().is_some() {
            return Err(CliError::Arguments("ambiguous trigger capability"));
        }
        let selection = if tail.is_empty() {
            vec![]
        } else {
            let fields = super::parse_path(tail.strip_prefix('.').unwrap_or(tail))
                .map_err(CliError::Arguments)?;
            fields
                .0
                .strip_prefix(path(&self.select))
                .ok_or(CliError::Arguments("trigger field is outside --select"))?
                .to_vec()
        };
        let slope = if self.falling {
            Slope::Falling
        } else {
            Slope::Rising
        };
        let edge = match (&self.level, &self.hysteresis) {
            (None, None) => Edge::digital(slope),
            (None, Some(_)) => return Err(CliError::Arguments("--hysteresis requires --level")),
            (Some(level), h) => Edge::parse(slope, level, h.as_deref().unwrap_or("0"))
                .map_err(CliError::Arguments)?,
        };
        Ok(Trigger {
            stream,
            selection,
            edge,
            before: Duration::from_millis(self.before_ms.unwrap_or(1000)),
            after: Duration::from_millis(self.after_ms.unwrap_or(1000)),
        })
    }

    fn requests(&self, origins: &Origins) -> impl Iterator<Item = Request> {
        std::iter::once(&self.id)
            .chain(&self.additional)
            .map(|id| Request {
                id: id.clone(),
                selection: path(&self.select).to_vec(),
                options: self.options.options(),
                origin_json: origins.get(id).map(|o| o.json().to_string()),
            })
    }

    pub(super) fn start(&self, out: &mut impl Write) -> Result<(), CliError> {
        let id = self.session.expect("service recording");
        let session = super::service::open(id)?;
        let job =
            session.start_recording(&self.output, self.requests(&Origins::new()), self.count)?;
        print_started(id, &job, self.json, out)
    }

    pub(super) fn run(
        &self,
        session: &Session,
        origins: &Origins,
        out: &mut impl Write,
    ) -> Result<(), CliError> {
        let capture = Capture::subscribe(session, self.requests(origins))?;
        let stats = if let Some(name) = &self.trigger {
            use verlet_recording::Control;
            capture.write_triggered(&self.output, self.condition(name)?, |_| {
                if interrupted() {
                    Control::Stop
                } else {
                    Control::Continue
                }
            })?
        } else {
            capture.write(&self.output, self.count, interrupted)?
        };
        self.print_stats(stats, out)
    }

    /// A one-shot serial capture owns its daemon connection until the MCAP
    /// writer has finalized the file, including on Ctrl-C.
    pub(super) fn foreground(
        &self,
        session: &verlet_daemon::Session,
        out: &mut impl Write,
    ) -> Result<(), CliError> {
        super::install_interrupt_handler()?;
        let mut job =
            session.start_recording(&self.output, self.requests(&Origins::new()), self.count)?;
        while matches!(job.state, RecordingState::Running) {
            if interrupted() {
                job = session.stop_recording(job.id)?;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
            job = session.recording(job.id)?;
        }
        if let RecordingState::Failed(error) = job.state {
            return Err(error.into());
        }
        self.print_stats(job.stats, out)
    }

    fn print_stats(
        &self,
        stats: verlet_recording::Stats,
        out: &mut impl Write,
    ) -> Result<(), CliError> {
        if self.json {
            writeln!(
                out,
                "{}",
                json!({"file":self.output.to_string_lossy(),"streams":stats.streams,"samples":stats.samples.to_string(),"missing":stats.missing.to_string()})
            )?;
        } else {
            writeln!(
                out,
                "{} · {} streams · {} samples · {} missing",
                self.output.display(),
                stats.streams,
                stats.samples,
                stats.missing
            )?;
        }
        Ok(())
    }
}

#[derive(Debug, clap::Args)]
pub(super) struct Recordings {
    /// Session ID from `verlet attach` or `verlet sessions`
    #[arg(long)]
    session: SessionId,
    /// Show a single writer and its current counts
    #[arg(long, value_name = "JOB", conflicts_with = "stop")]
    status: Option<Uuid>,
    /// Stop a writer and wait for the MCAP footer
    #[arg(long, value_name = "JOB")]
    stop: Option<Uuid>,
    /// Print a JSON object for one job, or an array for a list
    #[arg(long)]
    json: bool,
}

impl Recordings {
    pub(super) fn run(&self, out: &mut impl Write) -> Result<(), CliError> {
        let session = super::service::open(self.session)?;
        if let Some(id) = self.stop {
            return print_job(self.session, &session.stop_recording(id)?, self.json, out);
        }
        if let Some(id) = self.status {
            return print_job(self.session, &session.recording(id)?, self.json, out);
        }
        let jobs = session.recordings()?;
        if self.json {
            let rows: Vec<_> = jobs.iter().map(|job| job_json(self.session, job)).collect();
            writeln!(out, "{}", json!(rows))?;
        } else {
            for job in jobs {
                print_job(self.session, &job, false, out)?;
            }
        }
        Ok(())
    }
}

pub(super) fn state_name(job: &RecordingJob) -> &'static str {
    match job.state {
        RecordingState::Running => "running",
        RecordingState::Complete => "complete",
        RecordingState::Failed(_) => "failed",
    }
}

pub(super) fn job_json(id: SessionId, job: &RecordingJob) -> serde_json::Value {
    let mut row = json!({
        "session": id.to_string(), "job": job.id.to_string(), "file": job.file,
        "state": state_name(job), "streams": job.stats.streams,
        "samples": job.stats.samples.to_string(), "missing": job.stats.missing.to_string()
    });
    if let RecordingState::Failed(e) = &job.state {
        row["error"] = json!({"code": e.code(), "message": e.message()});
    }
    row
}

pub(super) fn print_job(
    id: SessionId,
    job: &RecordingJob,
    json: bool,
    out: &mut impl Write,
) -> Result<(), CliError> {
    if json {
        writeln!(out, "{}", job_json(id, job))?;
    } else {
        write!(
            out,
            "{}  {}  {} · {} streams · {} samples · {} missing",
            job.id,
            state_name(job),
            job.file,
            job.stats.streams,
            job.stats.samples,
            job.stats.missing
        )?;
        if let RecordingState::Failed(e) = &job.state {
            write!(out, " · {} ({})", e, e.code())?;
        }
        writeln!(out)?;
    }
    Ok(())
}

/// A new background job, with the commands that follow it up.
pub(super) fn print_started(
    id: SessionId,
    job: &RecordingJob,
    json: bool,
    out: &mut impl Write,
) -> Result<(), CliError> {
    print_job(id, job, json, out)?;
    if !json {
        writeln!(out, "Check: verlet status --job {}", job.id)?;
        writeln!(
            out,
            "Stop:  verlet recordings --session {id} --stop {}",
            job.id
        )?;
    }
    Ok(())
}

fn interrupted() -> bool {
    INTERRUPTED.load(Ordering::Relaxed)
}

#[derive(Debug, clap::Args)]
pub(super) struct Trace {
    /// Existing serial session, instead of --serial PORT
    #[arg(long, value_name = "ID")]
    pub session: Option<SessionId>,
    /// New MCAP file to create on this machine
    #[arg(short, long, value_name = "FILE")]
    pub output: PathBuf,
    /// Stop after this many milliseconds of host time (default until Ctrl-C)
    #[arg(long, value_name = "MS")]
    duration_ms: Option<NonZeroU64>,
    /// Print the final event, label and loss counts as JSON
    #[arg(long)]
    json: bool,
}

impl Trace {
    pub(super) fn run(
        &self,
        session: &verlet_daemon::Session,
        out: &mut impl Write,
    ) -> Result<(), CliError> {
        use verlet_recording::{TraceRecord, TraceWriter};

        let mut trace = session.trace()?;
        let start = Instant::now();
        let duration = self.duration_ms.map(|ms| Duration::from_millis(ms.get()));
        // Firmware without a profiler rejects the first request. Wait for
        // that reply before creating the file.
        let mut batch = trace.read()?;
        let mut writer = TraceWriter::create(&self.output, session.target().id.as_str())?;
        loop {
            let idle = batch.is_empty();
            for record in batch {
                let result = match record {
                    TraceRecord::Event(event) => writer.event(event),
                    TraceRecord::Task(task) => writer.task(task.info()),
                };
                if let Err(error) = result {
                    if matches!(error, verlet_recording::Error::Limit) {
                        writer.finish()?;
                    }
                    return Err(error.into());
                }
            }
            writer.flush()?;
            if idle {
                std::thread::sleep(Duration::from_millis(5));
            }
            if interrupted() || duration.is_some_and(|d| start.elapsed() >= d) {
                break;
            }
            batch = match trace.read() {
                Ok(records) => records,
                Err(error) => {
                    writer.finish_with_failure(error.code(), error.message())?;
                    return Err(error.into());
                }
            };
        }
        let stats = writer.finish()?;
        if self.json {
            writeln!(
                out,
                "{}",
                json!({
                    "file": self.output.to_string_lossy(),
                    "events": stats.events.to_string(),
                    "labels": stats.tasks.to_string(),
                    "lost": stats.lost.to_string()
                })
            )?;
        } else {
            writeln!(
                out,
                "{} events, {} labels, {} lost in {}",
                stats.events,
                stats.tasks,
                stats.lost,
                self.output.display()
            )?;
        }
        Ok(())
    }
}

#[derive(Debug, clap::Args)]
pub(super) struct Replay {
    file: PathBuf,
    /// Summarize all signal streams without replay delays
    #[arg(long, conflicts_with_all=["tasks","diagnostics","from_ms","speed","instant","count","jsonl"])]
    summary: bool,
    /// Print the summary as JSON
    #[arg(long, requires = "summary")]
    json: bool,
    /// Choose task events in a recording that also holds signal watches
    #[arg(long)]
    tasks: bool,
    /// Show only recorded fault status, core captures and stack traces
    #[arg(long, conflicts_with = "tasks")]
    diagnostics: bool,
    /// Start at this offset on the recorder clock
    #[arg(long, default_value_t = 0)]
    from_ms: u64,
    /// Playback multiplier, from 0.01 to 100
    #[arg(long, default_value_t = 1.)]
    speed: f64,
    /// Print without waiting between events
    #[arg(long, conflicts_with = "speed")]
    instant: bool,
    /// Limit the total number of events
    #[arg(long)]
    count: Option<NonZeroU64>,
    /// Print stream declarations and events as JSON Lines
    #[arg(long)]
    jsonl: bool,
}

impl Replay {
    fn replay_tasks(
        &self,
        trace: &verlet_recording::Trace,
        from: u64,
        wait: impl Fn(u64) -> bool,
        out: &mut impl Write,
    ) -> Result<(), CliError> {
        if self.jsonl {
            writeln!(out, "{}", json!({"kind":"trace", "target":trace.target()}))?;
        } else {
            writeln!(out, "Task trace · {}", trace.target())?;
        }
        out.flush()?;
        let mut count = 0;
        for (elapsed, records) in trace.batches_from(from) {
            if !wait(elapsed) {
                return Ok(());
            }
            for record in records {
                output::write_trace_record(out, record, elapsed, self.jsonl)?;
                if matches!(record, verlet_recording::TraceRecord::Event(_)) {
                    count += 1;
                    if self.count.is_some_and(|n| count >= n.get()) {
                        return Ok(out.flush()?);
                    }
                }
            }
            out.flush()?;
        }
        if let Some((code, message)) = trace.failure() {
            if self.jsonl {
                writeln!(
                    out,
                    "{}",
                    json!({"kind":"failure","code":code,"message":message})
                )?;
            } else {
                writeln!(out, "{code} · {message}")?;
            }
        }
        Ok(())
    }

    fn diagnostic(&self, out: &mut impl Write, item: &RecordedDiagnostic) -> Result<(), CliError> {
        let elapsed = item.elapsed_us;
        if self.jsonl {
            let mut row = match &item.kind {
                DiagnosticRecord::Missed { count } => json!({
                    "kind":"missed_diagnostics", "count":count.to_string()
                }),
                DiagnosticRecord::Capture(d) => {
                    // Keep the nested report identical to the live inspection result.
                    let mut report = super::inspect::diagnostic_json(d);
                    if d.simulated {
                        report["mock"] = json!(true);
                    }
                    json!({
                        "kind":"diagnostic", "report": report,
                        "started_us":d.started_us.to_string(),
                        "finished_us":d.finished_us.map(|v| v.to_string()),
                    })
                }
            };
            row["elapsed_us"] = json!(elapsed.to_string());
            row["sequence"] = json!(item.sequence.to_string());
            writeln!(out, "{row}")?;
        } else {
            write!(
                out,
                "[{}.{:06} s] ",
                elapsed / 1_000_000,
                elapsed % 1_000_000
            )?;
            match &item.kind {
                DiagnosticRecord::Missed { count } => {
                    writeln!(out, "{count} diagnostic captures missed")?
                }
                DiagnosticRecord::Capture(d) => {
                    let label = if d.simulated {
                        "Simulated board · "
                    } else {
                        ""
                    };
                    writeln!(
                        out,
                        "{label}Diagnostic #{}",
                        item.sequence.saturating_add(1)
                    )?;
                    super::inspect::write_diagnostic(out, d, false)?;
                }
            }
        }
        Ok(out.flush()?)
    }

    fn change(&self, out: &mut impl Write, change: &Change) -> Result<(), CliError> {
        if self.jsonl {
            writeln!(out, "{}", output::change_json(change))?;
        } else {
            output::write_change(out, change)?;
        }
        Ok(out.flush()?)
    }

    pub(super) fn run(&self, out: &mut impl Write) -> Result<(), CliError> {
        if !(0.01..=100.).contains(&self.speed) {
            return Err(CliError::Arguments("speed must be between 0.01 and 100"));
        }
        let mut file = std::io::BufReader::new(std::fs::File::open(&self.file)?);
        if self.summary {
            return super::summary::print(file, self.json, out);
        }
        verlet_recording::summary::check_finalized(&mut file)?;
        let recording = if self.tasks {
            Recording::trace_from_reader(file)?
        } else {
            Recording::any_from_reader(file)?
        };
        let from = self.from_ms.saturating_mul(1000);
        if from > recording.duration_us() {
            return Err(CliError::Arguments("offset exceeds recording duration"));
        }
        let start = Instant::now();
        // Returns false once interrupted.
        let wait = |elapsed_us: u64| {
            if !self.instant {
                let due = Duration::from_micros(elapsed_us - from).div_f64(self.speed);
                while let Some(delay) = due.checked_sub(start.elapsed()) {
                    if interrupted() {
                        return false;
                    }
                    std::thread::sleep(delay.min(Duration::from_millis(50)));
                }
            }
            !interrupted()
        };
        let mut diagnostics = recording
            .diagnostics()
            .iter()
            .filter(|d| d.elapsed_us >= from)
            .peekable();
        if self.diagnostics {
            for (i, item) in diagnostics.enumerate() {
                if self.count.is_some_and(|n| i as u64 >= n.get()) || !wait(item.elapsed_us) {
                    break;
                }
                self.diagnostic(out, item)?;
            }
            return Ok(());
        }
        if let Some(trace) = recording.trace()
            && (self.tasks || recording.streams().is_empty())
        {
            return self.replay_tasks(trace, from, wait, out);
        }
        if recording.streams().is_empty()
            && let Some(log) = recording.observer()
        {
            let mut left = self.count.map_or(u64::MAX, NonZeroU64::get);
            for (elapsed, page) in &log.pages()[log.pages().partition_point(|(t, _)| *t < from)..] {
                if !wait(*elapsed) {
                    return Ok(());
                }
                let mut page = page.clone();
                page.events
                    .truncate(usize::try_from(left).unwrap_or(usize::MAX));
                left -= page.events.len() as u64;
                if self.jsonl {
                    let mut row = crate::can::page(&log.id, &page);
                    row["elapsed_us"] = json!(elapsed.to_string());
                    writeln!(out, "{row}")?;
                } else {
                    crate::can::human(out, &log.id, page.stats, Some(&page), false)?;
                }
                out.flush()?;
                if left == 0 {
                    return Ok(());
                }
            }
            if let Some(error) = &log.failure {
                if self.jsonl {
                    writeln!(out, "{}", json!({"kind":"failure","message":error}))?;
                } else {
                    writeln!(out, "Capture ended with {error}")?;
                }
            }
            return Ok(());
        }
        for (index, s) in recording.streams().iter().enumerate() {
            if self.jsonl {
                for line in output::replay_header(index, s) {
                    writeln!(out, "{line}")?;
                }
            } else {
                writeln!(
                    out,
                    "[{}] {} · {} · {} Hz · {} via {} · {} clock",
                    index + 1,
                    s.id,
                    s.descriptor.ty,
                    s.rate_hz,
                    s.acquisition,
                    s.binding,
                    s.clock
                )?;
            }
        }
        if self.jsonl
            && let Some(t) = recording.trigger()
        {
            let selection = verlet_recording::wire::selection(t.selection.clone())
                .map_err(verlet_recording::Error::from)?;
            let mut row = json!({
                "kind":"trigger","cause":t.cause,"stream":t.stream+1,
                "select":output::selection_json(&selection),"slope":t.slope,
                "level":t.level,"hysteresis":t.hysteresis,
                "before_us":t.before_us.to_string(),"after_us":t.after_us.to_string(),
                "history_us":t.history_us.to_string(),"history_limited":t.history_limited
            });
            for (key, value) in [
                ("sequence", t.sequence),
                ("time_us", t.time_us),
                ("previous_us", t.previous_us),
            ] {
                if let Some(n) = value {
                    row[key] = json!(n.to_string());
                }
            }
            writeln!(out, "{row}")?;
        }
        out.flush()?;
        let events = recording.seek(from);
        let first = recording.seek(0).len() - events.len();
        // Both journals use the number of preceding signal events as their position.
        // For entries between the same two samples, use recorder receipt time.
        let mut changes = recording
            .changes()
            .iter()
            .filter(|c| c.elapsed_us >= from)
            .peekable();
        let mut journals = |out: &mut _, position| -> Result<bool, CliError> {
            loop {
                let write = changes.peek().map(|c| (c.position, c.elapsed_us));
                let capture = diagnostics.peek().map(|d| (d.position, d.elapsed_us));
                match (write, capture) {
                    (Some(key), other) if key.0 <= position && other.is_none_or(|k| key <= k) => {
                        if !wait(key.1) {
                            return Ok(false);
                        }
                        self.change(out, changes.next().expect("peeked change"))?;
                    }
                    (_, Some((at, elapsed))) if at <= position => {
                        if !wait(elapsed) {
                            return Ok(false);
                        }
                        self.diagnostic(out, diagnostics.next().expect("peeked diagnostic"))?;
                    }
                    _ => return Ok(true),
                }
            }
        };
        for (i, e) in events.iter().enumerate() {
            if self.count.is_some_and(|n| i as u64 >= n.get()) || !journals(out, first + i)? {
                return Ok(());
            }
            if !wait(e.elapsed_us) {
                return Ok(());
            }
            if self.jsonl {
                let mut row = output::event_json(&e.observation);
                row["stream"] = json!(e.stream + 1);
                row["elapsed_us"] = json!(e.elapsed_us.to_string());
                writeln!(out, "{row}")?;
            } else {
                write!(out, "[{}] ", e.stream + 1)?;
                output::write_event(
                    out,
                    &e.observation,
                    &recording.streams()[e.stream].descriptor,
                    None,
                )?;
            }
            out.flush()?;
        }
        if !journals(out, usize::MAX)? {
            return Ok(());
        }
        if recording.unrecognized() > 0 {
            if self.jsonl {
                writeln!(
                    out,
                    "{}",
                    json!({"kind":"unrecognized","count":recording.unrecognized().to_string()})
                )?;
            } else {
                writeln!(
                    out,
                    "{} unrecognized events skipped",
                    recording.unrecognized()
                )?;
            }
        }
        for (i, s) in recording.streams().iter().enumerate() {
            if let Some((code, message)) = &s.failure {
                if self.jsonl {
                    writeln!(
                        out,
                        "{}",
                        json!({"kind":"failure","stream":i+1,"code":code,"message":message})
                    )?;
                } else {
                    writeln!(out, "[{}] {code} · {message}", i + 1)?;
                }
            }
        }
        Ok(())
    }
}
