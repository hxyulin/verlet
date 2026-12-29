//! Bounded, round-robin reads from independent subscriptions.
use super::{
    CliError, INTERRUPTED, SessionId, WatchArgs,
    output::{self, Stream},
};
use serde_json::json;
use std::{
    io::Write,
    num::NonZeroU64,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};
use verlet_core::{CapabilityId, Receive};

#[derive(Debug, clap::Args)]
pub(super) struct Sample {
    pub id: CapabilityId,
    #[arg(value_name = "ID")]
    pub additional: Vec<CapabilityId>,
    #[command(flatten)]
    pub options: WatchArgs,
    #[arg(long)]
    pub session: Option<SessionId>,
    /// Stop after N sample or gap events per stream
    #[arg(
        long,
        required_unless_present = "duration_ms",
        conflicts_with = "duration_ms"
    )]
    count: Option<NonZeroU64>,
    /// Stop after this many milliseconds on the host clock
    #[arg(long)]
    duration_ms: Option<NonZeroU64>,
}

impl Sample {
    pub fn run<'a, W: Stream>(
        &self,
        catalog: impl Iterator<Item = &'a CapabilityId>,
        subscribe: impl Fn(&CapabilityId) -> Result<W, CliError>,
        out: &mut impl Write,
    ) -> Result<(), CliError> {
        super::usage::validate(&self.id, &self.additional, catalog)?;
        let mut streams = std::iter::once(&self.id)
            .chain(&self.additional)
            .enumerate()
            .map(|(index, id)| Ok((index + 1, subscribe(id)?, 0u64)))
            .collect::<Result<Vec<_>, CliError>>()?;
        // Once per stream, not on every row.
        for (index, watch, _) in &streams {
            let mut row = json!({
                "kind": "stream",
                "stream": index,
                "capability": watch.capability().id.as_str(),
                "clock": watch.clock_source().to_string(),
            });
            if let Some(unit) = &watch.descriptor().unit {
                row["unit"] = json!(unit.to_string());
            }
            writeln!(out, "{row}")?;
        }
        super::install_interrupt_handler()?;
        let duration = self.duration_ms.map(|n| Duration::from_millis(n.get()));
        let start = Instant::now();
        while !streams.is_empty() && !INTERRUPTED.load(Ordering::Relaxed) {
            let mut idle = true;
            for (index, watch, seen) in &mut streams {
                if duration.is_some_and(|limit| start.elapsed() >= limit) {
                    return Ok(());
                }
                let event = match watch.next(Duration::ZERO)? {
                    Receive::TimedOut => continue,
                    Receive::Closed => {
                        return Err(verlet_core::Error::Source(
                            verlet_core::SourceError::Disconnected,
                        )
                        .into());
                    }
                    Receive::Event(event) => event,
                };
                let mut row = output::event_json(&event);
                row["stream"] = json!(*index);
                writeln!(out, "{row}")?;
                out.flush()?;
                *seen += 1;
                idle = false;
            }
            if let Some(count) = self.count {
                streams.retain(|(_, _, seen)| *seen < count.get());
            }
            if idle {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        Ok(())
    }
}
