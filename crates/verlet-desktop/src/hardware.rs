//! Offline signal selection and the lifetime of a desktop SWD session.
use crate::{Desk, Tab, Workspace, model, tree};
use rxui::{Context, FileDialog, Task};
use serde_json::json;
use std::{collections::HashMap, path::PathBuf, sync::Arc};
use verlet_core::{
    CapabilityId, MAX_RATE_HZ, MemoryRead, MemoryType, Runtime, Selector, Session, SessionId,
    WatchOptions,
    elf::{ElfIndex, Member, SymbolId, SymbolQuery, Tag},
    probe::{AttachMode, MemorySignal, ProbeMemory, ProbeSelector, SwdSpeed},
};

pub const DEFAULT_POLL_HZ: u32 = 50;

pub struct Field {
    pub label: String,
    pub full: String,
    pub read: MemoryRead,
    pub union: bool,
    pub search: String,
    id: SymbolId,
    path: Vec<Selector>,
}

pub struct Image {
    pub path: PathBuf,
    pub fields: Vec<Field>,
    index: ElfIndex,
}

impl Image {
    fn open(path: PathBuf) -> Result<Self, String> {
        let index = ElfIndex::open(&path).map_err(|e| e.to_string())?;
        let mut rows = index.search_members(None, "").map_err(|e| e.to_string())?;
        rows.retain(|r| r.info.problem.is_none() && r.info.guards.is_empty());
        let labels = Member::labels(&rows);
        let mut fields = Vec::new();
        for (row, label) in rows.into_iter().zip(labels) {
            let Ok(read) = index.resolve_read(row.root.id, &row.path, None, None) else {
                continue;
            };
            let full = row.root.full_path(&row.path);
            let linkage = row
                .root
                .names
                .linkage
                .as_deref()
                .and_then(|s| std::str::from_utf8(s).ok())
                .unwrap_or_default();
            let search =
                format!("{label} {} {full} {linkage}", row.info.display_path).to_lowercase();
            fields.push(Field {
                label,
                full,
                search,
                read,
                union: !row.info.union_steps.is_empty(),
                id: row.root.id,
                path: row.path,
            });
        }
        if fields.is_empty() {
            return Err("No readable scalar fields in this ELF".into());
        }
        Ok(Self {
            path,
            fields,
            index,
        })
    }

    fn origin(&self, field: &Field) -> Result<serde_json::Value, String> {
        let info = self
            .index
            .inspect(field.id, &field.path)
            .map_err(|e| e.to_string())?;
        let a = self.index.artifact();
        let root = self
            .index
            .resolve(SymbolQuery::Id(field.id))
            .map_err(|e| e.to_string())?;
        let steps: Vec<_> = field
            .path
            .iter()
            .map(|s| match s {
                Selector::Field(name) => json!({"field":name}),
                Selector::Index(i) => json!({"index":i}),
            })
            .collect();
        let mut origin = json!({"source":"elf","explicit_type":false,"match":"unverified",
            "symbol_id":field.id.to_string(),"name":root.names.display(),"member":steps,"full_path":field.full,
            "display_path":info.display_path,"declared_type":info.ty.map(|t| t.name),
            "artifact":{"sha256":a.fingerprint(),"match":"unverified","build_id":a.build_id.as_deref().map(verlet_core::elf::hex)}});
        if field.union {
            origin["union_steps"] = json!(info.union_steps);
        }
        if !info.alternatives.is_empty() {
            origin["alternatives"] = info
                .alternatives
                .iter()
                .map(|a| match &a.tag {
                    Tag::Is(tag) => json!({"name":a.name,"tag":tag}),
                    Tag::Except(tags) => json!({"name":a.name,"except":tags}),
                })
                .collect();
        }
        Ok(origin)
    }
}

#[derive(Clone)]
pub struct Board {
    pub chip: String,
    pub selector: ProbeSelector,
    pub mode: AttachMode,
    pub image: Option<Arc<Image>>,
    pub origins: HashMap<CapabilityId, serde_json::Value>,
}

pub struct Setup {
    pub session: Option<SessionId>,
    pub probes: Vec<ProbeSelector>,
    pub selected: Option<usize>,
    pub speed: SwdSpeed,
    pub mode: AttachMode,
    pub chip: String,
    pub image: Option<Arc<Image>>,
    pub manual: bool,
    pub query: String,
    pub scroll: rxui::ScrollHandle,
    pub field: Option<usize>,
    pub name: String,
    pub address: String,
    pub ty: MemoryType,
    pub unit: String,
    pub rate: String,
    pub busy: Option<Task>,
    pub error: Option<String>,
    pub picker: Option<rxui::DialogTask>,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            session: None,
            probes: vec![],
            selected: None,
            speed: SwdSpeed::Auto,
            mode: AttachMode::default(),
            chip: String::new(),
            image: None,
            manual: true,
            query: String::new(),
            scroll: rxui::ScrollHandle::new(),
            field: None,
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

impl Setup {
    fn refresh(&mut self, probes: Vec<ProbeSelector>) {
        self.selected = self
            .selected
            .and_then(|i| self.probes.get(i))
            .and_then(|old| probes.iter().position(|p| p == old))
            .or_else(|| (self.probes.is_empty() && probes.len() == 1).then_some(0));
        self.probes = probes;
    }

    pub fn choose(&mut self, index: usize) {
        let field = &self.image.as_ref().unwrap().fields[index];
        if self.field != Some(index) {
            self.unit.clear();
        }
        self.name = field.label.split_whitespace().collect::<Vec<_>>().join("_");
        self.field = Some(index);
        self.error = None;
    }

    fn request(&self) -> Result<Request, String> {
        let (read, mut origin) = if self.manual {
            let addr = self.address.trim();
            let address = match addr.strip_prefix("0x").or_else(|| addr.strip_prefix("0X")) {
                Some(hex) => u64::from_str_radix(hex, 16),
                None => addr.parse(),
            }
            .map_err(|_| "Enter a RAM address in decimal or hexadecimal")?;
            (
                MemoryRead::at(address, self.ty),
                json!({"source":"manual","explicit_type":true,"declared_type":null}),
            )
        } else {
            let image = self.image.as_ref().ok_or("Open an ELF first")?;
            let field = &image.fields[self.field.ok_or("Select a field")?];
            (field.read.clone(), image.origin(field)?)
        };
        origin["address"] = json!(format!("{:#x}", read.address));
        origin["type"] = json!(read.ty.to_string());
        let rate = self
            .rate
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|r| (1..=MAX_RATE_HZ).contains(r))
            .ok_or_else(|| format!("Enter a poll rate from 1 to {MAX_RATE_HZ} Hz"))?;
        let signal = MemorySignal {
            id: self
                .name
                .trim()
                .parse()
                .map_err(|_| "Enter a signal ID without spaces or empty segments")?,
            read,
            unit: (!self.unit.trim().is_empty())
                .then(|| self.unit.trim().parse())
                .transpose()
                .map_err(|_| "Invalid unit")?,
            max_rate_hz: Some(MAX_RATE_HZ),
        };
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
            signal,
            origin,
            rate,
            speed: self.speed,
            board: Board {
                chip,
                selector,
                mode: self.mode,
                image: self.image.clone(),
                origins: HashMap::new(),
            },
        })
    }
}

struct Request {
    signal: MemorySignal,
    rate: u32,
    speed: SwdSpeed,
    board: Board,
    origin: serde_json::Value,
}

// Cancelling an RXUI task can discard its result after USB has opened.
struct Pending {
    runtime: Arc<Runtime>,
    id: Option<SessionId>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(id) = self.id {
            let _ = self.runtime.detach(id);
        }
    }
}

impl Request {
    fn layout(&self) -> Result<verlet_core::probe::ProbeLayout, String> {
        let chip = &self.board.chip;
        let layout = ProbeMemory::new(chip)
            .and_then(|m| m.layout(chip.parse()?, vec![self.signal.clone()]))
            .map_err(|e| e.to_string())?;
        layout
            .validate_request(&self.signal.id, &[], Some(WatchOptions::new(self.rate)))
            .map_err(|e| e.to_string())?;
        Ok(layout)
    }

    fn connect(self, runtime: Arc<Runtime>) -> Result<(Pending, Session, Self), String> {
        let id = runtime
            .attach_probe(
                self.layout()?,
                self.board.selector.clone(),
                self.speed,
                self.board.mode,
            )
            .map_err(|e| e.to_string())?;
        self.pending(runtime, id)
    }

    fn pending(
        self,
        runtime: Arc<Runtime>,
        id: SessionId,
    ) -> Result<(Pending, Session, Self), String> {
        let pending = Pending {
            runtime,
            id: Some(id),
        };
        let session = pending
            .runtime
            .client()
            .open(id)
            .map_err(|e| e.to_string())?;
        Ok((pending, session, self))
    }
}

impl Desk {
    pub fn scan_probes(&mut self, cx: &mut Context<'_, Self>) {
        let setup = self.setup.as_mut().unwrap();
        setup.error = None;
        setup.busy = Some(cx.spawn_blocking(ProbeSelector::list, |app, result, _| {
            let Some(s) = &mut app.setup else { return };
            s.busy = None;
            match result {
                Ok(probes) => s.refresh(probes),
                Err(e) => s.error = Some(e.to_string()),
            }
        }));
    }

    pub fn add_signal(&mut self) {
        let tab = self.active();
        let board = tab.work.board.as_ref().unwrap();
        self.setup = Some(Setup {
            session: Some(tab.work.id),
            chip: board.chip.clone(),
            mode: board.mode,
            probes: vec![board.selector.clone()],
            selected: Some(0),
            image: board.image.clone(),
            manual: board.image.is_none(),
            ..Default::default()
        });
    }

    pub fn choose_elf(&mut self, cx: &mut Context<'_, Self>) {
        let dialog = FileDialog::new().title("Open firmware ELF");
        let task = cx.pick_file(dialog, |app, result, cx| {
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

    pub fn load_elf(&mut self, path: PathBuf, cx: &mut Context<'_, Self>) {
        let setup = self.setup.get_or_insert_with(Setup::default);
        setup.error = None;
        setup.busy = Some(cx.spawn_blocking(
            move || Image::open(path),
            |app, result, _| {
                let Some(s) = &mut app.setup else { return };
                s.busy = None;
                match result.map_err(|e| e.to_string()).and_then(|r| r) {
                    Ok(image) => {
                        s.image = Some(Arc::new(image));
                        s.field = None;
                        s.query.clear();
                        s.scroll = rxui::ScrollHandle::new();
                        s.manual = false;
                        s.name.clear();
                        s.unit.clear();
                    }
                    Err(e) => s.error = Some(e),
                }
            },
        ));
    }

    pub fn submit_probe(&mut self, cx: &mut Context<'_, Self>) {
        let result = self.start_probe(cx);
        if let Err(error) = result
            && let Some(s) = &mut self.setup
        {
            s.error = Some(error);
        }
    }

    fn start_probe(&mut self, cx: &mut Context<'_, Self>) -> Result<(), String> {
        if self.count() >= model::MAX_ROWS {
            return Err("Remove a watch before adding another".into());
        }
        let setup = self.setup.as_mut().unwrap();
        let request = setup.request()?;
        if let Some(id) = setup.session {
            self.extend_probe(id, request)?;
            self.setup = None;
        } else {
            let runtime = self.runtime.clone();
            setup.error = None;
            setup.busy = Some(cx.spawn_blocking(
                move || request.connect(runtime),
                |app, result, _| {
                    let Some(s) = &mut app.setup else { return };
                    s.busy = None;
                    let outcome = result.map_err(|e| e.to_string()).and_then(|r| r).and_then(
                        |(pending, session, request)| app.accept_probe(pending, session, request),
                    );
                    match outcome {
                        Ok(()) => app.setup = None,
                        Err(error) => app.setup.as_mut().unwrap().error = Some(error),
                    }
                },
            ));
        }
        Ok(())
    }

    fn accept_probe(
        &mut self,
        mut pending: Pending,
        session: Session,
        mut request: Request,
    ) -> Result<(), String> {
        let mut work = Workspace::empty(session)?;
        let id = request.signal.id;
        let index = signal_index(&work, &id)?;
        work.watch(index, WatchOptions::new(request.rate), true, &self.pump)?;
        request.board.origins.insert(id, request.origin);
        work.board = Some(Arc::new(request.board));
        let mut tab = Tab::from_workspace(work);
        tab.select(index);
        self.media.selected = None;
        self.collapsed = false;
        self.current = self.tabs.len();
        self.tabs.push(tab);
        pending.id = None;
        Ok(())
    }

    fn extend_probe(&mut self, sid: SessionId, request: Request) -> Result<(), String> {
        let tab = &self.tabs[self.current];
        if !tab.connected || tab.work.id != sid {
            return Err("Session closed".into());
        }
        let mut board = tab.work.board.clone().ok_or("Expected a probe")?;
        let id = &request.signal.id;
        for old in board.origins.keys() {
            if old == id
                || old.as_str().starts_with(&format!("{id}."))
                || id.as_str().starts_with(&format!("{old}."))
            {
                return Err(format!(
                    "Signal path conflicts with {old}. Choose a different ID."
                ));
            }
        }
        let session = self
            .runtime
            .add_probe_signal(sid, request.signal.clone())
            .map_err(|e| e.to_string())?;
        let updated = Arc::make_mut(&mut board);
        updated.origins.insert(id.clone(), request.origin);
        updated.image = request.board.image;
        // Discovery order is append-only. Existing raw indices stay valid in all views.
        for tab in self.tabs.iter_mut().filter(|t| t.work.id == sid) {
            tab.work.session = session.clone();
            tab.work.board = Some(board.clone());
            tab.work.nodes = model::discover(&session);
            tab.tree = tree(&tab.work.nodes, &tab.search);
            if let Some(i) = tab.selected {
                tab.highlight(i);
            }
        }
        let tab = &mut self.tabs[self.current];
        let index = signal_index(&tab.work, id)?;
        tab.search.clear();
        tab.tree = tree(&tab.work.nodes, "");
        tab.select(index);
        tab.rate = request.rate.to_string();
        // A full chart stack should leave the new declaration available to Watch.
        tab.error = tab
            .work
            .watch(index, WatchOptions::new(request.rate), true, &self.pump)
            .err();
        Ok(())
    }
}

fn signal_index(w: &Workspace, id: &CapabilityId) -> Result<usize, String> {
    w.nodes
        .iter()
        .position(|n| n.signal.as_ref().is_some_and(|s| &s.id == id))
        .ok_or_else(|| format!("Missing signal {id}"))
}

#[cfg(test)]
mod tests;
