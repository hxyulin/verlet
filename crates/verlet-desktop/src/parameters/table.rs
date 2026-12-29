//! One-shot field edits. The watch is only a display source.
use super::*;
use crate::{Tab, model::Index};
use rxui::{Cx, Task};
use verlet_core::Selector;

#[derive(Default)]
pub(crate) struct Sheet {
    pub scroll: rxui::ScrollHandle,
    pub focus: [rxui::ElementRef; crate::model::MAX_ROWS],
    pub query: String,
    pub choices: Vec<crate::hardware::table::Choice>,
    pub draft: Option<(Index, String)>,
    origin: Option<CellTarget>,
    pub results: HashMap<Index, Receipt>,
    pub pending: Option<Task>,
    pub error: Option<String>,
}

/// Both the session and the editing permission can change while a field is mounted.
#[derive(Clone)]
pub(crate) struct CellTarget {
    session: Weak<()>,
    permit: Weak<()>,
    at: verlet_core::tree::NodeRef,
}
impl CellTarget {
    pub(crate) fn new(tab: &Tab, i: Index, permit: &Arc<()>) -> Self {
        Self {
            session: Arc::downgrade(&tab.parameters.lifetime),
            permit: Arc::downgrade(permit),
            at: tab.work.nodes[i].at.clone(),
        }
    }

    pub(crate) fn matches(&self, tab: &Tab, i: Index, permit: &Arc<()>) -> bool {
        self.session
            .ptr_eq(&Arc::downgrade(&tab.parameters.lifetime))
            && self.permit.ptr_eq(&Arc::downgrade(permit))
            && tab.work.row(i).is_some()
            && tab.work.nodes[i].at == self.at
    }
}

impl Sheet {
    pub(crate) fn propose(&mut self, i: Index, text: String, target: CellTarget) {
        self.draft = Some((i, text));
        self.origin = Some(target);
    }

    pub fn blur(&mut self, i: Index) {
        if self.draft.as_ref().is_some_and(|(n, _)| *n == i) {
            self.draft = None;
            self.origin = None;
        }
    }
}

pub(crate) struct Receipt {
    pub message: String,
    pub undo: Option<(Value, Value)>,
}

impl Receipt {
    pub fn rejected(reason: impl std::fmt::Display) -> Self {
        Self {
            message: format!("Rejected · {reason}"),
            undo: None,
        }
    }
    fn outcome(a: Attempt, previous: Value, sent: Value) -> Self {
        let detail = a.message.as_deref().unwrap_or("");
        match a.outcome {
            Outcome::Verified => Self {
                message: "Verified".into(),
                undo: Some((previous, sent)),
            },
            Outcome::Unchanged => Self {
                message: "Unchanged".into(),
                undo: None,
            },
            Outcome::Conflict => Self::rejected("Value changed"),
            Outcome::Rejected | Outcome::NotSent
                if !matches!(
                    a.code.as_deref(),
                    Some("ram_unverified" | "ram_mismatch" | "outcome_unknown")
                ) =>
            {
                Self::rejected(detail)
            }
            _ => Self {
                message: format!("Unknown outcome · {detail}"),
                undo: None,
            },
        }
    }
}

/// Rounds a decimal to the nearest value, but never a nonzero one to zero.
fn cell_value(d: &Descriptor, text: &str) -> Result<Value, String> {
    let digits = text.split(['e', 'E']).next().unwrap_or_default();
    parse(d, text)
        .filter(|v| {
            !matches!(v, Value::F32(x) if *x == 0. && digits.contains(|c| matches!(c, '1'..='9')))
        })
        .ok_or_else(|| format!("Invalid {} or outside limits", d.ty))
}

impl Spec {
    pub(crate) fn table_input(&self, field: Option<&str>, text: &str) -> Result<Value, String> {
        cell_value(self.member(field).ok_or("Unknown field")?, text)
    }
}

impl Tab {
    pub(crate) fn destination(&self, i: Index) -> Result<Option<&Spec>, String> {
        let n = &self.work.nodes[i];
        if !self.connected || n.stale.is_some() {
            return Err("Disconnected or stale binding".into());
        }
        if self.work.session.viewer() {
            return Err(VIEWER.into());
        }
        let signal = n.signal.as_ref().ok_or("Missing signal")?;
        let spec = self
            .parameters
            .rows
            .iter()
            .find(|r| r.spec.id == signal.id)
            .map(|r| &r.spec);
        if let Some(s) = spec {
            if let Some(reason) = &s.info.read_only {
                return Err(reason.clone());
            }
            let d = s
                .descriptor
                .select(&signal.selection)
                .map_err(|e| e.to_string())?;
            if !d.compatible_with(&signal.descriptor) {
                return Err("Different watch and write types".into());
            }
            return Ok(Some(s));
        }
        self.ram_destination(i)
    }
}

impl Desk {
    pub(crate) fn toggle_editing(&mut self) {
        let id = self.active().work.id;
        if self.editing.remove(&id).is_none() {
            if self.active().connected && !self.active().work.session.viewer() {
                self.editing.insert(id, Arc::new(()));
            }
        } else {
            for t in self.tabs.iter_mut().filter(|t| t.work.id == id) {
                t.sheet.draft = None
            }
        }
    }

    pub(crate) fn submit_cell(&mut self, i: Index, undo: bool, cx: &mut Cx<'_, Self>) {
        let tab = &self.tabs[self.current];
        let Some(permit) = self.editing.get(&tab.work.id) else {
            return;
        };
        if tab.sheet.pending.is_some() || tab.work.row(i).is_none() {
            return;
        }
        if !undo
            && !tab
                .sheet
                .origin
                .as_ref()
                .is_some_and(|origin| origin.matches(tab, i, permit))
        {
            self.active().sheet.blur(i);
            return;
        }
        let permit = Arc::downgrade(permit);
        let input = if undo {
            tab.sheet
                .results
                .get(&i)
                .and_then(|r| r.undo.clone())
                .map(|(old, sent)| (old.to_string(), Some(sent)))
        } else {
            tab.sheet
                .draft
                .as_ref()
                .filter(|(n, _)| *n == i)
                .map(|(_, s)| (s.clone(), None))
        };
        let Some((text, expected)) = input else {
            return;
        };
        self.active().sheet.draft = None;
        if let Err(reason) = self.write_cell(self.current, i, text, expected, permit, cx) {
            self.active()
                .sheet
                .results
                .insert(i, Receipt::rejected(reason));
        }
    }

    pub(crate) fn write_cell(
        &mut self,
        tab_index: usize,
        i: Index,
        text: String,
        expected: Option<Value>,
        permit: Weak<()>,
        cx: &mut Cx<'_, Self>,
    ) -> Result<(), String> {
        let tab = &self.tabs[tab_index];
        permit.upgrade().ok_or("Editing disabled")?;
        let text = text.trim().to_owned();
        let spec = tab.destination(i)?;
        let signal = tab.work.nodes[i].signal.as_ref().unwrap();
        let path = signal.selection.clone();
        let field = match path.as_slice() {
            [] => None,
            [Selector::Field(name)] => Some(name.clone()),
            _ => return Err("Unsupported parameter field".into()),
        };
        let sent = cell_value(&signal.descriptor, &text)?;
        let Some(spec) = spec.cloned() else {
            return self.enable_cell(i, text, permit, cx);
        };
        spec.table_input(field.as_deref(), &text)?;
        let lifetime = Arc::downgrade(&tab.parameters.lifetime);
        let endpoint = Endpoint {
            session: tab.work.session.clone(),
            lifetime: lifetime.clone(),
            tuning: self.tuning.clone(),
            remote: None,
            wake: self.inspect_wake.clone(),
        };
        let task = job::request(
            cx,
            async move {
                let (snapshot, _) = endpoint.refresh(&spec).await.map_err(|e| e.to_string())?;
                let previous = snapshot
                    .value()
                    .select(&path)
                    .map_err(|e| e.to_string())?
                    .clone();
                if expected.is_some_and(|v| !v.identical(&previous)) {
                    return Err("Value changed since write".to_string());
                }
                let changes = vec![Change { field, value: text }];
                let next = spec
                    .replace(snapshot.value(), &changes)
                    .map_err(|e| e.to_string())?;
                let base = Baseline {
                    value: snapshot.value().clone(),
                    checked: Some(snapshot),
                };
                let attempt = endpoint
                    .apply_if(
                        &spec,
                        EditId::default(),
                        changes,
                        Some((base, next)),
                        move || permit.upgrade().is_some(),
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(Receipt::outcome(attempt, previous, sent))
            },
            move |desk, result, _| {
                desk.sync_parameters();
                if let Some(tab) = desk
                    .tabs
                    .iter_mut()
                    .find(|t| Weak::ptr_eq(&Arc::downgrade(&t.parameters.lifetime), &lifetime))
                {
                    tab.sheet.pending = None;
                    let receipt = match result {
                        Ok(Ok(r)) => r,
                        Ok(Err(e)) => Receipt::rejected(e),
                        Err(_) => Receipt {
                            message: "Unknown outcome".into(),
                            undo: None,
                        },
                    };
                    tab.sheet.results.insert(i, receipt);
                }
            },
        );
        let sheet = &mut self.tabs[tab_index].sheet;
        sheet.results.remove(&i);
        sheet.pending = Some(task);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use verlet_core::ScalarType;

    #[test]
    fn table_parsing_and_limits() {
        let f = Descriptor::scalar(ScalarType::F32).with_limits(Limits::F32(-2., 2.));
        for s in ["NaN", "inf", "1.2x", "1e-50", "2.1", ""] {
            assert!(cell_value(&f, s).is_err(), "{s}")
        }
        for s in ["1.2", "12e-1", "1.2000", "1.20000000000000001"] {
            assert_eq!(cell_value(&f, s), Ok(Value::F32(1.2)))
        }
        let either = f.with_limits(Limits::F32Either(-1., 1.));
        assert!(cell_value(&either, "0").is_err());
        let u = Descriptor::scalar(ScalarType::U64);
        assert_eq!(
            cell_value(&u, "18446744073709551615"),
            Ok(Value::U64(u64::MAX))
        );
        for s in ["18446744073709551616", "-1", "1.0"] {
            assert!(cell_value(&u, s).is_err())
        }
    }

    #[test]
    fn table_permission_blur_and_session_change() {
        let mut desk = crate::tests::demo_desk();
        let id = desk.active().work.id;
        assert!(!desk.editing.contains_key(&id));
        desk.toggle_editing();
        let permit = Arc::downgrade(&desk.editing[&id]);
        let tab = &desk.tabs[desk.current];
        let i = tab.work.rows[0].node;
        let target = CellTarget::new(tab, i, &desk.editing[&id]);
        assert!(target.matches(tab, i, &desk.editing[&id]));
        let sheet = &mut desk.active().sheet;
        sheet.draft = Some((1, "9".into()));
        sheet.blur(1);
        assert!(sheet.draft.is_none());
        desk.toggle_editing();
        assert!(permit.upgrade().is_none());
        desk.toggle_editing();
        assert!(!target.matches(&desk.tabs[desk.current], i, &desk.editing[&id]));
        let next = crate::open_tuning(&desk.runtime).unwrap();
        desk.prefs.table_first = true;
        desk.add_tab(Tab::new(next, &desk.pump).unwrap());
        let tab = &desk.tabs[desk.current];
        assert!(!desk.editing.contains_key(&tab.work.id));
        assert!(
            tab.work
                .charts
                .document
                .dock
                .visible(crate::docking::Panel::Table)
        );
        desk.retire_tabs(id, Ok(()));
        assert!(!desk.editing.contains_key(&id));
    }

    #[test]
    fn table_unknown_outcomes_never_offer_undo() {
        for outcome in [
            Outcome::Unknown,
            Outcome::Applied,
            Outcome::Rejected,
            Outcome::Verified,
        ] {
            let verified = outcome == Outcome::Verified;
            let r = Receipt::outcome(
                Attempt {
                    edit_id: EditId::default(),
                    id: "gain".into(),
                    proposed: encode(&Value::U8(2)),
                    outcome,
                    observed: None,
                    code: None,
                    message: None,
                },
                Value::U8(1),
                Value::U8(2),
            );
            assert_eq!(r.undo.is_some(), verified);
        }
    }
}
