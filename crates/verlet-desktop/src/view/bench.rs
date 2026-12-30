//! The offline tab never enumerates a probe. Only Connect starts a scan.
use super::{Desk, Ui, Value};
use crate::{
    hardware::{Memory, Setup},
    workspace::bench::{Bench, Edit, Review},
};
use rxui::{Ellipsis, theme as C};
use std::collections::HashSet;
use verlet_core::probe::{AttachMode, SwdSpeed};
use verlet_ui::style::{heading, line, mono, quiet, small};

const OFFLINE: &str =
    "Verlet checks the running build ID on connection when the firmware supplies one.";

fn speed(s: SwdSpeed) -> String {
    match s {
        SwdSpeed::Auto => "Auto".into(),
        SwdSpeed::Khz(k) => format!("{k} kHz"),
    }
}

impl Desk {
    pub(crate) fn page_bench(&self, ui: &mut Ui<'_, Self>) {
        let Some(b) = self.bench() else { return };
        let file = &b.loaded.file;
        let hw = b.hardware();
        let busy = self.opening.is_some() || b.editing.is_some() || !b.indexed();
        ui.column().fill().padding(14.).gap(10.).show(|ui| {
            line(ui).fill_width().show(|ui| {
                heading(ui, hw.chip.clone());
                small(
                    ui,
                    format!(
                        "SWD {}   ·   {} of {} ready",
                        speed(hw.speed()),
                        b.count(),
                        b.rows.len()
                    ),
                );
                small(ui, "Offline").tooltip(OFFLINE);
                ui.spacer();
                let compatible = b
                    .rows
                    .iter()
                    .filter(|r| matches!(r.review, Review::Compatible(_)))
                    .count();
                if compatible > 0 {
                    quiet(ui, format!("Accept compatible ({compatible})"))
                        .key("accept-compatible")
                        .disabled(busy)
                        .on_click(|app, cx| {
                            if let Some(b) = app.bench_mut() {
                                for i in 0..b.rows.len() {
                                    if matches!(b.rows[i].review, Review::Compatible(_)) {
                                        b.accept(i)
                                    }
                                }
                                cx.notify();
                            }
                        });
                }
            });
            if let Some(e) = b.error.as_ref().or(self.error.as_ref()) {
                small(ui, e.clone()).wrap().color(C::DANGER).selectable();
            }
            ui.row().fill().gap(10.).show(|ui| {
                ui.scroll().fill().gap(6.).show(|ui| {
                    b.signal_rows(ui, busy);
                });
                ui.scroll().width(275.).fill_height().gap(8.).show(|ui| {
                    for panel in &file.charts {
                        ui.column()
                            .fill_width()
                            .background(C::SURFACE)
                            .padding(12.)
                            .gap(6.)
                            .show(|ui| {
                                heading(ui, panel.title.clone()).ellipsis(Ellipsis::End);
                                for t in &panel.traces {
                                    let name = if t.label.is_empty() {
                                        &t.signal
                                    } else {
                                        &t.label
                                    };
                                    small(
                                        ui,
                                        format!(
                                            "{name}   ·   {:?}{}",
                                            t.axis,
                                            if t.visible { "" } else { "   ·   Hidden" }
                                        ),
                                    )
                                    .ellipsis(Ellipsis::End);
                                }
                            });
                    }
                    for (key, f) in &file.derived {
                        mono(ui, format!("{key} = {}", f.expression)).selectable();
                    }
                });
            });
            ui.wrap().gap(8.).fill_width().show(|ui| {
                let mut seen = HashSet::new();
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
                    let actual = t.work.session.probe_speed_khz().unwrap_or_default();
                    let requested = speed(board.speed);
                    ui.button(format!(
                        "Reuse {sid}   ·   {mode}   ·   {requested}   ·   {actual} kHz actual"
                    ))
                    .key(format!("reuse-{sid}"))
                    .disabled(busy || b.count() == 0)
                    .on_click(move |app, cx| {
                        if let Err(e) = app.reuse_bench(sid, cx)
                            && let Some(b) = app.bench_mut()
                        {
                            b.error = Some(e)
                        }
                        cx.notify();
                    });
                }
            });
        });
    }
}

impl Bench {
    fn signal_rows(&self, ui: &mut Ui<'_, Desk>, busy: bool) {
        let b = self;
        let file = &b.loaded.file;
        for (key, result) in &b.images {
            let key = key.clone();
            let title = match result {
                Ok(img) => format!("{key}    {}", img.path.display()),
                Err(e) => format!("{key}    {e}"),
            };
            line(ui).fill_width().show(|ui| {
                mono(ui, title)
                    .selectable()
                    .ellipsis(Ellipsis::End)
                    .fill_width();
                quiet(
                    ui,
                    if result.is_ok() {
                        "Replace ELF…"
                    } else {
                        "Locate ELF…"
                    },
                )
                .key(format!("image-{key}"))
                .disabled(busy)
                .on_click(move |app, cx| {
                    app.locate_image(key.clone(), cx);
                    cx.notify();
                });
            });
        }
        for (i, ((key, s), row)) in file.signals.iter().zip(&b.rows).enumerate() {
            let address = |a| format!("{a:#010x}");
            let (label, color, accept) = match &row.review {
                Review::Manual(d) => (
                    format!("Manual   {}", address(d.read.address)),
                    C::WARNING,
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
                        C::WARNING,
                        Some("Accept"),
                    )
                }
                Review::Ready(d) if row.skipped => (
                    format!("Skipped   {}", address(d.read.address)),
                    C::TEXT_MUTED,
                    None,
                ),
                Review::Ready(d) => (
                    format!("Ready   {}", address(d.read.address)),
                    C::SUCCESS,
                    None,
                ),
                Review::Blocked(e) => (e.clone(), C::WARNING, None),
            };
            ui.column()
                .key((b.view_id, i))
                .fill_width()
                .padding(8.)
                .gap(3.)
                .background(C::SURFACE)
                .show(|ui| {
                    line(ui).fill_width().show(|ui| {
                        mono(ui, s.capability.clone())
                            .ellipsis(Ellipsis::End)
                            .fill_width();
                        small(
                            ui,
                            format!(
                                "{} {}   {} Hz",
                                s.ty,
                                s.unit.as_deref().unwrap_or(""),
                                s.rate_hz
                            ),
                        );
                        small(ui, label.clone())
                            .max_width(235.)
                            .ellipsis(Ellipsis::End)
                            .color(color)
                            .tooltip(label);
                        if let Some(title) = accept {
                            quiet(ui, title)
                                .key(format!("accept-{i}"))
                                .disabled(busy)
                                .on_click(move |app, cx| {
                                    if let Some(b) = app.bench_mut() {
                                        b.accept(i);
                                        cx.notify();
                                    }
                                });
                        } else if matches!(row.review, Review::Ready(_)) {
                            quiet(ui, if row.skipped { "Include" } else { "Skip" })
                                .key(format!("skip-{i}"))
                                .on_click(move |app, cx| {
                                    if let Some(b) = app.bench_mut() {
                                        b.rows[i].skipped = !b.rows[i].skipped;
                                        cx.notify();
                                    }
                                });
                        }
                        if let Some(Memory::Elf(sym)) = &s.memory
                            && let Some(Ok(image)) = b.images.get(&sym.image)
                        {
                            let image = image.clone();
                            let ty = s.ty.parse().expect("validated SWD scalar");
                            quiet(ui, "Rebind")
                                .key(format!("rebind-{i}"))
                                .disabled(busy)
                                .on_click(move |app, cx| {
                                    let mut setup = Setup {
                                        rebind: Some(i),
                                        ty,
                                        manual: false,
                                        ..Setup::default()
                                    };
                                    setup.install(image.clone());
                                    app.setup = Some(setup);
                                    cx.notify();
                                });
                        }
                        quiet(ui, "Edit")
                            .key(format!("edit-{i}"))
                            .disabled(busy)
                            .on_click(move |app, cx| {
                                if let Some(b) = app.bench_mut() {
                                    b.edit(i);
                                    cx.notify();
                                }
                            });
                    });
                    if let Some(edit) = b.editing.as_ref().filter(|e| e.index == i) {
                        b.edit_row(ui, edit);
                    }
                    if let Some(Memory::Elf(sym)) = &s.memory {
                        let path =
                            sym.member
                                .iter()
                                .fold(sym.qualified.clone(), |mut path, step| {
                                    match step {
                                        crate::workspace::Step::Field(f) => {
                                            path.push('.');
                                            path.push_str(f);
                                        }
                                        crate::workspace::Step::Index(n) => {
                                            path.push_str(&format!("[{n}]"))
                                        }
                                    }
                                    path
                                });
                        let text = format!("{key}    {path}");
                        small(ui, text.clone())
                            .ellipsis(Ellipsis::End)
                            .tooltip(text);
                    }
                    if !row.affected.is_empty() && row.ready().is_none() {
                        small(
                            ui,
                            format!("Waiting on {key}   ·   {}", row.affected.join(", ")),
                        )
                        .wrap();
                    }
                });
        }
    }
    fn edit_row(&self, ui: &mut Ui<'_, Desk>, edit: &Edit) {
        let i = edit.index;
        line(ui).fill_width().show(|ui| {
            let id = self.view_id;
            for (key, label, text, width) in [
                ("edit-id", "Signal ID", Some(&edit.capability), None),
                (
                    "edit-address",
                    "RAM address",
                    edit.address.as_ref(),
                    Some(126.),
                ),
                ("edit-rate", "Rate", Some(&edit.rate), Some(66.)),
            ] {
                let Some(text) = text else { continue };
                let value = ui.keep((id, i, key), || Value::new(text.clone()));
                value.set(text.clone());
                let input = ui
                    .text_input(&value)
                    .key(key)
                    .accessibility_label(label)
                    .on_propose(move |app, text, _| {
                        if let Some(edit) = app
                            .bench_mut()
                            .filter(|b| b.view_id == id)
                            .and_then(|b| b.editing.as_mut())
                            .filter(|e| e.index == i)
                        {
                            value.set(text.clone());
                            match key {
                                "edit-id" => edit.capability = text,
                                "edit-address" => edit.address = Some(text),
                                _ => edit.rate = text,
                            }
                        }
                    });
                if let Some(w) = width {
                    input.width(w);
                } else {
                    input.fill_width();
                }
            }
            small(ui, "Hz");
            ui.button("Apply").key("edit-apply").on_click(|app, cx| {
                if let Some(b) = app.bench_mut()
                    && let Err(e) = b.apply_edit()
                {
                    b.error = Some(e)
                }
                cx.notify();
            });
            quiet(ui, "Cancel").key("edit-cancel").on_click(|app, cx| {
                if let Some(b) = app.bench_mut() {
                    b.editing = None;
                    b.error = None;
                    cx.notify();
                }
            });
        });
    }
}
