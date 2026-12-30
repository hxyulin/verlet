//! Popovers of the board: the signal picker, the chart menu and the trace
//! menu with its color, axis and destination choices.
use super::{Board, Host, Menu, Ui, edit as edit_action, input, on};
use crate::layout::trace::{self, Page, action as command};
use crate::{
    Side,
    layout::{Chart, Edit, SignalId},
    style::{line, quiet, row_button, small},
};
use rxui::Value;
/// Most signals that the picker lists for one search.
const CHOICES: usize = 64;

fn side(side: Side) -> &'static str {
    match side {
        Side::Left => "Left axis",
        Side::Right => "Right axis",
    }
}

impl Board {
    pub(super) fn open_menu(&mut self, menu: Menu) {
        let board = self;
        let selected = |id| board.layout.charts.iter().find(|c| c.id == id);
        let (input, color) = match menu {
            Menu::Add(_) => Default::default(),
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
    pub(super) fn popup<V: Host>(&self, ui: &mut Ui<'_, V>, anchor: Menu) {
        let Some(menu) = self.menu else { return };
        if menu != anchor
            && !matches!((menu,anchor),(Menu::Trace(a,b,_),Menu::Trace(c,d,_)) if (a,b)==(c,d))
        {
            return;
        }
        ui.popup(&Value::new(true), move |host, ui| {
            let Some(b) = host.board_ref() else { return };
            let chart = |id| b.layout.charts.iter().find(|c| c.id == id);
            let width = match menu {
                Menu::Add(_) => 376.,
                Menu::Chart(_) => 200.,
                Menu::Trace(_, _, page) => page.width(),
            };
            ui.column()
                .raised()
                .key("chart-popup")
                .padding(6.)
                .width(width)
                .show(|ui| match menu {
                    Menu::Add(to) => b.picker(ui, to.and_then(chart)),
                    Menu::Chart(id) => {
                        if let Some(c) = chart(id) {
                            crate::layout::view::chart_menu(ui, &b.layout, c, |ui| b.rename(ui, c));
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
    fn picker<V: Host>(&self, ui: &mut Ui<'_, V>, to: Option<&Chart>) {
        let query = self.input.trim().to_lowercase();
        ui.column().gap(4.).show(|ui| {
            input(
                ui,
                "chart-search",
                "Search signals to plot",
                "Search recording",
                &self.input,
                |b, t| b.input = t,
            );
            ui.scroll().max_height(280.).show(|ui| {
                let mut matches = self
                    .tracks
                    .tracks
                    .iter()
                    .enumerate()
                    .filter(|(_, t)| t.matches(&query));
                let mut count = 0;
                for (index, track) in matches.by_ref().take(CHOICES) {
                    count += 1;
                    let source = self.source(index);
                    let stream = &self.tracks.recording.streams()[track.stream];
                    let info = format!(
                        "{}   ·   {}   ·   {} Hz   ·   {}",
                        source
                            .unit
                            .as_ref()
                            .map_or_else(|| "unit unknown".into(), ToString::to_string),
                        source.clock,
                        stream.rate_hz,
                        stream.binding
                    );
                    let target = match to {
                        Some(c) => c.placement(&source).map(side),
                        None => Ok("New chart"),
                    };
                    let edit = Edit::Place(source, to.map(|c| c.id));

                    ui.column().key(format!("picker-row-{index}")).show(|ui| {
                        row_button(ui, 48.)
                            .key(format!("place-{index}"))
                            .fill_width()
                            .disabled(target.is_err())
                            .accessibility_label(track.label.clone())
                            .on_click(edit_action(edit))
                            .tooltip(track.detail())
                            .show(|ui| {
                                line(ui).show(|ui| {
                                    ui.column().fill_width().gap(2.).show(|ui| {
                                        ui.label(track.label.clone()).font_size(13.);
                                        small(ui, info);
                                    });
                                    small(ui, target.unwrap_or_else(|why| why));
                                });
                            });
                    });
                }
                if count == 0 {
                    small(ui, "No matching signals").padding(8.);
                } else if matches.next().is_some() {
                    small(ui, "Refine the search to see more signals.").wrap();
                }
            });
            if to.is_some() {
                quiet(ui, "Add to a new chart instead")
                    .key("add-to-new")
                    .fill_width()
                    .on_click(on(|b| b.menu = Some(Menu::Add(None))));
            }
        });
    }
    fn rename<V: Host>(&self, ui: &mut Ui<'_, V>, c: &Chart) {
        let id = c.id;
        let hint = format!("Chart {}", id.0);
        line(ui).show(|ui| {
            input(
                ui,
                "rename-input",
                &format!("Rename {hint}"),
                &hint,
                &self.input,
                |b, t| b.input = t,
            );
            quiet(ui, "Set")
                .key("rename")
                .width(48.)
                .on_click(edit_action(Edit::Rename(id, None, self.input.clone())));
        });
    }
    fn trace_menu<V: Host>(&self, ui: &mut Ui<'_, V>, c: &Chart, signal: SignalId, page: Page) {
        let id = c.id;
        let Some(t) = c.traces.iter().find(|t| t.signal == signal) else {
            return;
        };
        let shown = c.visible(t);
        trace::Menu {
            page,
            charts: &self.layout.charts,
            chart: c,
            trace: t,
            name: if t.label.is_empty() {
                &self.track(signal).name
            } else {
                &t.label
            },
        }
        .view(
            ui,
            move |host: &mut V, page| {
                if let Some(board) = host.board() {
                    board.menu = Some(Menu::Trace(id, signal, page));
                }
            },
            |ui| {
                command(ui, "Measure interval", *crate::style::MEASURE)
                    .key("measure-trace")
                    .disabled(!shown)
                    .on_click(move |host, cx| {
                        host.pause();
                        if let Some(b) = host.board() {
                            b.start_measure(Some((id, signal)), None);
                            cx.notify();
                        }
                    });
                command(ui, "Frequency & spectrum…", *crate::style::SIGNAL)
                    .key("analyze-trace")
                    .disabled(!shown)
                    .on_click(on(move |b| b.analyze(Some((id, signal)))));
            },
            (&self.input, &self.color_input),
        );
    }
}
