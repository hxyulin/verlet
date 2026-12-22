//! Popovers of the board: the signal picker, the chart menu and the trace
//! menu with its color, axis and destination choices.
use super::{Board, Host, Menu, Ui};
use crate::{
    Side,
    color::{NAMES as COLOR_NAMES, TraceColor},
    layout::{Chart, Edit, SignalId},
    style::{contrast, grow, line, quiet, row_button, small, spacer},
};
use rxui::{
    AnchorHandle, ButtonVariant, Element, IntoElement, Overlay, PopoverPlacement, TextAlign,
    TextChangeEvent, TextOverflow, ThemeColor as C, button, column, label, popover, row,
    text_input,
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
        if self.menu == Some(menu) {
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
                Menu::Trace(id, signal) => selected(id)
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
            Menu::Trace(id, signal) => (chart(id).map(|c| self.trace_menu(cx, c, signal)), 336.),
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

    fn rename<V: Host>(&self, cx: &Ui<'_, '_, V>, c: &Chart, signal: Option<SignalId>) -> Element {
        let id = c.id;
        let draft = self.input.clone();
        let hint = signal.map_or_else(
            || format!("Chart {}", id.0),
            |id| self.track(id).label.clone(),
        );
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
            .child(action(cx, "rename", "Set", Edit::Rename(id, signal, draft)).width(48.))
    }

    fn chart_menu<V: Host>(&self, cx: &Ui<'_, '_, V>, c: &Chart) -> Element {
        let id = c.id;
        let charts = &self.layout.charts;
        column()
            .fill_width()
            .gap(1.)
            .child(self.rename(cx, c, None))
            .child(action(
                cx,
                "maximize",
                if self.layout.maximized.is_some() {
                    "Restore"
                } else {
                    "Maximize"
                },
                Edit::Maximize(id),
            ))
            .child(action(cx, "duplicate", "Duplicate", Edit::Duplicate(id)))
            .child(
                action(cx, "up", "Move up", Edit::Reorder(id, -1))
                    .disabled(charts.first() == Some(c)),
            )
            .child(
                action(cx, "down", "Move down", Edit::Reorder(id, 1))
                    .disabled(charts.last() == Some(c)),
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

    /// Palette swatches, then one field for any other color.
    fn color_editor<V: Host>(&self, cx: &Ui<'_, '_, V>, c: &Chart, signal: SignalId) -> Element {
        let theme = cx.theme();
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
            let mut swatch = button(row().size(16., 6.).radius(2.).background(color.ink(&theme)))
                .key(format!("color-{name}"))
                .variant(ButtonVariant::Quiet)
                .accessibility_label(format!("Trace color {name}"))
                .accessibility_checked(chosen)
                .on_click(cx.edit(Edit::Color(id, signal, color)));
            if chosen {
                swatch = swatch.background(C::RowSelected);
            }
            swatches = swatches.child(swatch);
        }
        let draft = self.color_input.clone();
        let parsed = draft.parse::<TraceColor>();
        // The plot draws a custom color as typed, so it can vanish into the
        // background.
        let (note, tone) = match parsed {
            Err(error) => (error.to_owned(), C::Danger),
            Ok(color) if contrast(color.ink(&theme), theme.color(C::Background)) < 3. => {
                ("Low contrast with this appearance".into(), C::Warning)
            }
            Ok(color) => (
                Some(color.to_string())
                    .filter(|saved| saved != draft.trim())
                    .unwrap_or_default(),
                C::TextMuted,
            ),
        };
        let apply = move |board: &mut Board| {
            if let Ok(color) = board.color_input.parse() {
                let _ = board.edit(Edit::Color(id, signal, color));
            }
        };
        let field = text_input(draft)
            .key("trace-color")
            .accessibility_label("Trace color as a name, hex, rgb() or hsl()")
            .accessibility_description(note.clone())
            .accessibility_invalid(parsed.is_err())
            .placeholder("#rrggbb, rgb() or hsl()")
            .on_change(cx.on(|board, e: &TextChangeEvent| board.color_input = e.value.clone()))
            .on_submit(cx.on(move |board, _| apply(board)));
        let mut preview = row()
            .key("trace-color-preview")
            .size(16., 16.)
            .radius(3.)
            .border(1., C::Border)
            .flex_shrink(0.);
        if let Ok(color) = parsed {
            preview = preview.background(color.ink(&theme));
        }
        let editor = line().fill_width().child(preview).child(grow(field)).child(
            quiet("Set")
                .key("set-trace-color")
                .width(48.)
                .accessibility_label("Set trace color")
                .disabled(parsed.is_err())
                .on_click(cx.on(move |board, _| apply(board))),
        );
        // The preview and note keep their place, so typing never moves the
        // rows below.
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

    fn trace_menu<V: Host>(&self, cx: &Ui<'_, '_, V>, c: &Chart, signal: SignalId) -> Element {
        let id = c.id;
        let Some(trace) = c.traces.iter().find(|t| t.signal == signal) else {
            return column();
        };
        let shown = c.visible(trace);
        let source = self.source(signal.raw().expect("a recording has raw signals only"));
        let mut content = column()
            .fill_width()
            .gap(3.)
            .child(self.rename(cx, c, Some(signal)))
            .child(
                quiet("Measure interval")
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
                quiet("Frequency & spectrum…")
                    .key("analyze-trace")
                    .disabled(!shown)
                    .on_click(cx.on(move |board, _| board.analyze(Some((id, signal))))),
            )
            .child(
                line()
                    .fill_width()
                    .child(small("Axis"))
                    .child(spacer())
                    .child(small(format!(
                        "{} · {}",
                        side(trace.side),
                        super::unit(trace)
                    ))),
            )
            .child(self.color_editor(cx, c, signal))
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
        let mut destinations = column().fill_width().max_height(224.).scroll_y();
        let others = self.layout.charts.iter().filter(|other| other.id != id);
        for dest in std::iter::once(None).chain(others.map(Some)) {
            let to = dest.map(|c| c.id);
            let number = to.map_or(0, |c| c.0);
            let (name, enabled) = match dest {
                None => ("New chart".into(), true),
                Some(c) => {
                    let placement = c.placement(&source).map(side);
                    (
                        format!("{} · {}", c.name(), placement.unwrap_or_else(|why| why)),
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
