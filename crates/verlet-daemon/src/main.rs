//! `verletd`, the local Verlet session service.

use std::io;
use std::process::ExitCode;
use std::time::Duration;

use clap::Parser;
use verlet_daemon::{Endpoint, Limits, Stop, serve};

/// Share Verlet sessions between processes of this user.
///
/// Clients start the service on demand. It exits once it has had no
/// session and no connection for the idle time.
#[derive(Debug, Parser)]
#[command(version)]
struct Args {
    /// Exit after this long without a session or connection
    #[arg(long, value_name = "MS", default_value_t = 10_000)]
    idle_ms: u64,
}

fn main() -> ExitCode {
    let args = Args::parse();
    let stop = Stop::default();
    let signal = stop.clone();
    if let Err(error) = ctrlc::set_handler(move || signal.request()) {
        eprintln!("error: {error}");
        return ExitCode::FAILURE;
    }
    let limits = Limits {
        idle: Duration::from_millis(args.idle_ms),
        ..Limits::default()
    };
    match serve(&Endpoint::from_env(), limits, &stop) {
        Ok(()) => ExitCode::SUCCESS,
        // Another daemon won the start. Its clients need nothing from this one.
        Err(error) if error.kind() == io::ErrorKind::AddrInUse => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}
