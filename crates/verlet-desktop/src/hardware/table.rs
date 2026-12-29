//! Resolve names with the same catalog, ELF browser and probe extension as Symbols.
use super::*;
use crate::{
    model::MAX_ROWS,
    parameters::{Spec, table::Receipt},
    workspace::Step,
};
use std::sync::Weak;
use verlet_core::{Descriptor, Operation, Type};

pub(crate) enum Choice {
    Catalog(String, NodeRef),
    Elf(Box<browser::Node>),
}
impl Choice {
    pub fn name(&self) -> &str {
        match self {
            Self::Catalog(s, _) => s,
            Self::Elf(n) => n.field.as_ref().map_or(&n.label, |f| &f.display),
        }
    }
}

impl Tab {
    pub(crate) fn complete_table(&mut self, query: String) {
        let q = query.trim().to_lowercase();
        let sheet = &mut self.sheet;
        sheet.query = query;
        sheet.choices.clear();
        sheet.error = None;
        if q.is_empty() {
            return;
        }
        for (cap, _) in self.work.session.discovery() {
            if cap.signature(Operation::Subscribe).is_some()
                && (cap.path.to_lowercase().contains(&q)
                    || cap.id.as_str().to_lowercase().contains(&q))
            {
                sheet.choices.push(Choice::Catalog(
                    cap.path.clone(),
                    NodeRef::capability(cap.id.clone()),
                ));
            }
        }
        for at in self.work.subscriptions(&q, 0, 12, None, |_| true) {
            if let Some(node) = self.work.signal_at(&at)
                && !sheet
                    .choices
                    .iter()
                    .any(|c| matches!(c,Choice::Catalog(_,a) if a==&at))
            {
                sheet.choices.push(Choice::Catalog(node.path, at));
            }
        }
        if let Some(image) = self
            .symbols
            .as_ref()
            .and_then(|s| s.image.as_ref())
            .or_else(|| self.work.board.as_ref().and_then(|b| b.image.as_ref()))
        {
            if let Ok(page) = image.roots(&q, 0) {
                sheet
                    .choices
                    .extend(page.rows.into_iter().map(Box::new).map(Choice::Elf))
            }
            // Scope member searches to matching roots. Walking every DWARF
            // record on every keystroke can exhaust the member search budget.
            if let Some(end) = sheet.query.trim().find(['.', '['])
                && let Ok(page) = image.roots(&sheet.query.trim()[..end], 0)
            {
                for root in page.rows.into_iter().take(6) {
                    if let Some(path) = model::selectors(&sheet.query.trim()[end..])
                        && let Ok(info) = image.index.member_summary(root.id, &path)
                        && let Ok(symbol) = image.index.resolve(SymbolQuery::Id(root.id))
                    {
                        let member = verlet_core::elf::Member {
                            root: symbol,
                            path,
                            info,
                        };
                        let node = browser::Node::member(member, sheet.query.trim().into(), 0);
                        if node.field.is_some() || node.branch {
                            sheet.choices.push(Choice::Elf(Box::new(node)));
                            continue;
                        }
                    }
                    if let Ok(page) = image.members(Some(root.id), &sheet.query) {
                        sheet
                            .choices
                            .extend(page.rows.into_iter().take(6).map(Box::new).map(Choice::Elf));
                    }
                }
            }
        }
        sheet
            .choices
            .sort_by_key(|c| !c.name().eq_ignore_ascii_case(&q));
        sheet.choices.truncate(6);
    }

    pub(crate) fn ram_destination(&self, i: usize) -> Result<Option<&Spec>, String> {
        let board = self.work.board.as_ref().ok_or("No write binding")?;
        let signal = self.work.nodes[i].signal.as_ref().unwrap();
        let origin = board.origins.get(&signal.id).ok_or("No write binding")?;
        if origin.sdk_label().is_some() {
            return Err("SDK signal has no write binding".into());
        }
        if !origin.read.deref_offsets.is_empty() {
            return Err("Pointer chain".into());
        }
        if let Memory::Elf(symbol) = &origin.memory {
            let image = board.image.as_ref().ok_or("Open the matching ELF")?;
            let path: Vec<_> = symbol
                .member
                .iter()
                .map(|s| match s {
                    Step::Field(f) => Selector::Field(f.clone()),
                    Step::Index(i) => Selector::Index(*i),
                })
                .collect();
            let read = image
                .index
                .resolve_edit(symbol.symbol_id, &path)
                .map_err(|e| e.to_string())?;
            if read != origin.read {
                return Err("ELF selection changed".into());
            }
        } else {
            return Err("Select a named ELF scalar".into());
        }
        let overlaps = |other: &Declaration| {
            let a = &origin.read;
            let b = &other.read;
            a.address < b.address.saturating_add(b.ty.width())
                && b.address < a.address.saturating_add(a.ty.width())
        };
        if board
            .origins
            .values()
            .any(|o| o.sdk_label().is_some() && overlaps(o))
        {
            return Err("Overlapping SDK storage".into());
        }
        for row in &self.parameters.rows {
            if let Some(other) = board.origins.get(&row.spec.id) {
                if origin.same_read(other)
                    && row.spec.info.write_binding.as_deref() == Some("debug-ram")
                {
                    if let Some(reason) = &row.spec.info.read_only {
                        return Err(reason.clone());
                    }
                    return Ok(Some(&row.spec));
                }
                if overlaps(other) {
                    return Err("Overlapping parameter storage".into());
                }
            }
        }
        if self.work.session.remote().is_some_and(|r| !r.owner()) {
            return Err("Only the window that connected the board can edit RAM".into());
        }
        Ok(None)
    }
}

fn leaves(d: &Descriptor, at: NodeRef, out: &mut Vec<NodeRef>) -> Result<(), String> {
    let child = |step| {
        let mut next = at.clone();
        if let NodeRef::Value { select, .. } = &mut next {
            select.push(step)
        }
        next
    };
    match &d.ty {
        Type::Scalar(_) => out.push(at),
        Type::InvocationId => return Err("Not a scalar".into()),
        Type::Record { fields, .. } => {
            for f in fields {
                leaves(&f.value, child(Selector::Field(f.name.clone())), out)?
            }
        }
        Type::Array { element, length } => {
            for i in 0..length.maximum() {
                leaves(element, child(Selector::Index(i)), out)?
            }
        }
    }
    if out.len() > MAX_ROWS {
        return Err(format!("Select at most {MAX_ROWS} rows"));
    }
    Ok(())
}

impl Desk {
    pub(crate) fn table_add(&mut self, n: usize, cx: &mut Context<'_, Self>) {
        let tab = self.active();
        if !tab.connected || tab.sheet.pending.is_some() {
            return;
        }
        if n >= tab.sheet.choices.len() {
            tab.sheet.error = Some("No matching watch".into());
            return;
        }
        let choice = tab.sheet.choices.remove(n);
        tab.complete_table(String::new());
        let result = match choice {
            Choice::Catalog(_, at) => self.add_catalog(at),
            Choice::Elf(node) => self.add_elf(*node, cx),
        };
        self.active().sheet.error = result.err();
    }

    fn add_catalog(&mut self, at: NodeRef) -> Result<(), String> {
        let mut remaining = MAX_ROWS.saturating_sub(self.count());
        let w = &mut self.tabs[self.current].work;
        let mut refs = Vec::new();
        leaves(w.descriptor(&at).ok_or("Unavailable")?, at, &mut refs)?;
        let mut staged = vec![];
        for at in refs {
            let i = w.ensure_signal(&at).ok_or("Not a scalar")?;
            if w.row(i).is_some_and(model::Row::running) {
                continue;
            }
            if w.row(i).is_none() {
                remaining = remaining.checked_sub(1).ok_or("Remove watches first")?
            }
            staged.push(w.stage_watch(i, WatchOptions::new(10), &self.pump)?);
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

    fn add_elf(&mut self, node: browser::Node, cx: &mut Context<'_, Self>) -> Result<(), String> {
        let tab = self.active();
        let board = tab.work.board.as_deref().ok_or("No board")?;
        let image = tab
            .symbols
            .as_ref()
            .and_then(|s| s.image.as_ref())
            .or(board.image.as_ref())
            .ok_or("No ELF")?;
        let mut browser = browser::Browser::default();
        browser.refresh_existing(&tab.work);
        let mut stack = vec![node];
        let mut budget = 4096usize;
        while let Some(node) = stack.pop() {
            budget = budget.checked_sub(1).ok_or("Select a smaller branch")?;
            if node.branch {
                let (children, count) = image.children(&node, 0)?;
                if count > children.len() {
                    return Err("Select a smaller branch".into());
                }
                stack.extend(children.into_iter().rev());
            } else if node.field.is_some() {
                browser.page.rows = vec![node];
                browser.select(0, false, false)?;
            }
        }
        let mut items = vec![];
        for pick in browser.picks {
            let origin = image.declaration("app".into(), pick.field.id, &pick.field.path)?;
            let rate = if pick.rate.is_empty() {
                "10"
            } else {
                &pick.rate
            };
            items.push(Item::new(
                origin,
                &pick.name,
                &pick.unit,
                rate,
                Action::Watch,
            )?);
        }
        if items.is_empty() {
            return Err("No readable scalar members".into());
        }
        let request = Request {
            items,
            board: Board {
                image: Some(image.clone()),
                ..board.clone()
            },
            action: Action::Watch,
            service: tab.work.session.remote().is_some(),
        };
        let sid = tab.work.id;
        let task = self.extend_probe(sid, request, cx, |desk, view, result, _| {
            if let Some(tab) = desk
                .tabs
                .iter_mut()
                .find(|t| t.work.charts.document.view_id == view)
            {
                tab.sheet.pending = None;
                tab.sheet.error = result.err();
            }
        })?;
        self.active().sheet.pending = Some(task);
        Ok(())
    }

    pub(crate) fn enable_cell(
        &mut self,
        i: usize,
        text: String,
        permit: Weak<()>,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), String> {
        let tab = self.active();
        let board = tab.work.board.as_deref().ok_or("No board")?;
        let signal = tab.work.nodes[i].signal.as_ref().unwrap();
        let origin = board.origins[&signal.id].clone();
        let name = format!("table_edit_{:x}", origin.read.address);
        let unit = signal
            .descriptor
            .unit
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default();
        let item = Item::new(origin, &name, &unit, "", Action::EditRam)?;
        let request = Request {
            items: vec![item],
            board: board.clone(),
            action: Action::EditRam,
            service: tab.work.session.remote().is_some(),
        };
        let sid = tab.work.id;
        let task = self.extend_probe(sid, request, cx, move |desk, view, result, cx| {
            let Some(index) = desk
                .tabs
                .iter()
                .position(|t| t.work.charts.document.view_id == view && t.work.id == sid)
            else {
                return;
            };
            desk.tabs[index].sheet.pending = None;
            let result = result.and_then(|_| {
                desk.tabs[index]
                    .destination(i)?
                    .ok_or("Missing RAM binding")?;
                desk.write_cell(index, i, text, None, permit, cx)
            });
            if let Err(e) = result {
                desk.tabs[index]
                    .sheet
                    .results
                    .insert(i, Receipt::rejected(e));
            }
        })?;
        self.active().sheet.pending = Some(task);
        Ok(())
    }
}
