//! Firmware CAN histories and direct adapter captures.
mod bus;
use crate::{CliError, INTERRUPTED};
use serde_json::{Value, json};
use std::{io::Write, path::PathBuf, sync::atomic::Ordering, time::Duration};
use verlet_core::{
    CapabilityId,
    can::{Batch, CapturedKind, Event, Stats},
};
use verlet_daemon::{Session, SessionId};
use verlet_recording::ObserverWriter;

#[derive(Debug, clap::Args)]
#[command(args_conflicts_with_subcommands = true, subcommand_negates_reqs = true)]
pub struct Args {
    #[command(subcommand)]
    bus: Option<bus::Action>,
    #[arg(long, required = true)]
    session: Option<SessionId>,
    /// Omit to list observers without reading the device
    observer: Option<CapabilityId>,
    /// Read counters only
    #[arg(long, requires = "observer", conflicts_with_all = ["cursor", "output", "limit"])]
    stats: bool,
    /// Position from the preceding page
    #[arg(long, requires = "observer")]
    cursor: Option<u64>,
    /// Events per page (1 to 256)
    #[arg(long, requires = "observer", value_parser = clap::value_parser!(u16).range(1..=256))]
    limit: Option<u16>,
    /// Follow until interrupted
    #[arg(long, requires = "observer", conflicts_with = "json")]
    follow: bool,
    /// Start a daemon recording job and return its ID
    #[arg(long, requires = "output", conflicts_with_all = ["stats", "cursor", "limit", "follow", "jsonl"])]
    background: bool,
    /// Save all returned pages to a new MCAP
    #[arg(short, long, requires = "observer", value_name = "FILE")]
    output: Option<PathBuf>,
    #[arg(long, conflicts_with = "jsonl")]
    json: bool,
    /// One JSON object per page
    #[arg(long)]
    jsonl: bool,
}

pub fn list(session: &Session) -> Value {
    let sources: Vec<_> = session
        .can()
        .into_iter()
        .flat_map(|o| o.observers())
        .map(|o| {
            json!({
                "id": o.id.as_str(),
                "instance": o.instance,
                "capacity": o.capacity,
                "payload_bytes": o.payload
            })
        })
        .collect();
    let problems: Vec<_> = session
        .can()
        .into_iter()
        .flat_map(|o| o.problems())
        .map(|p| p.to_string())
        .collect();
    json!({"kind":"can","sources":sources,"problems":problems})
}

pub fn stats(id: &CapabilityId, s: Stats) -> Value {
    json!({"observer": id.as_str(), "stats": {
        "time_us": s.time_us.to_string(),
        "coherent": s.coherent,
        "frames": s.frames.to_string(),
        "bytes": s.bytes.to_string(),
        "errors": s.errors,
        "fifo_losses": s.fifo_losses,
        "queue_drops": s.queue_drops,
        "overwrites": s.overwrites,
        "last_us": s.last_us.map(|n| n.to_string()),
        "restarts": s.restarts.to_string()
    }})
}

fn event_json(event: &Event) -> Value {
    match event {
        Event::Frame(f) => {
            let mut v = json!({
                "type": "frame",
                "sequence": f.sequence().to_string(),
                "time_us": f.time_us().to_string(),
                "id": f.id().raw(),
                "extended": f.id().is_extended(),
                "dlc": f.dlc(),
                "length": f.len(),
                "data": f.data()
            });
            match f.kind() {
                CapturedKind::Classic { remote } => {
                    v["format"] = json!("classic");
                    v["remote"] = json!(remote);
                }
                CapturedKind::Fd { brs, esi } => {
                    v["format"] = json!("fd");
                    v["brs"] = json!(brs);
                    v["esi"] = json!(esi);
                }
            }
            v
        }
        Event::Lost {
            first,
            count,
            cause,
        } => json!({
            "type": "lost", "first": first.to_string(),
            "count": count.to_string(), "cause": cause.to_string()
        }),
        Event::Restarted => json!({"type": "restarted"}),
    }
}

pub fn page(id: &CapabilityId, b: &Batch) -> Value {
    let mut row = stats(id, b.stats);
    row["position"] = json!(b.position.to_string());
    row["next"] = json!(b.next().to_string());
    row["missed"] = json!(b.missed.to_string());
    row["more"] = json!(b.more);
    row["events"] = b.events.iter().map(event_json).collect();
    row
}

impl Args {
    pub fn run(&self, out: &mut impl Write) -> Result<(), CliError> {
        if let Some(action) = &self.bus {
            return action.run(out);
        }
        let session = crate::service::open(self.session.expect("required for an observer"))?;
        let s = &session;
        let structured = self.json || self.jsonl;
        let Some(id) = &self.observer else {
            if structured {
                writeln!(out, "{}", list(s))?;
            } else if let Some(can) = s.can() {
                for o in can.observers() {
                    writeln!(
                        out,
                        "{}  {}  {} slots  {} B payload",
                        o.id,
                        o.instance.as_deref().unwrap_or("-"),
                        o.capacity,
                        o.payload
                    )?;
                }
                for p in can.problems() {
                    writeln!(out, "{p}")?;
                }
            }
            return Ok(());
        };
        let observer = s
            .can()
            .and_then(|o| o.get(id))
            .ok_or(CliError::Arguments("unknown CAN observer"))?;
        if self.background {
            let job =
                s.start_can_recording(self.output.as_ref().expect("required for background"), id)?;
            return crate::capture::print_started(s.id(), &job, self.json, out);
        }
        if self.follow {
            crate::install_interrupt_handler()?;
        }
        let mut writer = self
            .output
            .as_ref()
            .map(|p| ObserverWriter::create(p, observer))
            .transpose()?;
        let result = self.read(s, id, out, writer.as_mut(), structured);
        if let Some(w) = writer {
            w.finish(result.as_ref().err().map(ToString::to_string).as_deref())?;
        }
        result
    }

    fn read(
        &self,
        session: &Session,
        id: &CapabilityId,
        out: &mut impl Write,
        mut writer: Option<&mut ObserverWriter>,
        structured: bool,
    ) -> Result<(), CliError> {
        let mut cursor = self.cursor;
        let mut previous = None;
        loop {
            let batch = if self.stats {
                None
            } else {
                Some(session.read_can(id, cursor, self.limit.unwrap_or(256).into())?)
            };
            let s = if let Some(b) = &batch {
                if let Some(w) = writer.as_mut() {
                    w.push(b)?;
                }
                cursor = Some(b.next());
                b.stats
            } else {
                session.read_can_stats(id)?
            };
            if structured {
                writeln!(
                    out,
                    "{}",
                    batch.as_ref().map_or_else(|| stats(id, s), |b| page(id, b))
                )?;
            } else {
                // Do not scroll a quiet bus off the screen on each idle poll.
                let counters = Stats { time_us: 0, ..s };
                if previous != Some(counters)
                    || batch
                        .as_ref()
                        .is_some_and(|b| !b.events.is_empty() || b.missed != 0)
                {
                    human(out, id, s, batch.as_ref(), !self.follow)?;
                }
                previous = Some(counters);
            }
            out.flush()?;
            if !self.follow || INTERRUPTED.load(Ordering::Relaxed) {
                return Ok(());
            }
            if !batch.is_some_and(|b| b.more) {
                std::thread::sleep(Duration::from_millis(if self.stats { 250 } else { 10 }));
            }
        }
    }
}

pub fn human(
    out: &mut impl Write,
    id: &CapabilityId,
    s: Stats,
    batch: Option<&Batch>,
    cursor: bool,
) -> std::io::Result<()> {
    writeln!(
        out,
        "{id}  {} frames  {} B  {} errors  {} FIFO losses  {} queue drops  {} overwrites{}",
        s.frames,
        s.bytes,
        s.errors,
        s.fifo_losses,
        s.queue_drops,
        s.overwrites,
        if s.coherent { "" } else { " (approximate)" }
    )?;
    if let Some(b) = batch {
        if b.missed != 0 {
            writeln!(out, "{} host events expired", b.missed)?;
        }
        for event in &b.events {
            match event {
                Event::Frame(f) => writeln!(
                    out,
                    "{:>10} us  {}  {}  DLC {}  {:02X?}{}",
                    f.time_us(),
                    f.id(),
                    f.kind(),
                    f.dlc(),
                    f.data(),
                    if f.is_complete() { "" } else { " (partial)" }
                )?,
                Event::Lost {
                    first,
                    count,
                    cause,
                } => writeln!(out, "Lost {count} frames at {first} ({cause})")?,
                Event::Restarted => writeln!(out, "Firmware restarted")?,
            }
        }
        if cursor {
            writeln!(
                out,
                "Next cursor {}{}",
                b.next(),
                if b.more { " (more available)" } else { "" }
            )?;
        }
    }

    Ok(())
}
