//! Resolve a saved experiment without opening a probe or starting any readers.
use super::{File, Loaded, Request, Run, SignalId, Snapshot, storage};
use crate::hardware::{Board, Declaration, Image, Memory, ProbeMemory};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    num::NonZeroU32,
    path::{Path, PathBuf},
    sync::Arc,
};
use verlet_core::{
    MemoryRead, MemoryType,
    probe::{ProbeSelector, SwdSpeed},
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hardware {
    pub chip: String,
    pub speed_khz: Option<NonZeroU32>,
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub images: IndexMap<String, Hint>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hint {
    pub path: Option<String>,
    // A user can locate a file outside the document directory for this run.
    #[serde(skip)]
    pub local: Option<PathBuf>,
}

pub(super) fn validate(file: &File) -> Result<(), String> {
    let hw = file.sources[0].hardware.as_ref();
    if (file.version == 4) != hw.is_some() {
        return Err("Hardware declarations require a version 4 source".into());
    }
    if let Some(hw) = hw
        && (hw.chip.trim().is_empty()
            || hw.images.len() > 64
            || hw.images.keys().any(|k| k.trim().is_empty())
            || hw.speed_khz.is_some_and(|k| k.get() > u32::MAX / 1000))
    {
        return Err("Invalid chip, image list or SWD clock".into());
    }
    for (name, s) in &file.signals {
        let Some(memory) = &s.memory else { continue };
        let hw = hw.ok_or("Memory requests require a hardware source")?;
        if !s.select.is_empty()
            || s.clock != "host"
            || s.ty.parse::<MemoryType>().is_err()
            || s.binding.as_deref().is_some_and(|b| b != "swd")
        {
            return Err(format!("signals.{name} needs a host-clock SWD scalar"));
        }
        if let Memory::Elf(sym) = memory {
            if !hw.images.contains_key(&sym.image) {
                return Err(format!("Unknown ELF image {}", sym.image));
            }
            sym.validate()?;
        }
    }
    Ok(())
}

impl Hardware {
    pub fn speed(&self) -> SwdSpeed {
        self.speed_khz.map(SwdSpeed::Khz).unwrap_or_default()
    }

    pub(super) fn for_board(board: &Board, prior: Option<Self>) -> Self {
        Self {
            chip: board.chip.clone(),
            speed_khz: match board.speed {
                SwdSpeed::Auto => None,
                SwdSpeed::Khz(k) => Some(k),
            },
            images: prior.map(|p| p.images).unwrap_or_default(),
        }
    }

    pub(super) fn capture(&mut self, origin: &Declaration, document: &Path) -> Memory {
        let mut memory = origin.memory.clone();
        if let (Memory::Elf(sym), Some(details)) = (&mut memory, &origin.details) {
            let hint = Hint {
                path: storage::relative_hint(document, &details.path),
                local: Some(details.path.clone()),
            };
            if let Some((key, _)) = self
                .images
                .iter()
                .find(|(_, v)| v.local == hint.local || hint.path.is_some() && hint.path == v.path)
            {
                sym.image = key.clone();
            } else {
                let base = sym.image.clone();
                let mut n = 1;
                while self.images.contains_key(&sym.image) {
                    n += 1;
                    sym.image = format!("{base}_{n}");
                }
                self.images.insert(sym.image.clone(), hint);
            }
        }
        memory
    }
}

impl Loaded {
    /// Where the images should be, whether or not the page has read them.
    #[cfg(target_family = "wasm")]
    pub(super) fn image_paths(&self) -> Vec<std::path::PathBuf> {
        let Some(hw) = &self.file.sources[0].hardware else {
            return vec![];
        };
        let folder = self.path.parent().unwrap_or(Path::new("/"));
        hw.images
            .values()
            .filter_map(|hint| {
                let named = hint.path.as_deref().map(|p| folder.join(p));
                hint.local.clone().or(named)
            })
            .collect()
    }

    pub(super) fn hardware_for(&self, path: &Path) -> Option<Hardware> {
        let mut hw = self.file.sources[0].hardware.clone()?;
        for hint in hw.images.values_mut() {
            if hint.local.is_none() {
                hint.local = hint.path.as_deref().and_then(|p| self.suggested_path(p));
            }
            if let Some(local) = &hint.local {
                hint.path = storage::relative_hint(path, local);
            } else if path != self.path {
                hint.path = None;
            }
        }
        Some(hw)
    }
}

pub struct Bench {
    pub view_id: crate::snapshot::ViewId,
    pub loaded: Loaded,
    /// The probe to look for first. Connecting still needs a click.
    pub probe: Option<ProbeSelector>,
    pub images: IndexMap<String, Result<Arc<Image>, String>>,
    pub rows: Vec<Row>,
    pub dirty: bool,
    pub token: Arc<()>,
    pub error: Option<String>,
    pub editing: Option<Edit>,
    ram: Option<ProbeMemory>,
}

pub struct Edit {
    pub index: usize,
    pub capability: String,
    pub rate: String,
    pub address: Option<String>,
}

pub struct Row {
    pub review: Review,
    pub affected: Vec<String>,
    pub skipped: bool,
}

pub enum Review {
    Ready(Declaration),
    Compatible(Declaration),
    Manual(Declaration),
    Blocked(String),
}

impl Row {
    pub fn ready(&self) -> Option<&Declaration> {
        match &self.review {
            Review::Ready(d) if !self.skipped => Some(d),
            _ => None,
        }
    }
}

fn validate_read(ram: &ProbeMemory, d: &Declaration, request: &Request) -> Result<(), String> {
    let read = &d.read;
    if read.ty.to_string() != request.ty {
        return Err(format!(
            "Expected {}, found {} at {:#x}",
            request.ty, read.ty, read.address
        ));
    }
    if !ram.accepts(read) {
        return Err(format!(
            "Read at {:#x} or its tag is misaligned or outside readable RAM",
            read.address
        ));
    }
    Ok(())
}

fn resolve(
    request: &Request,
    images: &IndexMap<String, Result<Arc<Image>, String>>,
    ram: &ProbeMemory,
) -> Result<Review, String> {
    match request.memory.as_ref().ok_or("No hardware declaration")? {
        Memory::Address { address } => {
            let ty = request.ty.parse().map_err(|_| "Invalid memory type")?;
            let d = Declaration::manual(MemoryRead::at(*address, ty));
            validate_read(ram, &d, request)?;
            Ok(Review::Manual(d))
        }
        Memory::Elf(old) => {
            let image = images[&old.image].as_ref().map_err(Clone::clone)?;
            let d = image.resolve(old)?;
            validate_read(ram, &d, request)?;
            let Memory::Elf(new) = &d.memory else {
                unreachable!()
            };
            if old == new
                || (old.symbol_id == new.symbol_id
                    && old.linkage_hex.is_none()
                    && old.previous_address == new.previous_address
                    && old.same_interpretation(new))
            {
                return Ok(Review::Ready(d));
            }
            if old.symbol_id == new.symbol_id
                || !old.same_interpretation(new)
                || !new.union_steps.is_empty()
            {
                return Err(format!(
                    "Check interpretation · {} at {:#x}",
                    new.declared_type, new.previous_address
                ));
            }
            Ok(Review::Compatible(d))
        }
    }
}

impl Bench {
    pub fn loading(loaded: Loaded) -> Self {
        let rows = loaded
            .file
            .signals
            .values()
            .map(|_| Row {
                review: Review::Blocked("Resolving…".into()),
                affected: vec![],
                skipped: false,
            })
            .collect();
        Self {
            view_id: Default::default(),
            probe: None,
            loaded,
            images: IndexMap::new(),
            rows,
            dirty: false,
            token: Arc::new(()),
            error: None,
            editing: None,
            ram: None,
        }
    }

    pub fn open(mut loaded: Loaded) -> Result<Self, String> {
        let mut hw = loaded
            .hardware_for(&loaded.path)
            .ok_or("No hardware source")?;
        let ram = ProbeMemory::new(&hw.chip).map_err(|e| e.to_string())?;
        let mut images = IndexMap::new();
        for (key, hint) in &mut hw.images {
            let result = hint
                .local
                .clone()
                .ok_or_else(|| "Locate ELF".to_string())
                .and_then(Image::indexed)
                .map(Arc::new);
            images.insert(key.clone(), result);
        }
        loaded.file.sources[0].hardware = Some(hw);
        let plan = loaded
            .file
            .plan(Run::Recording(0), |i, _| SignalId::Raw(i))?;
        let rows = loaded
            .file
            .signals
            .iter()
            .map(|(key, r)| Row {
                review: resolve(r, &images, &ram).unwrap_or_else(Review::Blocked),
                affected: loaded
                    .file
                    .derived
                    .keys()
                    .filter(|name| {
                        plan.program
                            .output(name)
                            .is_some_and(|o| o.inputs.contains(key))
                    })
                    .cloned()
                    .collect(),
                skipped: false,
            })
            .collect();
        Ok(Self {
            view_id: Default::default(),
            probe: None,
            loaded,
            images,
            rows,
            dirty: false,
            token: Arc::new(()),
            error: None,
            editing: None,
            ram: Some(ram),
        })
    }

    pub fn hardware(&self) -> &Hardware {
        self.loaded.file.sources[0]
            .hardware
            .as_ref()
            .expect("hardware tab")
    }

    pub fn indexed(&self) -> bool {
        self.ram.is_some()
    }

    pub fn replace(&mut self, key: &str, image: Arc<Image>) {
        let Some(ram) = &self.ram else { return };
        let path = storage::relative_hint(&self.loaded.path, &image.path);
        self.loaded.file.sources[0]
            .hardware
            .as_mut()
            .expect("hardware tab")
            .images[key] = Hint {
            path,
            local: Some(image.path.clone()),
        };
        self.images[key] = Ok(image);
        for (i, s) in self.loaded.file.signals.values().enumerate() {
            if matches!(&s.memory,Some(Memory::Elf(sym)) if sym.image==key) {
                self.rows[i].review = resolve(s, &self.images, ram).unwrap_or_else(Review::Blocked);
            }
        }
        self.dirty = true;
        self.error = None;
    }

    pub fn accept(&mut self, i: usize) {
        let row = &mut self.rows[i];
        let d = match &row.review {
            Review::Compatible(d) => {
                self.loaded.file.signals[i].memory = Some(d.memory.clone());
                self.dirty = true;
                d
            }
            Review::Manual(d) => d,
            _ => return,
        };
        row.review = Review::Ready(d.clone());
        row.skipped = false;
    }

    pub fn rebind(
        &mut self,
        i: usize,
        image: &Image,
        field: &crate::hardware::browser::Field,
        expected: MemoryType,
    ) -> Result<(), String> {
        let mut file = self.loaded.file.clone();
        let s = &mut file.signals[i];
        let Some(Memory::Elf(sym)) = &s.memory else {
            return Err("Select an ELF request".into());
        };

        let d = image.declaration(sym.image.clone(), field.id, &field.path)?;
        s.ty = expected.to_string();
        validate_read(self.ram.as_ref().ok_or("Chip unavailable")?, &d, s)?;
        s.memory = Some(d.memory.clone());
        file.validate()?;
        self.loaded.file = file;
        self.rows[i].review = Review::Ready(d);
        self.rows[i].skipped = false;
        self.dirty = true;
        self.error = None;
        Ok(())
    }

    pub fn edit(&mut self, i: usize) {
        let s = &self.loaded.file.signals[i];
        self.editing = Some(Edit {
            index: i,
            capability: s.capability.clone(),
            rate: s.rate_hz.to_string(),
            address: match &s.memory {
                Some(Memory::Address { address }) => Some(format!("{address:#x}")),
                _ => None,
            },
        });
        self.error = None;
    }

    pub fn apply_edit(&mut self) -> Result<(), String> {
        let edit = self.editing.as_ref().ok_or("No edit")?;
        let i = edit.index;
        let mut request = self.loaded.file.signals[i].clone();
        request.capability = edit.capability.trim().into();
        request.rate_hz = edit.rate.trim().parse().map_err(|_| "Enter a rate in Hz")?;
        request.validate()?;
        for (j, other) in self.loaded.file.signals.values().enumerate() {
            if i != j && crate::hardware::paths_conflict(&request.capability, &other.capability) {
                return Err(format!(
                    "{} conflicts with {}. Choose another ID.",
                    request.capability, other.capability
                ));
            }
        }
        if let Some(addr) = &edit.address {
            let address = crate::hardware::parse_address(addr)?;
            request.memory = Some(Memory::Address { address });
            self.rows[i].review = resolve(
                &request,
                &self.images,
                self.ram.as_ref().ok_or("Chip unavailable")?,
            )?;
        }
        self.loaded.file.signals[i] = request;
        self.dirty = true;
        self.editing = None;
        self.error = None;
        Ok(())
    }

    pub fn count(&self) -> usize {
        self.rows.iter().filter(|r| r.ready().is_some()).count()
    }

    pub(super) fn snapshot(&self, path: &Path) -> Snapshot {
        let mut file = self.loaded.file.clone();
        file.sources[0].hardware = self.loaded.hardware_for(path);
        if self.loaded.path != path {
            file.sources[0].recording = self
                .loaded
                .suggested_recording()
                .and_then(|p| storage::relative_hint(path, &p));
        }
        Snapshot {
            file,
            names: HashMap::new(),
            panels: HashMap::new(),
        }
    }
}
