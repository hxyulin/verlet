use super::{Desk, Tab};
use crate::{
    MAX_ROWS,
    charts::{Chart, ChartId, Edit, Side, Source, Trace, TraceColor},
    hardware::Action,
    model::Index,
};
use rxui::{Align, Cx, Icon, Ui, Value, theme as C};
use verlet_core::{WatchOptions, tree::NodeRef};
/// What the open menu plots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Picker {
    /// The signal in the Browser's details.
    Signal(Index),
    /// The parameter open in Tuning.
    Parameter(usize),
    /// The checked fields in Symbols.
    Symbols,
}

fn scales(chart: &Chart, sources: &[(String, Source)]) -> Result<&'static str, String> {
    let mut chart = chart.clone();
    let (mut left, mut right) = (false, false);
    for (name, source) in sources {
        let side = chart.placement(source).map_err(|reason| {
            let reason = if chart.clock == source.clock {
                reason.to_owned()
            } else {
                format!("{reason} ({})", chart.clock)
            };
            match sources {
                [_] => reason,
                _ => format!("{reason}: {name}"),
            }
        })?;
        match side {
            Side::Left => left = true,
            Side::Right => right = true,
        }
        // The next source shares the chart with this one.
        chart.traces.push(Trace {
            signal: source.id,
            unit: source.unit.clone(),
            side,
            color: TraceColor::palette(0),
            label: String::new(),
            hidden: false,
            pins: Vec::new(),
        });
    }
    Ok(match (left, right) {
        (true, true) => "Both scales",
        (_, true) => "Right scale",
        _ => "Left scale",
    })
}
impl Tab {
    pub(super) fn schedule(&self, index: Index) -> Result<WatchOptions, String> {
        if self.selected == Some(index) {
            self.requested(index)
        } else {
            Ok(self.parameter_schedule(Some(index)))
        }
    }
    pub(crate) fn parameter_schedule(&self, slot: Option<Index>) -> WatchOptions {
        slot.and_then(|slot| self.work.row(slot)).map_or_else(
            || WatchOptions {
                rate_hz: self.default_rate(),
                binding: None,
                clock: None,
            },
            |row| row.options.clone(),
        )
    }
    fn kept_source(&self, index: Index) -> Option<Source> {
        let row = self.work.row(index)?;
        (row.running() || !self.connected).then(|| self.work.source(row))
    }
    pub(super) fn signal_source(&self, index: Index) -> Result<(String, Source), String> {
        let node = &self.work.nodes[index];
        let source = match self.kept_source(index) {
            Some(source) => source,
            None => self.work.plot_source(&node.at, &self.schedule(index)?)?,
        };
        Ok((node.path.to_string(), source))
    }
    pub(super) fn parameter_source(&self, index: usize) -> Result<(String, Source), String> {
        let id = &self.parameters.rows[index].spec.id;
        let at = NodeRef::capability(id.clone());
        let slot = self.work.signal_slot(&at);
        let source = match slot.and_then(|slot| self.kept_source(slot)) {
            Some(source) => source,
            None => self.work.plot_source(&at, &self.parameter_schedule(slot))?,
        };
        Ok((id.to_string(), source))
    }
}
impl Desk {
    fn choose_chart(&mut self, which: Picker, to: Option<ChartId>, cx: &mut Cx<'_, Self>) {
        self.active().picker = None;
        match which {
            Picker::Signal(index) => {
                self.plot_to(index, to);
            }
            Picker::Parameter(index) => {
                let tab = self.active();
                let at = NodeRef::capability(tab.parameters.rows[index].spec.id.clone());
                if let Some(slot) = tab.work.ensure_signal(&at) {
                    let options = tab.parameter_schedule(Some(slot));
                    self.place_signal(slot, Ok(options), to);
                }
            }
            Picker::Symbols => {
                self.apply_symbols(Action::Plot(to), cx);
            }
        }
    }
    pub(crate) fn plot_to(&mut self, index: Index, to: Option<ChartId>) -> bool {
        let tab = self.active();
        if tab.selected == Some(index) {
            tab.browse.choose();
        }
        let options = tab.schedule(index);
        self.place_signal(index, options, to)
    }
    fn place_signal(
        &mut self,
        index: Index,
        options: Result<WatchOptions, String>,
        to: Option<ChartId>,
    ) -> bool {
        // The session bar shows this error first. It would hide a new one.
        self.error = None;
        let full = self.count() >= MAX_ROWS;
        let tab = &mut self.tabs[self.current];
        let result = if let Some(source) = tab.kept_source(index) {
            tab.work.charts.edit(Edit::Place(source, to))
        } else if !tab.connected {
            Err("Session closed".into())
        } else if full && tab.work.row(index).is_none() {
            Err(format!("Remove a row first (limit {MAX_ROWS})"))
        } else {
            options.and_then(|options| tab.work.watch_on(index, options, to, &self.pump))
        };
        tab.error = result.err();
        let placed = tab.error.is_none();
        if placed {
            self.show_chart_page();
        }
        placed
    }
}

use verlet_ui::style::{compact_button, line, row_button, small};

impl Tab {
    pub(crate) fn parameter_picker(&self, ui: &mut Ui<'_, Desk>, index: usize, disabled: bool) {
        self.plot_menu(ui, Picker::Parameter(index), disabled, false);
    }

    pub(super) fn plot_menu(
        &self,
        ui: &mut Ui<'_, Desk>,
        which: Picker,
        disabled: bool,
        whole: bool,
    ) {
        let (key, name) = match which {
            Picker::Signal(i) => ("plot-to", self.work.nodes[i].path.clone()),
            Picker::Parameter(i) => ("param-plot-to", self.parameters.rows[i].spec.id.to_string()),
            Picker::Symbols => (
                "symbols-plot-to",
                verlet_ui::style::count(
                    self.symbols.as_ref().map_or(0, |s| s.browser.picks.len()) as u64,
                    "field",
                ),
            ),
        };
        let open = self.picker == Some(which);
        let id = self.panel_id();
        let label = format!("Choose a chart for {name}");
        let button = if whole {
            compact_button(ui, "Plot")
                .leading_icon(*super::style::CHART)
                .trailing_icon(Icon::CHEVRON_DOWN)
                .fill_width()
        } else {
            let arrow = ui
                .icon_button(Icon::CHEVRON_DOWN, label.clone())
                .width(24.)
                .height(26.);
            if matches!(which, Picker::Signal(_)) {
                arrow.primary()
            } else {
                arrow
            }
        };
        button
            .key(key)
            .accessibility_label(label)
            .accessibility_expanded(open)
            .disabled(disabled)
            .on_click(move |d, cx| {
                if d.live_panel(id).is_some() {
                    let p = &mut d.active().picker;
                    *p = (*p != Some(which)).then_some(which);
                    d.watch_changed();
                    cx.notify();
                }
            });
        ui.popup(&Value::new(open), move |d, ui| {
            if let Some(tab) = d.live_panel(id)
                && tab.picker == Some(which)
            {
                let sources = match which {
                    Picker::Signal(i) => tab.signal_source(i).map(|s| vec![s]),
                    Picker::Parameter(i) => tab.parameter_source(i).map(|s| vec![s]),
                    Picker::Symbols => {
                        let Some(s) = &tab.symbols else { return };
                        s.plot_sources(&tab.work)
                    }
                };
                tab.destinations(ui, which, sources);
            }
        })
        .align(Align::End)
        .on_close_request(move |d, cx| {
            if d.live_panel(id).is_some_and(|t| t.picker == Some(which)) {
                d.active().picker = None;
                d.watch_changed();
                cx.notify();
            }
        });
    }

    fn destinations(
        &self,
        ui: &mut Ui<'_, Desk>,
        which: Picker,
        sources: Result<Vec<(String, Source)>, String>,
    ) {
        let id = self.panel_id();
        ui.column()
            .raised()
            .width(300.)
            .padding(4.)
            .key("plot-destinations")
            .accessibility_label("Plot on")
            .show(|ui| {
                let named = match sources {
                    Ok(s) => s,
                    Err(e) => {
                        small(ui, e).wrap().color(C::DANGER).padding(6.);
                        return;
                    }
                };
                let sources: Vec<_> = named.iter().map(|(_, s)| s.clone()).collect();
                let charts = &self.work.charts;
                let mut limit = None;
                let scroll = ui.keep("destinations", rxui::ScrollHandle::new);
                let focus = ui.keep("destination-focus", rxui::ElementRef::new);
                let target = focus.clone();
                ui.on_mount(move |_, cx| cx.focus(&target));
                ui.scroll()
                    .fill_width()
                    .focusable(true)
                    .focus_border_color(rxui::Color::NONE)
                    .reference(&focus)
                    .scroll_handle(&scroll)
                    .max_height(268.)
                    .on_key_capture(move |d, e, cx| {
                        match e.key {
                            rxui::Key::Escape
                                if d.live_panel(id).is_some_and(|t| t.picker == Some(which)) =>
                            {
                                d.active().picker = None;
                                d.watch_changed();
                                cx.notify();
                            }
                            rxui::Key::End => scroll.scroll_to_end(),
                            rxui::Key::Home => scroll.set_offset([0.; 2]),
                            _ => return,
                        }
                        cx.prevent_default();
                        cx.stop_propagation();
                    })
                    .show(|ui| {
                        let mut item =
                            |key: String, title: &str, to, status: Result<&str, String>| {
                                let full = status.is_ok()
                                    && match charts.check_plots(sources.clone(), to) {
                                        Ok(()) => false,
                                        Err(e) => {
                                            limit = Some(e);
                                            true
                                        }
                                    };
                                let enabled = status.is_ok() && !full;
                                let text = status.map_or_else(|e| e, str::to_owned);
                                let caption = verlet_ui::layout::trace::destination_label(title);
                                let spoken = if text.is_empty() {
                                    title.to_owned()
                                } else {
                                    format!("{title}, {text}")
                                };
                                row_button(ui, 30.)
                                    .fill_width()
                                    .key(key)
                                    .disabled(!enabled)
                                    .accessibility_label(spoken)
                                    .on_click(move |d, cx| {
                                        if d.live_panel(id).is_some_and(|t| t.picker == Some(which))
                                        {
                                            d.choose_chart(which, to, cx);
                                            d.watch_changed();
                                            cx.notify();
                                        }
                                    })
                                    .show(|ui| {
                                        line(ui).fill_width().show(|ui| {
                                            ui.label(caption)
                                                .fill_width()
                                                .ellipsis(rxui::Ellipsis::End);
                                            small(ui, text)
                                                .shrink_width()
                                                .ellipsis(rxui::Ellipsis::End);
                                        })
                                    });
                            };
                        item(
                            "plot-new".into(),
                            if sources.len() > 1 {
                                "New charts"
                            } else {
                                "New chart"
                            },
                            None,
                            Ok(""),
                        );
                        for chart in charts.list() {
                            item(
                                format!("plot-on-{}", chart.id.0),
                                &chart.name(),
                                Some(chart.id),
                                scales(chart, &named),
                            );
                        }
                    });
                if let Some(e) = limit {
                    small(ui, e).wrap().color(C::WARNING).padding(6.);
                }
            });
    }
}
