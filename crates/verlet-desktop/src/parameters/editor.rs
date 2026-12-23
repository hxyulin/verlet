use super::*;
use rxui::{Context, FocusHandle, FocusPlacement, Task};

pub struct Panel {
    pub sets: sets::Sets,
    pub rows: Vec<Row>,
    /// The first draft of the open editor, or the place it will take.
    pub draft_focus: FocusHandle,
    pub(super) lifetime: Arc<()>,
}

impl Panel {
    pub fn new(session: &Session) -> Self {
        let mut panel = Self {
            sets: Default::default(),
            draft_focus: FocusHandle::new(),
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
                    task: None,
                    error: None,
                    open: false,
                    awaiting: None,
                }),
        );
    }
}

pub struct Row {
    pub spec: Spec,
    state: State,
    baseline: Option<Value>,
    checked: Option<ParameterSnapshot>,
    pub draft: Vec<String>,
    task: Option<Task>,
    pub error: Option<String>,
    /// The editor shows below the row. A draft outlives a closed editor.
    pub open: bool,
    /// Where Edit put focus. The first draft takes it once the read arrives,
    /// unless the user has moved on.
    pub awaiting: Option<FocusPlacement>,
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
    pub fn discard(&mut self) {
        self.baseline = self.state.active.clone();
        self.checked = self.state.checked.clone();
        self.draft = self
            .baseline
            .as_ref()
            .map(|v| self.texts(v))
            .unwrap_or_default();
        self.error = None;
    }
    /// Fields whose draft differs from the baseline.
    pub fn edits(&self) -> usize {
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
        if changed && !(0..self.draft.len()).any(|i| self.dirty(i)) {
            self.discard();
        }
    }
}

impl Desk {
    pub fn sync_parameters(&mut self) {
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

    pub fn read_parameter(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        self.run_parameter(index, false, cx);
    }

    /// Opens the editor on an existing draft, or on a baseline read now.
    pub fn edit_parameter(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        let tab = self.active();
        tab.browse.choose();
        let place = tab.parameters.draft_focus.placement(cx).ok();
        let row = &mut tab.parameters.rows[index];
        row.open = true;
        let read = row.edits() == 0;
        if read {
            row.awaiting.clone_from(&place);
        }
        if let Some(place) = place {
            let _ = place.focus(cx);
        }
        if read {
            self.read_parameter(index, cx);
        }
    }

    pub fn apply_parameter(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        self.run_parameter(index, true, cx)
    }

    fn run_parameter(&mut self, index: usize, apply: bool, cx: &mut Context<'_, Self>) {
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
        row.task = Some(cx.spawn_blocking(
            move || {
                if apply {
                    endpoint
                        .apply(&spec, EditId::default(), changes, baseline)
                        .map(|a| matches!(a.outcome, Outcome::Verified | Outcome::Unchanged))
                } else {
                    endpoint.read(&spec).map(|_| false)
                }
            },
            move |app, result, cx| {
                app.sync_parameters();
                if let Some(tab) = app
                    .tabs
                    .iter_mut()
                    .find(|t| Weak::ptr_eq(&Arc::downgrade(&t.parameters.lifetime), &lifetime))
                {
                    let row = &mut tab.parameters.rows[index];
                    row.task = None;
                    if let Some(place) = row.awaiting.take()
                        && !row.draft.is_empty()
                    {
                        let _ = place.focus(cx);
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
