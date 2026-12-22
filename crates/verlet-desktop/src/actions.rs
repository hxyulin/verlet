//! The owner reports what a session can do. This client adds its own access:
//! a live connection, valid inputs and a decoder. Nothing here does I/O, so
//! the view can ask every frame.
use crate::{
    Session, Tab,
    console::{Console, Format, Source},
    docking::Panel,
    tasks::Trace,
};
use verlet_core::{Availability, RTT_CHANNEL_LIMIT, RttAccess, SessionAction};
use verlet_ui::style::count;

pub const DISCONNECTED: &str = "The session is disconnected. Reconnect, then start again.";

/// The session actions of one handle, as the owner last reported them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Actions(Vec<SessionAction>);

impl From<Vec<SessionAction>> for Actions {
    fn from(actions: Vec<SessionAction>) -> Self {
        Self(actions)
    }
}

impl Actions {
    pub fn get(&self, entry: Entry) -> Option<&SessionAction> {
        self.0.iter().find(|a| Entry::of(a) == Some(entry))
    }

    pub fn has(&self, entry: Entry) -> bool {
        self.get(entry).is_some()
    }

    pub fn serial_baud(&self) -> Option<u32> {
        match self.get(Entry::Console)? {
            SessionAction::ReadSerial { baud, .. } => Some(*baud),
            _ => None,
        }
    }

    pub fn rtt(&self) -> Option<&RttAccess> {
        self.0.iter().find_map(|a| match a {
            SessionAction::ReadRttUp(access) => Some(access),
            _ => None,
        })
    }

    /// Readiness of an action. Unknown if the owner did not report it.
    pub fn readiness(&self, entry: Entry) -> Availability {
        self.get(entry)
            .map_or(Availability::Unknown, SessionAction::availability)
    }

    /// Why the owner refuses this action, if it does.
    pub fn refusal(&self, entry: Entry) -> Option<String> {
        self.readiness(entry).reason().map(str::to_owned)
    }
}

/// One row of the session map. The catalog rows lead to their own browser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    Signals,
    Parameters,
    Console,
    Tasks,
    Probe,
    Link,
    Firmware,
}

impl Entry {
    /// A newer owner can report an action that this desktop has no row for.
    fn of(action: &SessionAction) -> Option<Self> {
        Some(match action {
            SessionAction::ReadRttUp(_) | SessionAction::ReadSerial { .. } => Self::Console,
            SessionAction::StartTaskTrace(_) => Self::Tasks,
            SessionAction::InspectProbe => Self::Probe,
            SessionAction::InspectLink => Self::Link,
            SessionAction::InspectFirmware => Self::Firmware,
            _ => return None,
        })
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Signals => "Signals",
            Self::Parameters => "Parameters",
            Self::Console => "Console",
            Self::Tasks => "Tasks",
            Self::Probe => "Probe",
            Self::Link => "Link",
            Self::Firmware => "Firmware",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Signals => "map-signals",
            Self::Parameters => "map-parameters",
            Self::Console => "map-console",
            Self::Tasks => "map-tasks",
            Self::Probe => "map-probe",
            Self::Link => "map-link",
            Self::Firmware => "map-firmware",
        }
    }
}

/// What a reader's one button does now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Control {
    Start,
    Stop,
    /// Start cannot run. The text names the cause and the next step.
    Blocked(String),
}

impl Control {
    pub fn blocked(&self) -> Option<&str> {
        match self {
            Self::Blocked(reason) => Some(reason),
            Self::Start | Self::Stop => None,
        }
    }
}

/// The owner's readiness limits Start, and so do this client's inputs. A
/// reader that already runs keeps Stop, even while the owner reports its
/// resource as busy: this reader is the one holding it. An unchecked action
/// starts, because only an attempt can check it.
pub fn control(
    active: bool,
    connected: bool,
    readiness: &Availability,
    inputs: Result<(), String>,
) -> Control {
    if active {
        Control::Stop
    } else if !connected {
        Control::Blocked(DISCONNECTED.into())
    } else if let Some(reason) = readiness.reason() {
        Control::Blocked(reason.to_owned())
    } else if let Err(reason) = inputs {
        Control::Blocked(reason)
    } else {
        Control::Start
    }
}

impl Console {
    /// The up channel in the input, if the host accepts it.
    pub fn selected(&self) -> Result<u32, String> {
        self.channel
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|n| *n < RTT_CHANNEL_LIMIT)
            .ok_or_else(|| format!("Enter an up channel from 0 to {}", RTT_CHANNEL_LIMIT - 1))
    }

    /// What the owner knows about the channel in the input. An older daemon
    /// reports an address without observations. Its channels stay unchecked.
    pub fn readiness(&self, actions: &Actions) -> Availability {
        if matches!(self.source, Source::Serial { .. }) {
            return actions.readiness(Entry::Console);
        }
        match (self.selected(), actions.rtt()) {
            (Ok(channel), Some(access)) => access.channel_availability(channel),
            _ => Availability::Unknown,
        }
    }

    pub fn control(&self, connected: bool, actions: &Actions) -> Control {
        let inputs = match self.source {
            Source::Rtt { .. } => self.selected().map(|_| ()),
            Source::Serial { .. } => Ok(()),
        }
        .and_then(|_| {
            if self.loading.is_some() || self.picker.is_some() {
                Err("Wait for the ELF to load".into())
            } else if self.format == Format::Defmt && self.table.is_none() {
                Err("Choose the running firmware ELF for defmt".into())
            } else {
                Ok(())
            }
        });
        control(self.running(), connected, &self.readiness(actions), inputs)
    }
}

/// How a row reads at a glance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Plain,
    Good,
    Warn,
    Bad,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Row {
    pub entry: Entry,
    pub summary: String,
    pub tone: Tone,
}

/// The selected row in full.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Detail {
    pub lines: Vec<String>,
    /// Why the action cannot run, or why the facts are stale.
    pub refusal: Option<String>,
    /// Names the button that leads to the control.
    pub open: Option<&'static str>,
}

fn state(readiness: &Availability) -> (&'static str, Tone) {
    match readiness {
        Availability::Unknown => ("Unchecked", Tone::Plain),
        Availability::Available => ("Ready", Tone::Plain),
        Availability::Blocked(_) => ("Blocked", Tone::Warn),
        Availability::Unsupported(_) => ("Unsupported", Tone::Warn),
    }
}

/// Which row the Browser shows in full.
#[derive(Default)]
pub struct Map {
    pub show: bool,
    pub selected: Option<Entry>,
}

impl Tab {
    fn signals(&self) -> usize {
        self.work
            .nodes
            .iter()
            .filter(|n| n.signal.is_some())
            .count()
    }

    /// A timeline that is closed has no reader, so the owner's facts decide.
    pub fn trace_control(&self, actions: &Actions) -> Control {
        control(
            self.tasks.as_ref().is_some_and(Trace::running),
            self.connected,
            &actions.readiness(Entry::Tasks),
            Ok(()),
        )
    }

    /// The map in display order. An action that this route cannot provide
    /// has no row.
    pub fn session_map(&self, actions: &Actions) -> Vec<Row> {
        let row = |entry, summary: String, tone| Row {
            entry,
            summary,
            tone,
        };
        let watched = self.work.rows.iter().filter(|r| r.running()).count();
        let mut rows = vec![row(
            Entry::Signals,
            match (self.signals(), watched) {
                (0, _) => "None declared".into(),
                (n, 0) => n.to_string(),
                (n, w) => format!("{n} · {w} watched"),
            },
            Tone::Plain,
        )];
        if !self.parameters.rows.is_empty() {
            rows.push(row(
                Entry::Parameters,
                self.parameters.rows.len().to_string(),
                Tone::Plain,
            ));
        }
        if actions.has(Entry::Console) {
            // Without a control block address there is no console to open,
            // only the owner's refusal to show.
            let (state, tone) = match &self.console {
                Some(console) => match console.control(self.connected, actions) {
                    Control::Stop => ("reading", Tone::Good),
                    Control::Start => match console.readiness(actions) {
                        Availability::Available => ("ready", Tone::Plain),
                        _ => ("unchecked", Tone::Plain),
                    },
                    Control::Blocked(_) => ("blocked", Tone::Warn),
                },
                None => ("blocked", Tone::Warn),
            };
            let source = if actions.serial_baud().is_some() {
                "Serial"
            } else {
                "RTT up"
            };
            rows.push(row(Entry::Console, format!("{source} · {state}"), tone));
        }
        if actions.has(Entry::Tasks) {
            let (summary, tone) = match self.trace_control(actions) {
                Control::Stop => ("Capturing", Tone::Good),
                // A closed session blocks Start whatever the owner last reported.
                Control::Blocked(_) if !self.connected => ("Blocked", Tone::Warn),
                Control::Start | Control::Blocked(_) => state(&actions.readiness(Entry::Tasks)),
            };
            rows.push(row(Entry::Tasks, summary.into(), tone));
        }
        for entry in [Entry::Probe, Entry::Link, Entry::Firmware] {
            if !actions.has(entry) {
                continue;
            }
            let session = &self.work.session;
            let (summary, tone) = match entry {
                _ if actions.refusal(entry).is_some() => ("Blocked".into(), Tone::Warn),
                Entry::Probe => (
                    session.probe_diagnostics().map_or_else(String::new, |p| {
                        format!("{} · {} kHz", mode(p.mode), p.speed_khz)
                    }),
                    Tone::Plain,
                ),
                Entry::Link => (
                    session.link_status().map_or_else(String::new, |l| {
                        format!("{} entries · {} µs tick", l.info.entries, l.info.tick_us)
                    }),
                    Tone::Plain,
                ),
                _ => self
                    .firmware()
                    .map_or((String::new(), Tone::Plain), |f| (f.label.into(), f.tone)),
            };
            rows.push(row(entry, summary, tone));
        }
        rows
    }

    /// Everything the map knows about one row, from cached state.
    pub fn session_detail(&self, entry: Entry, actions: &Actions) -> Detail {
        let mut detail = Detail::default();
        let session = &self.work.session;
        match entry {
            Entry::Signals => match self.signals() {
                0 => detail
                    .lines
                    .push("This session declares no signals.".into()),
                n => {
                    detail.lines.push(format!(
                        "{} in this handle's catalog.",
                        count(n as u64, "signal")
                    ));
                    detail.open = Some("Browse signals");
                }
            },
            Entry::Parameters => {
                detail.lines.push(format!(
                    "{} in this handle's catalog.",
                    count(self.parameters.rows.len() as u64, "parameter")
                ));
                detail.open = Some("Open parameters");
            }
            Entry::Console => match &self.console {
                Some(console) => {
                    let control = console.control(self.connected, actions);
                    if let Source::Serial { baud } = console.source {
                        detail
                            .lines
                            .push(format!("{baud} baud · 8N1 · Receive only"));
                        detail.lines.push(
                            "The session keeps receiving while this reader is stopped.".into(),
                        );
                    } else if let Ok(channel) = console.selected() {
                        detail.lines.extend(match &control {
                            Control::Stop => Some(format!("Reading channel {channel}.")),
                            Control::Blocked(_) => None,
                            Control::Start => Some(match console.readiness(actions) {
                                Availability::Available => {
                                    format!("Channel {channel} is ready.")
                                }
                                _ => format!("Start checks channel {channel}."),
                            }),
                        });
                    }
                    detail.refusal = control.blocked().map(str::to_owned);
                    if detail.refusal.is_none() && matches!(console.source, Source::Rtt { .. }) {
                        if let Some(n) = actions.rtt().and_then(RttAccess::up_count) {
                            detail.lines.push(count(n.into(), "up channel"));
                        }
                        detail.lines.push(
                            "Readers share the stream. Reading advances the offset in target RAM."
                                .into(),
                        );
                    }
                    if !self.work.charts.document.dock.visible(Panel::Console) {
                        detail.open = Some("Open console");
                    }
                }
                None => detail.refusal = actions.refusal(entry),
            },
            Entry::Tasks => {
                detail
                    .lines
                    .push("One reader at a time. Reading consumes the scheduler events.".into());
                let control = self.trace_control(actions);
                match &control {
                    Control::Stop => detail.lines.push("This tab is capturing.".into()),
                    Control::Start if actions.readiness(entry) == Availability::Unknown => detail
                        .lines
                        .push("Unchecked until the first Start asks the firmware.".into()),
                    Control::Start | Control::Blocked(_) => {}
                }
                detail.refusal = control.blocked().map(str::to_owned);
                if session.remote().is_none() {
                    detail.refusal.get_or_insert_with(|| {
                        "The desktop reads a task trace through the Verlet service.".into()
                    });
                } else if self.tasks.is_none() {
                    detail.open = Some("Open timeline");
                }
            }
            Entry::Probe => {
                detail.refusal = actions.refusal(entry);
                if let Some(p) = session.probe_diagnostics() {
                    detail
                        .lines
                        .push(format!("{} · probe-rs {}", p.backend, p.driver.version));
                    detail.lines.push(format!(
                        "{} · {} kHz · {}",
                        mode(p.mode),
                        p.speed_khz,
                        count(p.read_errors, "read error")
                    ));
                    if self.connected && detail.refusal.is_none() {
                        detail.open = Some(if self.show_diagnostics {
                            "Hide transfer rates"
                        } else {
                            "Show transfer rates"
                        });
                    }
                }
            }
            Entry::Link => {
                detail.refusal = actions.refusal(entry);
                if let Some(link) = session.link_status() {
                    detail.lines = link_lines(&link);
                }
            }
            Entry::Firmware => {
                detail.refusal = actions.refusal(entry);
                if let Some(firmware) = self.firmware() {
                    detail.lines.push(firmware.label.into());
                    detail.lines.extend(
                        firmware
                            .detail
                            .lines()
                            .filter(|l| !l.is_empty())
                            .map(str::to_owned),
                    );
                }
            }
        }
        // A closed session keeps its last known diagnostics on display.
        if !self.connected && matches!(entry, Entry::Probe | Entry::Link | Entry::Firmware) {
            detail
                .refusal
                .get_or_insert_with(|| "Disconnected. These are the last known facts.".into());
        }
        detail
    }

    /// Runs the button that [`session_detail`](Self::session_detail) names.
    pub fn open_entry(&mut self, entry: Entry) {
        match entry {
            Entry::Signals | Entry::Parameters => {
                self.map.show = false;
                self.show_symbols = false;
                self.parameters.show = entry == Entry::Parameters;
            }
            Entry::Console => {
                if self.console.is_some() {
                    self.work.charts.document.dock.show(Panel::Console);
                }
            }
            Entry::Tasks => {
                if self.tasks.is_none() && self.work.session.remote().is_some() {
                    self.tasks = Some(Trace::default());
                }
            }
            Entry::Probe => self.show_diagnostics = !self.show_diagnostics,
            Entry::Link | Entry::Firmware => {}
        }
    }

    /// The state of the build identity check, for the status bar and the map.
    pub fn firmware(&self) -> Option<Firmware> {
        use verlet_core::{elf::hex, probe::Health};
        let status = self.work.session.firmware_status()?;
        let boot = status
            .observed
            .filter(|f| f.boot_id != 0)
            .map(|f| f.boot_id.to_string());
        let (label, tone) = match status.health {
            Health::Matched if boot.is_none() => ("Build matched · boot unknown", Tone::Warn),
            Health::Matched => ("Build matched", Tone::Good),
            Health::Unavailable => ("Waiting for heartbeat", Tone::Warn),
            Health::WrongFirmware => ("Wrong firmware", Tone::Bad),
            Health::Restarted => ("Board restarted", Tone::Bad),
            Health::Disconnected => ("Disconnected", Tone::Warn),
        };
        let path = self
            .work
            .board
            .as_deref()
            .into_iter()
            .flat_map(|b| b.origins.values())
            .filter_map(|o| o.details.as_ref())
            .filter(|d| d.identity == Some(status.expected))
            .map(|d| &d.path)
            .min()
            .map(|path| path.display().to_string())
            .unwrap_or_default();
        let confirmed = status
            .observed
            .map(|f| hex(&f.build_id))
            .unwrap_or_default();
        let last = status.last_confirmed.map_or_else(
            || "never".into(),
            |t| format!("{} ms ago", t.elapsed().as_millis()),
        );
        Some(Firmware {
            label,
            tone,
            detail: format!(
                "{path}\nExpected  {}\nConfirmed  {confirmed}\nBoot  {}\nLast confirmed  {last}",
                hex(&status.expected.build_id),
                boot.as_deref().unwrap_or("unknown")
            ),
        })
    }
}

pub struct Firmware {
    pub label: &'static str,
    pub tone: Tone,
    pub detail: String,
}

pub fn mode(mode: verlet_core::probe::AttachMode) -> &'static str {
    if mode == verlet_core::probe::AttachMode::Debug {
        "Debug"
    } else {
        "MEM-AP"
    }
}

/// Negotiated limits and counters of a firmware link.
pub fn link_lines(link: &verlet_core::link::Status) -> Vec<String> {
    let d = &link.diagnostics;
    let mut lines = vec![
        format!(
            "USART · {} entries · {} µs tick",
            link.info.entries, link.info.tick_us
        ),
        format!(
            "{} bad frames · {} stale messages",
            d.bad_frames, d.stale_messages
        ),
    ];
    if d.device_time_us.is_some() {
        let dropped = d
            .device_dropped
            .iter()
            .map(|&(_, n)| u64::from(n))
            .sum::<u64>();
        lines.push(format!(
            "Device · {} receive errors · {dropped} dropped on active streams",
            d.device_rx_errors
        ));
    }
    lines
}

impl Session {
    /// Session actions from cached owner facts. A service session reads the
    /// status that its monitor last stored, never the daemon.
    pub fn actions(&self) -> Actions {
        match self {
            Self::Local(s) => s.capability_map().actions,
            Self::Service(s) => s.status().actions(s.handle.target()),
        }
        .into()
    }

    pub fn link_status(&self) -> Option<verlet_core::link::Status> {
        match self {
            Self::Local(s) => s.link_status(),
            Self::Service(s) => s.status().link.clone(),
        }
    }
}

#[cfg(test)]
mod tests;
