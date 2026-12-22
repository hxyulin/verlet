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
use verlet_recording::{Capture, Change, Recording, Request};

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
    /// Print final counts or the new background job as JSON
    #[arg(long)]
    json: bool,
}

impl Record {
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
        print_job(id, &job, self.json, out)
    }

    pub(super) fn run(
        &self,
        session: &Session,
        origins: &Origins,
        out: &mut impl Write,
    ) -> Result<(), CliError> {
        let stats = Capture::subscribe(session, self.requests(origins))?.write(
            &self.output,
            self.count,
            interrupted,
        )?;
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

fn state_name(job: &RecordingJob) -> &'static str {
    match job.state {
        RecordingState::Running => "running",
        RecordingState::Complete => "complete",
        RecordingState::Failed(_) => "failed",
    }
}

fn job_json(id: SessionId, job: &RecordingJob) -> serde_json::Value {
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

fn print_job(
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

fn interrupted() -> bool {
    INTERRUPTED.load(Ordering::Relaxed)
}

#[derive(Debug, clap::Args)]
pub(super) struct Replay {
    file: PathBuf,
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
        let recording = Recording::open(&self.file)?;
        let from = self.from_ms.saturating_mul(1000);
        if from > recording.duration_us() {
            return Err(CliError::Arguments("offset exceeds recording duration"));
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
        out.flush()?;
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
        let events = recording.seek(from);
        let first = recording.seek(0).len() - events.len();
        // Recorded writes print in file order. Replay has no session to send them to.
        let mut changes = recording
            .changes()
            .iter()
            .filter(|c| c.elapsed_us >= from)
            .peekable();
        for (i, e) in events.iter().enumerate() {
            if self.count.is_some_and(|n| i as u64 >= n.get()) {
                return Ok(());
            }
            while let Some(c) = changes.next_if(|c| c.position <= first + i) {
                if !wait(c.elapsed_us) {
                    return Ok(());
                }
                self.change(out, c)?;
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
                )?;
            }
            out.flush()?;
        }
        for c in changes {
            if !wait(c.elapsed_us) {
                return Ok(());
            }
            self.change(out, c)?;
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
