use super::{Desk, Tab};
use crate::{
    MAX_ROWS,
    charts::{Chart, ChartId, Edit, Side, Source, Trace, TraceColor},
    hardware::Action,
    model::Index,
};
use rxui::{Cx, ElementRef};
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

// RXUI03-STUB B page_picker
impl crate::Desk {
    pub(crate) fn page_picker(&self, ui: &mut rxui::Ui<'_, Self>) {
        ui.label("Picker · unavailable during migration");
    }
}
