//! Probe selection, offline ELF browsing and RAM preflight.
use super::{C, Desk, Ui, dialog_header, grow, heading, line, mono, quiet, small, spacer, toggle};
use crate::hardware::Setup;
use rxui::{
    ChoiceEvent, Element, IntoElement, Key, Overlay, TextAlign, TextChangeEvent, TextOverflow,
    button, choice, column, modal, select_keyed, text_input,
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
                            s.field = None;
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
                    small(
                        image
                            .path
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .to_string(),
                    )
                    .text_overflow(TextOverflow::Ellipsis),
                ));
        } else {
            source = source.child(spacer());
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
        } else if let Some(image) = &self.image {
            body = body.child(
                self.input(
                    cx,
                    "find-field",
                    "Find ELF field or linkage",
                    |s| {
                        s.scroll = rxui::ScrollHandle::new();
                        &mut s.query
                    },
                    &self.query,
                )
                .fill_width(),
            );
            let q = self.query.to_lowercase();
            let matches: Vec<_> = image
                .fields
                .iter()
                .enumerate()
                .filter(|(_, f)| f.search.contains(&q))
                .collect();
            let list = rxui::virtual_list(matches.len(), 26., &self.scroll, cx, |row_index| {
                let (i, f) = matches[row_index];
                let row = line()
                    .fill_width()
                    .child(grow(
                        small(f.label.clone())
                            .text_overflow(TextOverflow::Ellipsis)
                            .color(C::Text),
                    ))
                    .child(mono(format!("{}   {:#010x}", f.read.ty, f.read.address)));
                let entry = button(row)
                    .key(format!("field-{i}"))
                    .variant(rxui::ButtonVariant::Quiet)
                    .fill_width()
                    .height(25.)
                    .flex_shrink(0.)
                    .text_align(TextAlign::Left)
                    .on_click(cx.listener(move |app, _, _| app.setup.as_mut().unwrap().choose(i)));
                let entry = if self.field == Some(i) {
                    entry.background(C::RowSelectedInactive)
                } else {
                    entry
                };
                rxui::tooltip(cx, entry, f.full.clone())
            })
            .fill_width()
            .height(148.);
            body = body.child(if matches.is_empty() {
                small("No matching fields").height(148.)
            } else {
                list.into_element()
            });
            if let Some(i) = self.field {
                let f = &image.fields[i];
                let kind = if f.union { "Union arm · " } else { "" };
                body = body.child(
                    mono(format!(
                        "{kind}{}   {}   {:#010x}",
                        f.full, f.read.ty, f.read.address
                    ))
                    .selectable(true)
                    .text_overflow(TextOverflow::Ellipsis),
                );
            }
        }
        if self.rebind.is_some() {
            return body;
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
            .field
            .and_then(|i| self.image.as_ref()?.fields.get(i))
            .map(|f| f.read.ty)
            .filter(|ty| self.rebind.is_some() && *ty != self.ty);
        let mut content = column().fill_width().padding(14.).gap(10.).child(
            dialog_header()
                .child(heading(if self.rebind.is_some() {
                    "Rebind signal"
                } else if adding {
                    "Add signal"
                } else {
                    "Connect probe"
                }))
                .child(spacer())
                .child(
                    quiet("Cancel")
                        .key("cancel-probe")
                        .on_click(cx.listener(|app, _, _| app.setup = None)),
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
                    .child(small("Firmware unverified").color(C::Warning))
                    .child(spacer())
                    .child(
                        button(if let Some(r) = &self.restore {
                            format!("Connect {} of {}", r.ready, r.total)
                        } else if let Some(ty) = change_type {
                            format!("Change {} to {ty}", self.ty)
                        } else if self.rebind.is_some() {
                            "Use field".to_owned()
                        } else if adding {
                            "Add & plot".to_owned()
                        } else {
                            "Connect & plot".to_owned()
                        })
                        .key("submit-probe")
                        .disabled(if self.rebind.is_some() {
                            self.field.is_none()
                        } else {
                            self.selected.is_none() || (!self.manual && self.field.is_none())
                        })
                        .on_click(cx.listener(|app, _, cx| app.submit_probe(cx))),
                    ),
            );
        }
        modal(content)
            .width(614.)
            .key("probe-setup")
            .on_dismiss(cx.listener(|app, _, _| app.setup = None))
    }
}
