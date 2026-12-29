//! The owner reports what a session can do. This client adds its own access:
//! a live connection, valid inputs and a decoder. Nothing here does I/O, so
//! the view can ask every frame.
use crate::{
    Session, Tab,
    console::{Console, Format, Source},
    docking::Panel,
    tasks::Trace,
};
use verlet_core::{Availability, RTT_CHANNEL_LIMIT, RttAccess, SessionAction, tree::ActionKey};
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
        self.0
            .iter()
            .find(|a| Entry::from(ActionKey::of(a)) == entry)
    }

    pub fn into_vec(self) -> Vec<SessionAction> {
        self.0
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

/// One row of the Browser's Session branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    Can,
    Console,
    Tasks,
    Probe,
    Link,
    Firmware,
}

impl From<ActionKey> for Entry {
    fn from(key: ActionKey) -> Self {
        match key {
            ActionKey::RttUp { .. } | ActionKey::Serial => Self::Console,
            ActionKey::History(verlet_core::HistoryKind::Can) => Self::Can,
            ActionKey::TaskTrace => Self::Tasks,
            ActionKey::Probe => Self::Probe,
            ActionKey::Link => Self::Link,
            ActionKey::Firmware => Self::Firmware,
        }
    }
}

/// The row name of a session action. The console names its stream.
pub fn title(key: ActionKey) -> &'static str {
    match key {
        ActionKey::RttUp { .. } => "RTT console",
        ActionKey::Serial => "Serial console",
        ActionKey::History(verlet_core::HistoryKind::Can) => "CAN",
        ActionKey::TaskTrace => "Tasks",
        ActionKey::Probe => "Probe",
        ActionKey::Link => "Link",
        ActionKey::Firmware => "Firmware",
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tone {
    #[default]
    Plain,
    Good,
    Warn,
    Bad,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub text: String,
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
        Availability::Unknown => ("unchecked", Tone::Plain),
        Availability::Available => ("ready", Tone::Plain),
        Availability::Blocked(_) => ("blocked", Tone::Warn),
        Availability::Unsupported(_) => ("unsupported", Tone::Warn),
    }
}

impl Tab {
    /// A timeline that is closed has no reader, so the owner's facts decide.
    pub fn trace_control(&self, actions: &Actions) -> Control {
        control(
            self.tasks.as_ref().is_some_and(Trace::running),
            self.connected,
            &actions.readiness(Entry::Tasks),
            Ok(()),
        )
    }

    /// The state of one session action at a glance.
    pub fn session_summary(&self, entry: Entry, actions: &Actions) -> Summary {
        let session = &self.work.session;
        let (text, tone) = match entry {
            Entry::Console => {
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
                (state.into(), tone)
            }
            Entry::Tasks => {
                let (state, tone) = match self.trace_control(actions) {
                    Control::Stop => ("capturing", Tone::Good),
                    // A closed session blocks Start whatever the owner last reported.
                    Control::Blocked(_) if !self.connected => ("blocked", Tone::Warn),
                    Control::Start | Control::Blocked(_) => state(&actions.readiness(entry)),
                };
                (state.into(), tone)
            }
            _ if actions.refusal(entry).is_some() => ("blocked".into(), Tone::Warn),
            Entry::Can if self.can.running() => ("reading".into(), Tone::Good),
            Entry::Can => (
                count(self.can.sources.len() as u64, "observer"),
                Tone::Plain,
            ),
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
            Entry::Firmware => self
                .firmware()
                .map_or((String::new(), Tone::Plain), |f| (f.label.into(), f.tone)),
        };
        Summary { text, tone }
    }

    /// Everything the owner reported about one action, from cached state.
    pub fn session_detail(&self, entry: Entry, actions: &Actions) -> Detail {
        let mut detail = Detail::default();
        let session = &self.work.session;
        match entry {
            Entry::Can => {
                detail.refusal = actions.refusal(entry);
                for o in &self.can.sources {
                    detail.lines.push(format!(
                        "{} · {}",
                        o.id,
                        if o.stores_frames() {
                            format!("{} slots · {} B payload", o.capacity, o.payload)
                        } else {
                            "counters only".into()
                        }
                    ));
                }
                if !self.work.charts.document.dock.visible(Panel::Can) {
                    detail.open = Some("Open CAN");
                }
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
            Entry::Can => self.work.charts.document.dock.show(Panel::Can),
            Entry::Probe => self.show_diagnostics = !self.show_diagnostics,
            Entry::Link | Entry::Firmware => {}
        }
    }

    /// The state of the build identity check, for the status bar and the Browser.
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
            Health::Unavailable => ("Waiting for firmware", Tone::Warn),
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
        let help = match status.health {
            Health::Unavailable => {
                "Waiting for the firmware loop counter to advance. Check that the CPU is running.\n"
            }
            Health::Matched => "The running firmware matches the selected ELF.\n",
            Health::WrongFirmware => "Open the ELF you flashed and reconnect.\n",
            Health::Restarted => "Reconnect to read values from the new boot.\n",
            Health::Disconnected => "Reconnect to check the running build.\n",
        };
        Some(Firmware {
            label,
            tone,
            detail: format!(
                "{help}{path}\nExpected  {}\nConfirmed  {confirmed}\nBoot  {}\nLast confirmed  {last}",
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
            Self::Service(_) if self.viewer() => Vec::new(),
            Self::Service(s) => s.handle.actions(&s.status()),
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
