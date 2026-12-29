//! The offline tab never enumerates a probe. Only Connect starts a scan.
use super::{C, Desk, Ui, grow, heading, line, mono, quiet, small, spacer};
use crate::{
    hardware::{Memory, Setup},
    workspace::bench::{Bench, Review},
};
use rxui::{Element, IntoElement, TextChangeEvent, TextOverflow, button, column, text_input};
use std::collections::HashSet;
use verlet_core::probe::{AttachMode, SwdSpeed};

fn speed(s: SwdSpeed) -> String {
    match s {
        SwdSpeed::Auto => "Auto".into(),
        SwdSpeed::Khz(k) => format!("{k} kHz"),
    }
}

impl Desk {
    pub(super) fn offline_view(&self, b: &Bench, cx: Ui<'_, '_>) -> Element {
        let file = &b.loaded.file;
        let hw = b.hardware();
        let busy = self.opening.is_some() || b.editing.is_some() || !b.indexed();
        let mut head = line()
            .fill_width()
            .child(heading(hw.chip.clone()))
            .child(small(format!(
                "SWD {}   ·   {} of {} ready",
                speed(hw.speed()),
                b.count(),
                b.rows.len()
            )))
            .child(rxui::tooltip(
                cx,
                small("Offline"),
                "Verlet checks the running build ID on connection when the firmware supplies one.",
            ))
            .child(spacer());
        let compatible = b
            .rows
            .iter()
            .filter(|r| matches!(r.review, Review::Compatible(_)))
            .count();
        if compatible > 0 {
            head = head.child(
                quiet(format!("Accept compatible ({compatible})"))
                    .key("accept-compatible")
                    .disabled(busy)
                    .on_click(cx.listener(|app, _, _| {
                        if let Some(b) = app.bench_mut() {
                            for i in 0..b.rows.len() {
                                if matches!(b.rows[i].review, Review::Compatible(_)) {
                                    b.accept(i)
                                }
                            }
                        }
                    })),
            );
        }
        let mut body = grow(column().fill_width().padding(14.).gap(10.)).child(head);
        if let Some(e) = b.error.as_ref().or(self.error.as_ref()) {
            body = body.child(small(e.clone()).color(C::Danger).selectable(true));
        }
        let mut list = column().fill_width().gap(6.).scroll_y();
        for (key, result) in &b.images {
            let key = key.clone();
            let title = match result {
                Ok(img) => format!("{key}    {}", img.path.display()),
                Err(e) => format!("{key}    {e}"),
            };
            list = list.child(
                line()
                    .fill_width()
                    .flex_shrink(0.)
                    .child(grow(
                        mono(title)
                            .selectable(true)
                            .text_overflow(TextOverflow::Ellipsis),
                    ))
                    .child(
                        quiet(if result.is_ok() {
                            "Replace ELF…"
                        } else {
                            "Locate ELF…"
                        })
                        .key(format!("image-{key}"))
                        .disabled(busy)
                        .on_click(cx.listener(move |app, _, cx| app.locate_image(key.clone(), cx))),
                    ),
            );
        }
        for (i, ((key, s), row)) in file.signals.iter().zip(&b.rows).enumerate() {
            let address = |a| format!("{a:#010x}");
            let (label, color, accept) = match &row.review {
                Review::Manual(d) => (
                    format!("Manual   {}", address(d.read.address)),
                    C::Warning,
                    Some("Confirm"),
                ),
                Review::Compatible(d) => {
                    let Some(Memory::Elf(old)) = &s.memory else {
                        unreachable!()
                    };
                    (
                        format!(
                            "{} → {}",
                            address(old.previous_address),
                            address(d.read.address)
                        ),
                        C::Warning,
                        Some("Accept"),
                    )
                }
                Review::Ready(d) if row.skipped => (
                    format!("Skipped   {}", address(d.read.address)),
                    C::TextMuted,
                    None,
                ),
                Review::Ready(d) => (
                    format!("Ready   {}", address(d.read.address)),
                    C::Success,
                    None,
                ),
                Review::Blocked(e) => (e.clone(), C::Warning, None),
            };
            let mut actions = line()
                .fill_width()
                .child(grow(
                    mono(s.capability.clone()).text_overflow(TextOverflow::Ellipsis),
                ))
                .child(small(format!(
                    "{} {}   {} Hz",
                    s.ty,
                    s.unit.as_deref().unwrap_or(""),
                    s.rate_hz
                )))
                .child(rxui::tooltip(
                    cx,
                    small(label.clone())
                        .max_width(235.)
                        .text_overflow(TextOverflow::Ellipsis)
                        .color(color),
                    label,
                ));
            if let Some(title) = accept {
                actions = actions.child(
                    quiet(title)
                        .key(format!("accept-{i}"))
                        .disabled(busy)
                        .on_click(cx.listener(move |app, _, _| {
                            if let Some(b) = app.bench_mut() {
                                b.accept(i)
                            }
                        })),
                );
            } else if matches!(row.review, Review::Ready(_)) {
                actions = actions.child(
                    quiet(if row.skipped { "Include" } else { "Skip" })
                        .key(format!("skip-{i}"))
                        .on_click(cx.listener(move |app, _, _| {
                            if let Some(b) = app.bench_mut() {
                                b.rows[i].skipped = !b.rows[i].skipped
                            }
                        })),
                );
            }
            if let Some(Memory::Elf(sym)) = &s.memory
                && let Some(Ok(image)) = b.images.get(&sym.image)
            {
                let image = image.clone();
                let ty = s.ty.parse().expect("validated SWD scalar");
                actions = actions.child(
                    quiet("Rebind")
                        .key(format!("rebind-{i}"))
                        .disabled(busy)
                        .on_click(cx.listener(move |app, _, _| {
                            let mut setup = Setup {
                                rebind: Some(i),
                                ty,
                                manual: false,
                                ..Setup::default()
                            };
                            setup.install(image.clone());
                            app.setup = Some(setup);
                        })),
                );
            }
            actions = actions.child(
                quiet("Edit")
                    .key(format!("edit-{i}"))
                    .disabled(busy)
                    .on_click(cx.listener(move |app, _, _| {
                        if let Some(b) = app.bench_mut() {
                            b.edit(i)
                        }
                    })),
            );
            let mut item = column()
                .fill_width()
                .flex_shrink(0.)
                .padding(8.)
                .gap(3.)
                .background(C::Surface)
                .child(actions);
            if let Some(edit) = b.editing.as_ref().filter(|edit| edit.index == i) {
                let mut inputs = line().fill_width().child(grow(
                    text_input(edit.capability.clone())
                        .key("edit-id")
                        .accessibility_label("Signal ID")
                        .on_change(cx.listener(|app, e: &TextChangeEvent, _| {
                            if let Some(edit) = app.bench_mut().and_then(|b| b.editing.as_mut()) {
                                edit.capability = e.value.clone()
                            }
                        })),
                ));
                if let Some(addr) = &edit.address {
                    inputs = inputs.child(
                        text_input(addr.clone())
                            .key("edit-address")
                            .accessibility_label("RAM address")
                            .on_change(cx.listener(|app, e: &TextChangeEvent, _| {
                                if let Some(edit) = app.bench_mut().and_then(|b| b.editing.as_mut())
                                {
                                    edit.address = Some(e.value.clone())
                                }
                            }))
                            .width(126.),
                    );
                }
                item = item.child(
                    inputs
                        .child(
                            text_input(edit.rate.clone())
                                .key("edit-rate")
                                .accessibility_label("Rate")
                                .on_change(cx.listener(|app, e: &TextChangeEvent, _| {
                                    if let Some(edit) =
                                        app.bench_mut().and_then(|b| b.editing.as_mut())
                                    {
                                        edit.rate = e.value.clone()
                                    }
                                }))
                                .width(66.),
                        )
                        .child(small("Hz"))
                        .child(button("Apply").key("edit-apply").on_click(cx.listener(
                            |app, _, _| {
                                if let Some(b) = app.bench_mut()
                                    && let Err(e) = b.apply_edit()
                                {
                                    b.error = Some(e)
                                }
                            },
                        )))
                        .child(quiet("Cancel").key("edit-cancel").on_click(cx.listener(
                            |app, _, _| {
                                if let Some(b) = app.bench_mut() {
                                    b.editing = None;
                                    b.error = None
                                }
                            },
                        ))),
                );
            }
            if let Some(Memory::Elf(sym)) = &s.memory {
                let path = sym
                    .member
                    .iter()
                    .fold(sym.qualified.clone(), |mut path, step| {
                        match step {
                            crate::workspace::Step::Field(f) => {
                                path.push('.');
                                path.push_str(f);
                            }
                            crate::workspace::Step::Index(n) => path.push_str(&format!("[{n}]")),
                        }
                        path
                    });
                let text = format!("{key}    {path}");
                item = item.child(rxui::tooltip(
                    cx,
                    small(text.clone()).text_overflow(TextOverflow::Ellipsis),
                    text,
                ));
            }
            if !row.affected.is_empty() && row.ready().is_none() {
                item = item.child(small(format!(
                    "Waiting on {key}   ·   {}",
                    row.affected.join(", ")
                )));
            }
            list = list.child(item);
        }
        let mut charts = column().width(275.).gap(8.).scroll_y();
        for panel in &file.charts {
            let mut chart = column()
                .fill_width()
                .flex_shrink(0.)
                .background(C::Surface)
                .padding(12.)
                .gap(6.)
                .child(heading(panel.title.clone()).text_overflow(TextOverflow::Ellipsis));
            for t in &panel.traces {
                let name = if t.label.is_empty() {
                    &t.signal
                } else {
                    &t.label
                };
                chart = chart.child(
                    small(format!(
                        "{name}   ·   {:?}{}",
                        t.axis,
                        if t.visible { "" } else { "   ·   Hidden" }
                    ))
                    .text_overflow(TextOverflow::Ellipsis),
                );
            }
            charts = charts.child(chart);
        }
        for (key, f) in &file.derived {
            charts = charts.child(
                mono(format!("{key} = {}", f.expression))
                    .selectable(true)
                    .flex_shrink(0.),
            );
        }
        body = body.child(
            grow(rxui::row().fill_width().gap(10.))
                .child(grow(list))
                .child(charts),
        );
        let mut seen = HashSet::new();
        let mut sessions = line().fill_width().scroll_x();
        for t in &self.tabs {
            let sid = t.work.id;
            if !t.connected || !seen.insert(sid) {
                continue;
            }
            let Some(board) = &t.work.board else { continue };
            if !board.chip.eq_ignore_ascii_case(&hw.chip) {
                continue;
            }
            let mode = if board.mode == AttachMode::Debug {
                "Debug"
            } else {
                "MEM-AP"
            };
            sessions = sessions.child(
                button(format!(
                    "Reuse {sid}   ·   {mode}   ·   {}   ·   {} kHz actual",
                    speed(board.speed),
                    t.work.session.probe_speed_khz().unwrap_or_default()
                ))
                .key(format!("reuse-{sid}"))
                .disabled(busy || b.count() == 0)
                .on_click(cx.listener(move |app, _, cx| {
                    if let Err(e) = app.reuse_bench(sid, cx)
                        && let Some(b) = app.bench_mut()
                    {
                        b.error = Some(e)
                    }
                })),
            );
        }
        body.child(sessions)
    }
}
