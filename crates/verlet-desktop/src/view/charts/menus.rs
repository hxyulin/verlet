use super::{
    Board, C, Chart, Edit, Menu, Side, SignalId, Ui, grow, line, quiet, small, spacer, style,
    trace_ink,
};
use crate::charts::{COLOR_NAMES, Source, TraceColor};
use rxui::{
    AnchorHandle, ButtonVariant, Element, IntoElement, Overlay, PopoverPlacement, TextAlign,
    TextChangeEvent, TextOverflow, button, column, label, popover, row, text_input,
};
use verlet_core::{ScalarType, Type};
use verlet_ui::style::row_button;

impl Board<'_> {
    pub(super) fn trigger(
        self,
        cx: Ui<'_, '_>,
        anchor: &AnchorHandle,
        menu: Menu,
        mut button: Element,
    ) -> Element {
        if self.charts().menu == Some(menu)
            || matches!((self.charts().menu,menu),
            (Some(Menu::Transform(a,b)),Menu::Trace(c,d)) if (a,b)==(c,d))
        {
            button = button.anchor_handle(anchor.clone());
        }
        button.on_click(cx.listener(move |app, _, _| {
            let charts = app.charts();
            let selected = |id| charts.list().iter().find(|c| c.id == id);
            let (input, color) = match menu {
                Menu::Add(_) | Menu::Transform(..) => Default::default(),
                Menu::Chart(id) => (
                    selected(id).map(|c| c.title.clone()).unwrap_or_default(),
                    String::new(),
                ),
                Menu::Trace(id, signal) => selected(id)
                    .and_then(|c| c.traces.iter().find(|t| t.signal == signal))
                    .map(|t| (t.label.clone(), t.color.to_string()))
                    .unwrap_or_default(),
            };
            charts.input = input;
            charts.color_input = color;
            charts.menu = Some(menu);
        }))
    }

    pub(super) fn popup(self, cx: Ui<'_, '_>, anchor: AnchorHandle, menu: Menu) -> Overlay {
        let charts = self.charts().list();
        let chart = |id| {
            charts
                .iter()
                .find(|c| c.id == id)
                .expect("active chart menu")
        };
        let (content, width) = match menu {
            Menu::Add(to) => (self.picker(cx, to.map(chart)), 376.),
            Menu::Chart(id) => (self.chart_menu(cx, chart(id)), 200.),
            Menu::Transform(id, signal) => (self.transforms(cx, chart(id), signal), 300.),
            Menu::Trace(id, signal) => (self.trace_menu(cx, chart(id), signal), 336.),
        };
        popover(anchor, content)
            .key("chart-popup")
            .width(width)
            .placement(if matches!(menu, Menu::Trace(..) | Menu::Transform(..)) {
                PopoverPlacement::BottomStart
            } else {
                PopoverPlacement::BottomEnd
            })
            .on_dismiss(cx.listener(|app, _, _| app.charts().menu = None))
    }

    fn source(self, id: SignalId) -> Source {
        let raw = self.driver(id);
        let source = match self {
            Self::Live(w) => w.source(w.row(raw).expect("watched signal")),
            Self::Replay(p, _) => p.source(raw),
        };
        self.charts().source_for(id, source)
    }

    fn picker(self, cx: Ui<'_, '_>, to: Option<&Chart>) -> Element {
        let search = &self.charts().input;
        let query = search.trim().to_lowercase();
        let mut content = column().fill_width().gap(4.).child(
            text_input(search.clone())
                .accessibility_label("Search signals to plot")
                .key("chart-search")
                .fill_width()
                .placeholder(match self {
                    Self::Live(_) => "Search watches",
                    Self::Replay(..) => "Search recording",
                })
                .on_change(
                    cx.listener(|app, e: &TextChangeEvent, _| app.charts().input = e.value.clone()),
                ),
        );
        let ids: Vec<_> = match self {
            Self::Live(w) => w.rows.iter().map(|r| SignalId::Raw(r.node)).collect(),
            Self::Replay(p, _) => (0..p.tracks.len()).map(SignalId::Raw).collect(),
        };
        let mut choices = column().fill_width().max_height(280.).scroll_y();
        let mut count = 0;
        for id in self
            .charts()
            .derived_ids()
            .chain(ids)
            .filter(|&id| match (self, id.raw()) {
                (Self::Replay(p, _), Some(raw)) => p.tracks[raw].matches(&query),
                _ => self.name(id).to_lowercase().contains(&query),
            })
            .take(65)
        {
            if count == 64 {
                choices = choices.child(small("Refine the search to see more signals."));
                break;
            }
            count += 1;
            // Tab from search reaches the first matching placement before edit actions.
            let choice = |item| {
                if matches!(id, SignalId::Derived(_)) {
                    let row = line()
                        .key(format!("choice-{id}"))
                        .height(48.)
                        .fill_width()
                        .flex_shrink(0.)
                        .child(grow(item));
                    row.child(
                        quiet("Edit")
                            .key(format!("edit-{id}"))
                            .on_click(cx.listener(move |app, _, cx| app.edit_formula(id, cx))),
                    )
                } else {
                    item
                }
            };
            if self.charts().missing(id).is_some() {
                choices = choices.child(choice(small(format!("{} · unavailable", self.name(id)))));
                continue;
            }
            let source = self.source(id);
            let unit = source
                .unit
                .as_ref()
                .map_or_else(|| "unit unknown".into(), ToString::to_string);
            let (rate, binding) = match self {
                Self::Live(w) => {
                    let r = w.row(self.driver(id)).unwrap();
                    (r.options.rate_hz, &r.binding)
                }
                Self::Replay(p, _) => {
                    let s = &p.recording.streams()[p.tracks[self.driver(id)].stream];
                    (s.rate_hz, &s.binding)
                }
            };
            let info = format!(
                "{unit}   ·   {}   ·   {rate} Hz   ·   {binding}",
                source.clock
            );
            let target = match to {
                Some(c) => c.placement(&source).map(side),
                None => Ok("New chart"),
            };
            let edit = Edit::Place(source, to.map(|c| c.id));
            let name = label(self.label(id).to_owned())
                .font_size(13.)
                .text_overflow(TextOverflow::Ellipsis);
            // Key the outer row too. Filtering must preserve the button's place in Tab order.
            choices = choices.child(choice(
                rxui::tooltip(
                    cx,
                    row_button(
                        48.,
                        line()
                            .fill_width()
                            .child(grow(
                                column()
                                    .gap(2.)
                                    .child(name)
                                    .child(small(info).text_overflow(TextOverflow::Ellipsis)),
                            ))
                            .child(small(target.unwrap_or_else(|s| s))),
                    )
                    .key(format!("place-{}", id))
                    .fill_width()
                    .flex_shrink(0.)
                    .disabled(target.is_err())
                    .on_click(cx.listener(move |app, _, _| app.edit_chart(edit.clone()))),
                    self.detail(id),
                )
                .key(format!("picker-row-{id}")),
            ));
        }
        if count == 0 {
            choices = choices.child(small("No matching signals").padding(8.));
        }
        content = content.child(choices);
        let destination = to.map(|c| c.id);
        content = content.child(
            quiet("Formula…")
                .leading_icon(super::style::FORMULA.clone())
                .key("new-formula")
                .fill_width()
                .on_click(cx.listener(move |app, _, cx| app.new_formula(destination, None, cx))),
        );
        if to.is_some() {
            content = content.child(quiet("Add to a new chart instead").fill_width().on_click(
                cx.listener(move |app, _, _| {
                    app.charts().menu = Some(Menu::Add(None));
                }),
            ));
        }
        if matches!(self, Self::Live(_)) {
            content =
                content.child(small("Use Watch in the browser to add another signal.").padding(4.));
        }
        content
    }

    fn rename(self, cx: Ui<'_, '_>, c: &Chart, signal: Option<SignalId>) -> Element {
        let id = c.id;
        let draft = self.charts().input.clone();
        let hint = signal.map_or_else(|| format!("Chart {}", id.0), |id| self.name(id).to_owned());
        line()
            .fill_width()
            .child(grow(
                text_input(draft.clone())
                    .accessibility_label(format!("Rename {hint}"))
                    .placeholder(hint)
                    .on_change(cx.listener(|app, e: &TextChangeEvent, _| {
                        app.charts().input = e.value.clone()
                    }))
                    .into_element(),
            ))
            .child(action(cx, "rename", "Set", Edit::Rename(id, signal, draft)).width(48.))
    }

    fn chart_menu(self, cx: Ui<'_, '_>, c: &Chart) -> Element {
        let id = c.id;
        let charts = self.charts();
        column()
            .fill_width()
            .gap(1.)
            .child(self.rename(cx, c, None))
            .child(action(
                cx,
                "maximize",
                if charts.maximized().is_some() {
                    "Restore"
                } else {
                    "Maximize"
                },
                Edit::Maximize(id),
            ))
            .child(action(cx, "duplicate", "Duplicate", Edit::Duplicate(id)))
            .child(
                action(cx, "up", "Move up", Edit::Reorder(id, -1))
                    .disabled(charts.list().first() == Some(c)),
            )
            .child(
                action(cx, "down", "Move down", Edit::Reorder(id, 1))
                    .disabled(charts.list().last() == Some(c)),
            )
            .child(
                action(cx, "taller", "Taller", Edit::Resize(id, c.height + 1))
                    .disabled(c.height == 4),
            )
            .child(
                action(cx, "shorter", "Shorter", Edit::Resize(id, c.height - 1))
                    .disabled(c.height == 1),
            )
            .child(action(cx, "remove-chart", "Remove chart", Edit::Close(id)))
    }

    fn transforms(self, cx: Ui<'_, '_>, c: &Chart, id: SignalId) -> Element {
        let descriptor = self.descriptor(id);
        let clock = c.clock;
        let key = super::formula::reference(&self.formula_key(id));
        let source = self.source(id);
        let unit = source.unit.as_ref().map(ToString::to_string);
        let mut actions = vec![
            (
                "mean",
                "Mean · 100 ms",
                format!("moving_mean({key}, 100ms)"),
                unit.clone(),
            ),
            (
                "residual",
                "Residual · 100 ms",
                format!("{key} - moving_mean({key}, 100ms)"),
                unit.clone(),
            ),
            ("delta", "Delta", format!("delta({key})"), unit.clone()),
            ("abs", "Absolute value", format!("abs({key})"), unit.clone()),
            ("invert", "Invert", format!("-{key}"), unit.clone()),
        ];
        if matches!(descriptor.ty, Type::Scalar(ScalarType::U64)) {
            actions.push((
                "float",
                "Convert to float",
                format!("float({key})"),
                unit.clone(),
            ));
        }
        let conversion = match unit.as_deref() {
            Some("rad/s") => Some(("Convert to rpm", "rpm")),
            Some("rpm") => Some(("Convert to rad/s", "rad/s")),
            Some("A") => Some(("Convert to mA", "mA")),
            Some("mA") => Some(("Convert to A", "A")),
            _ => None,
        };
        if let Some((label, to)) = conversion {
            actions.push((
                "convert",
                label,
                format!(r#"convert({key}, "{to}")"#),
                Some(to.into()),
            ));
        }
        let mut content = column()
            .fill_width()
            .gap(3.)
            .child(small(self.name(id)).text_overflow(TextOverflow::Ellipsis));
        for (action, label, expression, unit) in actions {
            let output = self.charts().next_formula();
            let proposed = Source {
                id: output,
                clock,
                unit: unit.and_then(|s| s.parse().ok()),
            };
            let to = (action != "residual" && c.placement(&proposed).is_ok()).then_some(c.id);
            let name = match action {
                "mean" => "smooth",
                "residual" => "ripple",
                "convert" => "converted",
                other => other,
            };
            content = content.child(
                quiet(label)
                    .key(format!("transform-{action}"))
                    .text_align(TextAlign::Left)
                    .on_click(cx.listener(move |app, _, cx| {
                        app.new_formula(to, Some((name, expression.clone())), cx);
                    })),
            );
        }
        let to = c.id;
        content.child(
            quiet("Custom formula…")
                .key("custom-formula")
                .on_click(cx.listener(move |app, _, cx| {
                    app.new_formula(Some(to), Some(("result", key.clone())), cx)
                })),
        )
    }

    /// Opens the step comparison on a recorded trace.
    fn compare_item(self, cx: Ui<'_, '_>, signal: SignalId) -> Option<Element> {
        let (Self::Replay(..), Some(track)) = (self, signal.raw()) else {
            return None;
        };
        Some(
            quiet("Compare runs")
                .key("compare-trace")
                .on_click(cx.listener(move |app, _, cx| {
                    app.charts().menu = None;
                    app.compare_runs(Some(track), cx)
                })),
        )
    }

    /// Palette swatches, then one field for any other color.
    fn color_editor(self, cx: Ui<'_, '_>, c: &Chart, signal: SignalId) -> Element {
        let id = c.id;
        let current = c
            .traces
            .iter()
            .find(|t| t.signal == signal)
            .map(|t| t.color);
        let mut swatches = line()
            .gap(2.)
            .fill_width()
            .child(small("Color"))
            .child(spacer());
        for (index, name) in COLOR_NAMES.iter().enumerate() {
            let color = TraceColor::palette(index);
            let chosen = current == Some(color);
            let mut swatch = button(
                row()
                    .size(16., 6.)
                    .radius(2.)
                    .background(trace_ink(color, cx)),
            )
            .key(format!("color-{name}"))
            .variant(ButtonVariant::Quiet)
            .accessibility_label(format!("Trace color {name}"))
            .accessibility_checked(chosen)
            .on_click(cx.listener(move |app, _, _| app.edit_chart(Edit::Color(id, signal, color))));
            if chosen {
                swatch = swatch.background(C::RowSelected);
            }
            swatches = swatches.child(swatch);
        }
        let draft = self.charts().color_input.clone();
        let parsed = draft.parse::<TraceColor>();
        // The plot draws a custom color as typed, so it can vanish into the background.
        let (note, tone) = match parsed {
            Err(error) => (error.to_owned(), C::Danger),
            Ok(color)
                if style::contrast(trace_ink(color, cx), cx.theme().color(C::Background)) < 3. =>
            {
                ("Low contrast with this appearance".into(), C::Warning)
            }
            // Show what a save writes when it differs from the typed text.
            Ok(color) => (
                Some(color.to_string())
                    .filter(|saved| saved != draft.trim())
                    .unwrap_or_default(),
                C::TextMuted,
            ),
        };
        let apply = move |app: &mut crate::Desk| {
            if let Ok(color) = app.charts().color_input.parse() {
                app.edit_chart(Edit::Color(id, signal, color));
            }
        };
        let field =
            text_input(draft)
                .key("trace-color")
                .accessibility_label("Trace color as a name, hex, rgb() or hsl()")
                .accessibility_description(note.clone())
                .accessibility_invalid(parsed.is_err())
                .placeholder("#rrggbb, rgb() or hsl()")
                .on_change(cx.listener(|app, e: &TextChangeEvent, _| {
                    app.charts().color_input = e.value.clone()
                }))
                .on_submit(cx.listener(move |app, _, _| apply(app)));
        let mut preview = row()
            .key("trace-color-preview")
            .size(16., 16.)
            .radius(3.)
            .border(1., C::Border)
            .flex_shrink(0.);
        if let Ok(color) = parsed {
            preview = preview.background(trace_ink(color, cx));
        }
        let editor = line().fill_width().child(preview).child(grow(field)).child(
            quiet("Set")
                .key("set-trace-color")
                .width(48.)
                .accessibility_label("Set trace color")
                .disabled(parsed.is_err())
                .on_click(cx.listener(move |app, _, _| apply(app))),
        );
        // The preview and note keep their place, so typing never moves the rows below.
        column()
            .fill_width()
            .gap(3.)
            .child(swatches)
            .child(editor)
            .child(
                small(note)
                    .key("trace-color-note")
                    .height(16.)
                    .color(tone)
                    .text_overflow(TextOverflow::Ellipsis),
            )
    }

    fn trace_menu(self, cx: Ui<'_, '_>, c: &Chart, signal: SignalId) -> Element {
        let id = c.id;
        let source = self.source(signal);
        let colors = self.color_editor(cx, c, signal);
        let mut content = column()
            .fill_width()
            .gap(3.)
            .child(self.rename(cx, c, Some(signal)))
            .child(
                quiet("Measure interval")
                    .key("measure-trace")
                    .disabled(!c.traces.iter().any(|t| t.signal == signal && c.visible(t)))
                    .on_click(
                        cx.listener(move |app, _, _| app.start_measure(Some((id, signal)), None)),
                    ),
            )
            .child(
                quiet("Frequency & spectrum…")
                    .key("analyze-trace")
                    .disabled(!c.traces.iter().any(|t| t.signal == signal && c.visible(t)))
                    .on_click(cx.listener(move |app, _, cx| app.analyze(Some((id, signal)), cx))),
            )
            .children(self.trigger_item(cx, signal))
            .children(self.compare_item(cx, signal))
            .child(
                quiet("Transform…")
                    .key("transform")
                    .disabled(matches!(
                        self.descriptor(signal).ty,
                        Type::Scalar(ScalarType::Bool)
                    ))
                    .on_click(cx.listener(move |app, _, _| {
                        app.charts().menu = Some(Menu::Transform(id, signal))
                    })),
            )
            .child(colors)
            .child(action(
                cx,
                "solo",
                if c.solo == Some(signal) {
                    "Restore traces"
                } else {
                    "Solo"
                },
                Edit::Solo(id, signal),
            ));
        if matches!(signal, SignalId::Derived(_)) {
            content = content.child(
                quiet("Edit formula…")
                    .key("edit-formula")
                    .on_click(cx.listener(move |app, _, cx| app.edit_formula(signal, cx))),
            );
        }
        let mut destinations = column().fill_width().max_height(224.).scroll_y();
        for dest in std::iter::once(None).chain(
            self.charts()
                .list()
                .iter()
                .filter(|other| other.id != id)
                .map(Some),
        ) {
            let to = dest.map(|c| c.id);
            let number = to.map_or(0, |c| c.0);
            let (name, enabled) = match dest {
                None => ("New chart".into(), true),
                Some(c) => {
                    let placement = c.placement(&source).map(side);
                    (
                        format!("{} · {}", c.name(), placement.unwrap_or_else(|s| s)),
                        placement.is_ok(),
                    )
                }
            };
            destinations = destinations.child(
                line()
                    .fill_width()
                    .flex_shrink(0.)
                    .child(grow(small(name).text_overflow(TextOverflow::Ellipsis)))
                    .child(
                        action(
                            cx,
                            format!("move-{number}"),
                            "Move",
                            Edit::Move(id, signal, to),
                        )
                        .width(68.)
                        .disabled(!enabled || (to.is_none() && c.traces.len() == 1)),
                    )
                    .child(
                        action(
                            cx,
                            format!("copy-{number}"),
                            "Copy",
                            Edit::Copy(id, signal, to),
                        )
                        .width(68.)
                        .disabled(!enabled),
                    ),
            );
        }
        content = content.child(destinations);
        content.child(action(
            cx,
            "remove-trace",
            "Remove trace",
            Edit::Remove(id, signal),
        ))
    }
}

fn side(side: Side) -> &'static str {
    match side {
        Side::Left => "Left axis",
        Side::Right => "Right axis",
    }
}

fn action(cx: Ui<'_, '_>, key: impl Into<String>, text: &str, edit: Edit) -> Element {
    quiet(text)
        .key(key.into())
        .fill_width()
        .text_align(TextAlign::Left)
        .on_click(cx.listener(move |app, _, _| app.edit_chart(edit.clone())))
}
