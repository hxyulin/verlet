//! One read-only view of the shared service: its sessions, and whether their
//! recordings advance.

use std::io::Write;
use std::time::{Duration, Instant};

use serde_json::{Value as Json, json};
use verlet_daemon::{Client, Overview, RecordingState, RecordingStatus, SessionId, Uuid};

use super::{CliError, capture, service};

const POLL: Duration = Duration::from_millis(100);

#[derive(Debug, clap::Args)]
pub(super) struct Status {
    /// Show only this session and its recordings
    #[arg(long, value_name = "ID")]
    session: Option<SessionId>,
    /// Show only this recording
    #[arg(long, value_name = "JOB", conflicts_with = "session")]
    job: Option<Uuid>,
    /// Wait for the first sample of the recording, or for its end
    #[arg(long, value_enum, requires = "job")]
    wait: Option<Wait>,
    /// Give up waiting after this many milliseconds
    #[arg(long, value_name = "MS", default_value_t = 10_000, requires = "wait")]
    timeout_ms: u64,
    /// Print a JSON object
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum Wait {
    Data,
    End,
}

/// Why a wait is over, if it is.
fn outcome(wait: Wait, r: &RecordingStatus) -> Option<Result<(), CliError>> {
    match (&r.job.state, wait) {
        (_, Wait::Data) if r.job.stats.samples > 0 => Some(Ok(())),
        (RecordingState::Running, _) => None,
        (RecordingState::Failed(e), _) => Some(Err(e.clone().into())),
        (RecordingState::Complete, Wait::End) => Some(Ok(())),
        (RecordingState::Complete, Wait::Data) => Some(Err(CliError::Edit(
            "no_data",
            "the recording ended without a sample".into(),
        ))),
    }
}

impl Status {
    pub(super) fn run(&self, out: &mut impl Write) -> Result<(), CliError> {
        let Some(client) = service::running()? else {
            if let Some(id) = self.session {
                return Err(service::running_without(id));
            }
            if let Some(job) = self.job {
                return Err(unknown(job));
            }
            if self.json {
                let none = json!({"daemon_running": false, "sessions": [], "recordings": []});
                writeln!(out, "{none}")?;
            } else {
                writeln!(out, "The shared service is not running")?;
            }
            return Ok(());
        };
        let (all, result) = match (self.job, self.wait) {
            (Some(job), Some(wait)) => self.wait(&client, job, wait)?,
            _ => (self.query(&client)?, Ok(())),
        };
        // Report what is known even if the wait failed.
        self.print(&all, out)?;
        out.flush()?;
        result
    }

    fn query(&self, client: &Client) -> Result<Overview, CliError> {
        let mut all = overview(client)?;
        if let Some(id) = self.session {
            all.sessions.retain(|s| s.id == id);
            all.recordings.retain(|r| r.session == id);
            if all.sessions.is_empty() && all.recordings.is_empty() {
                return Err(service::running_without(id));
            }
        }
        if let Some(job) = self.job {
            all.recordings.retain(|r| r.job.id == job);
            let recording = all.recordings.first().ok_or_else(|| unknown(job))?;
            all.sessions.retain(|s| s.id == recording.session);
        }
        Ok(all)
    }

    fn wait(
        &self,
        client: &Client,
        job: Uuid,
        wait: Wait,
    ) -> Result<(Overview, Result<(), CliError>), CliError> {
        let start = Instant::now();
        let limit = Duration::from_millis(self.timeout_ms);
        loop {
            let all = self.query(client)?;
            let recording = all.recordings.first().ok_or_else(|| unknown(job))?;
            if let Some(result) = outcome(wait, recording) {
                return Ok((all, result));
            }
            let left = limit.saturating_sub(start.elapsed());
            if left.is_zero() {
                let what = match wait {
                    Wait::Data => "recorded no sample",
                    Wait::End => "did not end",
                };
                let message = format!("the recording {what} within {} ms", self.timeout_ms);
                return Ok((all, Err(CliError::Edit("timeout", message))));
            }
            std::thread::sleep(left.min(POLL));
        }
    }

    fn print(&self, all: &Overview, out: &mut impl Write) -> Result<(), CliError> {
        let state = |r: &RecordingStatus| session_state(all, r);
        if self.json {
            let recordings: Vec<_> = all
                .recordings
                .iter()
                .map(|r| recording_json(r, &state(r)))
                .collect();
            let object = json!({
                "daemon_running": true,
                "sessions": service::rows(&all.sessions),
                "recordings": recordings,
            });
            writeln!(out, "{object}")?;
            return Ok(());
        }
        if all.sessions.is_empty() && all.recordings.is_empty() {
            writeln!(out, "No shared sessions or recordings")?;
        }
        for s in &all.sessions {
            writeln!(out, "{}  {}  {}", s.id, s.target.id, s.state)?;
        }
        for r in &all.recordings {
            capture::print_job(r.session, &r.job, false, out)?;
            write!(out, "  session {} {}", r.session, state(r))?;
            match (r.ended_age, r.last_sample_age) {
                (Some(age), _) => write!(out, " · ended {} ago", seconds(age))?,
                (None, Some(age)) => write!(out, " · last sample {} ago", seconds(age))?,
                (None, None) => write!(out, " · no sample in {}", seconds(r.elapsed))?,
            }
            if let Some(reason) = &r.stop_reason {
                write!(out, " · {reason}")?;
            }
            writeln!(out)?;
        }
        Ok(())
    }
}

/// One recording and the state of its session.
pub(super) fn find(client: &Client, job: Uuid) -> Result<(RecordingStatus, Json), CliError> {
    let all = overview(client)?;
    let recording = all.recordings.iter().find(|r| r.job.id == job);
    let recording = recording.ok_or_else(|| unknown(job))?;
    let row = recording_json(recording, &session_state(&all, recording));
    Ok((recording.clone(), row))
}

fn session_state(all: &Overview, r: &RecordingStatus) -> String {
    let session = all.sessions.iter().find(|s| s.id == r.session);
    session.map_or_else(|| "ended".into(), |s| s.state.to_string())
}

fn overview(client: &Client) -> Result<Overview, CliError> {
    client.overview().map_err(|e| match e.code() {
        "unsupported_request" => CliError::Edit(
            "unsupported_request",
            "the running service predates this command. Use 'verlet recordings --session ID'"
                .into(),
        ),
        _ => e.into(),
    })
}

pub(super) fn unknown(job: Uuid) -> CliError {
    CliError::Edit(
        "unknown_recording",
        format!(
            "the shared service has no recording {job}. It can have restarted. \
             Check the file with 'verlet replay FILE --summary'"
        ),
    )
}

fn seconds(age: Duration) -> String {
    format!("{:.1} s", age.as_secs_f64())
}

fn recording_json(r: &RecordingStatus, session: &str) -> Json {
    let millis = |d: Duration| json!(d.as_millis() as u64);
    let mut row = capture::job_json(r.session, &r.job);
    row["session_state"] = json!(session);
    row["elapsed_ms"] = millis(r.elapsed);
    row["last_sample_age_ms"] = json!(r.last_sample_age.map(millis));
    row["ended_age_ms"] = json!(r.ended_age.map(millis));
    row["stop_reason"] = json!(r.stop_reason);
    row
}
