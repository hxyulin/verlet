//! Probe selection, offline ELF browsing and RAM preflight.
#[cfg(feature = "native")]
mod build;
#[cfg(not(feature = "native"))]
#[path = "../portable/build_view.rs"]
mod build;
mod tools;
use super::{
    C, Desk, QUIET_INSET, Ui, dialog_header, flush_end, flush_start, grow, heading, line, mono,
    quiet, small, spacer, toggle,
};
use crate::hardware::{Action, ConnectionPage, Setup};
use rxui::{
    ChoiceEvent, Element, IntoElement, Key, Overlay, TextChangeEvent, TextOverflow, button, choice,
    column, modal, select_keyed, text_input,
};
use verlet_core::{
    MemoryType,
    probe::{AttachMode, SwdSpeed},
};

const TYPES: [MemoryType; 8] = [
    MemoryType::F32,
    MemoryType::U8,
    MemoryType::U16,
    MemoryType::U32,
    MemoryType::I8,
    MemoryType::I16,
    MemoryType::I32,
    MemoryType::Bool,
];
const SPEEDS: [u32; 6] = [0, 10000, 4000, 2000, 1000, 400];

/// Toggles in one outline. The outline starts where an input would.
fn choices(toggles: Element) -> Element {
    toggles.gap(0.).radius(6.).border(1., C::InputBorder)
}

/// One row of the connection form.
fn field(name: &str, control: Element) -> Element {
    line()
        .fill_width()
        .min_height(28.)
        .child(small(name).width(58.).flex_shrink(0.))
        .child(control)
}

impl Setup {
    fn input(
        &self,
        cx: Ui<'_, '_>,
        key: &'static str,
        hint: &'static str,
        get: fn(&mut Self) -> &mut String,
        value: &str,
    ) -> Element {
        text_input(value.to_owned())
            .key(key)
            .placeholder(hint)
            .accessibility_label(hint)
            .on_change(cx.listener(move |app: &mut Desk, e: &TextChangeEvent, _| {
                let s = app.setup.as_mut().unwrap();
                *get(s) = e.value.clone();
                s.error = None;
            }))
    }

    fn session_form(&self, cx: Ui<'_, '_>) -> Element {
        let mut row = line().gap(8.).fill_width().child(
            flush_start(quiet("Refresh"), QUIET_INSET)
                .key("refresh-sessions")
                .on_click(cx.listener(|app, _, cx| app.list_sessions(cx))),
        );
        if let Some(i) = self.join
            && let Some(session) = self.sessions.get(i)
        {
            let id = session.id;
            row = row
                .child(grow(
                    select_keyed(cx, "service-sessions")
                        .accessibility_label("Running service sessions")
                        .options(self.sessions.iter().enumerate().map(|(index, s)| {
                            choice(
                                index,
                                format!(
                                    "{} · {} · {} · #{}",
                                    s.target.id,
                                    s.target.connection.transport,
                                    s.target.connection.interface,
                                    s.id.number
                                ),
                            )
                        }))
                        .selected(i)
                        .on_change(cx.listener(|app, e: &ChoiceEvent, _| {
                            if let Key::Integer(i) = e.key {
                                app.setup.as_mut().unwrap().join = Some(i as usize)
                            }
                        }))
                        .into_element(),
                ))
                .child(
                    flush_end(quiet("Join"), QUIET_INSET)
                        .key("join-service")
                        .on_click(cx.listener(move |app, _, cx| app.join_service(id, cx))),
                );
        } else {
            row = row.child(small("No shared sessions"));
        }
        let mut body = column().gap(8.).fill_width().child(row);
        if let Some(error) = &self.error {
            body = body.child(small(error.clone()).color(C::Danger).selectable(true));
        }
        body
    }

    fn serial_form(&self, cx: Ui<'_, '_>) -> Element {
        let hint = if cfg!(windows) {
            "COM3"
        } else if cfg!(target_os = "macos") {
            "/dev/cu.usbserial-…"
        } else {
            "/dev/ttyUSB0"
        };
        let mut modes = choices(line());
        for (name, key, raw) in [
            ("Verlet runtime", "serial-runtime", false),
            ("Raw console", "serial-console", true),
        ] {
            modes = modes.child(toggle(name, self.serial_console == raw).key(key).on_click(
                cx.listener(move |app, _, _| {
                    let setup = app.setup.as_mut().unwrap();
                    setup.serial_console = raw;
                    setup.error = None;
                }),
            ));
        }
        let port = if self.browser_port {
            line()
                .fill_width()
                .gap(8.)
                .child(
                    button("Choose port…")
                        .key("choose-port")
                        .on_click(cx.listener(|app, _, cx| app.choose_port(cx))),
                )
                .child(small(self.port.clone()))
                .child(spacer())
        } else {
            line()
                .fill_width()
                .gap(8.)
                .child(small("Port"))
                .child(grow(self.input(
                    cx,
                    "serial-port",
                    hint,
                    |s| &mut s.port,
                    &self.port,
                )))
        };
        let mut form = column()
            .fill_width()
            .gap(10.)
            // A page speaks to the runtime only.
            .children((!self.browser_port).then(|| line().child(modes)))
            .child(
                port.child(small("Baud")).child(
                    self.input(
                        cx,
                        "serial-baud",
                        "Serial baud rate",
                        |s| {
                            if s.serial_console {
                                &mut s.console_baud
                            } else {
                                &mut s.runtime_baud
                            }
                        },
                        self.baud(),
                    )
                    .width(100.),
                ),
            );
        if let Some(error) = &self.error {
            form = form.child(small(error.clone()).color(C::Danger).selectable(true));
        }
        form.child(
            line()
                .key("serial-actions")
                .fill_width()
                .child(small(if self.serial_console {
                    "Receive only · No handshake"
                } else {
                    "Sends a Verlet runtime handshake"
                }))
                .child(spacer())
                .child(
                    button("Connect")
                        .key("connect-serial")
                        .disabled(self.browser_port && self.port.is_empty())
                        .on_click(cx.listener(|app, _, cx| app.connect_serial(cx))),
                ),
        )
    }

    fn probe_fields(&self, cx: Ui<'_, '_>) -> Element {
        let probes = select_keyed(cx, "probe-list")
            .accessibility_label("Probe")
            .placeholder(if self.missing_probe.is_some() {
                "Previous probe missing. Select a probe"
            } else {
                "Select a probe"
            })
            .options(
                self.probes
                    .iter()
                    .enumerate()
                    .map(|(i, p)| choice(i, p.to_string())),
            )
            .on_change(cx.listener(|app, e: &ChoiceEvent, _| {
                if let Key::Integer(i) = e.key {
                    let setup = app.setup.as_mut().unwrap();
                    setup.selected = Some(i as usize);
                    setup.missing_probe = None;
                    setup.error = None;
                }
            }));
        let probes = if let Some(i) = self.selected {
            probes.selected(i)
        } else {
            probes
        };
        let speeds = self.speeds(cx);
        let probe = if !self.probes.is_empty() {
            probes.into_element()
        } else if self.scanned {
            small("No probe found. Plug one in, then Refresh.").color(C::Warning)
        } else {
            // Opening a firmware file must not touch USB.
            small("Not searched yet")
        };
        let mut form = column()
            .gap(8.)
            .fill_width()
            .child(
                field("Probe", grow(probe)).child(
                    flush_end(
                        quiet(if self.scanned || !self.probes.is_empty() {
                            "Refresh"
                        } else {
                            "Find probes"
                        }),
                        QUIET_INSET,
                    )
                    .key("scan-probes")
                    .on_click(cx.listener(|app, _, cx| app.scan_probes(cx))),
                ),
            )
            .child(field(
                "Chip",
                grow(if self.restore.is_some() {
                    mono(self.chip.clone())
                } else {
                    self.input(
                        cx,
                        "chip",
                        "Exact chip, e.g. STM32H723VG",
                        |s| &mut s.chip,
                        &self.chip,
                    )
                }),
            ));
        if self.page == ConnectionPage::Tools {
            form = form.child(field("Clock", speeds.width(130.).into_element()));
        }
        form
    }

    fn speeds(&self, cx: Ui<'_, '_>) -> rxui::Select {
        select_keyed(cx, "probe-speed")
            .accessibility_label("SWD clock in kHz")
            .options(
                SPEEDS
                    .into_iter()
                    .chain(match self.speed {
                        SwdSpeed::Khz(k) if !SPEEDS.contains(&k.get()) => Some(k.get()),
                        _ => None,
                    })
                    .map(|k| {
                        choice(
                            k as usize,
                            if k == 0 {
                                "Auto".to_owned()
                            } else {
                                format!("{k} kHz")
                            },
                        )
                    }),
            )
            .selected(match self.speed {
                SwdSpeed::Auto => 0,
                SwdSpeed::Khz(k) => k.get() as usize,
            })
            .on_change(cx.listener(|app, e: &ChoiceEvent, _| {
                if let Key::Integer(k) = e.key {
                    app.setup.as_mut().unwrap().speed = std::num::NonZeroU32::new(k as u32)
                        .map(SwdSpeed::Khz)
                        .unwrap_or_default();
                }
            }))
    }

    /// The attach options that differ from the safe defaults. They stay in
    /// view while the options are collapsed.
    fn warnings(&self) -> Vec<&'static str> {
        let mut list = Vec::new();
        if self.mode == AttachMode::Debug {
            list.push("Debug can halt the CPU and clear breakpoints on connect and disconnect.");
        }
        if self.rtt {
            list.push("RTT reads advance the read offset in RAM.");
        }
        list
    }

    fn summary(&self) -> String {
        let clock = match self.speed {
            SwdSpeed::Auto => "auto clock".into(),
            SwdSpeed::Khz(k) => format!("{k} kHz"),
        };
        [
            crate::actions::mode(self.mode),
            &clock,
            if self.rtt { "RTT on" } else { "RTT off" },
            if self.service {
                "Verlet service"
            } else {
                "direct"
            },
        ]
        .join(" · ")
    }

    fn connection(&self, cx: Ui<'_, '_>, manual_rtt: bool) -> Element {
        let mut body = self.probe_fields(cx);
        let summary = self.summary();
        body = body.child(field(
            "",
            flush_start(quiet(summary.clone()).padding_x(4.), 5.)
                .leading_icon(if self.advanced {
                    rxui::Icon::CHEVRON_DOWN
                } else {
                    rxui::Icon::CHEVRON_RIGHT
                })
                .key("connection-options")
                .accessibility_label(format!("Connection options, {summary}"))
                .accessibility_expanded(self.advanced)
                .on_click(cx.listener(|app, _, _| {
                    app.setup.as_mut().unwrap().toggle_options();
                })),
        ));
        if self.advanced {
            let mut modes = choices(line());
            for (name, key, mode) in [
                ("MEM-AP", "mem-ap", AttachMode::MemAp),
                ("Debug", "debug-mode", AttachMode::Debug),
            ] {
                modes = modes.child(toggle(name, self.mode == mode).key(key).on_click(
                    cx.listener(move |app, _, _| app.setup.as_mut().unwrap().mode = mode),
                ));
            }
            body = body
                .child(field("Attach", modes))
                .child(field("Clock", self.speeds(cx).width(130.).into_element()));
            if cfg!(feature = "native") {
                body = body.child(field(
                    "Session",
                    toggle("Use the Verlet service", self.service)
                        .border(1., C::InputBorder)
                        .key("use-service")
                        .accessibility_description("The session stays private to this desktop")
                        .on_click(cx.listener(|app, _, _| {
                            let setup = app.setup.as_mut().unwrap();
                            setup.service = !setup.service;
                            setup.error = None;
                        })),
                ));
            }
        }
        let detected = self.rtt_symbol();
        if let Err(reason) = &detected
            && self.advanced
            && self.restore.is_none()
        {
            body = body.child(field("RTT", small(reason.clone()).color(C::Warning)));
        }
        if let Ok(symbol) = detected
            && self.restore.is_none()
            && ((manual_rtt && self.advanced) || symbol.is_some())
        {
            let hint = if let Some(address) = symbol {
                format!(
                    "_SEGGER_RTT at {address:#010x}. Start in Console to read logs and advance the device cursor."
                )
            } else {
                "Read logs from a SEGGER RTT buffer. Supply an ELF or its control block address."
                    .to_owned()
            };
            body = body.child(field(
                "Console",
                rxui::tooltip(
                    cx,
                    toggle(
                        if symbol.is_some() {
                            "RTT"
                        } else {
                            "RTT · Manual address"
                        },
                        self.rtt,
                    )
                    .border(1., C::InputBorder)
                    .key("enable-rtt")
                    .accessibility_label(
                        "Allow RTT console reads to advance the read offset in RAM",
                    )
                    .on_click(cx.listener(|app, _, _| {
                        let setup = app.setup.as_mut().unwrap();
                        setup.rtt = !setup.rtt;
                        setup.error = None;
                    })),
                    hint,
                ),
            ));
            if self.advanced && self.rtt && symbol.is_none() {
                body = body.child(field("Block", grow(self.rtt_input(cx))));
            }
        }
        for warning in self.warnings() {
            body = body.child(field("", small(warning).color(C::Warning)));
        }
        body
    }

    fn firmware_source(&self, cx: Ui<'_, '_>) -> Element {
        let label = self
            .image
            .as_ref()
            .map_or_else(|| "Optional".into(), |i| i.label());
        let mut body = column().fill_width().gap(6.).child(
            field(
                "Firmware",
                grow(small(label).text_overflow(TextOverflow::Ellipsis)),
            )
            .children(self.image.as_ref().map(|_| {
                rxui::icon_button(rxui::Icon::X)
                    .key("clear-elf")
                    .size(22., 22.)
                    .accessibility_label("Remove firmware ELF")
                    .on_click(cx.listener(|app, _, _| {
                        app.setup.as_mut().unwrap().clear_elf();
                    }))
            }))
            .child(self.build_buttons(cx))
            .child(
                flush_end(quiet("Open ELF…"), QUIET_INSET)
                    .key("open-elf")
                    .on_click(cx.listener(|app, _, cx| app.choose_elf(cx))),
            ),
        );
        if let Some(image) = &self.image {
            if let Some(problem) = image.variant_problems().first() {
                body = body.child(small(problem.clone()).color(C::Warning).selectable(true));
            }
            match image.firmware() {
                Ok(caps) if !caps.is_empty() || image.has_can() => {
                    body = body.child(self.catalog(cx, caps));
                }
                Err(error) => body = body.child(small(error).color(C::Danger).selectable(true)),
                _ => {
                    let message = if !self.browser.page.rows.is_empty() {
                        "No SDK signals. After connecting, choose Browser → Symbols to watch ELF fields."
                    } else {
                        "No SDK signals or static symbols found. Check the ELF for debug information."
                    };
                    body = body.child(small(message).key("elf-discovery"));
                }
            }
        }
        body
    }

    /// Direct RAM writes belong beside the one address or field they target.
    pub(super) fn ram_edit(&self, cx: Ui<'_, '_>) -> Option<Element> {
        let picks = &self.browser.picks;
        let one = self.manual || (picks.len() == 1 && picks[0].field.read.guards().is_empty());
        let open = self.service && self.session.is_some();
        (!open && self.restore.is_none() && self.rebind.is_none() && one).then(|| {
            rxui::tooltip(
                cx,
                quiet("Enable RAM edit")
                    .key("edit-ram")
                    .flex_shrink(0.)
                    .disabled(self.selected.is_none())
                    .on_click(cx.listener(|app, _, cx| app.submit_probe(Action::EditRam, cx))),
                "Opens Tuning. Write to target writes directly to RAM for this session. Shared clients can write too.",
            )
            .into_element()
        })
    }

    fn catalog(&self, cx: Ui<'_, '_>, caps: &[verlet_core::elf::FirmwareCapability]) -> Element {
        let n = caps.iter().filter(|c| c.read_binding().is_some()).count();
        let writable = caps.iter().filter(|c| c.swd_mailbox().is_some()).count();
        let unavailable: Vec<_> = caps
            .iter()
            .filter_map(|cap| cap.unavailable().map(|(_, r)| (&cap.declaration().id, r)))
            .collect();
        let can = self.image.as_ref().is_some_and(|i| i.has_can());
        let mut summary = format!(
            "{} declared · {n} readable · {writable} writable",
            caps.len()
        );
        if can {
            summary.push_str(" · CAN observers");
        }
        let mut block = column().fill_width().gap(6.).child(small(summary));
        match unavailable.as_slice() {
            [] => {}
            [(id, reason)] => {
                block = block.child(
                    small(format!("{id} unavailable · {reason}"))
                        .color(C::Danger)
                        .selectable(true),
                );
            }
            [(id, reason), rest @ ..] => {
                let open = self.reasons;
                block = block.child(
                    line()
                        .fill_width()
                        .child(grow(
                            small(if open {
                                format!("{} unavailable", rest.len() + 1)
                            } else {
                                format!("{id} unavailable · {reason}")
                            })
                            .color(C::Danger)
                            .text_overflow(TextOverflow::Ellipsis),
                        ))
                        .child(
                            quiet(if open {
                                "Hide".to_owned()
                            } else {
                                format!("and {} more", rest.len())
                            })
                            .key("catalog-reasons")
                            .flex_shrink(0.)
                            .accessibility_label(format!(
                                "{} unavailable signals and reasons",
                                rest.len() + 1
                            ))
                            .accessibility_expanded(open)
                            .on_click(cx.listener(|app, _, _| {
                                let s = app.setup.as_mut().unwrap();
                                s.reasons = !s.reasons;
                            })),
                        ),
                );
                if open {
                    let mut list = column().fill_width().gap(3.).max_height(132.).scroll_y();
                    for (id, reason) in &unavailable {
                        list = list.child(
                            small(format!("{id} · {reason}"))
                                .flex_shrink(0.)
                                .selectable(true),
                        );
                    }
                    block = block.child(list);
                }
            }
        }
        block
    }

    fn fields(&self, cx: Ui<'_, '_>) -> Element {
        let mut body = column().fill_width().gap(8.);
        let mut source =
            choices(line()).child(toggle("Address", self.manual).key("manual").on_click(
                cx.listener(|app, _, _| {
                    let s = app.setup.as_mut().unwrap();
                    if s.manual {
                        return;
                    }
                    s.manual = true;
                    s.name.clear();
                    s.unit.clear();

                    s.error = None;
                }),
            ));
        if self.image.is_some() {
            source = source.child(toggle("ELF", !self.manual).key("from-elf").on_click(
                cx.listener(|app, _, _| {
                    let s = app.setup.as_mut().unwrap();
                    if !s.manual {
                        return;
                    }
                    s.manual = false;
                    s.name.clear();
                    s.unit.clear();
                    s.error = None;
                }),
            ));
        }
        let mut source = line().fill_width().child(source).child(grow(
            small(self.image.as_ref().map_or_else(String::new, |i| i.label()))
                .text_overflow(TextOverflow::Ellipsis),
        ));
        if self.image.is_none() {
            source = source.child(
                flush_end(quiet("Open ELF…"), QUIET_INSET)
                    .key("open-elf")
                    .on_click(cx.listener(|app, _, cx| app.choose_elf(cx))),
            );
        }
        if self.rebind.is_none() {
            body = body.child(source);
        }
        if self.manual {
            body = body.child(
                line()
                    .fill_width()
                    .child(grow(self.input(
                        cx,
                        "address",
                        "RAM address, e.g. 0x20000000",
                        |s| &mut s.address,
                        &self.address,
                    )))
                    .child(
                        select_keyed(cx, "memory-type")
                            .accessibility_label("Memory type")
                            .options(
                                TYPES
                                    .iter()
                                    .enumerate()
                                    .map(|(i, t)| choice(i, t.to_string())),
                            )
                            .selected(TYPES.iter().position(|&t| t == self.ty).unwrap())
                            .on_change(cx.listener(|app, e: &ChoiceEvent, _| {
                                if let Key::Integer(i) = e.key {
                                    app.setup.as_mut().unwrap().ty = TYPES[i as usize];
                                }
                            }))
                            .width(98.),
                    )
                    .children(self.ram_edit(cx).map(|b| flush_end(b, QUIET_INSET))),
            );
        } else if self.image.is_some() {
            let tree = self.symbol_tree(cx, None);
            return body.child(if self.rebind.is_some() {
                tree
            } else {
                rxui::row()
                    .gap(14.)
                    .fill_width()
                    .child(grow(tree))
                    .child(self.selection(cx).width(370.))
            });
        }
        body.child(
            line()
                .fill_width()
                .child(grow(self.input(
                    cx,
                    "signal-id",
                    "Signal ID",
                    |s| &mut s.name,
                    &self.name,
                )))
                .child(
                    self.input(cx, "unit", "Unit", |s| &mut s.unit, &self.unit)
                        .width(84.),
                )
                .child(
                    self.input(cx, "poll-rate", "Poll rate", |s| &mut s.rate, &self.rate)
                        .width(64.),
                )
                .child(small("Hz")),
        )
    }

    fn rtt_input(&self, cx: Ui<'_, '_>) -> Element {
        self.input(
            cx,
            "rtt-address",
            "RTT control block RAM address",
            |s| &mut s.rtt_address,
            &self.rtt_address,
        )
    }

    fn reconnect_dialog(&self, cx: Ui<'_, '_>, manual_rtt: bool) -> Overlay {
        let mut body = column().fill_width().padding(14.).gap(10.)
            .child(heading("Reconnect with RTT"))
            .child(small("This restarts the probe session for all its tabs. Watches resume with fresh history. Direct RAM edits must be enabled again."))
            .child(small("Reading the console advances the RTT cursor in target RAM."));
        if self.mode == AttachMode::Debug {
            body = body
                .child(small("Debug mode can halt the CPU during reconnect.").color(C::Warning));
        }
        match self.rtt_symbol() {
            Ok(Some(address)) => body = body.child(mono(format!("_SEGGER_RTT   {address:#010x}"))),
            Ok(None) if !manual_rtt => {
                body = body.child(small("No _SEGGER_RTT symbol. Open the running firmware ELF or enable manual RTT addresses in Settings."));
            }
            Ok(None) => {
                body = body
                    .child(small("No _SEGGER_RTT symbol found. Connect with the ELF for the running firmware."))
                    .child(quiet("Advanced · Manual address")
                        .key("rtt-advanced")
                        .leading_icon(if self.advanced { rxui::Icon::CHEVRON_DOWN } else { rxui::Icon::CHEVRON_RIGHT })
                        .accessibility_expanded(self.advanced)
                        .on_click(cx.listener(|app, _, _| app.setup.as_mut().unwrap().toggle_options())));
                if self.advanced {
                    body = body.child(self.rtt_input(cx));
                    if !self.rtt_address.trim().is_empty()
                        && let Err(error) = self.console_address()
                    {
                        body = body.child(small(error).color(C::Danger));
                    }
                }
            }
            Err(error) => body = body.child(small(error).color(C::Danger)),
        }
        if let Some(error) = &self.error {
            body = body.child(small(error.clone()).color(C::Danger).selectable(true));
        }
        modal(
            body.child(
                line()
                    .fill_width()
                    .child(spacer())
                    .child(
                        quiet("Cancel")
                            .key("cancel-rtt")
                            .on_click(cx.listener(|app, _, _| app.dismiss_picker())),
                    )
                    .child(
                        button("Reconnect")
                            .key("confirm-rtt")
                            .disabled(!matches!(self.console_address(), Ok(Some(_))))
                            .on_click(cx.listener(|app, _, cx| app.reconnect_rtt(cx))),
                    ),
            ),
        )
        .key("reconnect-rtt-dialog")
        .width(434.)
        .accessibility_label("Reconnect with RTT")
        .on_dismiss(cx.listener(|app, _, _| app.dismiss_picker()))
    }

    pub(super) fn dialog(
        &self,
        cx: Ui<'_, '_>,
        dropping: bool,
        manual_rtt: bool,
        shortcut: bool,
    ) -> Overlay {
        if self.rtt_reconnect.is_some() {
            return self.reconnect_dialog(cx, manual_rtt);
        }
        if let Some(form) = &self.build {
            return self.build_dialog(form, cx);
        }
        let adding = self.session.is_some();
        let change_type = self
            .browser
            .picks
            .first()
            .map(|p| p.field.read.ty)
            .filter(|ty| self.rebind.is_some() && *ty != self.ty);
        let n = self.browser.picks.len();
        let bulk = adding && !self.manual && self.image.is_some();
        let choose_transport = !adding && self.restore.is_none() && self.rebind.is_none();
        let disabled = if self.rebind.is_some() {
            n != 1
        } else {
            self.selected.is_none() || self.chip.trim().is_empty() || bulk && n == 0
        };
        let target = self.browser.target;
        let page = if choose_transport {
            self.page
        } else {
            ConnectionPage::Swd
        };
        if page == ConnectionPage::Tools && !self.tools.editing() {
            return self.board_dialog(cx);
        }
        let title = if self.tools.live.is_some() {
            "Board tools"
        } else if self.tools.simulated() {
            "Mock board"
        } else if choose_transport {
            "Connect"
        } else if self.rebind.is_some() {
            "Rebind signal"
        } else if adding {
            "Add signals"
        } else {
            "Connect probe"
        };
        let mut header = dialog_header().child(heading(title).margin_right(6.));
        if choose_transport
            && !self.browser_port
            && self.tools.live.is_none()
            && !self.tools.simulated()
            && self.busy.is_none()
            && self.picker.is_none()
        {
            for (name, key, choice) in [
                ("SWD", "transport-swd", ConnectionPage::Swd),
                ("Serial", "transport-serial", ConnectionPage::Serial),
                ("Join session", "transport-join", ConnectionPage::Join),
                // A board without a session. Live sessions have the Board menu.
                ("Board tools", "transport-tools", ConnectionPage::Tools),
            ] {
                header = header.child(toggle(name, page == choice).key(key).on_click(cx.listener(
                    move |app, _, cx| {
                        let setup = app.setup.as_mut().unwrap();
                        setup.page = choice;
                        setup.error = None;
                        if choice == ConnectionPage::Join {
                            app.list_sessions(cx);
                        }
                    },
                )));
            }
        }
        let mut content = column().fill_width().padding(14.).gap(10.).child(
            header.child(spacer()).child(
                flush_end(quiet("Cancel"), QUIET_INSET)
                    .key("cancel-probe")
                    .on_click(cx.listener(|app, _, _| app.dismiss_picker())),
            ),
        );
        if self.busy.is_some() || self.picker.is_some() {
            content = content.child(small("Opening…"));
        } else if page == ConnectionPage::Tools {
            if self.tools.live.is_none() && !self.tools.simulated() {
                content = content.child(self.probe_fields(cx));
            }
            content = content.child(self.tools_form(cx, shortcut));
        } else if page == ConnectionPage::Join {
            content = content.child(self.session_form(cx));
        } else if page == ConnectionPage::Serial {
            content = content.child(self.serial_form(cx));
        } else {
            if !adding && self.rebind.is_none() {
                content = content.child(self.connection(cx, manual_rtt));
            }
            if choose_transport {
                content = content.child(self.firmware_source(cx));
            } else if adding || self.rebind.is_some() && self.image.is_some() {
                content = content.child(self.fields(cx));
            }
            if let Some(error) = &self.error {
                content = content.child(small(error.clone()).color(C::Danger).selectable(true));
            }
            let hint = if self.image.as_ref().is_some_and(|i| i.requires_identity())
                && (choose_transport || !self.manual)
            {
                rxui::tooltip(
                    cx,
                    small("ELF has a build ID"),
                    "Verlet checks that the board is running this build by reading its ID and watching the firmware loop counter advance.",
                )
            } else if self.image.is_some() && !self.manual {
                super::no_build_id(cx)
            } else {
                rxui::row()
            };
            let mut footer = line().fill_width().child(hint).child(spacer());
            if bulk {
                footer = footer.child(
                    quiet(format!("Watch {n}"))
                        .key("watch-fields")
                        .disabled(disabled)
                        .on_click(cx.listener(|app, _, cx| app.submit_probe(Action::Watch, cx))),
                );
            }
            let label = if let Some(r) = &self.restore {
                format!("Connect {} of {}", r.ready, r.total)
            } else if let Some(ty) = change_type {
                format!("Change {} to {ty}", self.ty)
            } else if self.rebind.is_some() {
                "Use field".into()
            } else if bulk {
                format!("Plot {n}")
            } else if adding {
                "Add & plot".into()
            } else {
                "Connect".into()
            };
            let action = if choose_transport {
                Action::Connect
            } else {
                Action::Plot(target)
            };
            content = content.child(
                footer.child(
                    button(label)
                        .key("submit-probe")
                        .disabled(disabled)
                        .on_click(cx.listener(move |app, _, cx| app.submit_probe(action, cx))),
                ),
            );
        }
        if dropping {
            content = content.child(super::file_hint("Drop an ELF to select firmware"));
        }
        modal(content)
            .accessibility_label(title)
            .width(if page == ConnectionPage::Swd && bulk {
                890.
            } else {
                614.
            })
            .key("probe-setup")
            .on_dismiss(cx.listener(|app, _, _| app.dismiss_picker()))
    }
}
