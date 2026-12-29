//! Two small records per endpoint. Only the winner of bind may rotate them.
use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::path::Path;

use crate::{BUILD, Endpoint, Uuid, pb::request::Body};

/// The most recent daemon that stopped serving this endpoint.
#[derive(Debug)]
pub struct PreviousDaemon {
    /// Identity carried by the old session IDs.
    pub instance: Uuid,
    /// Build reported in the handshake.
    pub version: String,
    /// Last request received, without arguments.
    pub last_operation: String,
    /// Unknown if the daemon never recorded a clean exit.
    pub exit_reason: String,
}

impl Endpoint {
    /// Read the last exit without starting a daemon.
    pub fn previous_daemon(&self) -> Option<PreviousDaemon> {
        previous(&verlet_inspect::endpoint::log_path(self.name()).ok()?)
    }
}

fn previous(path: &Path) -> Option<PreviousDaemon> {
    let file = File::open(path).ok()?;
    let record = match file.try_lock_shared() {
        Ok(()) => file,
        Err(fs::TryLockError::WouldBlock) => File::open(path.with_extension("previous")).ok()?,
        Err(_) => return None,
    };
    let mut text = String::new();
    record.take(256).read_to_string(&mut text).ok()?;
    let mut fields = text.split_whitespace();
    Some(PreviousDaemon {
        instance: fields.next()?.parse().ok()?,
        version: fields.next()?.into(),
        last_operation: fields.next()?.into(),
        exit_reason: fields.next()?.into(),
    })
}

pub(crate) struct Log {
    file: File,
    instance: Uuid,
    last: &'static str,
}

impl Log {
    pub fn start(endpoint: &Endpoint, instance: Uuid) -> Option<Self> {
        // Embedded test servers with arbitrary names don't leave files behind.
        if *endpoint != Endpoint::from_env() {
            return None;
        }
        Self::create(
            &verlet_inspect::endpoint::log_path(endpoint.name()).ok()?,
            instance,
        )
        .ok()
    }

    fn create(path: &Path, instance: Uuid) -> io::Result<Self> {
        match fs::rename(path, path.with_extension("previous")) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let file = File::create_new(path)?;
        file.try_lock()?;
        let mut log = Self {
            file,
            instance,
            last: "startup",
        };
        log.update("unknown")?;
        Ok(log)
    }

    // Overwrite a fixed width record. An abrupt exit leaves the reason unknown.
    pub fn update(&mut self, reason: &str) -> io::Result<()> {
        self.file.rewind()?;
        let line = format!("{} {BUILD} {:24} {reason:12}\n", self.instance, self.last);
        self.file.write_all(line.as_bytes())
    }

    pub fn received(&mut self, body: &Body) {
        let operation = match body {
            Body::Sessions(_) => "sessions",
            Body::Overview(_) => "overview",
            Body::Attach(_) => "attach",
            Body::Detach(_) => "detach",
            Body::Open(_) => "open",
            Body::Close(_) => "close",
            Body::Catalog(_) => "catalog",
            Body::Read(_) => "read",
            Body::ReadMany(_) => "read_many",
            Body::Watch(_) => "watch",
            Body::Unwatch(_) => "unwatch",
            Body::Diagnostics(_) => "diagnostics",
            Body::Status(_) => "status",
            Body::LinkedRecording(_) => "linked_recording",
            Body::AddProbeSignals(_) => "add_probe_signals",
            Body::AddRamEdits(_) => "add_ram_edits",
            Body::Write(_) => "write",
            Body::Invoke(_) => "invoke",
            Body::Replace(_) => "replace",
            Body::Parameter(_) => "parameter",
            Body::Permit(_) => "permit",
            Body::Journal(_) => "journal",
            Body::PollJournal(_) => "poll_journal",
            Body::Release(_) => "release",
            Body::OpenTrace(_) => "open_trace",
            Body::ReadTrace(_) => "read_trace",
            Body::ReadRtt(_) => "read_rtt",
            Body::ReadSerial(_) => "read_serial",
            Body::ReadCanStats(_) => "read_can_stats",
            Body::ReadCan(_) => "read_can",
            Body::ListProbes(_) => "list_probes",
            Body::ListSerialPorts(_) => "list_serial_ports",
            Body::StartRecording(_) => "start_recording",
            Body::StartCanRecording(_) => "start_can_recording",
            Body::Recordings(_) => "recordings",
            Body::StopRecording(_) => "stop_recording",
            Body::Board(_) => "board",
            Body::BoardMemory(_) => "board_memory",
            Body::BoardRegister(_) => "board_register",
            Body::BoardFaults(_) => "board_faults",
            Body::CaptureCore(_) => "capture_core",
            Body::FinishCapture(_) => "finish_capture",
            Body::ControlBoard(_) => "control_board",
            Body::StageImage(_) => "stage_image",
            Body::FlashBoard(_) | Body::FlashIdentified(_) => "flash_board",
            Body::IdentifyBoard(_) => "identify_board",
            Body::PlanImage(_) => "plan_image",
        };
        if self.last != operation {
            self.last = operation;
            let _ = self.update("unknown");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_closed_instances_are_reported_even_after_an_unclean_exit() {
        let path = std::env::temp_dir().join(format!("{}.log", Uuid::new_v4()));
        let first = Uuid::new_v4();
        let mut log = Log::create(&path, first).unwrap();
        log.received(&Body::StopRecording(Default::default()));
        assert!(previous(&path).is_none());
        drop(log);
        let second = Uuid::new_v4();
        let mut log = Log::create(&path, second).unwrap();
        let old = previous(&path).unwrap();
        assert_eq!(old.instance, first);
        assert_eq!(old.version, BUILD);
        assert_eq!(old.last_operation, "stop_recording");
        assert_eq!(old.exit_reason, "unknown");
        log.received(&Body::Detach(Default::default()));
        log.update("idle").unwrap();
        drop(log);
        let old = previous(&path).unwrap();
        assert_eq!(old.instance, second);
        assert_eq!(old.last_operation, "detach");
        assert_eq!(old.exit_reason, "idle");
        fs::remove_file(path.with_extension("previous")).unwrap();
        fs::remove_file(path).unwrap();
    }
}
