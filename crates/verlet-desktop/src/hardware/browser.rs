//! Transient, image-local browsing. Only checked physical leaves survive filtering.
use super::{Image, Setup};
use crate::{Desk, charts::ChartId, model::MAX_ROWS};
use rxui::{Cx, Task};
use std::sync::Arc;
use verlet_core::{
    MemoryRead, Selector,
    elf::{Encoding, Member, SymbolId, SymbolQuery},
};

pub const PAGE: usize = 64;

#[derive(Clone)]
pub struct Field {
    pub id: SymbolId,
    pub path: Vec<Selector>,
    pub full: String,
    pub display: String,
    pub read: MemoryRead,
    pub union: bool,
}

impl Field {
    fn same(&self, other: &Self) -> bool {
        self.id == other.id && self.path == other.path
    }
}

struct Existing {
    field: Option<(SymbolId, Vec<crate::workspace::Step>)>,
    name: String,
    unit: String,
    rate: String,
}

pub struct Pick {
    pub field: Field,
    pub name: String,
    pub unit: String,
    pub rate: String,
}

pub struct Node {
    pub id: SymbolId,
    pub path: Vec<Selector>,
    pub label: String,
    pub ty: String,
    pub detail: String,
    pub field: Option<Field>,
    pub branch: bool,
    pub expanded: bool,
    pub depth: usize,
    pub range: Option<(usize, usize)>,
}

impl Node {
    pub(super) fn member(m: Member<'_>, label: String, depth: usize) -> Self {
        let full = m.root.full_path(&m.path);
        let info = m.info;
        let ty = info.ty.as_ref();
        let branch = ty.is_some_and(|t| {
            matches!(
                t.encoding,
                Encoding::Record | Encoding::Union | Encoding::Variants | Encoding::Array
            )
        });
        let range = ty
            .and_then(|t| t.count)
            .and_then(|n| usize::try_from(n).ok())
            .map(|n| (0, n));
        let id = m.root.id;
        let field = info.memory_read().ok().map(|read| Field {
            id,
            path: m.path.clone(),
            full: full.clone(),
            display: info.display_path,
            read,
            union: !info.union_steps.is_empty(),
        });
        let mut detail = full;
        if let Some(mode) = field.as_ref().and_then(|f| f.read.guard_mode()) {
            detail += &format!("   ·   Guarded, {mode}");
        }
        if let Some(a) = info.address {
            detail += &format!("   {a:#010x}");
        }
        if let Some(file) = &m.root.file {
            detail += &format!("   {file}");
            if let Some(line) = m.root.line {
                detail += &format!(":{line}");
            }
        }
        if !info.union_steps.is_empty() {
            detail += "   ·   Union interpretation";
        }
        if !branch && let Some(p) = info.problem {
            detail += &format!("   ·   {}", verlet_core::elf::Error::Binding(p));
        }
        let ty = ty.map_or_else(|| "—".into(), |t| t.name.clone());
        detail += &format!("   ·   {ty}");
        Self {
            id,
            path: m.path,
            label,
            ty,
            detail,
            field,
            branch,
            expanded: false,
            depth,
            range,
        }
    }
}

#[derive(Default)]
pub struct Page {
    pub rows: Vec<Node>,
    pub start: usize,
    pub more: bool,
    pub members: bool,
    pub scope: Option<SymbolId>,
}

fn nodes(rows: Vec<Member<'_>>) -> Vec<Node> {
    let labels = Member::labels(&rows);
    rows.into_iter()
        .zip(labels)
        .map(|(m, l)| Node::member(m, l, 0))
        .collect()
}

impl Image {
    pub fn roots(&self, query: &str, start: usize) -> Result<Page, String> {
        let q = query.to_lowercase();
        let mut roots = self
            .index
            .search("")
            .filter(|r| q.is_empty() || r.names.matches_lowercase(&q))
            .skip(start);
        let rows = roots
            .by_ref()
            .take(PAGE)
            .map(|root| {
                self.index
                    .summary(root.id)
                    .map(|info| Member {
                        root,
                        path: vec![],
                        info,
                    })
                    .map_err(|e| e.to_string())
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Page {
            rows: nodes(rows),
            start,
            more: roots.next().is_some(),
            ..Page::default()
        })
    }

    pub fn members(&self, scope: Option<SymbolId>, query: &str) -> Result<Page, String> {
        let results = self
            .index
            .filter_members(scope, query)
            .map_err(|e| match e {
                verlet_core::elf::Error::Limit => {
                    "Member search incomplete. Select a root and search its branch.".into()
                }
                _ => e.to_string(),
            })?;
        Ok(Page {
            rows: nodes(results),
            members: true,
            scope,
            ..Page::default()
        })
    }

    pub(super) fn children(
        &self,
        parent: &Node,
        start: usize,
    ) -> Result<(Vec<Node>, usize), String> {
        let root = self
            .index
            .resolve(SymbolQuery::Id(parent.id))
            .map_err(|e| e.to_string())?;
        let info = self
            .index
            .inspect(root.id, &parent.path)
            .map_err(|e| e.to_string())?;
        let array = info
            .ty
            .as_ref()
            .is_some_and(|t| t.encoding == Encoding::Array);
        let count = if array {
            info.ty
                .and_then(|t| t.count)
                .and_then(|n| usize::try_from(n).ok())
                .ok_or("Unknown array bounds")?
        } else {
            info.fields.len()
        };
        if start >= count {
            return Err(if count == 0 {
                "No inspectable members"
            } else {
                "Index outside this branch"
            }
            .into());
        }
        let mut rows = Vec::new();
        for i in start..(start.saturating_add(PAGE)).min(count) {
            let step = if array {
                Selector::Index(i)
            } else {
                Selector::Field(info.fields[i].name.clone())
            };
            let label = step.to_string();
            let mut path = parent.path.clone();
            path.push(step);
            let depth = parent.depth + 1;
            rows.push(match self.index.member_summary(root.id, &path) {
                Ok(info) => Node::member(Member { root, path, info }, label, depth),
                Err(e) => Node {
                    id: root.id,
                    detail: format!("{}   ·   {e}", root.full_path(&path)),
                    path,
                    label,
                    ty: "—".into(),
                    field: None,
                    branch: false,
                    expanded: false,
                    depth,
                    range: None,
                },
            });
        }
        Ok((rows, count))
    }
}

#[derive(Default)]
pub struct Browser {
    pub page: Page,
    pub focus: Option<usize>,
    anchor: Option<usize>,
    pub picks: Vec<Pick>,
    existing: Vec<Existing>,
    pub shift: bool,
    pub jump: String,
    pub target: Option<ChartId>,
    pub charts: Vec<(ChartId, String)>,
    pub search: Option<Task>,
    generation: Arc<()>,
}

impl Browser {
    pub(super) fn refresh_existing(&mut self, work: &crate::Workspace) {
        let board = work.board.as_ref().expect("probe workspace");
        // Each probe entry declares one scalar, so the catalog lists them
        // without a slot. Only a watched entry has one.
        self.existing = work
            .session
            .discovery()
            .filter_map(|(capability, _)| {
                let at = verlet_core::tree::NodeRef::capability(capability.id.clone());
                let signal = work.signal_at(&at)?.signal?;
                let field = match &board.origins.get(&signal.id)?.memory {
                    super::Memory::Elf(sym) => Some((sym.symbol_id, sym.member.clone())),
                    super::Memory::Address { .. } => None,
                };
                Some(Existing {
                    field,
                    name: signal.id.to_string(),
                    rate: work
                        .signal_slot(&at)
                        .and_then(|index| work.row(index))
                        .map(|row| row.options.rate_hz.to_string())
                        .unwrap_or_default(),
                    unit: signal
                        .descriptor
                        .unit
                        .as_ref()
                        .map(ToString::to_string)
                        .unwrap_or_default(),
                })
            })
            .collect();
    }

    pub(super) fn applied(&mut self, work: &crate::Workspace) {
        self.picks.clear();
        self.anchor = None;
        self.target = None;
        self.refresh_existing(work);
    }

    pub fn reset_page(&mut self, page: Page) {
        self.page = page;
        self.focus = None;
        self.anchor = None;
        self.jump.clear();
    }

    pub fn index(&self, f: &Field) -> Option<usize> {
        self.picks.iter().position(|p| p.field.same(f))
    }

    pub fn focused(&self) -> Option<&Node> {
        self.page.rows.get(self.focus?)
    }

    pub fn expand(&mut self, image: &Image, i: usize, start: Option<usize>) -> Result<(), String> {
        let node = &self.page.rows[i];
        self.focus = Some(i);
        self.anchor = None;
        self.jump.clear();
        if !node.branch {
            return Ok(());
        }
        let end = i
            + 1
            + self.page.rows[i + 1..]
                .iter()
                .take_while(|n| n.depth > node.depth)
                .count();
        if node.expanded && start.is_none() {
            self.page.rows.drain(i + 1..end);
            self.page.rows[i].expanded = false;
        } else {
            let start = start.unwrap_or_default();
            let (rows, count) = image.children(node, start)?;
            self.page.rows.splice(i + 1..end, rows);
            self.page.rows[i].expanded = true;
            self.page.rows[i].range = Some((start, count));
        }
        Ok(())
    }

    pub fn select(&mut self, i: usize, range: bool, single: bool) -> Result<(), String> {
        self.focus = Some(i);
        if !range
            && let Some(field) = &self.page.rows[i].field
            && let Some(pos) = self.index(field)
        {
            self.picks.remove(pos);
            self.anchor = Some(i);
            return Ok(());
        }
        let a = if range { self.anchor.unwrap_or(i) } else { i };
        let mut add = Vec::new();
        for row in &self.page.rows[a.min(i)..=a.max(i)] {
            if let Some(field) = &row.field
                && self.index(field).is_none()
            {
                if self.picks.len() + add.len() >= MAX_ROWS && !single {
                    return Err(format!("Select at most {MAX_ROWS} watches"));
                }
                add.push(field.clone());
            }
        }
        if add.is_empty() {
            return Ok(());
        }
        if single {
            self.picks.clear()
        }
        for f in add {
            let key = (
                f.id,
                f.path.iter().map(crate::workspace::Step::from).collect(),
            );
            if let Some(old) = self
                .existing
                .iter()
                .find(|old| old.field.as_ref() == Some(&key))
            {
                self.picks.push(Pick {
                    field: f,
                    name: old.name.clone(),
                    unit: old.unit.clone(),
                    rate: old.rate.clone(),
                });
                continue;
            }
            let base = f.display.split_whitespace().collect::<Vec<_>>().join("_");
            let mut name = base.clone();
            let mut n = 1;
            while self
                .picks
                .iter()
                .map(|p| &p.name)
                .chain(self.existing.iter().map(|e| &e.name))
                .any(|old| super::paths_conflict(old.trim(), &name))
            {
                n += 1;
                // Change the first segment so an existing parent cannot block every suffix.
                name = format!("{n}_{base}");
            }
            self.picks.push(Pick {
                field: f,
                name,
                unit: String::new(),
                rate: String::new(),
            });
        }
        if !range || self.anchor.is_none() {
            self.anchor = Some(i)
        }
        Ok(())
    }
}

impl Setup {
    pub fn install(&mut self, image: Arc<Image>) {
        self.browser = Browser {
            charts: std::mem::take(&mut self.browser.charts),
            existing: std::mem::take(&mut self.browser.existing),
            ..Browser::default()
        };
        self.query.clear();
        self.scroll = rxui::ScrollHandle::new();
        self.manual = false;
        match image.roots("", 0) {
            Ok(page) => self.browser.reset_page(page),
            Err(e) => self.error = Some(e),
        }
        // A manual control block address belongs to the previous image.
        self.rtt_address.clear();
        self.rtt &= matches!(image.rtt, Ok(Some(_)));
        self.image = Some(image);
    }

    pub fn click_symbol(&mut self, i: usize, range: bool) {
        let Some(node) = self.browser.page.rows.get(i) else {
            return;
        };
        let result = if node.branch && !range {
            self.browser
                .expand(self.image.as_ref().expect("open image"), i, None)
        } else {
            self.browser
                .select(i, range && self.rebind.is_none(), self.rebind.is_some())
        };
        self.error = result.err();
    }
}

impl Desk {
    pub fn picker_mut(&mut self) -> Option<&mut Setup> {
        if self.setup.is_some() {
            return self.setup.as_mut();
        }
        self.tabs.get_mut(self.current)?.symbols.as_mut()
    }

    pub fn search_symbols(
        &mut self,
        start: usize,
        members: bool,
        scope: Option<SymbolId>,
        cx: &mut Cx<'_, Self>,
    ) {
        let Some(s) = self.picker_mut() else { return };
        let Some(image) = s.image.clone() else { return };
        s.error = None;
        let query = s.query.clone();
        s.browser.generation = Arc::new(());
        let generation = Arc::downgrade(&s.browser.generation);
        let job = generation.clone();
        s.browser.search = Some(cx.spawn_blocking(
            move || {
                if job.strong_count() == 0 {
                    return Err("Search cancelled".into());
                }
                if members {
                    image.members(scope, &query)
                } else {
                    image.roots(&query, start)
                }
            },
            move |app, result, cx| {
                cx.notify();
                let Some(generation) = generation.upgrade() else {
                    return;
                };
                let Some(s) = app
                    .setup
                    .iter_mut()
                    .chain(app.tabs.iter_mut().filter_map(|t| t.symbols.as_mut()))
                    .find(|s| Arc::ptr_eq(&s.browser.generation, &generation))
                else {
                    return;
                };
                s.browser.search = None;
                match result.map_err(|e| e.to_string()).and_then(|r| r) {
                    Ok(page) => {
                        s.browser.reset_page(page);
                        s.scroll = rxui::ScrollHandle::new();
                    }
                    Err(e) => s.error = Some(e),
                }
            },
        ));
    }
}
