//! Popovers of the board: the signal picker, the chart menu and the trace
//! menu with its color, axis and destination choices.
use super::{Board, Host, Menu, Ui};
use crate::layout::trace::{self, Page, action as command};
use crate::{
    Side,
    layout::{Chart, Edit, SignalId},
    style::{grow, line, quiet, row_button, small},
};
use rxui::{
    AnchorHandle, Element, IntoElement, Overlay, PopoverPlacement, TextAlign, TextChangeEvent,
    TextOverflow, column, label, popover, text_input,
};

/// Most signals that the picker lists for one search.
const CHOICES: usize = 64;

fn side(side: Side) -> &'static str {
    match side {
        Side::Left => "Left axis",
        Side::Right => "Right axis",
    }
}

fn action<V: Host>(cx: &Ui<'_, '_, V>, key: impl Into<String>, text: &str, edit: Edit) -> Element {
    quiet(text)
        .key(key.into())
        .fill_width()
        .text_align(TextAlign::Left)
        .on_click(cx.edit(edit))
}

impl Board {
    /// A button that opens `menu` below itself.
    pub(super) fn trigger<V: Host>(
        &self,
        cx: &Ui<'_, '_, V>,
        anchor: &AnchorHandle,
        menu: Menu,
        mut button: Element,
    ) -> Element {
        if self.menu == Some(menu)
            || matches!((self.menu,menu), (Some(Menu::Trace(a,b,_)),Menu::Trace(c,d,_)) if (a,b)==(c,d))
        {
            button = button.anchor_handle(anchor.clone());
        }
        button.on_click(cx.on(move |board, _| {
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
        }))
    }

    pub(super) fn popup<V: Host>(
        &self,
        cx: &Ui<'_, '_, V>,
        anchor: AnchorHandle,
        menu: Menu,
    ) -> Overlay {
        let chart = |id| self.layout.charts.iter().find(|c| c.id == id);
        let (content, width) = match menu {
            Menu::Add(to) => (Some(self.picker(cx, to.and_then(chart))), 376.),
            Menu::Chart(id) => (chart(id).map(|c| self.chart_menu(cx, c)), 200.),
            Menu::Trace(id, signal, page) => (
                chart(id).map(|c| self.trace_menu(cx, c, signal, page)),
                page.width(),
            ),
        };
        popover(anchor, content.unwrap_or_else(column))
            .key("chart-popup")
            .width(width)
            .placement(if matches!(menu, Menu::Trace(..)) {
                PopoverPlacement::BottomStart
            } else {
                PopoverPlacement::BottomEnd
            })
            .on_dismiss(cx.on(|board, _| board.menu = None))
    }

    fn picker<V: Host>(&self, cx: &Ui<'_, '_, V>, to: Option<&Chart>) -> Element {
        let query = self.input.trim().to_lowercase();
        let mut content = column().fill_width().gap(4.).child(
            text_input(self.input.clone())
                .accessibility_label("Search signals to plot")
                .key("chart-search")
                .fill_width()
                .placeholder("Search recording")
                .on_change(cx.on(|board, e: &TextChangeEvent| board.input = e.value.clone())),
        );
        let mut choices = column().fill_width().max_height(280.).scroll_y();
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
            // Key the outer row too. Filtering must preserve the button's
            // place in Tab order.
            choices = choices.child(
                rxui::tooltip(
                    cx.cx,
                    row_button(
                        48.,
                        line()
                            .fill_width()
                            .child(grow(
                                column()
                                    .gap(2.)
                                    .child(
                                        label(track.label.clone())
                                            .font_size(13.)
                                            .text_overflow(TextOverflow::Ellipsis),
                                    )
                                    .child(small(info).text_overflow(TextOverflow::Ellipsis)),
                            ))
                            .child(small(target.unwrap_or_else(|why| why))),
                    )
                    .key(format!("place-{index}"))
                    .fill_width()
                    .flex_shrink(0.)
                    .disabled(target.is_err())
                    .on_click(cx.edit(edit)),
                    track.detail(),
                )
                .key(format!("picker-row-{index}")),
            );
        }
        if count == 0 {
            choices = choices.child(small("No matching signals").padding(8.));
        } else if matches.next().is_some() {
            choices = choices.child(small("Refine the search to see more signals."));
        }
        content = content.child(choices);
        if to.is_some() {
            content = content.child(
                quiet("Add to a new chart instead")
                    .key("add-to-new")
                    .fill_width()
                    .on_click(cx.on(|board, _| board.menu = Some(Menu::Add(None)))),
            );
        }
        content
    }

    fn rename<V: Host>(&self, cx: &Ui<'_, '_, V>, c: &Chart) -> Element {
        let id = c.id;
        let draft = self.input.clone();
        let hint = format!("Chart {}", id.0);
        line()
            .fill_width()
            .child(grow(
                text_input(draft.clone())
                    .key("rename-input")
                    .accessibility_label(format!("Rename {hint}"))
                    .placeholder(hint)
                    .on_change(cx.on(|board, e: &TextChangeEvent| board.input = e.value.clone()))
                    .into_element(),
            ))
            .child(action(cx, "rename", "Set", Edit::Rename(id, None, draft)).width(48.))
    }

    fn chart_menu<V: Host>(&self, cx: &Ui<'_, '_, V>, c: &Chart) -> Element {
        crate::layout::view::chart_menu(cx.cx, &self.layout, c, self.rename(cx, c))
    }

    fn trace_menu<V: Host>(
        &self,
        cx: &Ui<'_, '_, V>,
        c: &Chart,
        signal: SignalId,
        page: Page,
    ) -> Element {
        let id = c.id;
        let Some(t) = c.traces.iter().find(|t| t.signal == signal) else {
            return column();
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
            cx.cx,
            move |host: &mut V, page| {
                if let Some(board) = host.board() {
                    board.menu = Some(Menu::Trace(id, signal, page));
                }
            },
            || {
                column()
                    .fill_width()
                    .child(
                        command("Measure interval", crate::style::MEASURE.clone())
                            .key("measure-trace")
                            .disabled(!shown)
                            .on_click(cx.cx.listener(move |host: &mut V, _, _| {
                                host.pause();
                                if let Some(board) = host.board() {
                                    board.start_measure(Some((id, signal)), None);
                                }
                            })),
                    )
                    .child(
                        command("Frequency & spectrum…", crate::style::SIGNAL.clone())
                            .key("analyze-trace")
                            .disabled(!shown)
                            .on_click(cx.on(move |board, _| board.analyze(Some((id, signal))))),
                    )
            },
            (&self.input, &self.color_input),
        )
    }
}
