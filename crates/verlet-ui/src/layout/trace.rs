//! The trace popover is shared by live charts and the recording viewer.
use super::{Chart, Edit, Source, Trace, view::Host};
use crate::color::{NAMES, TraceColor};
use crate::{
    Side,
    style::{self, grow, line, quiet, row_button, small},
};
use rxui::{ButtonVariant, TextChangeEvent, button, text_input};
use rxui::{
    Element, Icon, IntoElement, TextOverflow, ThemeColor as C, ViewContext, column, icon, label,
    row,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Actions,
    Style,
    Destinations,
}

impl Page {
    pub fn width(self) -> f32 {
        match self {
            Self::Actions => 244.,
            Self::Style | Self::Destinations => 320.,
        }
    }
}

/// Keep both the prefix and the suffix that distinguishes related charts.
/// The full name remains in the accessible label.
pub fn destination_label(name: &str) -> String {
    let mut chars = name.chars();
    let head: String = chars.by_ref().take(11).collect();
    let remaining = chars.clone().count();
    if remaining <= 11 {
        return name.to_owned();
    }
    let tail: String = chars.skip(remaining - 10).collect();
    format!("{head}…{tail}")
}

fn divider() -> Element {
    row().fill_width().height(1.).background(C::Divider)
}

pub fn action(text: &str, glyph: Icon) -> Element {
    row_button(
        28.,
        line()
            .fill_width()
            .gap(10.)
            .child(icon(glyph).size(15., 15.).color(C::TextMuted))
            .child(grow(
                label(text.to_owned())
                    .font_size(13.)
                    .color(C::Text)
                    .text_overflow(TextOverflow::Ellipsis),
            )),
    )
    .accessibility_label(text.to_owned())
    .fill_width()
    .padding_x(8.)
}

/// Supply the host's analysis commands or style fields only on the page that uses them.
pub struct Menu<'a> {
    pub page: Page,
    pub charts: &'a [Chart],
    pub chart: &'a Chart,
    pub trace: &'a Trace,
    pub name: &'a str,
}

impl Menu<'_> {
    pub fn view<V: Host>(
        self,
        cx: &ViewContext<'_, V>,
        navigate: impl Fn(&mut V, Page) + Copy + 'static,
        actions: impl FnOnce() -> Element,
        drafts: (&str, &str),
    ) -> Element {
        let (id, signal) = (self.chart.id, self.trace.signal);
        let go = |page| cx.listener(move |host: &mut V, _, _| navigate(host, page));
        let mut pane = column().fill_width().gap(4.);
        if self.page != Page::Actions {
            let title = if self.page == Page::Style {
                "Name and color"
            } else {
                "Move or copy"
            };
            return pane
                .child(
                    action(title, Icon::CHEVRON_LEFT)
                        .key("trace-back")
                        .accessibility_label("Back to trace actions")
                        .on_click(go(Page::Actions)),
                )
                .child(divider())
                .child(if self.page == Page::Style {
                    self.editor(cx, drafts)
                } else {
                    self.destinations(cx)
                });
        }
        let axis = match self.trace.side {
            Side::Left => "Left",
            Side::Right => "Right",
        };
        let detail = self
            .trace
            .unit
            .as_ref()
            .map_or_else(|| format!("{axis} axis"), |u| format!("{axis} axis · {u}"));
        let title = row_button(
            42.,
            line()
                .fill_width()
                .child(style::dot(self.trace.color.ink(&cx.theme())))
                .child(grow(
                    column()
                        .child(
                            label(self.name.to_owned())
                                .font_size(13.)
                                .color(C::Text)
                                .font_weight(rxui::FontWeight::SEMIBOLD)
                                .text_overflow(TextOverflow::Ellipsis),
                        )
                        .child(small(detail).text_overflow(TextOverflow::Ellipsis)),
                ))
                .child(icon(Icon::PENCIL).size(14., 14.).color(C::TextMuted)),
        )
        .fill_width()
        .padding_x(8.)
        .key("trace-style")
        .accessibility_label(format!("Edit name and color for {}", self.name))
        .on_click(go(Page::Style));
        pane = pane
            .child(title)
            .child(divider())
            .child(actions())
            .child(divider());
        if self.chart.traces.len() > 1 {
            pane = pane.child(
                action(
                    if self.chart.solo == Some(signal) {
                        "Restore traces"
                    } else {
                        "Solo"
                    },
                    Icon::EYE,
                )
                .key("solo")
                .on_click(
                    cx.listener(move |host: &mut V, _, _| host.arrange(Edit::Solo(id, signal))),
                ),
            );
        }
        pane.child(
            action("Move or copy…", Icon::COPY)
                .key("trace-destinations")
                .on_click(go(Page::Destinations)),
        )
        .child(
            action("Remove trace", Icon::TRASH)
                .key("remove-trace")
                .on_click(
                    cx.listener(move |host: &mut V, _, _| host.arrange(Edit::Remove(id, signal))),
                ),
        )
    }

    fn editor<V: Host>(&self, cx: &ViewContext<'_, V>, (name, draft): (&str, &str)) -> Element {
        let (id, signal) = (self.chart.id, self.trace.signal);
        let theme = cx.theme();
        let apply = move |host: &mut V, swatch: Option<TraceColor>| {
            if let Some((name, color)) = host.trace_inputs()
                && let Some(color) = swatch.or_else(|| color.parse().ok())
            {
                let edit = Edit::Style(id, signal, name.clone(), color);
                host.arrange(edit);
            }
        };
        let name = text_input(name.to_owned())
            .key("rename-input")
            .accessibility_label("Trace name")
            .placeholder(self.name.to_owned())
            .on_change(cx.listener(|host: &mut V, e: &TextChangeEvent, _| {
                if let Some((name, _)) = host.trace_inputs() {
                    name.clone_from(&e.value);
                }
            }))
            .on_submit(cx.listener(move |host, _, _| apply(host, None)));
        let mut swatches = line()
            .gap(2.)
            .fill_width()
            .child(small("Color"))
            .child(style::spacer());
        for (i, name) in NAMES.iter().enumerate() {
            let color = TraceColor::palette(i);
            let chosen = color == self.trace.color;
            let mut swatch = button(row().size(16., 6.).radius(2.).background(color.ink(&theme)))
                .key(format!("color-{name}"))
                .variant(ButtonVariant::Quiet)
                .accessibility_label(format!("Trace color {name}"))
                .accessibility_checked(chosen)
                .on_click(cx.listener(move |host, _, _| apply(host, Some(color))));
            if chosen {
                swatch = swatch.background(C::RowSelected);
            }
            swatches = swatches.child(swatch);
        }
        let parsed = draft.parse::<TraceColor>();
        let (note, tone) = match parsed {
            Err(reason) => (reason.to_owned(), C::Danger),
            Ok(color) if style::contrast(color.ink(&theme), theme.color(C::Background)) < 3. => {
                ("Low contrast with this appearance".into(), C::Warning)
            }
            Ok(color) => (
                Some(color.to_string())
                    .filter(|s| s != draft.trim())
                    .unwrap_or_default(),
                C::TextMuted,
            ),
        };
        let field = text_input(draft.to_owned())
            .key("trace-color")
            .accessibility_label("Trace color as a name, hex, rgb() or hsl()")
            .accessibility_description(note.clone())
            .accessibility_invalid(parsed.is_err())
            .placeholder("#rrggbb, rgb() or hsl()")
            .on_change(cx.listener(|host: &mut V, e: &TextChangeEvent, _| {
                if let Some((_, color)) = host.trace_inputs() {
                    color.clone_from(&e.value);
                }
            }))
            .on_submit(cx.listener(move |host, _, _| apply(host, None)));
        let mut preview = row()
            .key("trace-color-preview")
            .size(16., 16.)
            .radius(3.)
            .border(1., C::Border)
            .flex_shrink(0.);
        if let Ok(color) = parsed {
            preview = preview.background(color.ink(&theme));
        }
        column()
            .fill_width()
            .gap(6.)
            .padding(4.)
            .child(name.into_element().fill_width())
            .child(swatches)
            .child(
                line()
                    .fill_width()
                    .child(preview)
                    .child(grow(field.into_element())),
            )
            .child(
                line()
                    .fill_width()
                    .child(grow(
                        small(note)
                            .key("trace-color-note")
                            .color(tone)
                            .text_overflow(TextOverflow::Ellipsis),
                    ))
                    .child(
                        style::compact_button("Apply")
                            .key("set-trace-color")
                            .accessibility_label("Apply trace name and color")
                            .disabled(parsed.is_err())
                            .on_click(cx.listener(move |host, _, _| apply(host, None))),
                    ),
            )
    }

    fn destinations<V: Host>(&self, cx: &ViewContext<'_, V>) -> Element {
        let (id, signal) = (self.chart.id, self.trace.signal);
        let source = Source {
            id: signal,
            unit: self.trace.unit.clone(),
            clock: self.chart.clock,
        };
        let mut list = column().fill_width().max_height(260.).scroll_y();
        for dest in std::iter::once(None).chain(self.charts.iter().filter(|c| c.id != id).map(Some))
        {
            let to = dest.map(|c| c.id);
            let index = to.map_or(0, |c| c.0);
            let name = dest.map_or_else(|| "New chart".into(), Chart::name);
            let result = dest.map(|c| c.placement(&source));
            let axis = result.map(|r| match r {
                Ok(Side::Left) => "Left axis",
                Ok(Side::Right) => "Right axis",
                Err(reason) => reason,
            });
            let mut item = line()
                .fill_width()
                .height(40.)
                .flex_shrink(0.)
                .padding_x(8.)
                .child(grow(
                    column()
                        .child(
                            label(destination_label(&name))
                                .accessibility_label(name.clone())
                                .font_size(13.)
                                .text_overflow(TextOverflow::Ellipsis),
                        )
                        .children(axis.map(small)),
                ));
            if !matches!(result, Some(Err(_))) {
                if to.is_some() || self.chart.traces.len() > 1 {
                    item = item.child(
                        quiet("Move")
                            .key(format!("move-{index}"))
                            .accessibility_label(format!("Move to {name}"))
                            .on_click(cx.listener(move |host: &mut V, _, _| {
                                host.arrange(Edit::Move(id, signal, to))
                            })),
                    );
                }
                item = item.child(
                    quiet("Copy")
                        .key(format!("copy-{index}"))
                        .accessibility_label(format!("Copy to {name}"))
                        .on_click(cx.listener(move |host: &mut V, _, _| {
                            host.arrange(Edit::Copy(id, signal, to))
                        })),
                );
            }
            list = list.child(item);
        }
        list
    }
}
