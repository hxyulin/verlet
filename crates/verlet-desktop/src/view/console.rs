//! The newest line stays at the top. Only mounted rows read console text.
use super::{Desk, Ui};
use crate::{
    actions::Control,
    console::{Format, Source},
};
use rxui::{Cx, ListValue, MenuItem, Value, controls::toolbar, theme as C};
use verlet_ui::style::{dot, line, mono, quiet, small, toggle};

impl Desk {
    pub(crate) fn page_console(&self, ui: &mut Ui<'_, Self>) {
        let Some(t) = self.tabs.get(self.current) else {
            return;
        };
        let Some(c) = &t.console else { return };
        let id = t.panel_id();
        let serial = matches!(c.source, Source::Serial { .. });
        let running = c.running();
        let busy = c.loading.is_some() || c.picker.is_some();
        let control = c.control(t.connected, &t.work.session.actions());
        ui.column().fill().show(|ui| {
            line(ui)
                .gap(5.)
                .height(34.)
                .padding_x(8.)
                .fill_width()
                .show(|ui| {
                    dot(ui, if running { C::SUCCESS } else { C::TEXT_MUTED });
                    let title = if running { "Stop" } else { "Start" };
                    quiet(ui, title)
                        .key("rtt-start")
                        .accessibility_label(format!(
                            "{title} {} console",
                            if serial { "serial" } else { "RTT" }
                        ))
                        .disabled(control.blocked().is_some())
                        .tooltip(
                            match &control {
                                Control::Blocked(reason) => reason.as_str(),
                                Control::Start if serial => {
                                    "Read retained bytes and follow the serial port"
                                }
                                Control::Start => "A read advances the read offset in target RAM",
                                Control::Stop => "Stops this reader. Other readers keep theirs.",
                            }
                            .to_owned(),
                        )
                        .on_click(move |d, cx| {
                            if d.live_panel(id).is_some() {
                                d.toggle_console();
                                cx.notify();
                            }
                        });
                    if let Source::Serial { baud } = c.source {
                        small(ui, format!("{baud} baud"));
                    } else {
                        small(ui, "Up");
                        let channel =
                            ui.keep(("rtt-channel", id), || Value::new(c.channel.clone()));
                        channel.set(c.channel.clone());
                        ui.text_input(&channel)
                            .width(42.)
                            .key("rtt-channel")
                            .accessibility_label("RTT up channel")
                            .disabled(running)
                            .on_propose(move |d, v, cx| {
                                if let Some(c) = &mut d.active().console {
                                    channel.set(v.clone());
                                    c.channel = v;
                                    if c.error.take().is_some() {
                                        cx.notify();
                                    }
                                }
                            });
                    }
                    let bar = toolbar(|bar| {
                        for (format, label) in [
                            (Format::Text, "Text"),
                            (Format::Hex, "Hex"),
                            (Format::Defmt, "defmt"),
                        ] {
                            let selected = format == c.format;
                            let change = move |d: &mut Desk, cx: &mut Cx<'_, Desk>| {
                                if let Some(c) = &mut d.active().console {
                                    c.format = format;
                                    c.error = None;
                                    cx.notify();
                                }
                            };
                            bar.content_or(
                                ui.content(move |_, ui| {
                                    toggle(ui, label, selected)
                                        .key(format!("rtt-{label}"))
                                        .disabled(running || busy)
                                        .on_click(change);
                                }),
                                MenuItem::new(label)
                                    .checked(selected)
                                    .disabled(running || busy)
                                    .on_click(ui, change),
                            );
                        }
                        if c.format == Format::Defmt {
                            let text = if busy { "Loading…" } else { "ELF…" };
                            let pick = |d: &mut Desk, cx: &mut Cx<'_, Desk>| {
                                d.pick_console_elf(cx);
                                cx.notify();
                            };
                            bar.content_or(
                                ui.content(move |_, ui| {
                                    quiet(ui, text)
                                        .key("rtt-elf")
                                        .accessibility_label("Select defmt firmware ELF")
                                        .disabled(running || busy)
                                        .on_click(pick);
                                }),
                                MenuItem::new(text)
                                    .disabled(running || busy)
                                    .on_click(ui, pick),
                            );
                        }
                        bar.content(ui.content(move |d, ui| {
                            if let Some(c) = d.live_panel(id).and_then(|t| t.console.as_ref()) {
                                small(ui, format!("{} B", c.bytes));
                            }
                        }));
                        let frozen = c.frozen;
                        let freeze = |d: &mut Desk, cx: &mut Cx<'_, Desk>| {
                            if let Some(c) = &mut d.active().console {
                                c.frozen = !c.frozen;
                                c.sync();
                                cx.notify();
                            }
                        };
                        bar.content_or(
                            ui.content(move |_, ui| {
                                toggle(ui, "Freeze", frozen)
                                    .key("rtt-freeze")
                                    .accessibility_description(
                                        "Hold the display while continuing to read bytes",
                                    )
                                    .disabled(!running)
                                    .on_click(freeze);
                            }),
                            MenuItem::new("Freeze")
                                .checked(frozen)
                                .disabled(!running)
                                .on_click(ui, freeze),
                        );
                        let copy = |d: &mut Desk, cx: &mut Cx<'_, Desk>| {
                            if let Some(c) = &mut d.active().console
                                && !cx.write_clipboard(&c.copy_text())
                            {
                                c.error = Some("Clipboard refused the console history".into());
                                cx.notify();
                            }
                        };
                        bar.content_or(
                            ui.content(move |_, ui| {
                                quiet(ui, "Copy")
                                    .key("rtt-copy")
                                    .accessibility_description(
                                        "Visible console history in time order",
                                    )
                                    .on_click(copy);
                            }),
                            MenuItem::new("Copy").on_click(ui, copy),
                        );
                        let clear = |d: &mut Desk, cx: &mut Cx<'_, Desk>| {
                            if let Some(c) = &mut d.active().console {
                                c.clear();
                                cx.notify();
                            }
                        };
                        bar.content_or(
                            ui.content(move |_, ui| {
                                quiet(ui, "Clear").key("rtt-clear").on_click(clear);
                            }),
                            MenuItem::new("Clear").on_click(ui, clear),
                        );
                    });
                    ui.add(bar)
                        .key("console-tools")
                        .accessibility_label("Console")
                        .fill_width();
                });
            ui.divider();
            if let Some(error) = &c.error {
                small(ui, error.clone())
                    .wrap()
                    .color(C::DANGER)
                    .padding_x(10.)
                    .selectable();
            }
            if c.expired > 0 {
                small(ui, format!("{} older lines expired", c.expired)).padding_x(10.);
            }
            let count = c.lines.len() + usize::from(!c.partial.is_empty());
            if count == 0 {
                let status = match &control {
                    Control::Stop => small(ui, "Waiting for bytes…"),
                    Control::Blocked(reason) => small(ui, reason.clone())
                        .wrap()
                        .key("rtt-blocked")
                        .color(C::WARNING)
                        .selectable(),
                    Control::Start if c.format == Format::Defmt => {
                        small(ui, c.elf.clone().unwrap_or_default())
                    }
                    Control::Start => match c.source {
                        Source::Rtt { address } => small(ui, format!("RTT at {address:#010x}")),
                        Source::Serial { .. } => {
                            small(ui, "Start to read the serial console.").wrap()
                        }
                    },
                };
                status.padding(10.).ellipsis(rxui::Ellipsis::End);
                return;
            }
            let rows = ui.keep(("console", id), ListValue::<usize>::new);
            let previous = rows.len();
            if count > previous {
                rows.extend(previous..count);
            } else if count < previous {
                rows.clear();
                rows.extend(0..count);
            }
            ui.list(&rows, 19., move |ui| {
                ui.part(move |d, row, ui| {
                    let Some(c) = d.live_panel(id).and_then(|t| t.console.as_ref()) else {
                        return;
                    };
                    let i = **row;
                    let partial = usize::from(!c.partial.is_empty());
                    let (text, level) = if i < partial {
                        (&c.partial, None)
                    } else if let Some(entry) = c.lines.iter().rev().nth(i - partial) {
                        (&entry.text, entry.level)
                    } else {
                        return;
                    };
                    let color = match level {
                        Some("warn") => C::WARNING,
                        Some("error") => C::DANGER,
                        Some("debug" | "trace") => C::TEXT_MUTED,
                        _ => C::TEXT,
                    };
                    mono(ui, text.clone())
                        .padding_x(10.)
                        .fill_width()
                        .color(color)
                        .selectable()
                        .ellipsis(rxui::Ellipsis::End);
                });
            })
            .scroll_handle(&c.scroll)
            .fill();
        });
    }
}
