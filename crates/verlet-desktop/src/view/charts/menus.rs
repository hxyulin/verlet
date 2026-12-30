use super::*;
use crate::charts::Source;
use verlet_core::{ScalarType, Type};
use verlet_ui::{
    layout::trace::{self, Page, action as command},
    style::row_button,
};
fn side(side: Side) -> &'static str {
    match side {
        Side::Left => "Left axis",
        Side::Right => "Right axis",
    }
}

impl Charts {
    pub(super) fn open_menu(&mut self, menu: Menu) {
        let board = self;
        let selected = |id| board.list().iter().find(|c| c.id == id);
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
        board.input = input;
        board.color_input = color;
        board.menu = Some(menu);
    }
}
impl Board<'_> {
    pub(super) fn popup(self, ui: &mut Ui<'_, Desk>, anchor: Menu) {
        let Some(menu) = self.charts().menu else {
            return;
        };
        if menu != anchor
            && !matches!((menu,anchor),(Menu::Trace(a,b,_) | Menu::Transform(a,b),Menu::Trace(c,d,_)) if (a,b)==(c,d))
        {
            return;
        }
        ui.popup(&Value::new(true), move |host, ui| {
            if host.board().is_none() {
                return;
            }
            let b = host.chart_board();
            let chart = |id| b.charts().list().iter().find(|c| c.id == id);
            let width = match menu {
                Menu::Add(_) => 376.,
                Menu::Chart(_) => 200.,
                Menu::Trace(_, _, page) => page.width(),
                Menu::Transform(..) => 240.,
            };
            ui.column()
                .raised()
                .key("chart-popup")
                .on_shortcut(Key::Escape, on(|b| b.menu = None))
                .padding(6.)
                .width(width)
                .show(|ui| match menu {
                    Menu::Add(to) => b.picker(ui, to.and_then(chart)),
                    Menu::Chart(id) => {
                        if let Some(c) = chart(id) {
                            verlet_ui::layout::view::chart_menu(ui, b.charts().layout(), c, |ui| {
                                b.rename(ui, c)
                            });
                        }
                    }
                    Menu::Transform(id, signal) => {
                        if let Some(c) = chart(id) {
                            b.transforms(ui, c, signal);
                        }
                    }
                    Menu::Trace(id, signal, page) => {
                        if let Some(c) = chart(id) {
                            b.trace_menu(ui, c, signal, page);
                        }
                    }
                });
        })
        .on_close_request(on(|b| b.menu = None));
    }
    fn source(self, id: SignalId) -> Source {
        let raw = self.driver(id);
        let source = match self {
            Self::Live(w) => w.source(w.row(raw).expect("watched signal")),
            Self::Replay(p, _) => p.source(raw),
        };
        self.charts().source_for(id, source)
    }

    fn picker(self, ui: &mut Ui<'_, Desk>, to: Option<&Chart>) {
        let search = &self.charts().input;
        let query = search.trim().to_lowercase();
        let to_id = to.map(|c| c.id);
        let guided = self.lesson().is_some();
        ui.column().inert(guided).opacity(dim(guided)).show(|ui| {
            input(
                ui,
                "chart-search",
                "Search signals to plot",
                if matches!(self, Self::Live(_)) {
                    "Search watches"
                } else {
                    "Search recording"
                },
                search,
                |b, s| b.input = s,
            )
        });
        ui.scroll().max_height(280.).fill_width().show(|ui| {
            ui.column().fill_width().show(|ui| {
                let ids: Vec<_> = match self {
                    Self::Live(w) => w.rows.iter().map(|r| SignalId::Raw(r.node)).collect(),
                    Self::Replay(p, _) => (0..p.tracks.len()).map(SignalId::Raw).collect(),
                };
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
                        small(ui, "Refine the search to see more signals.").wrap();
                        break;
                    }
                    count += 1;

                    line(ui)
                        .fill_width()
                        .key(format!("picker-row-{id}"))
                        .show(|ui| {
                            if self.charts().missing(id).is_some() {
                                small(ui, format!("{} · unavailable", self.name(id))).fill_width();
                            } else {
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
                                        let s = &p.recording.streams()
                                            [p.tracks[self.driver(id)].stream];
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

                                let allowed =
                                    self.lesson().is_none_or(|l| l.allows(l.control(id.raw())));
                                let target_row = rxui::ElementRef::new();
                                if guided && allowed && target.is_ok() {
                                    let first = target_row.clone();
                                    ui.on_mount(move |_, cx| cx.focus(&first));
                                }
                                row_button(ui, 48.)
                                    .reference(&target_row)
                                    .fill_width()
                                    .inert(!allowed)
                                    .opacity(dim(!allowed))
                                    .tooltip(self.detail(id))
                                    .key(format!("place-{id}"))
                                    .disabled(target.is_err())
                                    .on_click(super::edit(edit))
                                    .show(|ui| {
                                        line(ui).fill_width().show(|ui| {
                                            ui.column().fill_width().gap(2.).show(|ui| {
                                                ui.label(self.label(id).to_owned())
                                                    .font_size(13.)
                                                    .ellipsis(rxui::Ellipsis::End);
                                                small(ui, info).ellipsis(rxui::Ellipsis::End);
                                            });
                                            small(ui, target.unwrap_or_else(|s| s));
                                        });
                                    });
                            }
                            if matches!(id, SignalId::Derived(_)) {
                                quiet(ui, "Edit").key(format!("edit-{id}")).on_click(
                                    move |app, cx| {
                                        app.edit_formula(id, cx);
                                        cx.notify();
                                    },
                                );
                            }
                        });
                }
                if count == 0 {
                    small(ui, "No matching signals").padding(8.);
                }
            });
        });
        quiet(ui, "Formula…")
            .leading_icon(*super::super::style::FORMULA)
            .inert(guided)
            .opacity(dim(guided))
            .key("new-formula")
            .fill_width()
            .on_click(move |app, cx| {
                app.new_formula(to_id, None, cx);
                cx.notify();
            });
        if to.is_some() {
            quiet(ui, "Add to a new chart instead")
                .inert(guided)
                .opacity(dim(guided))
                .fill_width()
                .on_click(on(|b| b.menu = Some(Menu::Add(None))));
        }
        if matches!(self, Self::Live(_)) && !guided {
            small(ui, "Use Watch in the browser to add another signal.")
                .wrap()
                .padding(4.);
        }
    }
    fn rename(&self, ui: &mut Ui<'_, Desk>, c: &Chart) {
        let id = c.id;
        let hint = format!("Chart {}", id.0);
        line(ui).show(|ui| {
            input(
                ui,
                "rename-input",
                &format!("Rename {hint}"),
                &hint,
                &self.charts().input,
                |b, t| b.input = t,
            );
            quiet(ui, "Set")
                .key("rename")
                .width(48.)
                .on_click(edit(Edit::Rename(id, None, self.charts().input.clone())));
        });
    }
    fn transforms(self, ui: &mut Ui<'_, Desk>, c: &Chart, id: SignalId) {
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
        small(ui, self.name(id).to_owned());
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

            quiet(ui, label)
                .key(format!("transform-{action}"))
                .on_click(move |app, cx| {
                    app.new_formula(to, Some((name, expression.clone())), cx);
                    cx.notify();
                });
        }
        let to = c.id;
        quiet(ui, "Custom formula…")
            .key("custom-formula")
            .on_click(move |app, cx| {
                app.new_formula(Some(to), Some(("result", key.clone())), cx);
                cx.notify();
            });
    }
    fn trace_menu(self, ui: &mut Ui<'_, Desk>, c: &Chart, signal: SignalId, page: Page) {
        let id = c.id;
        let Some(t) = c.traces.iter().find(|t| t.signal == signal) else {
            return;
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
            ui,
            move |app, page| app.charts().menu = Some(Menu::Trace(id, signal, page)),
            |ui| {
                command(ui, "Measure interval", *style::MEASURE)
                    .key("measure-trace")
                    .disabled(!shown)
                    .on_click(move |app, cx| {
                        app.start_measure(Some((id, signal)), None);
                        cx.notify();
                    });
                command(ui, "Frequency & spectrum…", *style::SIGNAL)
                    .key("analyze-trace")
                    .disabled(!shown)
                    .on_click(move |app, cx| {
                        app.analyze(Some((id, signal)), cx);
                        cx.notify();
                    });
                if let Some(raw) = signal.raw() {
                    match self {
                        Self::Replay(..) => {
                            command(ui, "Compare runs", Icon::COLUMNS_2)
                                .key("compare-trace")
                                .on_click(move |app, cx| {
                                    app.charts().menu = None;
                                    app.compare_runs(Some(raw), cx);
                                    cx.notify();
                                });
                        }
                        Self::Live(w) => {
                            command(ui, "Trigger…", Icon::GIT_BRANCH)
                                .key("trigger-trace")
                                .disabled(!w.row(raw).is_some_and(|r| r.running()))
                                .on_click(move |app, cx| {
                                    app.edit_trigger(raw);
                                    cx.notify();
                                });
                        }
                    }
                }
                command(ui, "Transform…", Icon::FUNNEL)
                    .key("transform")
                    .disabled(matches!(
                        self.descriptor(signal).ty,
                        Type::Scalar(ScalarType::Bool)
                    ))
                    .on_click(on(move |b| b.menu = Some(Menu::Transform(id, signal))));
                if matches!(signal, SignalId::Derived(_)) {
                    command(ui, "Edit formula…", Icon::PENCIL)
                        .key("edit-formula")
                        .on_click(move |app, cx| {
                            app.edit_formula(signal, cx);
                            cx.notify();
                        });
                }
            },
            (&self.charts().input, &self.charts().color_input),
        );
    }
}
