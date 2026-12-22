//! The Browser lists what the attachment offers beside its catalog. A row
//! that cannot run stays in the list, and selecting it gives the reason.
use super::{C, Mode, Tab, Ui, grow, heading, line, mono, panel, small};
use crate::actions::{Actions, Entry, Tone};
use rxui::{
    Element, FontWeight, Icon, IntoElement, TextAlign, TextOverflow, Theme, column, icon, label,
};
use verlet_ui::style::{compact_button, contrast, row_button};

fn ink(theme: &Theme, tone: Tone) -> C {
    let color = match tone {
        Tone::Plain => return C::Text,
        Tone::Good => C::Success,
        Tone::Warn => C::Warning,
        Tone::Bad => C::Danger,
    };
    // Keep the status legible when the pointer moves over the row.
    if [C::Surface, C::ControlHover]
        .into_iter()
        .all(|bg| contrast(theme.color(color), theme.color(bg)) >= 4.5)
    {
        color
    } else {
        C::Text
    }
}

impl Tab {
    pub(super) fn session_browser(&self, cx: Ui<'_, '_>, actions: &Actions) -> Element {
        let target = self.work.session.target();
        let route = target.connection;
        let theme = cx.theme();
        let mut list = grow(column().fill_width().padding(6.).gap(2.).scroll_y())
            .key("session-map-rows")
            .accessibility_label("Session map");
        for row in self.session_map(actions) {
            let entry = row.entry;
            let selected = self.map.selected == Some(entry);
            let status = ink(&theme, row.tone);
            let chevron = if selected {
                Icon::CHEVRON_DOWN
            } else {
                Icon::CHEVRON_RIGHT
            };
            let title = label(entry.title())
                .font_size(13.)
                .color(C::Text)
                .flex_shrink(0.);
            let name = format!("{}, {}", entry.title(), row.summary);
            let item = row_button(
                26.,
                line()
                    .fill_width()
                    .gap(4.)
                    .child(
                        icon(chevron)
                            .size(13., 13.)
                            .flex_shrink(0.)
                            .color(C::TextMuted),
                    )
                    .child(if selected {
                        title.font_weight(FontWeight::SEMIBOLD)
                    } else {
                        title
                    })
                    .child(grow(
                        small(row.summary)
                            .color(status)
                            .text_align(TextAlign::Right)
                            .text_overflow(TextOverflow::Ellipsis),
                    )),
            )
            .key(entry.key())
            .padding_x(6.)
            .flex_shrink(0.)
            .accessibility_label(name)
            .accessibility_checked(selected)
            .accessibility_expanded(selected)
            .on_click(cx.listener(move |app, _, _| {
                app.active().map.selected = (!selected).then_some(entry);
            }));
            if selected {
                list = list.child(
                    column()
                        .fill_width()
                        .flex_shrink(0.)
                        .border_left(1.)
                        .border_color(if row.tone == Tone::Plain {
                            C::TextMuted
                        } else {
                            status
                        })
                        .child(item.padding_left(5.))
                        .child(self.map_detail(cx, entry, actions)),
                );
            } else {
                list = list.child(item);
            }
        }
        panel()
            .background(C::Surface)
            .child(
                column()
                    .padding(10.)
                    .gap(6.)
                    .fill_width()
                    .border_bottom(1.)
                    .border_color(C::Divider)
                    .child(self.modes(cx, Mode::Session))
                    .child(
                        heading(target.id.as_str())
                            .selectable(true)
                            .text_overflow(TextOverflow::Ellipsis),
                    )
                    .child(
                        mono(format!(
                            "{} · {} · {}",
                            route.device, route.interface, route.transport
                        ))
                        .color(C::TextMuted),
                    ),
            )
            .child(list)
    }

    fn map_detail(&self, cx: Ui<'_, '_>, entry: Entry, actions: &Actions) -> Element {
        let detail = self.session_detail(entry, actions);
        let mut pane = column()
            .key("session-map-detail")
            .fill_width()
            .gap(5.)
            .padding_y(5.)
            .padding_left(22.)
            .padding_right(6.);
        if let Some(reason) = detail.refusal {
            pane = pane.child(
                small(reason)
                    .key("session-map-reason")
                    .color(ink(&cx.theme(), Tone::Warn))
                    .font_weight(FontWeight::MEDIUM)
                    .selectable(true),
            );
        }
        for text in detail.lines {
            pane = pane.child(small(text).selectable(true));
        }
        if let Some(name) = detail.open {
            pane = pane.child(
                compact_button(name)
                    .key("session-map-open")
                    .on_click(cx.listener(move |app, _, _| app.active().open_entry(entry))),
            );
        }
        pane
    }
}

#[test]
fn map_text_keeps_contrast_in_each_appearance() {
    let themes = super::themes();
    for theme in [themes.light, themes.dark, Theme::high_contrast()] {
        for background in [C::Surface, C::ControlHover] {
            for tone in [Tone::Plain, Tone::Good, Tone::Warn, Tone::Bad] {
                let color = ink(&theme, tone);
                let ratio = contrast(theme.color(color), theme.color(background));
                assert!(
                    ratio >= 4.5,
                    "{tone:?} on {background:?} has contrast {ratio}"
                );
            }
        }
    }
}
