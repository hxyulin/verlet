use super::{Board, Chart, Edit, Menu, Side, SignalId, Ui, grow, line, quiet, small};
use crate::{charts::Source, onboarding::Control};
use rxui::{
    AnchorHandle, Element, IntoElement, Overlay, PopoverPlacement, TextAlign, TextChangeEvent,
    TextOverflow, column, label, popover, text_input,
};
use verlet_core::{ScalarType, Type};
use verlet_ui::layout::trace::{self, Page, action as command};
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
            (Some(Menu::Trace(a,b,_) | Menu::Transform(a,b)),Menu::Trace(c,d,_)) if (a,b)==(c,d))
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
                Menu::Trace(id, signal, _) => selected(id)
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
            Menu::Trace(id, signal, page) => {
                (self.trace_menu(cx, chart(id), signal, page), page.width())
            }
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
            self.gate(
                Control::Other,
                text_input(search.clone())
                    .accessibility_label("Search signals to plot")
                    .key("chart-search")
                    .fill_width()
                    .placeholder(match self {
                        Self::Live(_) => "Search watches",
                        Self::Replay(..) => "Search recording",
                    })
                    .on_change(cx.listener(|app, e: &TextChangeEvent, _| {
                        app.charts().input = e.value.clone()
                    })),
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
            let control = self
                .lesson()
                .map_or(Control::Other, |lesson| lesson.control(id.raw()));
            // Key the outer row too. Filtering must preserve the button's place in Tab order.
            let item = choice(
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
            );
            choices = choices.child(self.gate(control, item));
        }
        if count == 0 {
            choices = choices.child(small("No matching signals").padding(8.));
        }
        content = content.child(choices);
        let destination = to.map(|c| c.id);
        content = content.child(
            self.gate(
                Control::Other,
                quiet("Formula…")
                    .leading_icon(super::style::FORMULA.clone())
                    .key("new-formula")
                    .fill_width()
                    .on_click(
                        cx.listener(move |app, _, cx| app.new_formula(destination, None, cx)),
                    ),
            ),
        );
        if to.is_some() {
            content = content.child(
                self.gate(
                    Control::Other,
                    quiet("Add to a new chart instead")
                        .fill_width()
                        .on_click(cx.listener(move |app, _, _| {
                            app.charts().menu = Some(Menu::Add(None));
                        })),
                ),
            );
        }
        if matches!(self, Self::Live(_)) && self.lesson().is_none() {
            content =
                content.child(small("Use Watch in the browser to add another signal.").padding(4.));
        }
        content
    }

    fn rename(self, cx: Ui<'_, '_>, c: &Chart) -> Element {
        let id = c.id;
        let draft = self.charts().input.clone();
        let hint = format!("Chart {}", id.0);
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
            .child(action(cx, "rename", "Set", Edit::Rename(id, None, draft)).width(48.))
    }

    fn chart_menu(self, cx: Ui<'_, '_>, c: &Chart) -> Element {
        verlet_ui::layout::view::chart_menu(cx, self.charts().layout(), c, self.rename(cx, c))
    }

    fn transforms(self, cx: Ui<'_, '_>, c: &Chart, id: SignalId) -> Element {
        let descriptor = self.descriptor(id);
        let clock = c.clock;
        let key = super::formula::reference(&self.formula_key(id));
        let unit = self.source(id).unit;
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
            (
                "rms",
                "RMS · 250 ms",
                format!("rms({key}, 250ms)"),
                unit.clone(),
            ),
            (
                "derivative",
                "Derivative",
                format!("derivative({key})"),
                unit.as_ref().map(crate::derived::derivative_unit),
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
        let conversion = match unit.as_ref().map(ToString::to_string).as_deref() {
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
                to.parse().ok(),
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
                unit,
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
            command("Compare runs", rxui::Icon::COLUMNS_2)
                .key("compare-trace")
                .on_click(cx.listener(move |app, _, cx| {
                    app.charts().menu = None;
                    app.compare_runs(Some(track), cx)
                })),
        )
    }

    fn trace_menu(self, cx: Ui<'_, '_>, c: &Chart, signal: SignalId, page: Page) -> Element {
        let id = c.id;
        let Some(t) = c.traces.iter().find(|t| t.signal == signal) else {
            return column();
        };
        let shown = c.visible(t);
        trace::Menu {
            page,
            charts: self.charts().list(),
            chart: c,
            trace: t,
            name: if t.label.is_empty() {
                self.name(signal)
            } else {
                &t.label
            },
        }
        .view(
            cx,
            move |app, page| app.charts().menu = Some(Menu::Trace(id, signal, page)),
            || {
                column()
                    .fill_width()
                    .child(
                        command("Measure interval", verlet_ui::style::MEASURE.clone())
                            .key("measure-trace")
                            .disabled(!shown)
                            .on_click(cx.listener(move |app, _, _| {
                                app.start_measure(Some((id, signal)), None)
                            })),
                    )
                    .child(
                        command("Frequency & spectrum…", verlet_ui::style::SIGNAL.clone())
                            .key("analyze-trace")
                            .disabled(!shown)
                            .on_click(
                                cx.listener(move |app, _, cx| app.analyze(Some((id, signal)), cx)),
                            ),
                    )
                    .children(self.trigger_item(cx, signal))
                    .children(self.compare_item(cx, signal))
                    .child(
                        command("Transform…", rxui::Icon::FUNNEL)
                            .key("transform")
                            .disabled(matches!(
                                self.descriptor(signal).ty,
                                Type::Scalar(ScalarType::Bool)
                            ))
                            .on_click(cx.listener(move |app, _, _| {
                                app.charts().menu = Some(Menu::Transform(id, signal))
                            })),
                    )
                    .children(matches!(signal, SignalId::Derived(_)).then(|| {
                        command("Edit formula…", rxui::Icon::PENCIL)
                            .key("edit-formula")
                            .on_click(cx.listener(move |app, _, cx| app.edit_formula(signal, cx)))
                    }))
            },
            (&self.charts().input, &self.charts().color_input),
        )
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
