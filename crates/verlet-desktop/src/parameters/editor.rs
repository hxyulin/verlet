use super::*;
use rxui::{Cx, ElementRef, Task};

pub struct Panel {
    pub sets: sets::Sets,
    /// Filters the rows by ID.
    pub search: String,
    pub revision: rxui::Value<u64>,
    pub scroll: rxui::ScrollHandle,
    /// Keeps focus in the panel while a request disables its buttons.
    pub focus: ElementRef,
    /// The set filter. The Browser has its own search beside this panel.
    pub filter_focus: ElementRef,
    /// The filter of the review, which opens over this panel.
    pub review_focus: ElementRef,
    pub rows: Vec<Row>,
    /// One background read of several rows.
    reading: Option<Task>,
    /// The first draft of the open editor, or the place it will take.
    pub draft_focus: ElementRef,
    pub(super) lifetime: Arc<()>,
}

impl Panel {
    pub fn changed(&self) {
        self.revision.update(|n| *n = n.wrapping_add(1));
    }

    pub fn new(session: &Session) -> Self {
        let mut panel = Self {
            sets: Default::default(),
            search: String::new(),
            revision: rxui::Value::default(),
            scroll: rxui::ScrollHandle::new(),
            focus: ElementRef::new(),
            filter_focus: ElementRef::new(),
            review_focus: ElementRef::new(),
            reading: None,
            draft_focus: ElementRef::new(),
            lifetime: Arc::new(()),
            rows: vec![],
        };
        panel.append(session);
        panel
    }

    // Probe catalogs only append. Keep drafts and tasks pinned to their rows.
    pub fn append(&mut self, session: &Session) {
        self.rows.extend(
            discover(session)
                .into_iter()
                .skip(self.rows.len())
                .map(|spec| Row {
                    spec,
                    state: State::default(),
                    baseline: None,
                    checked: None,
                    draft: vec![],
                    draft_revision: rxui::Value::default(),
                    task: None,
                    error: None,
                    open: false,
                    awaiting: None,
                    kept: None,
                    first: None,
                }),
        );
    }

    pub fn reading(&self) -> bool {
        self.reading.is_some()
    }

    /// The row whose editor shows.
    pub fn opened(&self) -> Option<usize> {
        self.rows.iter().position(|r| r.open)
    }

    /// Opens one parameter and closes the rest. Their drafts stay.
    pub fn open(&mut self, index: Option<usize>) {
        for (i, row) in self.rows.iter_mut().enumerate() {
            row.awaiting = None;
            row.open = Some(i) == index;
        }
    }

    /// Rows with a value that was typed but not written.
    pub fn drafts(&self) -> impl Iterator<Item = usize> {
        (0..self.rows.len()).filter(|&i| self.rows[i].edits() > 0)
    }

    pub(super) fn settle(&mut self) {
        self.rows.iter_mut().for_each(Row::settle);
    }

    /// Carries typed text into a new session. It waits for a new baseline,
    /// because the target can hold other values by now.
    pub fn keep_drafts(&mut self, old: &Self) {
        for row in &mut self.rows {
            if let Some(was) = old.rows.iter().find(|r| r.spec.info == row.spec.info) {
                row.open = was.open;
                // A reconnect may change fields the user never edited.
                let edits: Vec<_> = was
                    .draft
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| was.dirty(*i))
                    .map(|(i, text)| (i, text.clone()))
                    .collect();
                row.kept = (!edits.is_empty())
                    .then_some(edits)
                    .or_else(|| was.kept.clone());
            }
        }
    }
}

pub struct Row {
    pub spec: Spec,
    state: State,
    baseline: Option<Value>,
    checked: Option<ParameterSnapshot>,
    pub draft: Vec<String>,
    draft_revision: rxui::Value<u64>,
    task: Option<Task>,
    pub error: Option<String>,
    /// The editor stays below the list. A draft outlives a closed editor.
    pub open: bool,
    /// Where Edit put focus. The first draft takes it once the read arrives,
    /// unless the user has moved on.
    pub awaiting: Option<ElementRef>,
    /// Drafts from before a reconnect. The next read turns them into edits.
    kept: Option<Vec<(usize, String)>>,
    /// The first value read in this session.
    first: Option<Value>,
}

fn evidence(s: &Option<ParameterSnapshot>) -> Option<(verlet_core::probe::FirmwareIdentity, u32)> {
    let s = s.as_ref()?;
    Some((s.firmware_identity()?, s.revision()?))
}

impl Row {
    fn member<'a>(&self, value: &'a Value, i: usize) -> &'a Value {
        match value {
            Value::Record(values) => &values[self.spec.info.fields[i].field.as_ref().unwrap()],
            v => v,
        }
    }
    fn texts(&self, value: &Value) -> Vec<String> {
        (0..self.spec.info.fields.len())
            .map(|i| self.member(value, i).to_string())
            .collect()
    }
    pub fn active(&self, i: usize) -> String {
        self.state
            .active
            .as_ref()
            .map_or_else(|| "—".into(), |v| self.member(v, i).to_string())
    }
    /// Something read this parameter.
    pub fn known(&self) -> bool {
        self.state.active.is_some()
    }
    pub fn busy(&self) -> bool {
        self.task.is_some() || self.state.busy
    }
    pub fn stale(&self) -> bool {
        self.state.needs_read
    }
    pub fn needs_refresh(&self, session: &Session) -> bool {
        self.stale()
            || self
                .state
                .checked
                .as_ref()
                .is_some_and(|snapshot| snapshot.firmware_identity() != session.firmware_identity())
    }
    pub fn last(&self) -> Option<&Attempt> {
        self.state.last.as_ref()
    }
    pub fn can_restore(&self) -> bool {
        self.state.previous.is_some()
    }
    /// The text that Restore puts back in one field.
    pub fn previous(&self, i: usize) -> Option<String> {
        let old = self.state.previous.as_ref()?;
        Some(self.member(old, i).to_string())
    }
    /// The first value that this session read from one field.
    pub fn first(&self, i: usize) -> Option<String> {
        Some(self.member(self.first.as_ref()?, i).to_string())
    }
    fn settle(&mut self) {
        // Another writer, or a reviewed set, already put the draft there.
        if self.edits() > 0 && (0..self.draft.len()).all(|i| self.draft[i] == self.active(i)) {
            self.discard();
        }
    }
    /// The complete replacement that the draft asks for.
    pub(super) fn proposal(&self) -> Option<sets::Entry> {
        let value = self
            .spec
            .replace(self.baseline.as_ref()?, &self.changes())
            .ok()?;
        self.spec.observed(&value).ok()
    }
    /// A draft that waits for a read after a reconnect.
    pub fn kept(&self) -> bool {
        self.kept.is_some()
    }
    pub fn discard(&mut self) {
        self.kept = None;
        self.baseline = self.state.active.clone();
        self.checked = self.state.checked.clone();
        self.draft = self
            .baseline
            .as_ref()
            .map(|v| self.texts(v))
            .unwrap_or_default();
        self.error = None;
    }
    pub fn draft_changed(&self) {
        self.draft_revision.update(|n| *n = n.wrapping_add(1));
    }
    /// Fields whose draft differs from the baseline.
    pub fn edits(&self) -> usize {
        // Browser rows and the Tuning footer both show the number of edits.
        self.draft_revision.get();
        (0..self.draft.len()).filter(|&i| self.dirty(i)).count()
    }
    /// The last value read for one field, or for a scalar parameter.
    pub fn value(&self, field: Option<&str>) -> Option<String> {
        let i = self
            .spec
            .info
            .fields
            .iter()
            .position(|f| f.field.as_deref() == field)?;
        self.state.active.as_ref().map(|_| self.active(i))
    }
    pub fn restore(&mut self) {
        if let Some(old) = &self.state.previous {
            self.draft = self.texts(old);
            self.baseline = self.state.active.clone();
            self.checked = self.state.checked.clone();
            self.error = None;
        }
    }
    pub(super) fn stage(&mut self, current: Value, proposed: Value) -> bool {
        if self.busy() || self.stale() || (0..self.draft.len()).any(|i| self.dirty(i)) {
            return false;
        }
        self.state.active = Some(current);
        self.discard();
        self.draft = self.texts(&proposed);
        true
    }
    pub fn dirty(&self, i: usize) -> bool {
        self.baseline
            .as_ref()
            .is_some_and(|b| self.member(b, i).to_string() != self.draft[i])
    }
    pub fn changed(&self, i: usize) -> bool {
        matches!((&self.baseline, &self.state.active), (Some(b), Some(a))
            if !self.member(b, i).identical(self.member(a, i)) || evidence(&self.checked) != evidence(&self.state.checked))
    }
    pub fn conflict(&self) -> bool {
        (0..self.draft.len()).any(|i| self.changed(i))
    }
    pub fn overlapping(&self, i: usize) -> bool {
        self.changed(i) && self.dirty(i) && self.draft[i] != self.active(i)
    }
    pub fn resolve(&mut self, i: usize, keep: bool) {
        let active = self.state.active.as_ref().unwrap();
        if !keep {
            self.draft[i] = self.active(i);
        }
        if let (Some(Value::Record(base)), Value::Record(now)) = (&mut self.baseline, active) {
            let key = self.spec.info.fields[i].field.as_ref().unwrap();
            base.insert(key.clone(), now[key].clone());
        } else {
            self.checked = self.state.checked.clone();
            self.baseline = Some(active.clone())
        }
    }
    pub fn rebase(&mut self) {
        for i in 0..self.draft.len() {
            if !self.dirty(i) {
                self.draft[i] = self.active(i);
            }
        }
        self.baseline = self.state.active.clone();
        self.checked = self.state.checked.clone();
        self.error = None;
    }
    pub fn valid(&self, i: usize) -> bool {
        let d = self
            .spec
            .member(self.spec.info.fields[i].field.as_deref())
            .unwrap();
        parse(d, &self.draft[i]).is_some()
    }
    fn changes(&self) -> Vec<Change> {
        (0..self.draft.len())
            .filter(|&i| self.dirty(i))
            .map(|i| Change {
                field: self.spec.info.fields[i].field.clone(),
                value: self.draft[i].clone(),
            })
            .collect()
    }
    pub fn can_apply(&self) -> bool {
        !self.busy()
            && !self.stale()
            && !self.conflict()
            && self.baseline.as_ref().is_some_and(|b| {
                self.spec
                    .replace(b, &self.changes())
                    .is_ok_and(|v| !v.identical(b))
            })
    }
    fn observe(&mut self, s: &State) {
        let changed = evidence(&self.state.checked) != evidence(&s.checked)
            || match (&self.state.active, &s.active) {
                (None, None) => false,
                (Some(a), Some(b)) => !a.identical(b),
                _ => true,
            };
        self.state = s.clone();
        if self.first.is_none() {
            self.first.clone_from(&s.active);
        }
        if changed && !(0..self.draft.len()).any(|i| self.dirty(i)) {
            let kept = self.kept.take();
            self.discard();
            if self.draft.is_empty() {
                self.kept = kept;
            } else if let Some(edits) = kept {
                for (index, text) in edits {
                    self.draft[index] = text;
                }
            }
        }
    }
}

impl Desk {
    pub fn sync_parameters(&mut self) {
        for tab in &mut self.tabs {
            let sets = &mut tab.parameters.sets;
            if let Some(progress) = &sets.progress {
                sets.written = progress.completed();
            }
        }
        let mut book = self.tuning.0.lock().unwrap();
        // The acquisition pump can wake the UI on every frame.
        if !std::mem::take(&mut book.changed) {
            return;
        }
        for tab in &mut self.tabs {
            for row in &mut tab.parameters.rows {
                if let Some(s) = book.states.get(&(tab.work.id, row.spec.id.clone())) {
                    row.observe(s)
                }
            }
        }
    }

    pub fn read_parameter(&mut self, index: usize, cx: &mut Cx<'_, Self>) {
        self.run_parameter(index, false, cx);
    }

    /// Opens the editor on an existing draft, or on a baseline read now.
    pub fn edit_parameter(&mut self, index: usize, cx: &mut Cx<'_, Self>) {
        self.change_panels(|dock| dock.show(crate::docking::Panel::Tuning));
        let tab = self.active();
        tab.parameters.sets.show = false;
        // Keep a filter that still shows the row.
        let query = tab.parameters.search.trim().to_lowercase();
        if !tab.parameters.rows[index]
            .spec
            .info
            .id
            .to_lowercase()
            .contains(&query)
        {
            tab.parameters.search.clear();
        }
        tab.parameters.open(Some(index));
        // A ref per opening keeps a late blur or read from targeting another field.
        tab.parameters.draft_focus = ElementRef::new();
        let row = &mut tab.parameters.rows[index];
        let read = row.edits() == 0 && tab.connected && !row.spec.info.fields.is_empty();
        if read && row.draft.is_empty() && !row.busy() && row.spec.info.read_only.is_none() {
            row.awaiting = Some(tab.parameters.draft_focus.clone());
        }
        self.land(cx);
        if read {
            self.read_parameter(index, cx);
        }
        cx.notify();
    }

    /// Focus the editor while the first read is in flight. The reply may
    /// transfer focus only while this exact opening is still active.
    pub fn land(&mut self, cx: &mut Cx<'_, Self>) {
        let panel = &self.active().parameters;
        let Some(index) = panel.opened() else { return };
        let row = &panel.rows[index];
        if row.draft.is_empty() || row.spec.info.read_only.is_some() {
            cx.focus(&panel.focus);
        } else {
            cx.focus(&panel.draft_focus);
        }
    }

    /// Reads several rows in one task, in order. A draft keeps its baseline.
    pub fn read_parameters(&mut self, rows: &[usize], cx: &mut Cx<'_, Self>) {
        let tuning = self.tuning.clone();
        let wake = self.inspect_wake.clone();
        let tab = self.active();
        if !tab.connected || tab.parameters.reading() {
            return;
        }
        let lifetime = Arc::downgrade(&tab.parameters.lifetime);
        let mut specs = Vec::new();
        for &i in rows {
            let row = &mut tab.parameters.rows[i];
            if !row.busy() && !row.spec.info.fields.is_empty() {
                row.error = None;
                specs.push((i, row.spec.clone()));
            }
        }
        let endpoint = Endpoint {
            session: tab.work.session.clone(),
            remote: None,
            tuning,
            lifetime: lifetime.clone(),
            wake,
        };
        tab.parameters.reading = Some(job::request(
            cx,
            async move {
                let mut failed = Vec::new();
                for (i, spec) in specs {
                    // The tab closed. Nobody is left to show the rest to.
                    if endpoint.lifetime.upgrade().is_none() {
                        break;
                    }
                    if let Err(e) = endpoint.read(&spec).await {
                        failed.push((i, e.to_string()));
                    }
                    if let Some(wake) = &endpoint.wake {
                        wake();
                    }
                }
                failed
            },
            move |app, result, _| {
                app.sync_parameters();
                let Some(tab) = app
                    .tabs
                    .iter_mut()
                    .find(|t| Weak::ptr_eq(&Arc::downgrade(&t.parameters.lifetime), &lifetime))
                else {
                    return;
                };
                tab.parameters.reading = None;
                tab.parameters.rows.iter_mut().for_each(Row::settle);
                match result {
                    Ok(failed) => {
                        for (i, e) in failed {
                            tab.parameters.rows[i].error = Some(e);
                        }
                    }
                    Err(e) => tab.error = Some(e.to_string()),
                }
            },
        ));
    }

    /// Plots a scalar parameter, so a chart shows when the target follows it.
    pub fn plot_parameter(&mut self, index: usize) {
        self.error = None;
        let full = self.count() >= crate::MAX_ROWS;
        let tab = &mut self.tabs[self.current];
        let at = verlet_core::tree::NodeRef::capability(tab.parameters.rows[index].spec.id.clone());
        let Some(slot) = tab.work.ensure_signal(&at) else {
            return;
        };
        if full && tab.work.row(slot).is_none() {
            tab.error = Some(format!("Remove a row first (limit {})", crate::MAX_ROWS));
            return;
        }
        let options = tab.parameter_schedule(Some(slot));
        tab.error = tab.work.watch(slot, options, true, &self.pump).err();
        if tab.error.is_none() {
            self.change_panels(|dock| dock.show(crate::docking::Panel::Analysis));
        }
    }

    pub fn discard_drafts(&mut self) {
        for row in &mut self.active().parameters.rows {
            if !row.busy() {
                row.discard();
                row.draft_changed();
            }
        }
    }

    pub fn apply_parameter(&mut self, index: usize, cx: &mut Cx<'_, Self>) {
        self.run_parameter(index, true, cx)
    }

    fn run_parameter(&mut self, index: usize, apply: bool, cx: &mut Cx<'_, Self>) {
        let tuning = self.tuning.clone();
        let wake = self.inspect_wake.clone();
        let tab = self.active();
        let row = &mut tab.parameters.rows[index];
        if !tab.connected
            || row.busy()
            || (apply && (!row.can_apply() || row.needs_refresh(&tab.work.session)))
        {
            return;
        }
        let lifetime = Arc::downgrade(&tab.parameters.lifetime);
        let endpoint = Endpoint {
            session: tab.work.session.clone(),
            remote: None,
            tuning,
            lifetime: lifetime.clone(),
            wake,
        };
        let spec = row.spec.clone();
        let changes = row.changes();
        let baseline = row.baseline.clone().map(|value| Baseline {
            value,
            checked: row.checked.clone(),
        });
        row.error = None;
        row.task = Some(job::request(
            cx,
            async move {
                if apply {
                    endpoint
                        .apply(&spec, EditId::default(), changes, baseline)
                        .await
                        .map(|a| matches!(a.outcome, Outcome::Verified | Outcome::Unchanged))
                } else {
                    endpoint.read(&spec).await.map(|_| false)
                }
            },
            move |app, result, cx| {
                app.sync_parameters();
                let visible = app.board_is_live() && !app.on_home() && !app.control_dialog_open();
                let current = app.current;
                if let Some((position, tab)) =
                    app.tabs.iter_mut().enumerate().find(|(_, t)| {
                        Weak::ptr_eq(&Arc::downgrade(&t.parameters.lifetime), &lifetime)
                    })
                {
                    let row = &mut tab.parameters.rows[index];
                    row.task = None;
                    row.settle();
                    if let Some(place) = row.awaiting.take()
                        && visible
                        && position == current
                        && row.open
                        && !tab.parameters.sets.show
                        && tab
                            .work
                            .charts
                            .document
                            .dock
                            .visible(crate::docking::Panel::Tuning)
                        && tab.connected
                        && !apply
                        && matches!(result, Ok(Ok(false)))
                        && !row.draft.is_empty()
                        && place == tab.parameters.draft_focus
                    {
                        cx.focus(&place);
                    }
                    match result {
                        Ok(Ok(true)) => row.discard(),
                        Ok(Ok(false)) => (),
                        Ok(Err(e)) => row.error = Some(e.to_string()),
                        Err(e) => row.error = Some(e.to_string()),
                    }
                }
            },
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnect_restores_only_edited_fields_after_a_fresh_read() {
        let session = verlet_core::demo::tuning_target()
            .unwrap()
            .open()
            .unwrap()
            .into();
        let read = |ki| State {
            active: Some(Value::Record(
                [
                    ("kp".into(), Value::F32(0.5)),
                    ("ki".into(), Value::F32(ki)),
                ]
                .into(),
            )),
            ..State::default()
        };
        let mut old = Panel::new(&session);
        old.rows[0].observe(&read(10.));
        old.rows[0].draft[0] = "1.8".into();
        let mut waiting = Panel::new(&session);
        waiting.keep_drafts(&old);
        assert!(waiting.rows[0].kept());
        assert!(!waiting.rows[0].can_apply());

        let mut new = Panel::new(&session);
        new.keep_drafts(&waiting);
        new.rows[0].observe(&read(8.));
        new.settle();
        assert_eq!(new.rows[0].draft, ["1.8", "8"]);
        assert_eq!(new.rows[0].edits(), 1);
        assert!(new.rows[0].can_apply());

        let mut rebuilt = Panel::new(&session);
        rebuilt.rows[0].spec.info.fields.swap(0, 1);
        rebuilt.keep_drafts(&old);
        assert!(!rebuilt.rows[0].kept());
    }
}
