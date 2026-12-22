//! Probe selection, offline ELF browsing and RAM preflight.
use super::{C, Desk, Ui, dialog_header, grow, heading, line, mono, quiet, small, spacer, toggle};
use crate::hardware::{Action, Setup};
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

    fn connection(&self, cx: Ui<'_, '_>) -> Element {
        let probes = select_keyed(cx, "probe-list")
            .accessibility_label("Probe")
            .options(
                self.probes
                    .iter()
                    .enumerate()
                    .map(|(i, p)| choice(i, p.to_string())),
            )
            .on_change(cx.listener(|app, e: &ChoiceEvent, _| {
                if let Key::Integer(i) = e.key {
                    app.setup.as_mut().unwrap().selected = Some(i as usize);
                }
            }));
        let probes = if let Some(i) = self.selected {
            probes.selected(i)
        } else {
            probes
        };
        let speeds = select_keyed(cx, "probe-speed")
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
            }));
        let mut body = column()
            .gap(8.)
            .fill_width()
            .child(
                line()
                    .fill_width()
                    .child(small("Probe").width(50.))
                    .child(if self.probes.is_empty() {
                        grow(small("No probes found"))
                    } else {
                        grow(probes.into_element())
                    })
                    .child(
                        quiet("Refresh")
                            .key("scan-probes")
                            .on_click(cx.listener(|app, _, cx| app.scan_probes(cx))),
                    ),
            )
            .child(
                line()
                    .fill_width()
                    .child(small("Chip").width(50.))
                    .child(grow(if self.restore.is_some() {
                        mono(self.chip.clone())
                    } else {
                        self.input(
                            cx,
                            "chip",
                            "Exact chip, e.g. STM32H723VG",
                            |s| &mut s.chip,
                            &self.chip,
                        )
                    }))
                    .child(speeds.width(118.))
                    .child(
                        toggle("MEM-AP", self.mode == AttachMode::MemAp)
                            .key("mem-ap")
                            .on_click(cx.listener(|app, _, _| {
                                app.setup.as_mut().unwrap().mode = AttachMode::MemAp
                            })),
                    )
                    .child(
                        toggle("Debug", self.mode == AttachMode::Debug)
                            .key("debug-mode")
                            .on_click(cx.listener(|app, _, _| {
                                app.setup.as_mut().unwrap().mode = AttachMode::Debug
                            })),
                    ),
            );
        if self.mode == AttachMode::Debug {
            body = body.child(
                small("Debug can halt the CPU and clear breakpoints on connect and disconnect.")
                    .color(C::Warning),
            );
        }
        body
    }

    fn fields(&self, cx: Ui<'_, '_>) -> Element {
        let mut body = column().fill_width().gap(8.);
        let mut source =
            line()
                .fill_width()
                .child(
                    toggle("Address", self.manual)
                        .key("manual")
                        .on_click(cx.listener(|app, _, _| {
                            let s = app.setup.as_mut().unwrap();
                            if s.manual {
                                return;
                            }
                            s.manual = true;
                            s.name.clear();
                            s.unit.clear();

                            s.error = None;
                        })),
                );
        if let Some(image) = &self.image {
            source = source
                .child(
                    toggle("ELF", !self.manual)
                        .key("from-elf")
                        .on_click(cx.listener(|app, _, _| {
                            let s = app.setup.as_mut().unwrap();
                            if !s.manual {
                                return;
                            }
                            s.manual = false;
                            s.name.clear();
                            s.unit.clear();
                            s.error = None;
                        })),
                )
                .child(grow(
                    small(image.label()).text_overflow(TextOverflow::Ellipsis),
                ));
        } else {
            source = source.child(spacer());
        }
        if !self.manual
            && self.rebind.is_none()
            && let Some(image) = &self.image
        {
            match image.firmware() {
                Ok(caps) if !caps.is_empty() => {
                    let n = caps.iter().filter(|c| c.read_binding().is_some()).count();
                    if let Some((id, reason)) = caps
                        .iter()
                        .find_map(|cap| cap.unavailable().map(|(_, r)| (&cap.declaration().id, r)))
                    {
                        body = body
                            .child(small(format!("{id} unavailable · {reason}")).color(C::Danger));
                    }
                    let writable = caps.iter().filter(|c| c.swd_mailbox().is_some()).count();
                    source = source.child(rxui::tooltip(
                        cx,
                        quiet(format!("Load {n} SDK signals"))
                            .key("load-mirrors")
                            .disabled(n == 0 || self.selected.is_none())
                            .on_click(
                                cx.listener(|app, _, cx| app.submit_probe(Action::Firmware, cx)),
                            ),
                        format!(
                            "{} declared · {n} readable · {writable} writable. Connect without starting watches.",
                            caps.len()
                        ),
                    ));
                }
                Err(error) => body = body.child(small(error).color(C::Danger)),
                _ => {}
            }
        }
        if self.session.is_none() || self.image.is_none() {
            source = source.child(
                quiet("Open ELF…")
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
                    ),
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

    pub(super) fn dialog(&self, cx: Ui<'_, '_>) -> Overlay {
        let adding = self.session.is_some();
        let change_type = self
            .browser
            .picks
            .first()
            .map(|p| p.field.read.ty)
            .filter(|ty| self.rebind.is_some() && *ty != self.ty);
        let n = self.browser.picks.len();
        let can_edit =
            self.manual || (n == 1 && self.browser.picks[0].field.read.guards().is_empty());
        let bulk = !self.manual && self.rebind.is_none() && self.restore.is_none();
        let disabled = if self.rebind.is_some() {
            n != 1
        } else {
            self.selected.is_none() || bulk && n == 0
        };
        let target = self.browser.target;
        let title = if self.rebind.is_some() {
            "Rebind signal"
        } else if adding {
            "Add signals"
        } else {
            "Connect probe"
        };
        let mut content = column().fill_width().padding(14.).gap(10.).child(
            dialog_header().child(heading(title)).child(spacer()).child(
                quiet("Cancel")
                    .key("cancel-probe")
                    .on_click(cx.listener(|app, _, _| app.dismiss_picker())),
            ),
        );
        if self.busy.is_some() || self.picker.is_some() {
            content = content.child(small("Opening…"));
        } else {
            if !adding && self.rebind.is_none() {
                content = content.child(self.connection(cx));
            }
            if self.restore.is_none() && (self.rebind.is_none() || self.image.is_some()) {
                content = content.child(self.fields(cx));
            }
            if let Some(error) = &self.error {
                content = content.child(small(error.clone()).color(C::Danger).selectable(true));
            }
            content = content.child(
                line()
                    .fill_width()
                    .child(if self.image.as_ref().is_some_and(|i| i.requires_identity()) && !self.manual {
                        small("Requires matching firmware")
                    } else {
                        small("Firmware unverified").color(C::Warning)
                    })
                    .child(spacer())
                    .child(if self.restore.is_none() && self.rebind.is_none() && can_edit {
                        rxui::tooltip(cx,
                            quiet("Enable RAM edit")
                                .key("edit-ram")
                                .disabled(disabled)
                                .on_click(cx.listener(|app, _, cx| app.submit_probe(Action::EditRam, cx))),
                            "Opens Parameters. Apply writes directly to RAM for this session. Shared clients can apply edits too.")
                    } else {
                        rxui::row()
                    })
                    .child(if bulk {
                        quiet(format!("Watch {n}"))
                            .key("watch-fields")
                            .disabled(disabled)
                            .on_click(cx.listener(|app, _, cx| app.submit_probe(Action::Watch, cx)))
                    } else {
                        rxui::row()
                    })
                    .child(
                        button(if let Some(r) = &self.restore {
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
                            "Connect & plot".into()
                        })
                        .key("submit-probe")
                        .disabled(disabled)
                        .on_click(
                            cx.listener(move |app, _, cx| {
                                app.submit_probe(Action::Plot(target), cx)
                            }),
                        ),
                    ),
            );
        }
        modal(content)
            .accessibility_label(title)
            .width(if bulk { 890. } else { 614. })
            .key("probe-setup")
            .on_dismiss(cx.listener(|app, _, _| app.dismiss_picker()))
    }
}
