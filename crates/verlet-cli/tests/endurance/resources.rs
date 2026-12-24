//! What the operating system reports about one process.

use std::time::Duration;

use serde_json::{Value, json};

/// Whether this platform must produce measurements.
pub const SUPPORTED: bool = cfg!(any(target_os = "macos", target_os = "linux"));

#[derive(Debug, Clone, Copy)]
pub struct Usage {
    pub at: Duration,
    pub rss_kib: u64,
    pub threads: u64,
    pub files: u64,
    pub cpu: Duration,
}

impl Usage {
    pub fn json(&self) -> Value {
        json!({
            "at_s": self.at.as_secs(),
            "rss_kib": self.rss_kib,
            "threads": self.threads,
            "open_files": self.files,
            "cpu_ms": self.cpu.as_millis() as u64,
        })
    }

    #[cfg(target_os = "linux")]
    pub fn of(pid: u32, at: Duration) -> Option<Self> {
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        let field = |name: &str| {
            let line = status.lines().find_map(|l| l.strip_prefix(name))?;
            line.split_whitespace().next()?.parse().ok()
        };
        // Skip the process name, which can contain spaces. User and system
        // time are fields 14 and 15, in ticks of 10 ms.
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let ticks: u64 = stat
            .rsplit_once(')')?
            .1
            .split_whitespace()
            .skip(11)
            .take(2)
            .map(|n| n.parse::<u64>().ok())
            .sum::<Option<u64>>()?;
        Some(Self {
            at,
            rss_kib: field("VmRSS:")?,
            threads: field("Threads:")?,
            files: std::fs::read_dir(format!("/proc/{pid}/fd")).ok()?.count() as u64,
            cpu: Duration::from_millis(ticks * 10),
        })
    }

    #[cfg(target_os = "macos")]
    pub fn of(pid: u32, at: Duration) -> Option<Self> {
        let run = |program: &str, args: &[&str]| {
            let output = std::process::Command::new(program)
                .args(args)
                .arg(pid.to_string())
                .output()
                .ok()?;
            String::from_utf8(output.stdout).ok()
        };
        let process = run("/bin/ps", &["-o", "rss=,time=", "-p"])?;
        let mut fields = process.split_whitespace();
        let rss_kib = fields.next()?.parse().ok()?;
        // Hours and minutes come first, as in 1:02:03.45.
        let cpu = fields.next()?.split(':').try_fold(0.0, |total, part| {
            part.parse::<f64>().ok().map(|n| total * 60.0 + n)
        })?;
        // One header line, then one line for each thread.
        let threads = run("/bin/ps", &["-M", "-p"])?.lines().count() as u64;
        let open = run("/usr/sbin/lsof", &["-nP", "-a", "-d", "0-65535", "-p"])?;
        Some(Self {
            at,
            rss_kib,
            threads: threads.checked_sub(1)?,
            files: (open.lines().count() as u64).checked_sub(1)?,
            cpu: Duration::from_secs_f64(cpu),
        })
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    pub fn of(_: u32, _: Duration) -> Option<Self> {
        None
    }
}
