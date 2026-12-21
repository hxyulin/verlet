//! A draft owns no readers. Compile against the current tab and sample a bounded
//! snapshot in the background. Only Apply changes the shared chart layout.
mod sampling;
use super::{
    Board, C, ChartId, Desk, Event, History, Plot, Series, Side, SignalId, Ui, Window, grow,
    heading, ink, line, mono, quiet, small, spacer, visible,
};
use crate::view::style;
use crate::{
    charts::{Definition, Inputs, Plan},
    workspace::Active,
};
use rxui::{
    ButtonVariant, Context, Element, Icon, IntoElement, Overlay, Task, TextChangeEvent,
    TextOverflow, column, custom, icon, icon_button, modal, text_input,
};
use std::sync::Arc;
use verlet_core::{ScalarType, Type};
use verlet_desktop::derived::Kind;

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
    focus: rxui::FocusHandle,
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

impl Desk {
    pub(super) fn new_formula(
        &mut self,
        to: Option<ChartId>,
        preset: Option<(&str, String)>,
        cx: &mut Context<'_, Self>,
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

    pub(super) fn edit_formula(&mut self, id: SignalId, cx: &mut Context<'_, Self>) {
        let active = self.board().unwrap();
        let draft = active.charts().definitions().find(|d| d.id == id).cloned();
        if let Some(draft) = draft {
            self.open_formula(active.inputs(), draft, None, cx);
        }
    }

    fn duplicate_formula(&mut self, cx: &mut Context<'_, Self>) {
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
        cx: &mut Context<'_, Self>,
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
            focus: rxui::FocusHandle::new(),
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

    fn change_formula(&mut self, change: impl FnOnce(&mut Editor), cx: &mut Context<'_, Self>) {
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
    fn check(&mut self, board: Board<'_>, cx: &mut Context<'_, Desk>) -> Result<(), String> {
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
            move |app, result, _| {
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

    pub(crate) fn dialog(&self, cx: Ui<'_, '_>) -> Overlay {
        // Text edits can change the contents of the detached modal without
        // invalidating root geometry. Request one frame for the new controls.
        if self.relayout.replace(false) {
            cx.request_animation_frame();
        }
        let title = if self.editing {
            "Edit formula"
        } else {
            "New formula"
        };
        let mut header = crate::view::dialog_header()
            .child(icon(style::FORMULA.clone()).size(19., 19.))
            .child(heading(title).font_size(16.))
            .child(spacer());
        if self.editing {
            header = header.child(
                quiet("Duplicate")
                    .leading_icon(Icon::COPY)
                    .key("duplicate-formula")
                    .on_click(cx.listener(|app, _, cx| app.duplicate_formula(cx))),
            );
        }
        header = header.child(
            icon_button(Icon::X)
                .accessibility_label("Close formula")
                .on_click(cx.listener(|app, _, _| app.formula = None)),
        );
        let mut body = column()
            .fill_width()
            .padding_x(14.)
            .padding_y(6.)
            .gap(10.)
            .child(header);
        let name = if self.editing {
            mono(self.draft.key.clone())
                .color(C::Focus)
                .selectable(true)
                .text_overflow(TextOverflow::Ellipsis)
        } else {
            text_input(self.draft.key.clone())
                .accessibility_label("Formula name")
                .key("formula-name")
                .placeholder("Name")
                .fill_width()
                .on_change(cx.listener(|app, e: &TextChangeEvent, cx| {
                    app.change_formula(|d| d.draft.key = e.value.clone(), cx)
                }))
        };
        body = body.child(
            line()
                .fill_width()
                .child(name.width(126.))
                .child(mono("="))
                .child(grow(
                    text_input(self.draft.expression.clone())
                        .accessibility_label("Formula expression")
                        .font_family(rxui::FontFamily::Monospace)
                        .font_size(14.)
                        .key("formula-expression")
                        .focus_handle(self.focus.clone())
                        .text_editing_identity(rxui::TextEditingIdentity::new(self.insertion, 0))
                        .placeholder("moving_mean(speed, 100ms)")
                        .on_change(cx.listener(|app, e: &TextChangeEvent, cx| {
                            app.change_formula(|d| d.draft.expression = e.value.clone(), cx)
                        })),
                ))
                .child(
                    crate::view::toggle("Inputs", self.picking)
                        .leading_icon(Icon::PLUS)
                        .key("formula-inputs")
                        .on_click(cx.listener(|app, _, _| {
                            if let Some(d) = &mut app.formula {
                                d.picking = !d.picking;
                                d.relayout.set(true);
                            }
                        })),
                ),
        );
        let mut main = line().fill_width().height(326.).gap(14.);
        if self.picking {
            main = main
                .child(self.picker(cx))
                .child(rxui::row().width(1.).fill_height().background(C::Divider));
        }
        let mut right = grow(column().key("formula-content").fill_height().gap(8.));
        if let Some(controls) = self.sampling.view(cx, &self.choices) {
            right = right.child(controls);
        }
        body = body.child(main.child(right.child(self.preview_area(cx))));
        let mut actions = line()
            .key("formula-actions")
            .fill_width()
            .border_top(1.)
            .border_color(C::Divider)
            .height(48.);
        if !self.uses.is_empty() {
            let uses = format!("Used by {}", self.uses.join(", "));
            actions = actions.child(rxui::tooltip(
                cx,
                grow(small(&uses).text_overflow(TextOverflow::Ellipsis)).key("formula-uses"),
                uses,
            ));
        } else {
            if self.editing {
                actions = actions.child(
                    quiet("Delete")
                        .key("delete-formula")
                        .on_click(cx.listener(|app, _, _| app.apply_formula(Action::Delete))),
                );
            }
            actions = actions.child(spacer());
        }
        actions = actions.child(
            quiet("Cancel")
                .key("cancel-formula")
                .on_click(cx.listener(|app, _, _| app.formula = None)),
        );
        if self.to.is_some() {
            actions = actions.child(
                quiet("New chart")
                    .key("formula-separate")
                    .disabled(self.plan.is_none())
                    .on_click(cx.listener(|app, _, _| {
                        app.apply_formula(Action::Separate);
                    })),
            );
        }
        let action = if self.editing {
            "Apply"
        } else if self.to.is_some() {
            "Add trace"
        } else {
            "Add chart"
        };
        actions = actions.child(
            quiet(action)
                .width(86.)
                .key("apply-formula")
                .variant(ButtonVariant::Primary)
                .disabled(self.plan.is_none())
                .on_click(cx.listener(|app, _, _| app.apply_formula(Action::Apply))),
        );
        modal(body.child(actions))
            .accessibility_label(title)
            .width(if self.picking { 912. } else { 750. })
            .key("formula-editor")
            .on_dismiss(cx.listener(|app, _, _| app.formula = None))
    }

    fn picker(&self, cx: Ui<'_, '_>) -> Element {
        let query = self.query.to_lowercase();
        let mut list = grow(column().fill_width().scroll_y());
        for (key, path) in self
            .choices
            .iter()
            .filter(|(k, p)| k.to_lowercase().contains(&query) || p.to_lowercase().contains(&query))
            .take(64)
        {
            let token = reference(key);
            list = list.child(
                rxui::button(
                    column()
                        .fill_width()
                        .gap(2.)
                        .child(
                            mono(token.clone())
                                .color(C::Text)
                                .text_overflow(TextOverflow::Ellipsis),
                        )
                        .child(small(path.clone()).text_overflow(TextOverflow::Ellipsis)),
                )
                .variant(ButtonVariant::Quiet)
                .key(format!("insert-{key}"))
                .fill_width()
                .height(42.)
                .padding_x(6.)
                .padding_y(3.)
                .flex_shrink(0.)
                .on_click(cx.listener(move |app, _, cx| {
                    app.change_formula(|d| d.draft.expression.push_str(&token), cx);
                    // Reset the controlled input's caret to the end of the appended key.
                    if let Some(editor) = &mut app.formula {
                        editor.insertion += 1;
                        let _ = editor.focus.focus(cx);
                    }
                })),
            );
        }
        column()
            .width(218.)
            .fill_height()
            .gap(4.)
            .child(
                text_input(self.query.clone())
                    .accessibility_label("Search formula inputs")
                    .key("formula-search")
                    .fill_width()
                    .placeholder("Search inputs")
                    .on_change(cx.listener(|app, e: &TextChangeEvent, _| {
                        if let Some(editor) = &mut app.formula {
                            editor.query = e.value.clone();
                        }
                    })),
            )
            .child(list)
    }

    fn preview_area(&self, cx: Ui<'_, '_>) -> Element {
        let mut area = grow(column())
            .key("preview-area")
            .fill_width()
            .padding_y(4.)
            .gap(6.);
        if let Some(plan) = &self.plan {
            let meta = plan.program.output(&self.draft.key).unwrap();
            let input = &self.inputs[&meta.driver];
            let kind = match meta.kind {
                Kind::Integer => "i128",
                Kind::Float => "f64",
            };
            let unit = meta
                .unit
                .as_ref()
                .map_or("unit unknown".to_owned(), ToString::to_string);
            let mut info = line()
                .fill_width()
                .child(heading("Preview"))
                .child(small(format!(
                    "{kind}  ·  {unit}  ·  {} clock",
                    input.clock
                )))
                .child(spacer());
            if let Some(p) = &self.preview {
                info = info.child(small(format!(
                    "{:.3} – {:.3} s",
                    p.window.start as f64 / 1e6,
                    p.window.at(1.) as f64 / 1e6
                )));
                let input_unit = input
                    .descriptor
                    .unit
                    .as_ref()
                    .map_or_else(|| "?".to_owned(), ToString::to_string);
                let mut plots = grow(
                    column()
                        .fill_width()
                        .padding(8.)
                        .gap(4.)
                        .background(C::Background)
                        .border(1., C::Divider)
                        .radius(7.),
                )
                .key("formula-preview");
                // Both lanes share the exact source window, but have independent ranges.
                for (name, data, color, units) in [
                    (&meta.driver, &p.raw, ink(1, cx), input_unit),
                    (&self.draft.key, &p.result, ink(3, cx), unit),
                ] {
                    let plot = Plot::new(
                        vec![Series {
                            data: data.clone(),
                            ink: color,
                            side: Side::Left,
                            step: false,
                        }],
                        p.window,
                        cx.theme().color(C::Divider),
                        cx.theme().color(C::Warning),
                        None,
                    );
                    let axis = plot.left;
                    let mut title = column()
                        .width(110.)
                        .gap(2.)
                        .child(
                            mono(name)
                                .color(color)
                                .text_overflow(TextOverflow::Ellipsis),
                        )
                        .child(
                            small(units)
                                .font_size(11.)
                                .text_overflow(TextOverflow::Ellipsis),
                        );
                    if axis.base != 0 {
                        title = title.child(
                            small(format!("Δ from {}", axis.base))
                                .font_size(11.)
                                .text_overflow(TextOverflow::Ellipsis),
                        );
                    }
                    plots = plots.child(
                        grow(line().fill_width())
                            .child(title)
                            .child(grow(custom(plot)).fill_height().clip())
                            .child(
                                column()
                                    .width(72.)
                                    .fill_height()
                                    .justify_content(
                                        rxui::taffy::prelude::JustifyContent::SPACE_BETWEEN,
                                    )
                                    .children([axis.high, axis.low].map(|v| {
                                        mono(super::tick(v))
                                            .color(C::TextMuted)
                                            .text_align(rxui::TextAlign::Right)
                                    })),
                            ),
                    );
                }
                area = area
                    .child(info)
                    .child(plots)
                    .child(small(&p.status).color(C::Text));
                if !p.alignment.is_empty() {
                    let mut summary = column()
                        .key("alignment-summary")
                        .fill_width()
                        .max_height(38.)
                        .scroll_y();
                    for line in &p.alignment {
                        summary = summary.child(small(line).flex_shrink(0.));
                    }
                    area = area.child(summary);
                }
            } else {
                area = area.child(info);
                if self.task.is_some() {
                    area = area.child(small("Calculating…"));
                }
            }
        }
        if let Some(error) = &self.error {
            area = area.child(
                column()
                    .key("formula-error")
                    .max_height(60.)
                    .scroll_y()
                    .fill_width()
                    .child(small(error.clone()).color(C::Danger)),
            );
        }
        if self.draft.expression.trim().is_empty() {
            area = area.child(small(
                "Choose an input or enter an expression to preview it.",
            ));
        }
        area
    }
}
