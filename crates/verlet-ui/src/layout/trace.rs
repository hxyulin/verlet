//! The trace popover is shared by live charts and the recording viewer.
use super::{Chart, Edit, Source, Trace, view::Host};
use crate::color::{NAMES, TraceColor};
use crate::{
    Side,
    style::{self, line, quiet, row_button, small},
};
use rxui::{Icon, Ui, Value, theme as C};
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

pub fn action<'a, 'u, V: 'static>(
    ui: &'a mut Ui<'u, V>,
    text: &str,
    glyph: Icon,
) -> rxui::Element<'a, Ui<'u, V>, rxui::kinds::Button> {
    quiet(ui, text)
        .height(28.)
        .leading_icon(glyph)
        .font_size(13.)
        .text_align(rxui::Align::Start)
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
        ui: &mut Ui<'_, V>,
        navigate: impl Fn(&mut V, Page) + Copy + 'static,
        actions: impl FnOnce(&mut Ui<'_, V>),
        drafts: (&str, &str),
    ) {
        let (id, signal) = (self.chart.id, self.trace.signal);
        let go = move |page| {
            move |host: &mut V, cx: &mut rxui::Cx<'_, V>| {
                navigate(host, page);
                cx.notify();
            }
        };
        ui.column().gap(4.).show(|ui| {
            if self.page != Page::Actions {
                let title = if self.page == Page::Style {
                    "Name and color"
                } else {
                    "Move or copy"
                };
                action(ui, title, Icon::CHEVRON_LEFT)
                    .key("trace-back")
                    .accessibility_label("Back to trace actions")
                    .on_click(go(Page::Actions));
                ui.divider();
                if self.page == Page::Style {
                    self.editor(ui, drafts);
                } else {
                    self.destinations(ui);
                }
                return;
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
            let ink = self.trace.color.ink(&ui.theme());
            row_button(ui, 42.)
                .padding_x(8.)
                .key("trace-style")
                .accessibility_label(format!("Edit name and color for {}", self.name))
                .on_click(go(Page::Style))
                .show(|ui| {
                    line(ui).show(|ui| {
                        style::dot(ui, ink);
                        ui.column().fill_width().show(|ui| {
                            ui.label(self.name.to_owned())
                                .font_size(13.)
                                .color(C::TEXT)
                                .font_weight(600);
                            small(ui, detail);
                        });
                        ui.icon(Icon::PENCIL)
                            .width(14.)
                            .height(14.)
                            .color(C::TEXT_MUTED);
                    });
                });
            ui.divider();
            actions(ui);
            ui.divider();
            if self.chart.traces.len() > 1 {
                action(
                    ui,
                    if self.chart.solo == Some(signal) {
                        "Restore traces"
                    } else {
                        "Solo"
                    },
                    Icon::EYE,
                )
                .key("solo")
                .on_click(move |host, cx| {
                    host.arrange(Edit::Solo(id, signal));
                    cx.notify();
                });
            }
            action(ui, "Move or copy…", Icon::COPY)
                .key("trace-destinations")
                .on_click(go(Page::Destinations));
            action(ui, "Remove trace", Icon::TRASH)
                .key("remove-trace")
                .on_click(move |host, cx| {
                    host.arrange(Edit::Remove(id, signal));
                    cx.notify();
                });
        });
    }
    fn editor<V: Host>(&self, ui: &mut Ui<'_, V>, (name, draft): (&str, &str)) {
        let (id, signal) = (self.chart.id, self.trace.signal);
        let theme = ui.theme();
        let apply = move |host: &mut V, swatch: Option<TraceColor>| {
            if let Some((name, color)) = host.trace_inputs()
                && let Some(color) = swatch.or_else(|| color.parse().ok())
            {
                let edit = Edit::Style(id, signal, name.clone(), color);
                host.arrange(edit);
            }
        };
        let name = ui.keep(("name", id.0, signal), || Value::new(name.to_owned()));
        let color = ui.keep(("color", id.0, signal), || Value::new(draft.to_owned()));
        ui.column().gap(6.).padding(4.).show(|ui| {
            ui.text_input(&name)
                .key("rename-input")
                .accessibility_label("Trace name")
                .placeholder(self.name)
                .fill_width()
                .on_propose(move |host, text, cx| {
                    name.set(text.clone());
                    if let Some((n, _)) = host.trace_inputs() {
                        *n = text;
                    }
                    cx.notify();
                })
                .on_submit(move |host, cx| {
                    apply(host, None);
                    cx.notify();
                });
            line(ui).gap(2.).show(|ui| {
                small(ui, "Color");
                ui.spacer();
                for (i, name) in NAMES.iter().enumerate() {
                    let color = TraceColor::palette(i);
                    let chosen = color == self.trace.color;
                    let b = style::swatch(ui, 34., color.ink(&theme))
                        .key(format!("color-{name}"))
                        .accessibility_label(format!("Trace color {name}"))
                        .accessibility_checked(chosen)
                        .on_click(move |host, cx| {
                            apply(host, Some(color));
                            cx.notify();
                        });
                    if chosen {
                        b.background(C::ROW_SELECTED);
                    }
                }
            });
            let parsed = draft.parse::<TraceColor>();
            let (note, tone) = match parsed {
                Err(reason) => (reason.to_owned(), C::DANGER),
                Ok(color)
                    if style::contrast(
                        theme.color(color.ink(&theme)),
                        theme.color(C::BACKGROUND),
                    ) < 3. =>
                {
                    ("Low contrast with this appearance".into(), C::WARNING)
                }
                Ok(color) => (
                    Some(color.to_string())
                        .filter(|s| s != draft.trim())
                        .unwrap_or_default(),
                    C::TEXT_MUTED,
                ),
            };
            line(ui).show(|ui| {
                let preview = ui
                    .block()
                    .key("trace-color-preview")
                    .width(16.)
                    .height(16.)
                    .radius(3.)
                    .border(1.)
                    .border_color(C::BORDER);
                if let Ok(ink) = parsed {
                    preview.background(ink.ink(&theme));
                }
                ui.text_input(&color)
                    .key("trace-color")
                    .accessibility_label("Trace color as a name, hex, rgb() or hsl()")
                    .accessibility_description(note.clone())
                    .accessibility_invalid(parsed.is_err())
                    .placeholder("#rrggbb, rgb() or hsl()")
                    .fill_width()
                    .on_propose(move |host, text, cx| {
                        color.set(text.clone());
                        if let Some((_, c)) = host.trace_inputs() {
                            *c = text;
                        }
                        cx.notify();
                    })
                    .on_submit(move |host, cx| {
                        apply(host, None);
                        cx.notify();
                    });
            });
            line(ui).show(|ui| {
                small(ui, note)
                    .key("trace-color-note")
                    .color(tone)
                    .fill_width();
                style::compact_button(ui, "Apply")
                    .key("set-trace-color")
                    .accessibility_label("Apply trace name and color")
                    .disabled(parsed.is_err())
                    .on_click(move |host, cx| {
                        apply(host, None);
                        cx.notify();
                    });
            });
        });
    }
    fn destinations<V: Host>(&self, ui: &mut Ui<'_, V>) {
        let (id, signal) = (self.chart.id, self.trace.signal);
        let source = Source {
            id: signal,
            unit: self.trace.unit.clone(),
            clock: self.chart.clock,
        };
        ui.scroll().max_height(260.).show(|ui| {
            for dest in
                std::iter::once(None).chain(self.charts.iter().filter(|c| c.id != id).map(Some))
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
                line(ui).height(40.).padding_x(8.).show(|ui| {
                    ui.column().fill_width().show(|ui| {
                        ui.label(destination_label(&name))
                            .accessibility_label(name.clone())
                            .font_size(13.);
                        if let Some(axis) = axis {
                            small(ui, axis);
                        }
                    });
                    if !matches!(result, Some(Err(_))) {
                        if to.is_some() || self.chart.traces.len() > 1 {
                            quiet(ui, "Move")
                                .key(format!("move-{index}"))
                                .accessibility_label(format!("Move to {name}"))
                                .on_click(move |host, cx| {
                                    host.arrange(Edit::Move(id, signal, to));
                                    cx.notify();
                                });
                        }
                        quiet(ui, "Copy")
                            .key(format!("copy-{index}"))
                            .accessibility_label(format!("Copy to {name}"))
                            .on_click(move |host, cx| {
                                host.arrange(Edit::Copy(id, signal, to));
                                cx.notify();
                            });
                    }
                });
            }
        });
    }
}
