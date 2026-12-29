//! Offline signal selection and the lifetime of desktop hardware sessions.
use crate::job;
use crate::shell::{self, FileDialog};
use crate::{Desk, Session, SessionId, Tab, Workspace, model};
use rxui::{Cx, Task};
use verlet_inspect::snapshot::ViewId;
mod declaration;
pub use declaration::{Declaration, Memory};
use std::{collections::HashMap, future::Future, path::PathBuf, sync::Arc};
use verlet_core::{
    CapabilityId, MAX_RATE_HZ, MemoryRead, MemoryType, Runtime, Selector, WatchOptions,
    elf::{ElfIndex, SymbolId, SymbolQuery, Tag},
    probe::{AttachMode, MemorySignal, ProbeEntry, ProbeSelector, SwdSpeed},
    tree::NodeRef,
};

#[cfg(not(feature = "native"))]
pub use crate::portable::*;
#[cfg(feature = "native")]
pub use verlet_core::probe::{ProbeLayout, ProbeMemory};

pub const DEFAULT_POLL_HZ: u32 = 50;

pub mod browser;
pub mod build;
pub(crate) mod table;
pub mod tools;
use crate::charts::{ChartId, SignalId, Source};
pub struct Image {
    unchanged: bool,
    pub path: PathBuf,
    index: Arc<ElfIndex>,
    pub rtt: Result<Option<u64>, String>,
    pub defmt: Result<Option<Arc<verlet_core::console::Table>>, String>,
}

impl Image {
    pub fn variant_problems(&self) -> &[String] {
        self.index.variant_problems()
    }

    pub fn check_rtt(
        &self,
        address: u64,
        expected: Option<verlet_core::Identity>,
    ) -> Result<(), String> {
        if self.rtt.clone()?.is_some_and(|a| a != address) {
            return Err("ELF control block differs from the RTT session".to_owned());
        }
        if expected.is_some() && expected != self.index.artifact().identity() {
            return Err("ELF does not match the session firmware".to_owned());
        }
        Ok(())
    }

    pub fn has_can(&self) -> bool {
        !self.index.can().observers().is_empty()
    }

    pub fn requires_identity(&self) -> bool {
        self.index.artifact().identity().is_some()
    }

    pub fn label(&self) -> String {
        let name = self.path.file_name().unwrap_or_default().to_string_lossy();
        let prefix = if self.unchanged { "Unchanged · " } else { "" };
        format!(
            "{prefix}{name} · {:.8}",
            self.index.artifact().fingerprint()
        )
    }

    pub fn firmware(&self) -> Result<&[verlet_core::elf::FirmwareCapability], String> {
        self.index.firmware().map_err(|e| e.to_string())
    }

    fn sdk_items(&self) -> Result<Vec<Item>, String> {
        let mut items = Vec::new();
        for cap in self.firmware()? {
            let Some(entry) = cap.probe_entry() else {
                continue;
            };
            let origin = self.sdk_declaration("app".into(), cap)?;
            let unit = cap
                .declaration()
                .operations
                .iter()
                .find_map(|s| s.output())
                .and_then(|d| d.unit.clone());
            let id = &cap.declaration().id;
            if items.iter().any(|other: &Item| conflict(&other.id, id)) {
                return Err(format!("Conflicting SDK path {id}"));
            }
            items.push(Item {
                id: id.clone(),
                unit,
                entry,
                origin,
                rate: DEFAULT_POLL_HZ,
            });
        }
        Ok(items)
    }

    pub fn indexed(path: PathBuf) -> Result<Self, String> {
        let bytes = crate::disk::open(&path)
            .map_err(verlet_core::elf::Error::Io)
            .and_then(verlet_core::elf::read_image_from)
            .map_err(|e| e.to_string())?;
        Self::snapshot(path, &bytes)
    }

    fn snapshot(path: PathBuf, bytes: &[u8]) -> Result<Self, String> {
        let index = Arc::new(ElfIndex::from_bytes(bytes).map_err(|e| e.to_string())?);
        // Resolve symbols and the format table from the same snapshot, even
        // if a build replaces the file before the user opens the console.
        let rtt = verlet_core::elf::rtt_address(bytes).map_err(|e| e.to_string());
        let defmt = verlet_core::console::Table::parse(bytes).map(|t| t.map(Arc::new));
        Ok(Self {
            path,
            unchanged: false,
            index,
            rtt,
            defmt,
        })
    }
}

#[derive(Clone)]
pub struct Board {
    pub rtt: Option<u64>,
    pub chip: String,
    pub selector: ProbeSelector,
    pub mode: AttachMode,
    pub image: Option<Arc<Image>>,
    pub origins: HashMap<CapabilityId, Declaration>,
    pub speed: SwdSpeed,
}

pub struct Restore {
    pub token: Arc<()>,
    pub ready: usize,
    pub total: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ConnectionPage {
    Swd,
    Serial,
    Join,
    Tools,
}

pub struct Setup {
    /// Structural edits rerender Setup. Typing only refreshes its dependent controls.
    pub revision: rxui::Value<u64>,
    pub edits: rxui::Value<u64>,
    pub build: Option<build::Form>,
    pub tools: tools::Tools,
    pub rtt: bool,
    pub rtt_reconnect: Option<SessionId>,
    pub rtt_address: String,
    pub page: ConnectionPage,
    pub serial_console: bool,
    pub port: String,
    /// The browser asks for the port, and opens it without a service.
    pub browser_port: bool,
    pub runtime_baud: String,
    pub console_baud: String,
    pub service: bool,
    pub sessions: Vec<verlet_client::SessionSummary>,
    pub join: Option<usize>,
    pub restore: Option<Restore>,
    pub rebind: Option<usize>,
    pub session: Option<SessionId>,
    pub probes: Vec<ProbeSelector>,
    /// The list is the result of a search. Opening a file does not start one.
    pub scanned: bool,
    pub selected: Option<usize>,
    pub missing_probe: Option<ProbeSelector>,
    pub speed: SwdSpeed,
    pub mode: AttachMode,
    pub chip: String,
    pub image: Option<Arc<Image>>,
    pub manual: bool,
    /// Lists every catalog signal that cannot be read, with its reason.
    pub reasons: bool,
    /// Shows the attach options that rarely change.
    pub advanced: bool,
    pub query: String,
    pub scroll: rxui::ScrollHandle,
    pub browser: browser::Browser,
    pub name: String,
    pub address: String,
    pub ty: MemoryType,
    pub unit: String,
    pub rate: String,
    pub busy: Option<Task>,
    pub error: Option<String>,
    pub picker: Option<shell::DialogTask>,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            revision: Default::default(),
            edits: Default::default(),
            build: None,
            rtt: false,
            rtt_reconnect: None,
            rtt_address: String::new(),
            page: ConnectionPage::Swd,
            tools: Default::default(),
            serial_console: false,
            port: String::new(),
            browser_port: shell::opens_ports(),
            runtime_baud: verlet_core::link::serial::DEFAULT_BAUD.to_string(),
            console_baud: verlet_core::link::serial::CONSOLE_BAUD.to_string(),
            // Without the probe driver only the service opens probes.
            service: cfg!(not(feature = "native")),
            sessions: vec![],
            join: None,
            session: None,
            restore: None,
            rebind: None,
            probes: vec![],
            scanned: false,
            selected: None,
            missing_probe: None,
            speed: SwdSpeed::Auto,
            mode: AttachMode::default(),
            chip: String::new(),
            image: None,
            manual: true,
            reasons: false,
            advanced: false,
            query: String::new(),
            scroll: rxui::ScrollHandle::new(),
            browser: browser::Browser::default(),
            name: String::new(),
            address: String::new(),
            ty: MemoryType::F32,
            unit: String::new(),
            rate: DEFAULT_POLL_HZ.to_string(),
            busy: None,
            error: None,
            picker: None,
        }
    }
}

pub fn parse_address(text: &str) -> Result<u64, String> {
    let addr = text.trim();
    match addr.strip_prefix("0x").or_else(|| addr.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16),
        None => addr.parse(),
    }
    .map_err(|_| "Enter a RAM address in decimal or hexadecimal".into())
}

impl Setup {
    fn idle(&self) -> bool {
        self.busy.is_none() && self.picker.is_none() && self.tools.editing()
    }

    fn editable(&self) -> bool {
        self.idle() && self.build.is_none()
    }

    /// Start with firmware choices. Raw RAM needs an explicit Address selection.
    pub fn for_connection(page: ConnectionPage) -> Self {
        Self {
            page,
            manual: false,
            ..Self::default()
        }
    }

    fn select_image(&mut self, image: Image) {
        self.install(Arc::new(image));
        self.name.clear();
        self.unit.clear();
    }

    pub fn clear_elf(&mut self) {
        self.image = None;
        self.rtt = false;
        self.rtt_address.clear();
        self.browser = Default::default();
        self.error = None;
        self.reasons = false;
    }

    fn finish_elf(&mut self, path: &std::path::Path, result: Result<Image, String>) {
        match result {
            Ok(image) => self.select_image(image),
            Err(error) => {
                let reload = self.image.as_ref().is_some_and(|i| i.path == path);
                if reload {
                    self.clear_elf();
                }
                let name = path
                    .file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy();
                let hint = if reload {
                    " Previous ELF removed. Reopen it after rebuilding."
                } else {
                    ""
                };
                self.error = Some(format!("Could not open {name}. {error}{hint}"));
            }
        }
    }

    pub fn baud(&self) -> &str {
        if self.serial_console {
            &self.console_baud
        } else {
            &self.runtime_baud
        }
    }

    fn serial_target(&self) -> Result<verlet_client::Attach, String> {
        let port = self.port.trim();
        if port.is_empty() {
            return Err("Enter a serial port".into());
        }
        #[cfg(unix)]
        if !std::path::Path::new(port).is_absolute() {
            return Err("Enter the full serial port path".into());
        }
        let baud = self
            .baud()
            .trim()
            .parse::<u32>()
            .map_err(|_| "Enter a positive baud rate")?;
        verlet_core::link::serial::validate(port, baud).map_err(|e| e.to_string())?;
        let target = "board"
            .parse()
            .map_err(|e: verlet_core::Error| e.to_string())?;
        let path = port.to_owned();
        Ok(if self.serial_console {
            verlet_client::Attach::SerialConsole { target, path, baud }
        } else {
            verlet_client::Attach::Serial { target, path, baud }
        })
    }

    pub(crate) fn refresh(&mut self, probes: Vec<ProbeSelector>) {
        // An empty scan between unplugging A and plugging in B must not select B.
        let previous = self
            .selected
            .and_then(|i| self.probes.get(i))
            .cloned()
            .or_else(|| self.missing_probe.take());
        self.selected = match &previous {
            Some(old) => probes.iter().position(|p| p == old),
            None => (self.probes.is_empty() && probes.len() == 1).then_some(0),
        };
        self.missing_probe = previous.filter(|_| self.selected.is_none());
        self.probes = probes;
        self.scanned = true;
    }

    pub fn rtt_symbol(&self) -> Result<Option<u64>, String> {
        self.image.as_ref().map_or(Ok(None), |i| i.rtt.clone())
    }

    pub fn toggle_options(&mut self) {
        self.advanced = !self.advanced;
        if !self.advanced {
            self.rtt_address.clear();
            if self.rtt_reconnect.is_none() && !matches!(self.rtt_symbol(), Ok(Some(_))) {
                self.rtt = false;
            }
        }
        self.error = None;
    }

    pub fn console_address(&self) -> Result<Option<u64>, String> {
        if !self.rtt {
            return Ok(None);
        }
        let symbol = self.rtt_symbol()?;
        if self.rtt_address.trim().is_empty() {
            return symbol.map(Some).ok_or_else(|| {
                if self.advanced {
                    "Enter the RTT control block address in RAM".into()
                } else {
                    "Open the running firmware ELF with a _SEGGER_RTT symbol".into()
                }
            });
        }
        if !self.advanced {
            return Err("Manual RTT addresses require advanced options".into());
        }
        let address = parse_address(&self.rtt_address)?;
        if symbol.is_some_and(|s| s != address) {
            return Err("RTT address differs from _SEGGER_RTT in the selected ELF".into());
        }
        Ok(Some(address))
    }

    fn request(&self, mut action: Action) -> Result<Request, String> {
        let rtt = self.console_address()?;
        let mut items = Vec::new();
        if matches!(action, Action::Connect | Action::Firmware) {
            if self.session.is_some() || self.restore.is_some() || self.rebind.is_some() {
                return Err("Expected a new SWD connection".into());
            }
            if let Some(image) = &self.image {
                items = image.sdk_items()?;
                if !items.is_empty() || image.has_can() {
                    action = Action::Firmware;
                }
            }
        } else if self.manual {
            let read = MemoryRead::at(parse_address(&self.address)?, self.ty);
            items.push(Item::new(
                Declaration::manual(read),
                &self.name,
                &self.unit,
                &self.rate,
                action,
            )?);
        } else {
            let image = self.image.as_ref().ok_or("Open an ELF first")?;
            if matches!(action, Action::EditRam) && self.browser.picks.len() != 1 {
                return Err("Select one scalar to enable RAM editing".into());
            }
            for pick in &self.browser.picks {
                let f = &pick.field;
                if matches!(action, Action::EditRam) {
                    image
                        .index
                        .resolve_edit(f.id, &f.path)
                        .map_err(|e| e.to_string())?;
                }
                let origin = image.declaration("app".into(), f.id, &f.path)?;
                let rate = if pick.rate.trim().is_empty() {
                    &self.rate
                } else {
                    &pick.rate
                };
                let item = Item::new(origin, &pick.name, &pick.unit, rate, action)
                    .map_err(|e| format!("{} · {e}", pick.field.display))?;
                if items.iter().any(|other| conflict(&other.id, &item.id)) {
                    return Err(format!("Conflicting ID {}. Edit the selection.", item.id));
                }
                items.push(item);
            }
        }
        if items.is_empty() && !matches!(action, Action::Connect | Action::Firmware) {
            return Err("Select at least one readable field".into());
        }
        let selector = self
            .selected
            .and_then(|i| self.probes.get(i))
            .ok_or("Select a probe")?
            .clone();
        let chip = self.chip.trim().to_owned();
        if chip.is_empty() {
            return Err("Enter the chip name from the probe-rs registry".into());
        }
        Ok(Request {
            service: self.service,
            items,
            action,
            board: Board {
                rtt,
                chip,
                selector,
                mode: self.mode,
                image: self.image.clone(),
                origins: HashMap::new(),
                speed: self.speed,
            },
        })
    }
}

#[derive(Clone, Copy)]
pub enum Action {
    Connect,
    Firmware,
    EditRam,
    Watch,
    Plot(Option<ChartId>),
}

impl Action {
    fn watches(self) -> bool {
        matches!(self, Self::Watch | Self::Plot(_))
    }
}

struct Request {
    service: bool,
    items: Vec<Item>,
    board: Board,
    action: Action,
}

struct Item {
    id: CapabilityId,
    unit: Option<verlet_core::Unit>,
    entry: ProbeEntry,
    origin: Declaration,
    rate: u32,
}

pub fn conflict(a: &CapabilityId, b: &CapabilityId) -> bool {
    paths_conflict(a.as_str(), b.as_str())
}

pub fn paths_conflict(a: &str, b: &str) -> bool {
    a == b
        || a.strip_prefix(b).is_some_and(|s| s.starts_with('.'))
        || b.strip_prefix(a).is_some_and(|s| s.starts_with('.'))
}

impl Item {
    fn new(
        origin: Declaration,
        name: &str,
        unit: &str,
        rate: &str,
        action: Action,
    ) -> Result<Self, String> {
        let rate = if action.watches() {
            rate.trim()
                .parse::<u32>()
                .ok()
                .filter(|r| (1..=MAX_RATE_HZ).contains(r))
                .ok_or_else(|| format!("Enter a poll rate from 1 to {MAX_RATE_HZ} Hz"))?
        } else {
            DEFAULT_POLL_HZ
        };
        let signal = MemorySignal {
            id: name
                .trim()
                .parse()
                .map_err(|_| "Enter a signal ID without spaces or empty segments")?,
            read: origin.read.clone(),
            unit: (!unit.trim().is_empty())
                .then(|| unit.trim().parse())
                .transpose()
                .map_err(|_| "Invalid unit")?,
            max_rate_hz: Some(MAX_RATE_HZ),
        };
        Ok(Self {
            id: signal.id.clone(),
            unit: signal.unit.clone(),
            entry: origin.probe_entry(signal, matches!(action, Action::EditRam)),
            origin,
            rate,
        })
    }
    fn source(&self, node: usize) -> Source {
        Source {
            id: SignalId::Raw(node),
            clock: verlet_core::ClockSource::Host,
            unit: self.unit.clone(),
        }
    }
}

// Cancelling an RXUI task can discard its result after USB has opened.
pub(crate) struct Pending {
    session: Session,
    // Dropping the dedicated service connection releases a private attachment.
    // A local attachment stays in the runtime until it is detached.
    local: Option<(Arc<Runtime>, verlet_core::SessionId)>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        if let Some((runtime, id)) = self.local.take() {
            let _ = runtime.detach(id);
        }
    }
}

impl Pending {
    pub fn local(runtime: Arc<Runtime>, id: verlet_core::SessionId) -> Result<Self, String> {
        match runtime.client().open(id) {
            Ok(session) => Ok(Self {
                session: session.into(),
                local: Some((runtime, id)),
            }),
            Err(e) => {
                let _ = runtime.detach(id);
                Err(e.to_string())
            }
        }
    }
    pub fn session(&self) -> &Session {
        &self.session
    }
    pub fn accept(&mut self) {
        self.local = None;
    }
}

type Signals = (Vec<MemorySignal>, Option<verlet_core::Identity>);

fn memory<'a>(entries: impl IntoIterator<Item = &'a ProbeEntry>) -> Result<Signals, String> {
    one_build(
        entries
            .into_iter()
            .map(|entry| entry.memory_signal().ok_or("Expected a plain memory read")),
    )
}

/// `None` unless every entry is a RAM edit.
fn ram_edits(entries: &[&ProbeEntry]) -> Result<Option<Signals>, String> {
    let edits: Option<Vec<_>> = entries.iter().map(|entry| entry.ram_edit()).collect();
    match edits {
        Some(edits) if !edits.is_empty() => one_build(edits.into_iter().map(Ok)).map(Some),
        _ => Ok(None),
    }
}

fn one_build(
    entries: impl Iterator<Item = Result<(MemorySignal, Option<verlet_core::Identity>), &'static str>>,
) -> Result<Signals, String> {
    let mut expected = None;
    let mut signals = Vec::new();
    for entry in entries {
        let (signal, identity) = entry?;
        if let Some(id) = identity
            && expected.replace(id).is_some_and(|old| old != id)
        {
            return Err("Signals require different firmware builds".into());
        }
        signals.push(signal);
    }
    Ok((signals, expected))
}

impl Board {
    /// Whether both sessions read one control block of one build.
    fn same_console(&self, other: &Self) -> bool {
        let build = |b: &Self| {
            let image = b.image.as_ref()?;
            Some(image.index.artifact().fingerprint().to_string())
        };
        self.rtt == other.rtt && build(self) == build(other)
    }

    pub fn memory(&self) -> Result<ProbeMemory, verlet_core::Error> {
        let memory = ProbeMemory::new(&self.chip)?;
        match self.rtt {
            Some(address) => memory.with_rtt(address),
            None => Ok(memory),
        }
    }

    fn swd<T>(&self, signals: Vec<T>) -> Result<verlet_client::Swd<T>, String> {
        Ok(verlet_client::Swd {
            target: self
                .chip
                .parse()
                .map_err(|e: verlet_core::Error| e.to_string())?,
            chip: self.chip.clone(),
            probe: self.selector.clone(),
            mode: self.mode,
            speed: self.speed,
            signals,
            can: Default::default(),
        })
    }

    /// The CAN observers of the open ELF.
    fn can(&self) -> verlet_core::can::Observers {
        self.image
            .as_ref()
            .map(|image| image.index.can().clone())
            .unwrap_or_default()
    }

    /// What the open ELF declares about its peripherals.
    fn stm32(&self) -> verlet_core::stm32::Associations {
        self.image
            .as_ref()
            .map(|image| image.index.stm32().clone())
            .unwrap_or_default()
    }

    /// Open the probe in this process, or as a private attachment of the service.
    pub async fn attach(
        &self,
        runtime: Arc<Runtime>,
        layout: ProbeLayout,
        entries: Vec<&ProbeEntry>,
        sdk: bool,
        service: bool,
    ) -> Result<Pending, String> {
        if service {
            return self
                .attach_with(service_client().await?, entries, sdk)
                .await;
        }
        let id = runtime
            .attach_probe(layout, self.selector.clone(), self.speed, self.mode)
            .map_err(|e| e.to_string())?;
        Pending::local(runtime, id)
    }

    async fn attach_with(
        &self,
        client: verlet_client::Client,
        entries: Vec<&ProbeEntry>,
        sdk: bool,
    ) -> Result<Pending, String> {
        use verlet_client::{Access, Attach};
        let target = if sdk {
            let signals = self
                .image
                .as_ref()
                .ok_or("Open an ELF first")?
                .firmware()?
                .iter()
                .filter_map(|c| c.sdk_signal())
                .collect();
            let swd = verlet_client::Swd {
                can: self.can(),
                ..self.swd(signals)?
            };
            Attach::Sdk(swd, self.stm32())
        } else if let Some((signals, identity)) = ram_edits(&entries)? {
            Attach::RamEdit(self.swd(signals)?, identity)
        } else {
            let (signals, mut identity) = memory(entries)?;
            if signals.is_empty() {
                identity = self
                    .image
                    .as_ref()
                    .and_then(|i| i.index.artifact().identity());
            }
            let swd = self.swd(signals)?;
            match identity {
                Some(id) => Attach::Identified(swd, id),
                None => Attach::Swd(swd),
            }
        };
        let attached = match self.rtt {
            Some(address) => {
                client
                    .attach_rtt_async(target, Access::Private, false, address)
                    .await
            }
            None => client.attach_async(target, Access::Private, false).await,
        }
        .map_err(|e| e.to_string())?;
        let session = crate::session::Remote::open(client, attached.id, true).await?;
        Ok(Pending {
            session,
            local: None,
        })
    }
}

impl Setup {
    /// What plotting the selected fields would add to a chart, by ID.
    pub fn plot_sources(&self, w: &Workspace) -> Result<Vec<(String, Source)>, String> {
        let request = self.request(Action::Plot(None))?;
        let source = |(n, item): (usize, &Item)| {
            let slot = w.signal_slot(&NodeRef::capability(item.id.clone()));
            // An unused slot only has to differ from the others.
            let source = item.source(slot.unwrap_or(usize::MAX - n));
            (item.id.to_string(), source)
        };
        Ok(request.items.iter().enumerate().map(source).collect())
    }
}

impl Request {
    fn signals(&self) -> Vec<ProbeEntry> {
        self.items.iter().map(|item| item.entry.clone()).collect()
    }

    fn apply(&self, w: &mut Workspace, pump: &crate::reader::Pump) -> Result<(), String> {
        if !self.action.watches() {
            return Ok(());
        }
        let mut staged = Vec::new();
        let mut sources = Vec::new();
        for item in &self.items {
            let i = signal_index(w, &item.id)?;
            if !w.row(i).is_some_and(model::Row::running) {
                staged.push(w.stage_watch(i, WatchOptions::new(item.rate), pump)?);
            }
            sources.push(item.source(i));
        }
        if let Action::Plot(target) = self.action {
            w.charts.plot_many(sources, target)?;
        }
        for row in staged {
            if let Some(old) = w.rows.iter_mut().find(|r| r.node == row.node) {
                *old = row
            } else {
                w.rows.push(row)
            }
        }
        Ok(())
    }

    fn layout(&self) -> Result<ProbeLayout, String> {
        let chip = &self.board.chip;
        if matches!(self.action, Action::Connect) {
            let identity = self
                .board
                .image
                .as_ref()
                .and_then(|i| i.index.artifact().identity());
            return self
                .board
                .memory()
                .and_then(|m| m.idle_layout(chip.parse()?, identity))
                .map_err(|e| e.to_string());
        }
        let firmware = matches!(self.action, Action::Firmware);
        let layout = self
            .board
            .memory()
            .map(|m| {
                if firmware {
                    m.with_can(self.board.can())
                } else {
                    m
                }
            })
            .and_then(|m| m.layout_entries(chip.parse()?, self.signals()))
            .map_err(|e| e.to_string())?;
        // Only the SDK catalog has the IDs that the image refers to. A raw
        // read can carry the same name for something else.
        let layout = if firmware {
            layout.with_stm32(self.board.stm32())
        } else {
            layout
        };
        if !self.action.watches() {
            return Ok(layout);
        }
        for item in &self.items {
            layout
                .validate_request(&item.id, &[], Some(WatchOptions::new(item.rate)))
                .map_err(|e| e.to_string())?;
        }
        Ok(layout)
    }

    async fn connect(self, runtime: Arc<Runtime>) -> Result<(Pending, Self), String> {
        let sdk = matches!(self.action, Action::Firmware);
        let entries = self.items.iter().map(|item| &item.entry).collect();
        let layout = self.layout()?;
        let pending = self
            .board
            .attach(runtime, layout, entries, sdk, self.service)
            .await?;
        Ok((pending, self))
    }
}

#[cfg(not(feature = "native"))]
async fn service_client() -> Result<verlet_client::Client, String> {
    crate::session::running()
        .await?
        .ok_or_else(|| "The Verlet service is not running".into())
}

#[cfg(not(feature = "native"))]
async fn probes() -> Result<Vec<ProbeSelector>, String> {
    let client = service_client().await?;
    client.probes_async().await.map_err(|e| e.to_string())
}

#[cfg(feature = "native")]
async fn probes() -> Result<Vec<ProbeSelector>, String> {
    Ok(ProbeSelector::list())
}

#[cfg(feature = "native")]
async fn service_client() -> Result<verlet_client::Client, String> {
    verlet_daemon::connect_or_start(&verlet_daemon::Endpoint::from_env(), || {
        verlet_daemon::launch_current("--daemon")
    })
    .map_err(|e| e.to_string())
}

impl Desk {
    pub fn list_sessions(&mut self, cx: &mut Cx<'_, Self>) {
        if !self.setup.as_ref().is_some_and(Setup::editable) {
            return;
        }
        let setup = self.setup.as_mut().unwrap();
        setup.error = None;
        setup.busy = Some(job::request(cx, Session::list(), |app, result, _| {
            let Some(setup) = &mut app.setup else { return };
            setup.busy = None;
            setup.sessions.clear();
            match result.map_err(|e| e.to_string()).and_then(|s| s) {
                Ok(sessions) => setup.sessions = sessions,
                Err(e) => setup.error = Some(e),
            }
            setup.join = (!setup.sessions.is_empty()).then_some(0);
        }));
    }

    pub fn join_service(&mut self, id: verlet_client::SessionId, cx: &mut Cx<'_, Self>) {
        if !self.setup.as_ref().is_some_and(Setup::editable) {
            return;
        }
        self.open_service(Session::join(id), cx);
    }

    /// Ask the browser for a port. It answers only right after a click.
    pub fn choose_port(&mut self, cx: &mut Cx<'_, Self>) {
        if !self.setup.as_ref().is_some_and(Setup::editable) {
            return;
        }
        #[cfg(target_family = "wasm")]
        {
            let asked = shell::choose_port(cx, |app, chosen, _| {
                let Some(setup) = &mut app.setup else { return };
                setup.picker = None;
                match chosen {
                    Ok(Some(port)) => setup.port = port.to_string_lossy().into_owned(),
                    Ok(None) => {}
                    Err(e) => setup.error = Some(e.to_string()),
                }
            });
            let setup = self.setup.as_mut().unwrap();
            setup.error = None;
            match asked {
                Ok(picker) => setup.picker = Some(picker),
                Err(e) => setup.error = Some(e.to_string()),
            }
        }
        #[cfg(not(target_family = "wasm"))]
        let _ = cx;
    }

    pub fn connect_serial(&mut self, cx: &mut Cx<'_, Self>) {
        if !self.setup.as_ref().is_some_and(Setup::editable) {
            return;
        }
        let setup = self.setup.as_mut().unwrap();
        let target = match setup.serial_target() {
            Ok(target) => target,
            Err(e) => {
                setup.error = Some(e);
                return;
            }
        };
        self.open_service(
            async move {
                let client = service_client().await?;
                let attached = client
                    .attach_async(target, verlet_client::Access::Private, false)
                    .await
                    .map_err(|e| e.to_string())?;
                crate::session::Remote::open(client, attached.id, true).await
            },
            cx,
        );
    }

    fn open_service(
        &mut self,
        open: impl Future<Output = Result<Session, String>> + Send + 'static,
        cx: &mut Cx<'_, Self>,
    ) {
        let setup = self.setup.as_mut().unwrap();
        setup.error = None;
        setup.busy = Some(job::request(cx, open, |app, result, _| {
            if app.setup.is_none() {
                return;
            }
            let outcome = result
                .map_err(|e| e.to_string())
                .and_then(|s| s)
                .and_then(|s| app.accept_service(s));
            match outcome {
                Ok(()) => app.setup = None,
                Err(e) => {
                    let setup = app.setup.as_mut().unwrap();
                    setup.busy = None;
                    setup.error = Some(e);
                }
            }
        }));
    }

    pub fn accept_service(&mut self, session: Session) -> Result<(), String> {
        if let Some(index) = self
            .tabs
            .iter()
            .position(|t| Some(t.work.id) == session.id())
        {
            if !self.tabs[index].connected {
                return Err("Close the disconnected tab before rejoining".into());
            }
            self.current = index;
        } else {
            let work = Workspace::empty(session)?;
            self.pump.track_firmware(&work.session)?;
            self.add_tab(Tab::from_workspace(work));
            return Ok(());
        }
        self.enter_tab();
        self.dashboard.offline = None;
        self.media.selected = None;
        Ok(())
    }

    pub fn scan_probes(&mut self, cx: &mut Cx<'_, Self>) {
        if !self.setup.as_ref().is_some_and(Setup::editable) {
            return;
        }
        let setup = self.setup.as_mut().unwrap();
        setup.error = None;
        setup.busy = Some(job::request(cx, probes(), |app, result, _| {
            let Some(setup) = &mut app.setup else { return };
            setup.busy = None;
            match result.map_err(|e| e.to_string()).and_then(|r| r) {
                Ok(probes) => setup.refresh(probes),
                Err(e) => setup.error = Some(e),
            }
        }));
    }

    /// Shows the symbols of this board's image in the Browser, or asks for an
    /// address when there is no image.
    pub fn browse_symbols(&mut self) {
        if !self.active().connected {
            return;
        }
        self.change_panels(|dock| dock.show(crate::docking::Panel::Browser));
        self.active().show_symbols = true;
        if self.active().symbols.is_some() {
            return;
        }
        self.add_signal();
        if self.setup.as_ref().is_some_and(|s| s.image.is_some()) {
            let setup = self.setup.take();
            self.active().symbols = setup;
        }
    }

    pub fn add_signal(&mut self) {
        let tab = self.active();
        let board = tab.work.board.as_ref().expect("probe workspace");
        let mut setup = Setup {
            session: Some(tab.work.id),
            service: matches!(tab.work.id, SessionId::Service(_)),
            chip: board.chip.clone(),
            mode: board.mode,
            speed: board.speed,
            probes: vec![board.selector.clone()],
            selected: Some(0),
            ..Setup::default()
        };
        setup.browser.charts = tab
            .work
            .charts
            .list()
            .iter()
            .map(|c| (c.id, c.name()))
            .collect();
        if let Some(image) = &board.image {
            setup.install(image.clone());
        }
        setup.browser.refresh_existing(&tab.work);
        self.setup = Some(setup);
    }

    pub fn dismiss_picker(&mut self) {
        if self.setup.as_ref().is_some_and(|s| s.build.is_some()) {
            self.close_build();
            return;
        }
        if self.board_operation_running() {
            return;
        }
        if let Some(mut setup) = self.setup.take()
            && let Some(sid) = setup.session
            && let Some(tab) = self.tabs.get_mut(self.current)
            && tab.work.id == sid
            && tab.connected
            && setup.image.is_some()
            && !setup.manual
        {
            setup.error = None;
            tab.symbols = Some(setup);
            tab.show_symbols = true;
        }
    }

    pub fn choose_elf(&mut self, cx: &mut Cx<'_, Self>) {
        if !self.setup.as_ref().is_some_and(Setup::editable) {
            return;
        }
        let dialog = FileDialog::new().title("Open firmware ELF");
        let task = shell::pick_file(cx, dialog, |app, result, cx| {
            let Some(setup) = &mut app.setup else { return };
            setup.picker = None;
            match result {
                Ok(Some(path)) => app.load_elf(path, cx),
                Err(e) => setup.error = Some(e.to_string()),
                _ => {}
            }
        });
        let setup = self.setup.as_mut().unwrap();
        match task {
            Ok(task) => setup.picker = Some(task),
            Err(e) => setup.error = Some(e.to_string()),
        }
    }

    pub fn load_elf(&mut self, path: PathBuf, cx: &mut Cx<'_, Self>) {
        let setup = self
            .setup
            .get_or_insert_with(|| Setup::for_connection(ConnectionPage::Swd));
        if !setup.editable() {
            return;
        }
        setup.error = None;
        let source = path.clone();
        setup.busy = Some(job::request(
            cx,
            async move {
                // Another build may have replaced the file that the page read.
                #[cfg(target_family = "wasm")]
                shell::fetch(path.clone()).await;
                Image::indexed(path)
            },
            move |app, result, _| {
                let Some(s) = &mut app.setup else { return };
                s.busy = None;
                s.finish_elf(&source, result.map_err(|e| e.to_string()).and_then(|r| r));
            },
        ));
    }

    /// Apply the sidebar selection without opening the optional settings dialog.
    pub fn apply_symbols(&mut self, action: Action, cx: &mut Cx<'_, Self>) {
        let tab = self.active();
        let sid = tab.work.id;
        let Some(setup) = &tab.symbols else { return };
        let started = setup.request(action).and_then(|request| {
            self.extend_probe(sid, request, cx, move |app, view, result, _| {
                let front = app.tabs[app.current].work.charts.document.view_id == view;
                let plotted = result.is_ok() && matches!(action, Action::Plot(_));
                app.extended(view, result);
                if front && plotted {
                    app.show_chart_page();
                }
            })
        });
        let Some(setup) = &mut self.active().symbols else {
            return;
        };
        match started {
            Ok(task) => setup.busy = Some(task),
            Err(error) => setup.error = Some(error),
        }
    }

    /// Tells the symbol list of a view how its additions went.
    fn extended(&mut self, view: ViewId, result: Result<(), String>) {
        let Some(tab) = self
            .tabs
            .iter_mut()
            .find(|t| t.work.charts.document.view_id == view)
        else {
            return;
        };
        // The dialog of this session lends its symbol list to the sidebar.
        let dialog = self
            .setup
            .as_mut()
            .filter(|s| s.session == Some(tab.work.id));
        if let Some(setup) = dialog.or(tab.symbols.as_mut()) {
            setup.busy = None;
            if result.is_ok() {
                setup.browser.applied(&tab.work);
            }
            setup.error = result.err();
        }
    }

    pub fn submit_probe(&mut self, action: Action, cx: &mut Cx<'_, Self>) {
        if !self.setup.as_ref().is_some_and(Setup::editable) {
            return;
        }
        let result = self.start_probe(action, cx);
        if let Err(error) = result
            && let Some(s) = &mut self.setup
        {
            s.error = Some(error);
        }
    }

    fn start_probe(&mut self, action: Action, cx: &mut Cx<'_, Self>) -> Result<(), String> {
        if let Some(i) = self.setup.as_ref().and_then(|s| s.rebind) {
            let s = self.setup.as_ref().expect("rebind dialog");
            let image = s.image.clone().ok_or("Missing ELF")?;
            let field = s
                .browser
                .picks
                .first()
                .ok_or("Select a field")?
                .field
                .clone();
            self.bench_mut()
                .ok_or("Workspace closed")?
                .rebind(i, &image, &field, field.read.ty)?;
            self.setup = None;
            return Ok(());
        }
        if self.setup.as_ref().is_some_and(|s| s.restore.is_some()) {
            return self.submit_bench(cx);
        }
        let remaining = model::MAX_ROWS.saturating_sub(self.count());
        let setup = self.setup.as_mut().unwrap();
        let request = setup.request(action)?;
        if let Some(id) = setup.session {
            let task = self.extend_probe(id, request, cx, move |app, view, result, _| {
                let done = result.is_ok();
                app.extended(view, result);
                if !done {
                    return;
                }
                app.dismiss_picker();
                if !action.watches()
                    && let Some(tab) = app
                        .tabs
                        .iter_mut()
                        .find(|t| t.work.charts.document.view_id == view)
                {
                    tab.show_symbols = false;
                }
            })?;
            let setup = self.setup.as_mut().expect("probe dialog");
            setup.error = None;
            setup.busy = Some(task);
        } else {
            if action.watches() && request.items.len() > remaining {
                return Err(format!("Only {remaining} watches available"));
            }
            let runtime = self.runtime.clone();
            setup.error = None;
            setup.busy = Some(job::request(
                cx,
                request.connect(runtime),
                |app, result, _| {
                    let Some(s) = &mut app.setup else { return };
                    s.busy = None;
                    let outcome = result
                        .map_err(|e| e.to_string())
                        .and_then(|r| r)
                        .and_then(|(pending, request)| app.accept_probe(pending, request));
                    match outcome {
                        Ok(()) => app.setup = None,
                        Err(error) => app.setup.as_mut().unwrap().error = Some(error),
                    }
                },
            ));
        }
        Ok(())
    }

    fn accept_probe(&mut self, mut pending: Pending, mut request: Request) -> Result<(), String> {
        self.pump.track_firmware(pending.session())?;
        let mut work = Workspace::empty(pending.session().clone())?;
        request.apply(&mut work, &self.pump)?;
        for item in request.items {
            request.board.origins.insert(item.id, item.origin);
        }
        work.board = Some(Arc::new(request.board));
        let mut tab = Tab::from_workspace(work);
        if matches!(request.action, Action::EditRam)
            && let Some(row) = tab.parameters.rows.first()
        {
            let at = NodeRef::capability(row.spec.id.clone());
            tab.show(&at);
        }
        self.add_tab(tab);
        pending.accept();
        Ok(())
    }

    /// Adds fields to a live probe session and to the view that asked. `done`
    /// gets that view. A refusal here has changed nothing.
    fn extend_probe(
        &mut self,
        sid: SessionId,
        request: Request,
        cx: &mut Cx<'_, Self>,
        done: impl FnOnce(&mut Self, ViewId, Result<(), String>, &mut Cx<'_, Self>) + 'static,
    ) -> Result<Task, String> {
        self.check_extension(self.current, sid, &request)?;
        let tab = &self.tabs[self.current];
        let view = tab.work.charts.document.view_id;
        let extend = extend_catalog(
            self.runtime.clone(),
            tab.work.session.clone(),
            request.signals(),
        );
        Ok(job::request(cx, extend, move |app, result, cx| {
            let result = result.map_err(|e| e.to_string()).and_then(|s| s);
            let result = result.and_then(|session| {
                let index = app
                    .tabs
                    .iter()
                    .position(|t| t.work.charts.document.view_id == view)
                    .ok_or("Session closed")?;
                app.place_extension(index, sid, session, &request)
            });
            done(app, view, result, cx);
        }))
    }

    fn check_extension(
        &self,
        index: usize,
        sid: SessionId,
        request: &Request,
    ) -> Result<(), String> {
        let tab = &self.tabs[index];
        if !tab.connected || tab.work.id != sid {
            return Err("Session closed".into());
        }
        let board = tab.work.board.as_ref().ok_or("Expected a probe")?;
        let mut count = 0;
        let mut sources = Vec::new();
        for (n, item) in request.items.iter().enumerate() {
            let id = &item.id;
            let mut index = usize::MAX - n;
            if let Some(old) = board.origins.get(id) {
                if !old.same_read(&item.origin) {
                    return Err(format!("{id} already identifies a different read"));
                }
                let signal = tab
                    .work
                    .signal_at(&NodeRef::capability(id.clone()))
                    .and_then(|node| node.signal)
                    .ok_or_else(|| format!("Missing signal {id}"))?;
                if signal.descriptor.unit != item.unit {
                    let unit = signal
                        .descriptor
                        .unit
                        .as_ref()
                        .map_or_else(|| "no unit".into(), ToString::to_string);
                    return Err(format!(
                        "{id} already uses {unit}. Keep that unit or choose another ID."
                    ));
                }
                if matches!(request.action, Action::EditRam)
                    && !tab
                        .parameters
                        .rows
                        .iter()
                        .any(|r| &r.spec.id == id && r.spec.info.read_only.is_none())
                {
                    return Err(format!(
                        "{id} is already read only. Choose a new ID for the RAM edit."
                    ));
                }
                let slot = tab.work.signal_slot(&NodeRef::capability(id.clone()));
                // A plot check only compares slots, so an unused one can stay unallocated.
                index = slot.unwrap_or(index);
                if let Some(row) = slot.and_then(|i| tab.work.row(i)) {
                    if request.action.watches() && row.running() && row.options.rate_hz != item.rate
                    {
                        return Err(format!(
                            "{id} already watches at {} Hz",
                            row.options.rate_hz
                        ));
                    }
                } else {
                    count += 1
                }
            } else {
                if let Some(old) = board.origins.keys().find(|old| conflict(old, id)) {
                    return Err(format!("{id} conflicts with {old}"));
                }
                count += 1;
            }
            sources.push(item.source(index));
        }
        if request.action.watches() && count + self.count() > model::MAX_ROWS {
            return Err("Remove watches or select fewer fields".into());
        }
        if let Action::Plot(target) = request.action {
            tab.work.charts.check_plots(sources, target)?;
        }
        Ok(())
    }

    fn place_extension(
        &mut self,
        index: usize,
        sid: SessionId,
        session: Session,
        request: &Request,
    ) -> Result<(), String> {
        // Another view can have used an ID or a row since the request.
        self.check_extension(index, sid, request)?;
        let mut board = self.tabs[index].work.board.clone().expect("checked");
        let updated = Arc::make_mut(&mut board);
        for item in &request.items {
            updated
                .origins
                .entry(item.id.clone())
                .or_insert_with(|| item.origin.clone());
        }
        self.publish_board(sid, session, &board);
        let tab = &mut self.tabs[index];
        if let Some(image) = &request.board.image {
            Arc::make_mut(tab.work.board.as_mut().expect("probe workspace")).image =
                Some(image.clone());
        }
        request.apply(&mut tab.work, &self.pump)?;
        let index = signal_index(&mut tab.work, &request.items[0].id)?;
        tab.select(index);
        Ok(())
    }

    pub fn publish_board(&mut self, sid: SessionId, session: Session, board: &Board) {
        // Discovery order is append-only. Existing raw indices stay valid in all views.
        for tab in self.tabs.iter_mut().filter(|t| t.work.id == sid) {
            tab.work.session = session.clone();
            // The catalog is shared. Keep the ELF that this tab opened.
            let local = Arc::make_mut(tab.work.board.as_mut().expect("probe workspace"));
            local.origins.clone_from(&board.origins);
            tab.refresh_catalog();
            tab.parameters.append(&session);
            tab.work
                .charts
                .document
                .dock
                .set_tuning(!tab.parameters.rows.is_empty());
            if let Some(setup) = &mut tab.symbols {
                setup.browser.refresh_existing(&tab.work);
            }
        }
    }
}

/// Declares more reads or RAM edits in a live session, and opens the new catalog.
pub async fn extend_catalog(
    runtime: Arc<Runtime>,
    session: Session,
    entries: Vec<ProbeEntry>,
) -> Result<Session, String> {
    match &session {
        Session::Local(s) => runtime
            .add_probe_entries(s.id().ok_or("Session closed")?, entries)
            .map(Session::Local)
            .map_err(|e| e.to_string()),
        Session::Service(remote) => {
            let edits = ram_edits(&entries.iter().collect::<Vec<_>>())?;
            let edit = edits.is_some();
            let (signals, identity) = match edits {
                Some(edits) => edits,
                None => memory(&entries)?,
            };
            remote.extend(&signals, identity, edit).await
        }
    }
}

fn signal_index(w: &mut Workspace, id: &CapabilityId) -> Result<usize, String> {
    w.ensure_signal(&NodeRef::capability(id.clone()))
        .ok_or_else(|| format!("Missing signal {id}"))
}

#[cfg(test)]
mod tests;
