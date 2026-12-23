//! The arrow of a Plot button. Its menu names each chart that can take the
//! signals, the scale they would use and why any other chart cannot.
use super::{C, Desk, Element, Icon, IntoElement, Tab, Ui, icon_button, row, small, style};
use crate::{
    MAX_ROWS,
    charts::{Chart, ChartId, Edit, Side, Source, Trace, TraceColor},
    hardware::Action,
    model::Index,
};
use rxui::{
    AnchorHandle, Command, PopoverPlacement, TextOverflow, column, menu, menu_item, popover,
};
use verlet_core::{WatchOptions, tree::NodeRef};
use verlet_ui::style::compact_button;

const WIDTH: f32 = 300.;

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

struct Choose;
impl Command for Choose {}

/// The narrow half of a split button.
pub(super) fn arrow() -> Element {
    icon_button(Icon::CHEVRON_DOWN)
        .size(24., 26.)
        .flex_shrink(0.)
}

/// The whole button of a signal that is already on a chart.
pub(super) fn plot() -> Element {
    compact_button("Plot")
        .leading_icon(style::CHART.clone())
        .trailing_icon(Icon::CHEVRON_DOWN)
        .fill_width()
}

/// The scales that all sources would use on a chart, or what stops them.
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
    /// Adds the destination menu to the button that opens it.
    pub(super) fn plot_menu(
        &self,
        cx: Ui<'_, '_>,
        which: Picker,
        button: Element,
        sources: impl FnOnce() -> Result<Vec<(String, Source)>, String>,
    ) -> Element {
        let key = match which {
            Picker::Signal(_) => "plot-to",
            Picker::Parameter(_) => "param-plot-to",
            Picker::Symbols => "symbols-plot-to",
        };
        let open = self.picker == Some(which);
        let anchor = AnchorHandle::default();
        let button = button
            .key(key)
            .accessibility_expanded(open)
            .anchor_handle(anchor.clone())
            .on_click(cx.listener(move |app, _, _| {
                let picker = &mut app.active().picker;
                *picker = (*picker != Some(which)).then_some(which);
            }));
        let menu = open.then(|| {
            popover(anchor, self.destinations(cx, which, sources()))
                .key("plot-destinations")
                .width(WIDTH)
                .placement(PopoverPlacement::BottomEnd)
                .accessibility_label("Plot on")
                .on_dismiss(cx.listener(|app, _, _| app.active().picker = None))
                .into_element()
        });
        row().child(button).children(menu).on_key_down(cx.listener(
            move |app, e: &rxui::KeyInput, _| {
                if open && matches!(e.event.key, rxui::KeyboardKey::Escape) {
                    app.active().picker = None;
                    e.prevent_default();
                    e.stop_propagation();
                }
            },
        ))
    }

    fn destinations(
        &self,
        cx: Ui<'_, '_>,
        which: Picker,
        sources: Result<Vec<(String, Source)>, String>,
    ) -> Element {
        let named = match sources {
            Ok(sources) => sources,
            Err(error) => return small(error).color(C::Danger).padding(6.),
        };
        let sources: Vec<_> = named.iter().map(|(_, s)| s.clone()).collect();
        let charts = &self.work.charts;
        let mut limit = None;
        let mut item = |key: String, title: &str, to, status: Result<&str, String>| {
            // A tab limit applies to the whole menu, so state it once below.
            let full = status.is_ok()
                && match charts.check_plots(sources.clone(), to) {
                    Ok(()) => false,
                    Err(error) => {
                        limit = Some(error);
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
            menu_item(
                &cx.command(Choose, move |app: &mut Desk, _, _| {
                    app.choose_chart(which, to)
                })
                .label(caption)
                .enabled(enabled),
            )
            .into_element()
            .key(key)
            .flex_shrink(0.)
            .accessibility_label(spoken)
            .child(small(text).text_overflow(TextOverflow::Ellipsis))
        };
        let title = if sources.len() > 1 {
            "New charts"
        } else {
            "New chart"
        };
        let mut list =
            menu()
                .max_height(268.)
                .scroll_y()
                .child(item("plot-new".into(), title, None, Ok("")));
        for chart in charts.list() {
            list = list.child(item(
                format!("plot-on-{}", chart.id.0),
                &chart.name(),
                Some(chart.id),
                scales(chart, &named),
            ));
        }
        column()
            .fill_width()
            .child(list)
            .children(limit.map(|e| small(e).color(C::Warning).padding(6.)))
    }

    /// The schedule for placing a signal: the Browser's request when it shows
    /// the signal, else the last one that ran.
    pub(super) fn schedule(&self, index: Index) -> Result<WatchOptions, String> {
        if self.selected == Some(index) {
            self.requested(index)
        } else {
            Ok(self.parameter_schedule(Some(index)))
        }
    }

    /// Tuning has no rate field, so it repeats the last schedule.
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

    /// The source of a watch that a placement leaves as it is. An ended
    /// session keeps its histories, which any chart can still show.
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
    fn choose_chart(&mut self, which: Picker, to: Option<ChartId>) {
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
                if self.apply_symbols(Action::Plot(to)) {
                    self.show_chart_page();
                }
            }
        }
    }

    /// Adds a signal of the active tab to one chart, or to a new one for
    /// `None`. A running watch keeps its schedule and history. Any other
    /// signal starts first. False leaves the watches and charts as they were
    /// and states the reason in the session bar.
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
