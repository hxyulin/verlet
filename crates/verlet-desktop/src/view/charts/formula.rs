use super::*;
use rxui::{Cx, Task};
mod sampling;
use crate::derived::Kind;
use crate::{
    charts::{Definition, Inputs, Plan},
    workspace::Active,
};
use std::sync::Arc;
use verlet_core::{ScalarType, Type};

struct Preview {
    raw: History,
    result: History,
    window: Window,
    status: String,
    alignment: Vec<String>,
}

enum Action {
    Apply,
    Separate,
    Delete,
}

pub(crate) struct Editor {
    tab: Arc<()>,
    inputs: Inputs,
    choices: Vec<(String, String)>,
    query: String,
    picking: bool,
    focus: rxui::ElementRef,
    insertion: usize,
    draft: Definition,
    sampling: sampling::Controls,
    editing: bool,
    uses: Vec<String>,
    to: Option<ChartId>,
    plan: Option<Plan>,
    error: Option<String>,
    preview: Option<Preview>,
    task: Option<Task>,
    generation: Arc<()>,
    relayout: std::cell::Cell<bool>,
}

pub(super) fn reference(key: &str) -> String {
    if key.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return key.into();
    }
    format!(
        r#"ref("{}")"#,
        key.replace('\\', "\\\\").replace('"', "\\\"")
    )
}
impl Board<'_> {
    fn unique_key(self, inputs: &Inputs, base: &str) -> String {
        let mut key = base.to_owned();
        let mut suffix = 1;
        while inputs.contains_key(&key) || self.charts().definitions().any(|d| d.key == key) {
            suffix += 1;
            key = format!("{base}_{suffix}");
        }
        key
    }
    pub(super) fn formula_key(self, id: SignalId) -> String {
        if let Some(key) = self.charts().derived_name(id) {
            return key.into();
        }
        let active = match self {
            Self::Live(w) => Active::Live(w),
            Self::Replay(p, _) => Active::Replay(p),
        };
        active
            .inputs()
            .into_iter()
            .find(|(_, i)| i.id == id)
            .expect("charted input")
            .0
    }
}
impl Desk {
    pub(super) fn new_formula(
        &mut self,
        to: Option<ChartId>,
        preset: Option<(&str, String)>,
        cx: &mut Cx<'_, Self>,
    ) {
        let board = self.chart_board();
        let inputs = self.board().unwrap().inputs();
        let (base, expression) = preset.unwrap_or_default();
        let key = board.unique_key(&inputs, base);
        self.open_formula(
            inputs,
            Definition {
                sampling: None,
                id: board.charts().next_formula(),
                key,
                expression,
            },
            to,
            cx,
        );
    }
    pub(super) fn edit_formula(&mut self, id: SignalId, cx: &mut Cx<'_, Self>) {
        let active = self.board().unwrap();
        let draft = active.charts().definitions().find(|d| d.id == id).cloned();
        if let Some(draft) = draft {
            self.open_formula(active.inputs(), draft, None, cx);
        }
    }
    fn duplicate_formula(&mut self, cx: &mut Cx<'_, Self>) {
        let Some(editor) = &self.formula else { return };
        let board = self.chart_board();
        let id = board.charts().next_formula();
        let key = board.unique_key(&editor.inputs, &format!("{}_copy", editor.draft.key));
        let Some(original) = board
            .charts()
            .definitions()
            .find(|d| d.id == editor.draft.id)
        else {
            return;
        };
        let choice = (original.key.clone(), original.expression.clone());
        // Keep the draft's policy fields, including unfinished age edits.
        self.change_formula(
            |e| {
                e.draft.id = id;
                e.draft.key = key;
                e.choices.push(choice);
                e.editing = false;
                e.uses.clear();
            },
            cx,
        );
    }
    fn open_formula(
        &mut self,
        inputs: Inputs,
        draft: Definition,
        to: Option<ChartId>,
        cx: &mut Cx<'_, Self>,
    ) {
        let board = self.chart_board();
        let charts = board.charts();
        let choices = inputs
            .iter()
            .filter(|(_, i)| !matches!(i.descriptor.ty, Type::Scalar(ScalarType::Bool)))
            .map(|(k, i)| {
                (
                    k.clone(),
                    if i.id.raw().is_some() {
                        board.name(i.id).to_owned()
                    } else {
                        "Unavailable".into()
                    },
                )
            })
            .chain(
                charts
                    .definitions()
                    .filter(|d| d.id != draft.id)
                    .map(|d| (d.key.clone(), d.expression.clone())),
            )
            .collect();
        let editor = Editor {
            tab: charts.document.token.clone(),
            inputs,
            choices,
            query: String::new(),
            picking: draft.expression.is_empty(),
            focus: rxui::ElementRef::new(),
            insertion: 0,
            editing: draft.id != charts.next_formula(),
            uses: charts.uses(draft.id),
            sampling: sampling::Controls::new(draft.sampling.as_ref()),
            draft,
            to,
            plan: None,
            error: None,
            preview: None,
            task: None,
            generation: Arc::new(()),
            relayout: std::cell::Cell::new(false),
        };
        self.charts().menu = None;
        self.formula = Some(editor);
        self.change_formula(|_| {}, cx);
    }
    fn change_formula(&mut self, change: impl FnOnce(&mut Editor), cx: &mut Cx<'_, Self>) {
        let Some(mut editor) = self.formula.take() else {
            return;
        };
        change(&mut editor);
        editor.preview = None;
        editor.task = None;
        editor.plan = None;
        editor.generation = Arc::new(());
        editor.relayout.set(true);
        editor.error = editor.check(self.chart_board(), cx).err();
        self.formula = Some(editor);
    }
    fn apply_formula(&mut self, action: Action) {
        let Some(mut editor) = self.formula.take() else {
            return;
        };
        if !Arc::ptr_eq(&editor.tab, &self.charts().document.token) {
            return;
        }
        let result = if matches!(action, Action::Delete) {
            self.charts()
                .delete_formula(&editor.inputs, editor.draft.id)
        } else if let Some(plan) = editor.plan.take() {
            let to = if matches!(action, Action::Separate) {
                None
            } else {
                editor.to
            };
            self.charts().apply_formula(plan, &editor.draft.key, to)
        } else {
            Err("Enter a valid formula".into())
        };
        if let Err(e) = result {
            // Keep a rejected overlay available for the New chart action.
            editor.plan = self
                .charts()
                .propose(&editor.inputs, editor.draft.clone())
                .ok();
            editor.error = Some(e);
            self.formula = Some(editor);
        } else if self.media.selected.is_some() {
            self.playback().release_hidden();
        }
    }
}
impl Editor {
    fn check(&mut self, board: Board<'_>, cx: &mut Cx<'_, Desk>) -> Result<(), String> {
        self.sampling.timelines.clear();
        if self.draft.expression.trim().is_empty() {
            return Ok(());
        }
        self.sampling.timelines = board
            .charts()
            .timelines(&self.inputs, &self.draft.expression)?;
        if self.draft.key.trim().is_empty() {
            return Err("Enter a formula name".into());
        }
        self.draft.sampling = self.sampling.sampling()?;
        let plan = board.charts().propose(&self.inputs, self.draft.clone())?;
        let key = self.draft.key.clone();
        let meta = plan.program.output(&key).unwrap();
        let driver = meta.driver.clone();
        let input = &self.inputs[&driver];
        let program = plan.program.clone();
        let batch = plan.preview_batch(&key, |i| board.frame(i));
        self.plan = Some(plan);
        let Some(raw) = input.id.raw() else {
            return Err(format!("{driver} unavailable. Rebind to preview."));
        };
        let batch = batch?;
        let window = match board {
            Board::Live(w) => {
                let end = w
                    .row(raw)
                    .and_then(|row| row.visible().latest())
                    .unwrap_or_default();
                Window::new(end, w.span, w.offset(input.clock))
            }
            Board::Replay(..) => board.viewport(input.clock).window,
        };
        let generation = self.generation.clone();
        self.task = Some(cx.spawn_blocking(
            move || {
                let (data, range, result) = batch.preview(&program, &driver)?;
                let alignment = sampling::summary(&result, &data.events[range], window);
                let events = visible(&result, window);
                let valid = events
                    .iter()
                    .filter(|v| matches!(v, Event::Sample(_)))
                    .count();
                let status = match (valid, events.iter().next_back()) {
                    (_, None) => result.waiting().unwrap_or_else(|| "No samples".into()),
                    (0, Some(Event::WarmingUp { .. })) => "Warming up".into(),
                    (0, Some(Event::Invalid { reason, .. })) => reason.into(),
                    _ => format!("{valid} valid samples"),
                };
                let window = match (events.iter().next(), events.iter().next_back()) {
                    (Some(a), Some(b)) if alignment.is_empty() && b.time() > a.time() => Window {
                        start: a.time(),
                        span: b.time() - a.time(),
                    },
                    _ => window,
                };
                Ok::<_, String>(Preview {
                    raw: History::Raw(data),
                    result,
                    window,
                    status,
                    alignment,
                })
            },
            move |app, result, cx| {
                cx.notify();
                if let Some(editor) = &mut app.formula
                    && Arc::ptr_eq(&generation, &editor.generation)
                {
                    editor.task = None;
                    match result.map_err(|e| e.to_string()).and_then(|v| v) {
                        Ok(preview) => editor.preview = Some(preview),
                        Err(e) => editor.error = Some(e),
                    }
                }
            },
        ));
        Ok(())
    }
}

// RXUI03-STUB A page_formula
impl crate::Desk {
    pub(crate) fn page_formula(&self, ui: &mut rxui::Ui<'_, Self>) {
        ui.label("Formula · unavailable during migration");
    }
}
