//! Probe selection, offline ELF browsing and RAM preflight.
mod build;
mod tools;
use crate::{
    Desk,
    hardware::{Action, ConnectionPage, Setup},
};
use rxui::{Cx, Ellipsis, Icon, Ui, Value, controls::select, theme as C};
pub(super) use tools::report_text;
use verlet_core::{
    MemoryType,
    probe::{AttachMode, SwdSpeed},
};
use verlet_ui::style::{heading, line, mono, quiet, small, toggle};

type FormUi<'a> = Ui<'a, Desk>;
const SYMBOLS_HINT: &str =
    "No SDK signals. After connecting, choose Browser → Symbols to watch ELF fields.";
const NO_SYMBOLS: &str =
    "No SDK signals or static symbols found. Check the ELF for debug information.";
const RAM_HINT: &str = "Opens Tuning. Write to target writes directly to RAM for this session. Shared clients can write too.";
const RECONNECT_HINT: &str = "This restarts the probe session for all its tabs. Watches resume with fresh history. Direct RAM edits must be enabled again.";
const MISSING_RTT: &str = "No _SEGGER_RTT symbol. Open the running firmware ELF or enable manual RTT addresses in Settings.";
const BUILD_ID_HINT: &str = "Verlet checks that the board is running this build by reading its ID and watching the firmware loop counter advance.";
const NO_BUILD_ID_HINT: &str = "Verlet cannot match this ELF to the running firmware. If the builds differ, addresses and types may be wrong. Use the ELF you flashed.";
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

pub(super) fn dialog_panel<'a, 'u>(
    ui: &'a mut FormUi<'u>,
) -> rxui::Element<'a, FormUi<'u>, rxui::kinds::Line> {
    ui.column().raised().radius(12.).padding(22.)
}

fn field(ui: &mut FormUi<'_>, name: &str, control: impl FnOnce(&mut FormUi<'_>)) {
    line(ui).fill_width().min_height(28.).show(|ui| {
        small(ui, name.to_owned()).width(58.);
        control(ui);
    });
}
fn choices(ui: &mut FormUi<'_>, controls: impl FnOnce(&mut FormUi<'_>)) {
    line(ui)
        .gap(0.)
        .radius(6.)
        .border(1.)
        .border_color(C::INPUT_BORDER)
        .show(controls);
}
fn header(ui: &mut FormUi<'_>, controls: impl FnOnce(&mut FormUi<'_>)) {
    line(ui)
        .fill_width()
        .height(36.)
        .border_bottom(1.)
        .border_color(C::BORDER)
        .show(controls);
}
fn disclosure(open: bool) -> Icon {
    if open {
        Icon::CHEVRON_DOWN
    } else {
        Icon::CHEVRON_RIGHT
    }
}
fn dismiss(d: &mut Desk, cx: &mut Cx<'_, Desk>) {
    d.dismiss_picker();
    cx.notify();
}
fn change(f: impl Fn(&mut Setup) + 'static) -> impl Fn(&mut Desk, &mut Cx<'_, Desk>) {
    move |d, _| {
        if let Some(s) = &mut d.setup
            && s.busy.is_none()
            && s.picker.is_none()
        {
            f(s);
            s.revision.update(|rev| *rev += 1);
        }
    }
}

fn input<'a, 'u>(
    ui: &'a mut FormUi<'u>,
    key: impl Into<String>,
    hint: impl Into<String>,
    text: &str,
    set: impl Fn(&mut Setup, String) + 'static,
) -> rxui::Element<'a, FormUi<'u>, rxui::kinds::Input> {
    let key = key.into();
    let hint = hint.into();
    let value = ui.keep(("setup-input", &key), || Value::new(text.to_owned()));
    value.set(text.to_owned());
    ui.text_input(&value)
        .key(key)
        .placeholder(&hint)
        .accessibility_label(hint)
        .on_propose(move |d, text, _| {
            let Some(s) = &mut d.setup else { return };
            if s.busy.is_some() || s.picker.is_some() || !s.tools.editing() {
                return;
            }
            value.set(text.clone());
            set(s, text);
            s.edits.update(|rev| *rev += 1);
            if s.error.take().is_some() {
                s.revision.update(|rev| *rev += 1);
            }
        })
}

impl Setup {
    fn error_label(&self, ui: &mut FormUi<'_>) {
        if let Some(e) = &self.error {
            small(ui, e.clone()).color(C::DANGER).selectable().wrap();
        }
    }
    fn session_form(&self, ui: &mut FormUi<'_>) {
        line(ui).fill_width().show(|ui| {
            quiet(ui, "Refresh")
                .margin_left(-13.)
                .key("refresh-sessions")
                .on_click(|d, cx| {
                    d.list_sessions(cx);
                    cx.notify();
                });
            if let Some(i) = self.join
                && let Some(session) = self.sessions.get(i)
            {
                let id = session.id;
                let options = select(Value::new(i))
                    .options(self.sessions.iter().enumerate().map(|(i, s)| {
                        (
                            i,
                            format!(
                                "{} · {} · {} · #{}",
                                s.target.id,
                                s.target.connection.transport,
                                s.target.connection.interface,
                                s.id.number
                            ),
                        )
                    }))
                    .on_propose(ui, |d, i, _| {
                        if let Some(s) = &mut d.setup {
                            s.join = Some(i);
                            s.revision.update(|rev| *rev += 1);
                        }
                    });
                ui.add(options)
                    .key("service-sessions")
                    .accessibility_label("Running service sessions")
                    .fill_width();
                quiet(ui, "Join")
                    .margin_right(-13.)
                    .key("join-service")
                    .on_click(move |d, cx| {
                        d.join_service(id, cx);
                        cx.notify();
                    });
            } else {
                small(ui, "No shared sessions");
            }
        });
        self.error_label(ui);
    }
    fn serial_form(&self, ui: &mut FormUi<'_>) {
        if !self.browser_port {
            line(ui).show(|ui| {
                choices(ui, |ui| {
                    for (name, key, raw) in [
                        ("Verlet runtime", "serial-runtime", false),
                        ("Raw console", "serial-console", true),
                    ] {
                        toggle(ui, name, self.serial_console == raw)
                            .key(key)
                            .on_click(change(move |s| {
                                s.serial_console = raw;
                                s.error = None;
                            }));
                    }
                })
            });
        }
        line(ui).fill_width().show(|ui| {
            if self.browser_port {
                ui.button("Choose port…")
                    .key("choose-port")
                    .on_click(|d, cx| {
                        d.choose_port(cx);
                        cx.notify();
                    });
                small(ui, self.port.clone());
                ui.spacer();
            } else {
                let hint = if cfg!(windows) {
                    "COM3"
                } else if cfg!(target_os = "macos") {
                    "/dev/cu.usbserial-…"
                } else {
                    "/dev/ttyUSB0"
                };
                small(ui, "Port");
                input(ui, "serial-port", hint, &self.port, |s, v| s.port = v).fill_width();
            }
            small(ui, "Baud");
            input(
                ui,
                "serial-baud",
                "Serial baud rate",
                self.baud(),
                |s, v| {
                    if s.serial_console {
                        s.console_baud = v
                    } else {
                        s.runtime_baud = v
                    }
                },
            )
            .width(100.);
        });
        self.error_label(ui);
        line(ui).key("serial-actions").fill_width().show(|ui| {
            small(
                ui,
                if self.serial_console {
                    "Receive only · No handshake"
                } else {
                    "Sends a Verlet runtime handshake"
                },
            );
            ui.spacer();
            ui.button("Connect")
                .key("connect-serial")
                .disabled(self.browser_port && self.port.is_empty())
                .on_click(|d, cx| {
                    d.connect_serial(cx);
                    cx.notify();
                });
        });
    }
    fn probe_fields(&self, ui: &mut FormUi<'_>) {
        field(ui, "Probe", |ui| {
            if !self.probes.is_empty() {
                let probes = select(Value::new(self.selected))
                    .placeholder(if self.missing_probe.is_some() {
                        "Previous probe missing. Select a probe"
                    } else {
                        "Select a probe"
                    })
                    .options(
                        self.probes
                            .iter()
                            .enumerate()
                            .map(|(i, p)| (Some(i), p.to_string())),
                    )
                    .on_propose(ui, |d, i, _| {
                        if let Some(s) = &mut d.setup {
                            s.selected = i;
                            s.missing_probe = None;
                            s.error = None;
                            s.revision.update(|rev| *rev += 1);
                        }
                    });
                ui.add(probes)
                    .key("probe-list")
                    .accessibility_label("Probe")
                    .fill_width();
            } else if self.scanned {
                small(ui, "No probe found. Plug one in, then Refresh.")
                    .wrap()
                    .color(C::WARNING)
                    .fill_width();
            } else {
                small(ui, "Not searched yet").fill_width();
            }
            quiet(
                ui,
                if self.scanned || !self.probes.is_empty() {
                    "Refresh"
                } else {
                    "Find probes"
                },
            )
            .margin_right(-13.)
            .key("scan-probes")
            .on_click(|d, cx| {
                d.scan_probes(cx);
                cx.notify();
            });
        });
        field(ui, "Chip", |ui| {
            if self.restore.is_some() {
                mono(ui, self.chip.clone()).fill_width();
            } else {
                input(
                    ui,
                    "chip",
                    "Exact chip, e.g. STM32H723VG",
                    &self.chip,
                    |s, v| s.chip = v,
                )
                .fill_width();
            }
        });
        if self.page == ConnectionPage::Tools {
            self.speeds(ui);
        }
    }
    fn speeds(&self, ui: &mut FormUi<'_>) {
        let khz = match self.speed {
            SwdSpeed::Auto => 0,
            SwdSpeed::Khz(k) => k.get(),
        };
        field(ui, "Clock", |ui| {
            let speeds = select(Value::new(khz))
                .options(
                    SPEEDS
                        .into_iter()
                        .chain((!SPEEDS.contains(&khz)).then_some(khz))
                        .map(|k| {
                            (
                                k,
                                if k == 0 {
                                    "Auto".into()
                                } else {
                                    format!("{k} kHz")
                                },
                            )
                        }),
                )
                .on_propose(ui, |d, k, _| {
                    if let Some(s) = &mut d.setup {
                        s.speed = std::num::NonZeroU32::new(k)
                            .map(SwdSpeed::Khz)
                            .unwrap_or_default();
                        s.revision.update(|rev| *rev += 1);
                    }
                });
            ui.add(speeds)
                .width(130.)
                .key("probe-speed")
                .accessibility_label("SWD clock in kHz");
        });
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

    fn connection(&self, ui: &mut FormUi<'_>, manual_rtt: bool) {
        self.probe_fields(ui);
        let summary = self.summary();
        field(ui, "", |ui| {
            quiet(ui, summary.clone())
                .padding_x(4.)
                .margin_left(-5.)
                .leading_icon(disclosure(self.advanced))
                .key("connection-options")
                .accessibility_label(format!("Connection options, {summary}"))
                .accessibility_expanded(self.advanced)
                .on_click(change(Setup::toggle_options));
        });
        if self.advanced {
            field(ui, "Attach", |ui| {
                choices(ui, |ui| {
                    for (name, key, mode) in [
                        ("MEM-AP", "mem-ap", AttachMode::MemAp),
                        ("Debug", "debug-mode", AttachMode::Debug),
                    ] {
                        toggle(ui, name, self.mode == mode)
                            .key(key)
                            .on_click(change(move |s| s.mode = mode));
                    }
                })
            });
            self.speeds(ui);
            if cfg!(feature = "native") {
                field(ui, "Session", |ui| {
                    toggle(ui, "Use the Verlet service", self.service)
                        .border(1.)
                        .border_color(C::INPUT_BORDER)
                        .key("use-service")
                        .accessibility_description("The session stays private to this desktop")
                        .on_click(change(|s| {
                            s.service = !s.service;
                            s.error = None;
                        }));
                });
            }
        }
        let detected = self.rtt_symbol();
        if let Err(reason) = &detected
            && self.advanced
            && self.restore.is_none()
        {
            field(ui, "RTT", |ui| {
                small(ui, reason.clone()).wrap().color(C::WARNING);
            });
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
            field(ui, "Console", |ui| {
                toggle(
                    ui,
                    if symbol.is_some() {
                        "RTT"
                    } else {
                        "RTT · Manual address"
                    },
                    self.rtt,
                )
                .border(1.)
                .border_color(C::INPUT_BORDER)
                .key("enable-rtt")
                .accessibility_label("Allow RTT console reads to advance the read offset in RAM")
                .tooltip(hint)
                .on_click(change(|s| {
                    s.rtt = !s.rtt;
                    s.error = None;
                }));
            });
            if self.advanced && self.rtt && symbol.is_none() {
                field(ui, "Block", |ui| self.rtt_input(ui));
            }
        }
        for warning in self.warnings() {
            field(ui, "", |ui| {
                small(ui, warning).wrap().color(C::WARNING);
            });
        }
    }
    fn rtt_input(&self, ui: &mut FormUi<'_>) {
        input(
            ui,
            "rtt-address",
            "RTT control block RAM address",
            &self.rtt_address,
            |s, v| s.rtt_address = v,
        )
        .fill_width();
    }
    fn firmware_source(&self, ui: &mut FormUi<'_>) {
        field(ui, "Firmware", |ui| {
            small(
                ui,
                self.image
                    .as_ref()
                    .map_or_else(|| "Optional".into(), |i| i.label()),
            )
            .ellipsis(Ellipsis::End)
            .fill_width();
            if self.image.is_some() {
                ui.icon_button(Icon::X, "Remove firmware ELF")
                    .width(22.)
                    .height(22.)
                    .key("clear-elf")
                    .on_click(change(Setup::clear_elf));
            }
            self.build_buttons(ui);
            open_elf(ui, "open-elf");
        });
        if let Some(image) = &self.image {
            if let Some(problem) = image.variant_problems().first() {
                small(ui, problem.clone())
                    .wrap()
                    .color(C::WARNING)
                    .selectable();
            }
            match image.firmware() {
                Ok(caps) if !caps.is_empty() || image.has_can() => self.catalog(ui, caps),
                Err(e) => {
                    small(ui, e).wrap().color(C::DANGER).selectable();
                }
                _ => {
                    small(
                        ui,
                        if !self.browser.page.rows.is_empty() {
                            SYMBOLS_HINT
                        } else {
                            NO_SYMBOLS
                        },
                    )
                    .wrap()
                    .key("elf-discovery");
                }
            }
        }
    }
    pub(crate) fn ram_edit(&self, ui: &mut FormUi<'_>) {
        let picks = &self.browser.picks;
        let one = self.manual || (picks.len() == 1 && picks[0].field.read.guards().is_empty());
        if self.restore.is_none() && self.rebind.is_none() && one {
            quiet(ui, "Enable RAM edit")
                .key("edit-ram")
                .disabled(self.selected.is_none())
                .tooltip(RAM_HINT)
                .on_click(|d, cx| {
                    d.submit_probe(Action::EditRam, cx);
                    cx.notify();
                });
        }
    }
    fn catalog(&self, ui: &mut FormUi<'_>, caps: &[verlet_core::elf::FirmwareCapability]) {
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
        small(ui, summary);
        match unavailable.as_slice() {
            [] => {}
            [(id, reason)] => {
                small(ui, format!("{id} unavailable · {reason}"))
                    .wrap()
                    .color(C::DANGER)
                    .selectable();
            }
            [(id, reason), rest @ ..] => {
                let open = self.reasons;
                line(ui).fill_width().show(|ui| {
                    small(
                        ui,
                        if open {
                            format!("{} unavailable", rest.len() + 1)
                        } else {
                            format!("{id} unavailable · {reason}")
                        },
                    )
                    .color(C::DANGER)
                    .ellipsis(Ellipsis::End)
                    .fill_width();
                    quiet(
                        ui,
                        if open {
                            "Hide".to_owned()
                        } else {
                            format!("and {} more", rest.len())
                        },
                    )
                    .key("catalog-reasons")
                    .accessibility_label(format!(
                        "{} unavailable signals and reasons",
                        rest.len() + 1
                    ))
                    .accessibility_expanded(open)
                    .on_click(change(|s| s.reasons = !s.reasons));
                });
                if open {
                    ui.scroll()
                        .fill_width()
                        .max_height(132.)
                        .gap(3.)
                        .show(|ui| {
                            for (id, reason) in &unavailable {
                                small(ui, format!("{id} · {reason}")).wrap().selectable();
                            }
                        });
                }
            }
        }
    }
    fn fields(&self, ui: &mut FormUi<'_>) {
        if self.rebind.is_none() {
            line(ui).fill_width().show(|ui| {
                choices(ui, |ui| {
                    for (name, key, manual) in
                        [("Address", "manual", true), ("ELF", "from-elf", false)]
                    {
                        if manual || self.image.is_some() {
                            toggle(ui, name, self.manual == manual)
                                .key(key)
                                .on_click(change(move |s| {
                                    if s.manual != manual {
                                        s.manual = manual;
                                        s.name.clear();
                                        s.unit.clear();
                                        s.error = None;
                                    }
                                }));
                        }
                    }
                });
                small(
                    ui,
                    self.image.as_ref().map_or_else(String::new, |i| i.label()),
                )
                .ellipsis(Ellipsis::End)
                .fill_width();
                if self.image.is_none() {
                    open_elf(ui, "open-elf");
                }
            });
        }
        if self.manual {
            line(ui).fill_width().show(|ui| {
                input(
                    ui,
                    "address",
                    "RAM address, e.g. 0x20000000",
                    &self.address,
                    |s, v| s.address = v,
                )
                .fill_width();
                let types = select(Value::new(self.ty))
                    .options(TYPES.map(|t| (t, t.to_string())))
                    .on_propose(ui, |d, t, _| {
                        if let Some(s) = &mut d.setup {
                            s.ty = t;
                            s.revision.update(|rev| *rev += 1);
                        }
                    });
                ui.add(types)
                    .width(98.)
                    .key("memory-type")
                    .accessibility_label("Memory type");
                self.ram_edit(ui);
            });
        } else if self.image.is_some() {
            if self.rebind.is_some() {
                self.symbol_tree(ui, None);
            } else {
                ui.row().fill_width().gap(14.).show(|ui| {
                    ui.column()
                        .fill_width()
                        .show(|ui| self.symbol_tree(ui, None));
                    ui.column().width(370.).show(|ui| self.selection(ui));
                });
            }
            return;
        }
        line(ui).fill_width().show(|ui| {
            input(ui, "signal-id", "Signal ID", &self.name, |s, v| s.name = v).fill_width();
            input(ui, "unit", "Unit", &self.unit, |s, v| s.unit = v).width(84.);
            input(ui, "poll-rate", "Poll rate", &self.rate, |s, v| s.rate = v).width(64.);
            small(ui, "Hz");
        });
    }
    fn reconnect_dialog(&self, ui: &mut FormUi<'_>, manual_rtt: bool) {
        dialog_panel(ui)
            .gap(10.)
            .width(434.)
            .key("reconnect-rtt-dialog")
            .accessibility_label("Reconnect with RTT")
            .show(|ui| self.reconnect_body(ui, manual_rtt));
    }
    fn reconnect_body(&self, ui: &mut FormUi<'_>, manual_rtt: bool) {
        heading(ui, "Reconnect with RTT");
        small(ui, RECONNECT_HINT);
        small(
            ui,
            "Reading the console advances the RTT cursor in target RAM.",
        )
        .wrap();
        if self.mode == AttachMode::Debug {
            let warning = "Debug mode can halt the CPU during reconnect.";
            small(ui, warning).wrap().color(C::WARNING);
        }
        match self.rtt_symbol() {
            Ok(Some(address)) => {
                mono(ui, format!("_SEGGER_RTT   {address:#010x}"));
            }
            Ok(None) if !manual_rtt => {
                small(ui, MISSING_RTT);
            }
            Ok(None) => {
                let hint =
                    "No _SEGGER_RTT symbol found. Connect with the ELF for the running firmware.";
                small(ui, hint).wrap();
                quiet(ui, "Advanced · Manual address")
                    .key("rtt-advanced")
                    .leading_icon(disclosure(self.advanced))
                    .accessibility_expanded(self.advanced)
                    .on_click(change(Setup::toggle_options));
                if self.advanced {
                    self.rtt_input(ui);
                }
            }
            Err(e) => {
                small(ui, e).wrap().color(C::DANGER);
            }
        }
        ui.part(|d, ui| {
            let Some(s) = &d.setup else { return };
            s.edits.get();
            if s.advanced
                && !s.rtt_address.trim().is_empty()
                && let Err(e) = s.console_address()
            {
                small(ui, e).wrap().color(C::DANGER);
            }
            s.error_label(ui);
            line(ui).fill_width().show(|ui| {
                ui.spacer();
                quiet(ui, "Cancel").key("cancel-rtt").on_click(dismiss);
                ui.button("Reconnect")
                    .key("confirm-rtt")
                    .disabled(!matches!(s.console_address(), Ok(Some(_))))
                    .on_click(|d, cx| {
                        d.reconnect_rtt(cx);
                        cx.notify();
                    });
            });
        });
    }
    fn footer(&self, ui: &mut FormUi<'_>) {
        let adding = self.session.is_some();
        let choose_transport = !adding && self.restore.is_none() && self.rebind.is_none();
        let bulk = adding && !self.manual && self.image.is_some();
        let n = self.browser.picks.len();
        let change_type = self
            .browser
            .picks
            .first()
            .map(|p| p.field.read.ty)
            .filter(|ty| self.rebind.is_some() && *ty != self.ty);
        let disabled = if self.rebind.is_some() {
            n != 1
        } else {
            self.selected.is_none() || self.chip.trim().is_empty() || bulk && n == 0
        };
        line(ui).fill_width().show(|ui| {
            if self.image.as_ref().is_some_and(|i| i.requires_identity())
                && (choose_transport || !self.manual)
            {
                small(ui, "ELF has a build ID").tooltip(BUILD_ID_HINT);
            } else if self.image.is_some() && !self.manual {
                small(ui, "No build ID")
                    .color(C::TEXT_MUTED)
                    .tooltip(NO_BUILD_ID_HINT);
            }
            ui.spacer();
            if bulk {
                quiet(ui, format!("Watch {n}"))
                    .key("watch-fields")
                    .disabled(disabled)
                    .on_click(|d, cx| {
                        d.submit_probe(Action::Watch, cx);
                        cx.notify();
                    });
            }
            let target = self.browser.target;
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
            ui.button(label)
                .key("submit-probe")
                .disabled(disabled)
                .on_click(move |d, cx| {
                    d.submit_probe(action, cx);
                    cx.notify();
                });
        });
    }
}
fn open_elf(ui: &mut FormUi<'_>, key: &'static str) {
    quiet(ui, "Open ELF…")
        .margin_right(-13.)
        .key(key)
        .on_click(|d, cx| {
            d.choose_elf(cx);
            cx.notify();
        });
}
impl Desk {
    pub(crate) fn page_hardware(&self, ui: &mut FormUi<'_>) {
        let Some(s) = &self.setup else { return };
        s.revision.get();
        if s.rtt_reconnect.is_some() {
            return s.reconnect_dialog(ui, self.prefs.manual_rtt);
        }
        if let Some(form) = &s.build {
            return s.build_dialog(ui, form);
        }
        let adding = s.session.is_some();
        let choose_transport = !adding && s.restore.is_none() && s.rebind.is_none();
        let page = if choose_transport {
            s.page
        } else {
            ConnectionPage::Swd
        };
        if page == ConnectionPage::Tools && !s.tools.editing() {
            return self.page_hardware_tools(ui);
        }
        let title = if s.tools.live.is_some() {
            "Board tools"
        } else if s.tools.simulated() {
            "Mock board"
        } else if choose_transport {
            "Connect"
        } else if s.rebind.is_some() {
            "Rebind signal"
        } else if adding {
            "Add signals"
        } else {
            "Connect probe"
        };
        let busy = s.busy.is_some() || s.picker.is_some();
        let wide = page == ConnectionPage::Swd && adding && !s.manual && s.image.is_some();
        dialog_panel(ui)
            .gap(10.)
            .width(if wide { 890. } else { 614. })
            .key("probe-setup")
            .accessibility_label(title)
            .show(|ui| {
                header(ui, |ui| {
                    heading(ui, title).margin_right(6.);
                    if choose_transport
                        && !s.browser_port
                        && s.tools.live.is_none()
                        && !s.tools.simulated()
                        && !busy
                    {
                        for (name, key, choice) in [
                            ("SWD", "transport-swd", ConnectionPage::Swd),
                            ("Serial", "transport-serial", ConnectionPage::Serial),
                            ("Join session", "transport-join", ConnectionPage::Join),
                            ("Board tools", "transport-tools", ConnectionPage::Tools),
                        ] {
                            toggle(ui, name, page == choice)
                                .key(key)
                                .on_click(move |d, cx| {
                                    if let Some(s) = &mut d.setup
                                        && s.busy.is_none()
                                        && s.picker.is_none()
                                        && s.tools.editing()
                                    {
                                        s.page = choice;
                                        s.error = None;
                                        if choice == ConnectionPage::Join {
                                            d.list_sessions(cx);
                                            cx.notify();
                                        } else {
                                            s.revision.update(|rev| *rev += 1);
                                        }
                                    }
                                });
                        }
                    }
                    ui.spacer();
                    quiet(ui, "Cancel")
                        .margin_right(-13.)
                        .key("cancel-probe")
                        .on_click(dismiss);
                });
                if busy {
                    small(ui, "Opening…");
                    return;
                }
                if self.file_hover && self.drop_target() == Some(crate::files::Target::Firmware) {
                    line(ui)
                        .key("file-drop-hint")
                        .fill_width()
                        .height(40.)
                        .pointer_events(false)
                        .border(1.)
                        .border_color(C::FOCUS)
                        .radius(6.)
                        .show(|ui| {
                            ui.spacer();
                            heading(ui, "Drop an ELF to select firmware");
                            ui.spacer();
                        });
                }
                match page {
                    ConnectionPage::Tools => {
                        if s.tools.live.is_none() && !s.tools.simulated() {
                            s.probe_fields(ui);
                        }
                        s.tools_form(ui, self.offers_flash_shortcut());
                    }
                    ConnectionPage::Join => s.session_form(ui),
                    ConnectionPage::Serial => s.serial_form(ui),
                    ConnectionPage::Swd => {
                        if !adding && s.rebind.is_none() {
                            ui.column()
                                .gap(8.)
                                .fill_width()
                                .show(|ui| s.connection(ui, self.prefs.manual_rtt));
                        }
                        if choose_transport {
                            ui.column()
                                .gap(6.)
                                .fill_width()
                                .show(|ui| s.firmware_source(ui));
                        } else if adding || s.rebind.is_some() && s.image.is_some() {
                            s.fields(ui);
                        }
                        s.error_label(ui);
                        ui.part(|d, ui| {
                            if let Some(s) = &d.setup {
                                s.edits.get();
                                s.footer(ui);
                            }
                        });
                    }
                }
            });
    }
}
