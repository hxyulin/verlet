//! A live console docks beside Watches. Newest first keeps the tail visible
//! without moving the scroll position of a frozen view.
use super::{C, Tab, Ui, dot, grow, line, mono, quiet, small, spacer, toggle};
use crate::{
    actions::{Actions, Control},
    console::{Format, Source},
};
use rxui::{
    Element, IntoElement, TextChangeEvent, TextOverflow, column, text_input, toolbar, virtual_list,
};

impl Tab {
    pub(super) fn console_view(&self, cx: Ui<'_, '_>, actions: &Actions) -> Element {
        let Some(console) = &self.console else {
            return column();
        };
        let serial = matches!(console.source, Source::Serial { .. });
        let running = console.running();
        let busy = console.loading.is_some() || console.picker.is_some();
        let control = console.control(self.connected, actions);
        // The toolbar has no room for a reason. Hover or focus gives it.
        let start = rxui::tooltip(
            cx,
            quiet(if running { "Stop" } else { "Start" })
                .key("rtt-start")
                .accessibility_label(format!(
                    "{} {} console",
                    if running { "Stop" } else { "Start" },
                    if serial { "serial" } else { "RTT" }
                ))
                .disabled(control.blocked().is_some())
                .on_click(cx.listener(|app, _, _| app.toggle_console())),
            match &control {
                Control::Blocked(reason) => reason,
                Control::Start if serial => "Read retained bytes and follow the serial port",
                Control::Start => "A read advances the read offset in target RAM",
                Control::Stop => "Stops this reader. Other readers keep theirs.",
            },
        );
        // Start and the channel stay in view. A text input keeps its arrow keys,
        // so it cannot sit inside the toolbar.
        let mut lead = line()
            .gap(5.)
            .height(34.)
            .padding_x(8.)
            .fill_width()
            .border_bottom(1.)
            .border_color(C::Divider)
            .child(dot(if running { C::Success } else { C::TextMuted }))
            .child(start.flex_shrink(0.));
        if let Source::Serial { baud } = console.source {
            lead = lead.child(small(format!("{baud} baud")).flex_shrink(0.));
        } else {
            lead = lead.child(small("Up").flex_shrink(0.)).child(
                text_input(console.channel.clone())
                    .width(42.)
                    .flex_shrink(0.)
                    .key("rtt-channel")
                    .accessibility_label("RTT up channel")
                    .disabled(running)
                    .on_change(cx.listener(|app, e: &TextChangeEvent, _| {
                        if let Some(c) = &mut app.active().console {
                            c.channel.clone_from(&e.value);
                            c.error = None;
                        }
                    })),
            );
        }
        let mut controls = toolbar()
            .key("console-tools")
            .accessibility_label("Console");
        for (format, label) in [
            (Format::Text, "Text"),
            (Format::Hex, "Hex"),
            (Format::Defmt, "defmt"),
        ] {
            controls = controls.child(
                toggle(label, format == console.format)
                    .key(format!("rtt-{label}"))
                    .disabled(running || busy)
                    .on_click(cx.listener(move |app, _, _| {
                        if let Some(c) = &mut app.active().console {
                            c.format = format;
                            c.error = None;
                        }
                    })),
            );
        }
        if console.format == Format::Defmt {
            controls = controls.child(
                quiet(if busy { "Loading…" } else { "ELF…" })
                    .key("rtt-elf")
                    .accessibility_label("Select defmt firmware ELF")
                    .disabled(running || busy)
                    .on_click(cx.listener(|app, _, cx| app.pick_console_elf(cx))),
            );
        }
        controls = controls
            .child(spacer())
            .child(small(format!("{} B", console.bytes)).flex_shrink(0.))
            .child(
                toggle("Freeze", console.frozen)
                    .key("rtt-freeze")
                    .accessibility_description("Hold the display while continuing to read bytes")
                    .disabled(!running)
                    .on_click(cx.listener(|app, _, _| {
                        if let Some(c) = &mut app.active().console {
                            c.frozen = !c.frozen;
                            c.sync();
                        }
                    })),
            )
            .child(
                quiet("Copy")
                    .key("rtt-copy")
                    .accessibility_description("Visible console history in time order")
                    .on_click(cx.listener(|app, _, cx| {
                        if let Some(c) = &mut app.active().console
                            && let Err(e) = cx.write_clipboard_text(c.copy_text())
                        {
                            c.error = Some(e.to_string());
                        }
                    })),
            )
            .child(
                quiet("Clear")
                    .key("rtt-clear")
                    .on_click(cx.listener(|app, _, _| {
                        if let Some(c) = &mut app.active().console {
                            c.clear();
                        }
                    })),
            );
        let mut panel = column()
            .fill_width()
            .fill_height()
            .child(lead.child(controls.overflow_menu(cx)));
        if let Some(error) = &console.error {
            panel = panel.child(
                small(error.clone())
                    .color(C::Danger)
                    .padding_x(10.)
                    .selectable(true),
            );
        }
        if console.expired > 0 {
            panel = panel
                .child(small(format!("{} older lines expired", console.expired)).padding_x(10.));
        }
        let partial = usize::from(!console.partial.is_empty());
        let count = console.lines.len() + partial;
        if count == 0 {
            // The toolbar stays compact. The reason for a disabled Start goes here.
            let status = match &control {
                Control::Stop => small("Waiting for bytes…"),
                Control::Blocked(reason) => small(reason.clone())
                    .key("rtt-blocked")
                    .color(C::Warning)
                    .selectable(true),
                Control::Start if console.format == Format::Defmt => {
                    small(console.elf.clone().unwrap_or_default())
                }
                Control::Start => match console.source {
                    Source::Rtt { address } => small(format!("RTT at {address:#010x}")),
                    Source::Serial { .. } => small("Start to read the serial console."),
                },
            };
            return panel.child(status.padding(10.).text_overflow(TextOverflow::Ellipsis));
        }
        let list = virtual_list(count, 19., &console.scroll, cx, |i| {
            let (text, level) = if i < partial {
                (&console.partial, None)
            } else {
                let entry = &console.lines[count - 1 - i];
                (&entry.text, entry.level)
            };
            let color = match level {
                Some("warn") => C::Warning,
                Some("error") => C::Danger,
                Some("debug" | "trace") => C::TextMuted,
                _ => C::Text,
            };
            line().fill_width().height(19.).padding_x(10.).child(grow(
                mono(text.clone())
                    .color(color)
                    .selectable(true)
                    .text_overflow(TextOverflow::Ellipsis),
            ))
        });
        panel.child(list.into_element())
    }
}
