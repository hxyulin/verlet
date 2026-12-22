//! The Peripherals branch of the Browser: what this build declares, then what
//! the chip offers. Rows come from the built-in chip description and the
//! declarations the session holds. Nothing here reads the target.
use crate::session::Session;
use std::collections::{HashMap, HashSet};
use verlet_chip::{Description, DmaRequest, Hit, Peripheral, Pin, Register};
use verlet_core::{
    stm32::{Associations, Instance, Metric, Problem},
    tree::NodeRef,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    Routes,
    Interrupts,
    Registers,
}

/// One row, by name or by position in the fixed chip description. It is no
/// capability: it has no slot, no operation and no place in a saved file.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Resource {
    Root,
    /// The instances that this build does not declare.
    Chip,
    Instance(String),
    /// Stands for the signal of an instance and a metric key.
    Metric(String, String),
    Problem(usize),
    Section(String, Section),
    Pin(String, usize),
    Dma(String, usize),
    Interrupt(String, usize),
    Register(String, String),
}

pub struct Peripherals {
    chip: String,
    description: Option<Description>,
    stm32: Associations,
}

/// Search results and the rows that lead to them.
#[derive(Default)]
pub struct Found {
    pub hits: HashSet<Resource>,
    pub paths: HashSet<Resource>,
    /// The field that made a register a result.
    pub hints: HashMap<Resource, String>,
    pub more: bool,
}

pub fn dma_route(request: &DmaRequest) -> String {
    [&request.dmamux, &request.dma, &request.channel]
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(" ")
}

impl Peripherals {
    /// `None` for a session without a chip, and for a chip that has neither a
    /// description nor declarations.
    pub fn new(session: &Session) -> Option<Self> {
        Self::from_parts(
            session.chip()?,
            session.stm32().cloned().unwrap_or_default(),
        )
    }

    pub fn from_parts(chip: &str, mut stm32: Associations) -> Option<Self> {
        let description = Description::builtin(chip).ok();
        if let Some(d) = &description {
            stm32 = stm32.check_instances(|name| d.peripheral(name).is_ok());
        }
        (description.is_some() || !stm32.instances().is_empty() || !stm32.problems().is_empty())
            .then(|| Self {
                chip: chip.to_owned(),
                description,
                stm32,
            })
    }

    pub fn chip(&self) -> &str {
        &self.chip
    }

    pub fn description(&self) -> Option<&Description> {
        self.description.as_ref()
    }

    pub fn declared(&self, instance: &str) -> Option<&Instance> {
        self.stm32.instance(instance)
    }

    pub fn problem(&self, index: usize) -> Option<&Problem> {
        self.stm32.problems().get(index)
    }

    pub fn metric(&self, instance: &str, key: &str) -> Option<&Metric> {
        self.declared(instance)?
            .metrics
            .iter()
            .find(|m| m.key.as_str() == key)
    }

    /// The signal behind a metric row, by its exact capability ID.
    pub fn signal(&self, at: &Resource) -> Option<NodeRef> {
        let Resource::Metric(instance, key) = at else {
            return None;
        };
        Some(NodeRef::capability(
            self.metric(instance, key)?.signal.clone(),
        ))
    }

    pub fn peripheral(&self, instance: &str) -> Option<&Peripheral> {
        self.description.as_ref()?.peripheral(instance).ok()
    }

    pub fn pin(&self, instance: &str, index: usize) -> Option<&Pin> {
        self.peripheral(instance)?.pins.get(index)
    }

    pub fn dma(&self, instance: &str, index: usize) -> Option<&DmaRequest> {
        self.peripheral(instance)?.dma.get(index)
    }

    /// Signal, interrupt name and vector number.
    pub fn interrupt(&self, instance: &str, index: usize) -> Option<(&str, String)> {
        let route = self.peripheral(instance)?.interrupts.get(index)?;
        let number = self
            .description
            .as_ref()?
            .interrupt_number(&route.interrupt)
            .map_or_else(String::new, |n| format!(" · {n}"));
        Some((&route.signal, format!("{}{number}", route.interrupt)))
    }

    pub fn register(&self, instance: &str, name: &str) -> Option<Register> {
        let d = self.description.as_ref()?;
        d.register(self.peripheral(instance)?, name).ok()
    }

    /// Whether the build says anything. A chip alone needs no second level.
    fn annotated(&self) -> bool {
        !self.stm32.instances().is_empty() || !self.stm32.problems().is_empty()
    }

    pub fn parent(&self, at: &Resource) -> Option<Resource> {
        use Resource as R;
        Some(match at {
            R::Root => return None,
            R::Chip | R::Problem(_) => R::Root,
            R::Instance(name) if self.annotated() && self.declared(name).is_none() => R::Chip,
            R::Instance(_) => R::Root,
            R::Metric(name, _) | R::Section(name, _) => R::Instance(name.clone()),
            R::Pin(name, _) | R::Dma(name, _) => R::Section(name.clone(), Section::Routes),
            R::Interrupt(name, _) => R::Section(name.clone(), Section::Interrupts),
            R::Register(name, _) => R::Section(name.clone(), Section::Registers),
        })
    }

    pub fn children(&self, at: &Resource) -> Vec<Resource> {
        use Resource as R;
        match at {
            R::Root => {
                let declared = self.stm32.instances().iter();
                let mut rows: Vec<_> = declared.map(|i| R::Instance(i.name.clone())).collect();
                rows.extend((0..self.stm32.problems().len()).map(R::Problem));
                match self.description {
                    Some(_) if self.annotated() => rows.push(R::Chip),
                    Some(_) => rows.extend(self.children(&R::Chip)),
                    None => {}
                }
                rows
            }
            R::Chip => {
                let all = self.description.iter().flat_map(|d| d.peripherals());
                all.filter(|p| self.declared(&p.name).is_none())
                    .map(|p| R::Instance(p.name.clone()))
                    .collect()
            }
            R::Instance(name) => {
                let metrics = self.declared(name).into_iter().flat_map(|i| &i.metrics);
                let mut rows: Vec<_> = metrics
                    .map(|m| R::Metric(name.clone(), m.key.as_str().to_owned()))
                    .collect();
                if let Some(p) = self.peripheral(name) {
                    // A layout is parsed only when its section opens.
                    for (section, any) in [
                        (Section::Routes, !p.pins.is_empty() || !p.dma.is_empty()),
                        (Section::Interrupts, !p.interrupts.is_empty()),
                        (Section::Registers, p.registers.is_some()),
                    ] {
                        rows.extend(any.then(|| R::Section(name.clone(), section)));
                    }
                }
                rows
            }
            R::Section(name, section) => {
                let Some(p) = self.peripheral(name) else {
                    return Vec::new();
                };
                match section {
                    Section::Routes => (0..p.pins.len())
                        .map(|i| R::Pin(name.clone(), i))
                        .chain((0..p.dma.len()).map(|i| R::Dma(name.clone(), i)))
                        .collect(),
                    Section::Interrupts => (0..p.interrupts.len())
                        .map(|i| R::Interrupt(name.clone(), i))
                        .collect(),
                    Section::Registers => {
                        let registers = self.description.as_ref().map(|d| d.registers(p));
                        registers
                            .and_then(Result::ok)
                            .into_iter()
                            .flatten()
                            .map(|r| R::Register(name.clone(), r.name))
                            .collect()
                    }
                }
            }
            _ => Vec::new(),
        }
    }

    /// Whether a row has others below it. This parses no register layout.
    pub fn branch(&self, at: &Resource) -> bool {
        matches!(at, Resource::Section(..)) || !self.children(at).is_empty()
    }

    /// Declared instances start open. Everything the chip merely offers
    /// starts closed.
    pub fn starts_open(&self, at: &Resource) -> bool {
        match at {
            Resource::Root => self.annotated(),
            Resource::Instance(name) => self.declared(name).is_some(),
            _ => false,
        }
    }

    pub fn contains(&self, at: &Resource) -> bool {
        self.parent(at)
            .is_none_or(|parent| self.children(&parent).contains(at))
    }

    pub fn label(&self, at: &Resource) -> String {
        use Resource as R;
        let label = match at {
            R::Root => Some("Peripherals".into()),
            R::Chip => Some(self.chip.clone()),
            R::Instance(name) => Some(name.clone()),
            R::Metric(name, key) => self.metric(name, key).map(|m| m.key.label().to_owned()),
            R::Problem(i) => self.problem(*i).map(|p| p.resource.clone()),
            R::Section(_, Section::Routes) => Some("Possible routes".into()),
            R::Section(_, Section::Interrupts) => Some("Interrupts".into()),
            R::Section(_, Section::Registers) => Some("Registers".into()),
            R::Pin(name, i) => self
                .pin(name, *i)
                .map(|p| format!("{} · {}", p.signal, p.pin)),
            R::Dma(name, i) => self
                .dma(name, *i)
                .map(|r| format!("{} · {}", r.signal, dma_route(r))),
            R::Interrupt(name, i) => self.interrupt(name, *i).map(|r| r.0.to_owned()),
            R::Register(_, name) => Some(name.clone()),
        };
        label.unwrap_or_default()
    }

    /// The first `limit` matches in the chip description, after every match
    /// among the declarations.
    pub fn search(&self, query: &str, limit: usize) -> Found {
        use Resource as R;
        let mut found = Found::default();
        let words = query.to_lowercase();
        let has = |text: &str| {
            let text = text.to_lowercase();
            words.split_whitespace().all(|w| text.contains(w))
        };
        for i in self.stm32.instances() {
            if has(&i.name) {
                found.hits.insert(R::Instance(i.name.clone()));
            }
            for m in &i.metrics {
                let key = m.key.as_str();
                if has(&format!("{} {key} {} {}", i.name, m.key.label(), m.signal)) {
                    found.hits.insert(R::Metric(i.name.clone(), key.into()));
                }
            }
        }
        for (i, p) in self.stm32.problems().iter().enumerate() {
            if has(&p.to_string()) {
                found.hits.insert(R::Problem(i));
            }
        }
        let mut offset = Some(0);
        while let (Some(from), Some(d)) = (offset.filter(|n| *n < limit), &self.description) {
            // A malformed layout ends the results. The other rows stay.
            let Ok(page) = d.search(None, query, from) else {
                break;
            };
            for hit in page.hits {
                let field = match &hit {
                    Hit::Field { field, .. } => Some(field.name.clone()),
                    _ => None,
                };
                let Some(at) = self.row(hit) else { continue };
                // A register that matches by itself needs no reason.
                if found.hits.insert(at.clone())
                    && let Some(field) = field
                {
                    found.hints.insert(at, field);
                }
            }
            offset = page.next_offset;
        }
        found.more = offset.is_some_and(|n| n >= limit);
        for hit in &found.hits {
            let mut at = self.parent(hit);
            while let Some(parent) = at.filter(|p| !found.paths.contains(p)) {
                at = self.parent(&parent);
                found.paths.insert(parent);
            }
        }
        found
    }

    fn row(&self, hit: Hit) -> Option<Resource> {
        use Resource as R;
        Some(match hit {
            Hit::Peripheral { instance, .. } => R::Instance(instance),
            Hit::Pin { instance, pin } => {
                let i = self
                    .peripheral(&instance)?
                    .pins
                    .iter()
                    .position(|p| *p == pin)?;
                R::Pin(instance, i)
            }
            Hit::Dma { instance, request } => {
                let i = self
                    .peripheral(&instance)?
                    .dma
                    .iter()
                    .position(|r| *r == request)?;
                R::Dma(instance, i)
            }
            Hit::Interrupt {
                instance, route, ..
            } => {
                let i = self
                    .peripheral(&instance)?
                    .interrupts
                    .iter()
                    .position(|r| *r == route)?;
                R::Interrupt(instance, i)
            }
            Hit::Register {
                instance, register, ..
            } => R::Register(instance, register.name),
            Hit::Field {
                instance, register, ..
            } => R::Register(instance, register),
        })
    }
}
