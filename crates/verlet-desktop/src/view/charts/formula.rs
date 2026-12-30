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
    ends: Value<[usize; 2]>,
    focused: Value<bool>,
    composition: Value<(String, usize, std::ops::Range<usize>)>,
    undo: Vec<(String, [usize; 2])>,
    redo: Vec<(String, [usize; 2])>,
    revision: Value<u64>,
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
    cut: std::cell::Cell<Option<Task>>,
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
            ends: Value::new([draft.expression.len(); 2]),
            focused: Value::default(),
            composition: Value::default(),
            undo: vec![],
            redo: vec![],
            revision: Value::default(),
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
            cut: Default::default(),
        };
        self.charts().menu = None;
        self.formula = Some(editor);
        self.change_formula(|_| {}, cx);
    }
    fn change_formula(&mut self, change: impl FnOnce(&mut Editor), cx: &mut Cx<'_, Self>) {
        let Some(mut editor) = self.formula.take() else {
            return;
        };
        editor.cut.set(None);
        change(&mut editor);
        editor.preview = None;
        editor.task = None;
        editor.plan = None;
        editor.generation = Arc::new(());
        editor.revision.set(editor.revision.get().wrapping_add(1));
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
            move |app, result, _| {
                if let Some(editor) = &mut app.formula
                    && Arc::ptr_eq(&generation, &editor.generation)
                {
                    editor.task = None;
                    editor.revision.set(editor.revision.get().wrapping_add(1));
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

use rxui::{TextEvent, TextStyle};
use std::ops::Range;
impl Editor {
    fn selection(&self) -> Range<usize> {
        let [a, b] = self.ends.get();
        a.min(b)..a.max(b)
    }
    fn replace(&mut self, range: Range<usize>, text: &str) {
        let value = &mut self.draft.expression;
        if value.get(range.clone()).is_none() {
            return;
        }
        self.undo.push((value.clone(), self.ends.get()));
        if self.undo.len() > 128 {
            self.undo.remove(0);
        }
        self.redo.clear();
        let caret = range.start + text.len();
        value.replace_range(range, text);
        self.ends.set([caret; 2]);
        self.composition.set(Default::default());
    }
    fn history(&mut self, redo: bool) {
        let (from, to) = if redo {
            (&mut self.redo, &mut self.undo)
        } else {
            (&mut self.undo, &mut self.redo)
        };
        if let Some((text, ends)) = from.pop() {
            to.push((
                std::mem::replace(&mut self.draft.expression, text),
                self.ends.get(),
            ));
            self.ends.set(ends);
            self.composition.set(Default::default());
        }
    }
    fn draw(&self, c: &mut rxui::Canvas) {
        self.revision.get();
        let text = &self.draft.expression;
        let (composed, offset, range) = self.composition.get();
        let caret = if composed.is_empty() {
            self.ends.get()[1]
        } else {
            range.start + offset
        };
        let style = TextStyle::new(14., C::TEXT).font_family(style::MONO);
        let line = c.lay_out(style, |out| {
            if composed.is_empty() {
                return out.push(text);
            }
            out.push(&text[..range.start])?;
            out.underline().push(&composed)?;
            out.push(&text[range.end..])
        });
        let [w, h] = c.size();
        let x = 6. - (line.x(caret) - w + 14.).max(0.);
        let y = (h - line.height()) * 0.5;
        if self.focused.get() {
            for [a, b] in line.bars(self.selection()) {
                c.fill_rect(
                    [x + a, y, b - a, line.height()],
                    0.,
                    C::FOCUS.with_alpha(0.25),
                );
            }
            c.fill_rect([x + line.x(caret), y, 1.5, line.height()], 0., C::CARET);
        }
        if text.is_empty() && composed.is_empty() {
            c.text(
                [x, y],
                "moving_mean(speed, 100ms)",
                TextStyle::new(14., C::TEXT_MUTED).font_family(style::MONO),
            );
        }
        c.document_line([x, y], &line, 0);
    }
    fn expression(&self, ui: &mut Ui<'_, Desk>) {
        ui.canvas(|app, c| {
            if let Some(e) = &app.formula {
                e.draw(c);
            }
        })
        .key("formula-expression")
        .reference(&self.focus)
        .accessibility_label("Formula expression")
        .fill_width()
        .height(30.)
        .border(1.)
        .border_color(C::INPUT_BORDER)
        .background(C::INPUT)
        .radius(5.)
        .cursor(rxui::Cursor::Text)
        .focusable(true)
        .on_text(|app, event, cx| match event.clone() {
            TextEvent::Insert { text, range } => {
                app.change_formula(|e| e.replace(range, &text), cx)
            }
            TextEvent::Compose {
                text,
                selection,
                range,
            } => {
                if let Some(e) = &app.formula {
                    e.cut.set(None);
                    e.composition.set((text, selection.end, range));
                }
            }
            TextEvent::Select { anchor, caret } => {
                if let Some(e) = &app.formula {
                    e.select(anchor, caret);
                }
            }
        })
        .text_context(|app, context| {
            if let Some(e) = &app.formula {
                let [a, b] = e.ends.get();
                context.text(0, &e.draft.expression).select(a, b);
            }
        })
        .on_focus(|app, focused, _| {
            if let Some(e) = &app.formula {
                e.focused.set(focused);
                if !focused {
                    e.cut.set(None);
                    e.composition.set(Default::default());
                }
            }
        })
        .on_pointer_down(|app, event, cx| {
            if let Some(e) = &app.formula {
                cx.focus(&e.focus);
                cx.capture_pointer();
                let at = event.text.unwrap_or(e.draft.expression.len());
                e.select(
                    if event.modifiers.shift {
                        e.ends.get()[0]
                    } else {
                        at
                    },
                    at,
                );
            }
        })
        .on_pointer_move(|app, event, _| {
            if event.drag.is_some()
                && let Some(at) = event.text
                && let Some(e) = &app.formula
            {
                e.select(e.ends.get()[0], at);
            }
        })
        .on_key(|app, event, cx| {
            let Some(e) = &app.formula else {
                return;
            };
            let [anchor, at] = e.ends.get();
            let text = &e.draft.expression;
            let selection = e.selection();
            let command = event.modifiers.control || event.modifiers.meta;
            let shift = event.modifiers.shift;
            let prev = text[..at].char_indices().next_back().map_or(0, |(i, _)| i);
            let next = text[at..]
                .chars()
                .next()
                .map_or(at, |ch| at + ch.len_utf8());
            match event.key {
                Key::Char('a') if command => e.select(0, text.len()),
                Key::Char('z') if command => app.change_formula(|e| e.history(shift), cx),
                Key::Char('y') if command => app.change_formula(|e| e.history(true), cx),
                Key::Char('v') if command => {
                    let generation = e.generation.clone();
                    cx.read_clipboard(move |app, value, cx| {
                        if let Some(value) = value
                            && app
                                .formula
                                .as_ref()
                                .is_some_and(|e| Arc::ptr_eq(&generation, &e.generation))
                        {
                            app.change_formula(|e| e.replace(selection, &value), cx);
                        }
                    });
                }
                Key::Char('c') if command && !selection.is_empty() => {
                    cx.write_clipboard(&text[selection]);
                }
                Key::Char('x') if command && !selection.is_empty() => {
                    let task =
                        cx.try_write_clipboard(&text[selection.clone()], move |app, result, cx| {
                            if result.is_ok() {
                                app.change_formula(|e| e.replace(selection, ""), cx);
                            }
                        });
                    // Moving the selection, editing, blurring or dropping this editor cancels the reply.
                    e.cut.set(Some(task));
                }
                Key::Left | Key::Right | Key::Home | Key::End => {
                    let to = match event.key {
                        Key::Home => 0,
                        Key::End => text.len(),
                        Key::Left if command => 0,
                        Key::Right if command => text.len(),
                        Key::Left if !shift && !selection.is_empty() => selection.start,
                        Key::Right if !shift && !selection.is_empty() => selection.end,
                        Key::Left => prev,
                        _ => next,
                    };
                    e.select(if shift { anchor } else { to }, to);
                }
                Key::Backspace | Key::Delete => {
                    let range = if !selection.is_empty() {
                        selection
                    } else if event.key == Key::Backspace {
                        prev..at
                    } else {
                        at..next
                    };
                    if !range.is_empty() {
                        app.change_formula(|e| e.replace(range, ""), cx);
                    }
                }
                _ => return,
            }
            cx.prevent_default();
        });
    }
    fn select(&self, anchor: usize, caret: usize) {
        if self.draft.expression.is_char_boundary(anchor)
            && self.draft.expression.is_char_boundary(caret)
        {
            self.cut.set(None);
            self.ends.set([anchor, caret]);
        }
    }
}
impl Desk {
    pub(crate) fn page_formula(&self, ui: &mut Ui<'_, Desk>) {
        let Some(e) = &self.formula else {
            return;
        };
        let title = if e.editing {
            "Edit formula"
        } else {
            "New formula"
        };
        ui.column()
            .key("formula-editor")
            .accessibility_label(title)
            .width(if e.picking { 912. } else { 750. })
            .padding_x(14.)
            .padding_y(6.)
            .gap(10.)
            .show(|ui| {
                line(ui).fill_width().show(|ui| {
                    ui.icon(*super::super::style::FORMULA).size(19.);
                    heading(ui, title).font_size(16.);
                    ui.spacer();
                    if e.editing {
                        quiet(ui, "Duplicate")
                            .leading_icon(Icon::COPY)
                            .key("duplicate-formula")
                            .on_click(|app, cx| {
                                app.duplicate_formula(cx);
                                cx.notify();
                            });
                    }
                    ui.icon_button(Icon::X, "Close formula")
                        .on_click(|app, cx| {
                            app.formula = None;
                            cx.notify();
                        });
                });
                line(ui).fill_width().show(|ui| {
                    if e.editing {
                        mono(ui, e.draft.key.clone())
                            .width(126.)
                            .color(C::FOCUS)
                            .selectable();
                    } else {
                        let name = ui.keep("formula-name", || Value::new(e.draft.key.clone()));
                        ui.text_input(&name)
                            .accessibility_label("Formula name")
                            .key("formula-name")
                            .placeholder("Name")
                            .width(126.)
                            .on_propose(move |app, v, cx| {
                                name.set(v.clone());
                                app.change_formula(|e| e.draft.key = v, cx);
                            });
                    }
                    mono(ui, "=");
                    e.expression(ui);
                    toggle(ui, "Inputs", e.picking)
                        .leading_icon(Icon::PLUS)
                        .key("formula-inputs")
                        .on_click(|app, cx| {
                            if let Some(e) = &mut app.formula {
                                e.picking = !e.picking;
                                cx.notify();
                            }
                        });
                });
                line(ui).fill_width().height(326.).gap(14.).show(|ui| {
                    if e.picking {
                        ui.column().width(218.).fill_height().gap(4.).show(|ui| {
                            let query = ui.keep("formula-search", || Value::new(e.query.clone()));
                            ui.text_input(&query)
                                .accessibility_label("Search formula inputs")
                                .key("formula-search")
                                .fill_width()
                                .placeholder("Search inputs")
                                .on_propose(move |app, v, _| {
                                    if let Some(e) = &mut app.formula {
                                        query.set(v.clone());
                                        e.query = v;
                                        e.revision.set(e.revision.get().wrapping_add(1));
                                    }
                                });
                            ui.part(|app, ui| {
                                if let Some(e) = &app.formula {
                                    e.revision.get();
                                    e.picker(ui);
                                }
                            });
                        });
                    }
                    ui.part(|app, ui| {
                        if let Some(e) = &app.formula {
                            e.revision.get();
                            ui.column()
                                .key("formula-content")
                                .fill()
                                .gap(8.)
                                .show(|ui| {
                                    e.sampling.view(ui, &e.choices);
                                    e.preview_area(ui);
                                });
                        }
                    })
                    .fill();
                });
                ui.part(|app, ui| {
                    if let Some(e) = &app.formula {
                        e.revision.get();
                        e.actions(ui);
                    }
                });
            });
    }
}
impl Editor {
    fn actions(&self, ui: &mut Ui<'_, Desk>) {
        line(ui)
            .key("formula-actions")
            .fill_width()
            .height(48.)
            .show(|ui| {
                if !self.uses.is_empty() {
                    let uses = format!("Used by {}", self.uses.join(", "));
                    small(ui, uses.clone())
                        .key("formula-uses")
                        .tooltip(uses)
                        .fill_width();
                } else {
                    if self.editing {
                        quiet(ui, "Delete")
                            .key("delete-formula")
                            .on_click(|app, cx| {
                                app.apply_formula(Action::Delete);
                                cx.notify();
                            });
                    }
                    ui.spacer();
                }
                quiet(ui, "Cancel")
                    .key("cancel-formula")
                    .on_click(|app, cx| {
                        app.formula = None;
                        cx.notify();
                    });
                if self.to.is_some() {
                    quiet(ui, "New chart")
                        .key("formula-separate")
                        .disabled(self.plan.is_none())
                        .on_click(|app, cx| {
                            app.apply_formula(Action::Separate);
                            cx.notify();
                        });
                }
                ui.button(if self.editing {
                    "Apply"
                } else if self.to.is_some() {
                    "Add trace"
                } else {
                    "Add chart"
                })
                .width(86.)
                .key("apply-formula")
                .primary()
                .disabled(self.plan.is_none())
                .on_click(|app, cx| {
                    app.apply_formula(Action::Apply);
                    cx.notify();
                });
            });
    }
    fn picker(&self, ui: &mut Ui<'_, Desk>) {
        let query = self.query.trim().to_lowercase();
        ui.scroll().fill().show(|ui| {
            ui.column().fill_width().show(|ui| {
                for (key, path) in self
                    .choices
                    .iter()
                    .filter(|(k, p)| {
                        k.to_lowercase().contains(&query) || p.to_lowercase().contains(&query)
                    })
                    .take(64)
                {
                    let token = reference(key);
                    let insert = token.clone();
                    style::row_button(ui, 42.)
                        .key(format!("insert-{key}"))
                        .fill_width()
                        .padding_x(6.)
                        .on_click(move |app, cx| {
                            app.change_formula(|e| e.replace(e.selection(), &insert), cx);
                            if let Some(e) = &app.formula {
                                cx.focus(&e.focus);
                            }
                        })
                        .show(|ui| {
                            ui.column().fill_width().gap(2.).show(|ui| {
                                mono(ui, token).color(C::TEXT);
                                small(ui, path.clone()).wrap();
                            });
                        });
                }
            });
        });
    }
    fn preview_area(&self, ui: &mut Ui<'_, Desk>) {
        let theme = ui.theme();
        ui.column()
            .key("preview-area")
            .fill()
            .padding_y(4.)
            .gap(6.)
            .show(|ui| {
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
                    line(ui).fill_width().show(|ui| {
                        heading(ui, "Preview");
                        small(ui, format!("{kind}  ·  {unit}  ·  {} clock", input.clock));
                        ui.spacer();
                        if let Some(p) = &self.preview {
                            small(
                                ui,
                                format!(
                                    "{:.3} – {:.3} s",
                                    p.window.start as f64 / 1e6,
                                    p.window.at(1.) as f64 / 1e6
                                ),
                            );
                        }
                    });
                    if let Some(p) = &self.preview {
                        let input_unit = input
                            .descriptor
                            .unit
                            .as_ref()
                            .map_or_else(|| "?".to_owned(), ToString::to_string);
                        ui.column()
                            .fill()
                            .padding(8.)
                            .gap(4.)
                            .background(C::BACKGROUND)
                            .border(1.)
                            .border_color(C::DIVIDER)
                            .radius(7.)
                            .key("formula-preview")
                            .show(|ui| {
                                for (name, data, color, units) in [
                                    (&meta.driver, &p.raw, style::ink(1, &theme), input_unit),
                                    (&self.draft.key, &p.result, style::ink(3, &theme), unit),
                                ] {
                                    let plot = Plot::new(
                                        vec![Series {
                                            data: data.clone(),
                                            ink: color,
                                            side: Side::Left,
                                            step: false,
                                        }],
                                        p.window,
                                        C::DIVIDER,
                                        C::WARNING,
                                        None,
                                    );
                                    let axis = plot.left;
                                    line(ui).fill().show(|ui| {
                                        ui.column().width(110.).gap(2.).show(|ui| {
                                            mono(ui, name.clone()).color(color);
                                            small(ui, units);
                                        });
                                        plot.show(ui, format!("preview-{name}"));
                                        ui.column().fill_height().show(|ui| {
                                            mono(ui, chart::tick(axis.high)).color(C::TEXT_MUTED);
                                            ui.spacer();
                                            mono(ui, chart::tick(axis.low)).color(C::TEXT_MUTED);
                                        });
                                    });
                                }
                            });
                        small(ui, p.status.clone()).color(C::TEXT);
                        if !p.alignment.is_empty() {
                            ui.scroll()
                                .key("alignment-summary")
                                .max_height(38.)
                                .fill_width()
                                .show(|ui| {
                                    ui.column().show(|ui| {
                                        for text in &p.alignment {
                                            small(ui, text.clone());
                                        }
                                    });
                                });
                        }
                    } else if self.task.is_some() {
                        small(ui, "Calculating…");
                    }
                }
                if let Some(error) = &self.error {
                    ui.scroll()
                        .key("formula-error")
                        .max_height(60.)
                        .fill_width()
                        .show(|ui| {
                            small(ui, error.clone()).wrap().color(C::DANGER);
                        });
                }
                if self.draft.expression.trim().is_empty() {
                    small(ui, "Choose an input or enter an expression to preview it.").wrap();
                }
            });
    }
}

#[test]
fn inserting_an_input_preserves_utf8_selection_and_undo_after_blur() {
    use rxui::{Find, TestUi};
    let mut ui = TestUi::new(crate::tests::demo_desk(), [1180., 780.]);
    ui.click(Find::key("add-trace-1"));
    ui.click(Find::key("new-formula"));
    ui.click(Find::key("formula-expression"));
    ui.write("α+β");
    ui.key(Key::Left);
    ui.click(Find::key("formula-search"));
    ui.click(Find::key("insert-speed"));
    let expression = |d: &Desk| d.formula.as_ref().unwrap().draft.expression.clone();
    assert_eq!(ui.read(expression), "α+speedβ");
    let mut undo = rxui::KeyEvent::from(Key::Char('z'));
    undo.modifiers.control = true;
    ui.key(undo);
    assert_eq!(ui.read(expression), "α+β");
    let mut right = rxui::KeyEvent::from(Key::Right);
    right.modifiers.shift = true;
    ui.key(right);
    ui.click(Find::key("insert-speed"));
    assert_eq!(ui.read(expression), "α+speed");
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}

#[test]
fn cut_waits_for_the_clipboard_and_the_original_formula_selection() {
    use rxui::{Find, TestUi, Ui, View};
    use std::{cell::RefCell, rc::Rc};
    type Pending = Rc<RefCell<Vec<Box<dyn FnOnce(std::io::Result<()>)>>>>;
    #[derive(Clone, Default)]
    struct Late(Pending);
    impl rxui::embed::Clipboard for Late {
        fn read(&mut self) -> Option<String> {
            None
        }
        fn write(&mut self, text: &str) -> bool {
            self.write_with_result(text, Box::new(|_| {}));
            true
        }
        fn write_with_result(&mut self, text: &str, done: Box<dyn FnOnce(std::io::Result<()>)>) {
            assert_eq!(text, "α+β");
            self.0.borrow_mut().push(done)
        }
    }
    impl Late {
        fn reject(&self) {
            let cb = self.0.borrow_mut().pop().expect("a clipboard write");
            cb(Err(std::io::Error::other("refused")));
        }
    }
    let mut ui = TestUi::new(crate::tests::demo_desk(), [1180., 780.]);
    let clip = Late::default();
    rxui::embed::set_clipboard(clip.clone());
    ui.click(Find::key("add-trace-1"));
    ui.click(Find::key("new-formula"));
    ui.click(Find::key("formula-expression"));
    ui.write("α+β");
    ui.key(Key::Char('a').with_command());
    ui.key(Key::Char('x').with_command());
    clip.reject();
    ui.settle();
    let formula = ui.read(|d| d.formula.as_ref().unwrap().draft.expression.clone());
    assert_eq!(formula, "α+β");
    ui.key(Key::Char('x').with_command());
    ui.key(Key::Left);
    clip.0.borrow_mut().pop().unwrap()(Ok(()));
    ui.settle();
    let expression = |d: &Desk| d.formula.as_ref().unwrap().draft.expression.clone();
    assert_eq!(ui.read(expression), "α+β");
    ui.key(Key::Char('a').with_command());
    ui.key(Key::Char('x').with_command());
    clip.0.borrow_mut().pop().unwrap()(Ok(()));
    ui.settle();
    assert_eq!(ui.read(expression), "");
    ui.key(Key::Char('z').with_command());
    assert_eq!(ui.read(expression), "α+β");
    struct Field(Value<String>);
    impl View for Field {
        fn build(&self, ui: &mut Ui<'_, Self>) {
            ui.text_input(&self.0).key(1);
        }
    }
    let mut field = TestUi::new(Field(Value::new("α+β".into())), [300., 100.]);
    rxui::embed::set_clipboard(clip.clone());
    field.click(Find::key(1));
    field.key(Key::Char('a').with_command());
    field.key(Key::Char('x').with_command());
    clip.reject();
    field.settle();
    let input = field.read(|f| f.0.get());
    assert_eq!((formula, input), ("α+β".into(), "α+β".into()));
}
