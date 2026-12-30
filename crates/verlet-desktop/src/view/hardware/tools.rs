//! Keep the native confirmation separate from the editable request.
use super::*;
use crate::hardware::tools::{Phase, Tool, source_line};
use crate::shell;

const TOOLS: [Tool; 10] = [
    Tool::Flash,
    Tool::Verify,
    Tool::Reset,
    Tool::ResetHalt,
    Tool::Run,
    Tool::Memory,
    Tool::Register,
    Tool::Faults,
    Tool::Inspect,
    Tool::Backtrace,
];

impl Setup {
    pub(super) fn tools_form(&self, ui: &mut FormUi<'_>, shortcut: bool) {
        field(ui, "Action", |ui| {
            let tools = select(Value::new(self.tools.tool))
                .options(TOOLS.map(|t| (t, t.label())))
                .on_propose(ui, |d, t, _| {
                    if let Some(s) = &mut d.setup
                        && s.tools.editing()
                        && s.busy.is_none()
                    {
                        s.tools.tool = t;
                        s.error = None;
                        s.revision.update(|rev| *rev += 1);
                    }
                });
            ui.add(tools)
                .width(182.)
                .key("board-tool")
                .accessibility_label("Board action");
        });
        match self.tools.tool {
            Tool::Flash | Tool::Verify | Tool::Backtrace => field(ui, "ELF", |ui| {
                mono(ui, self.board_image_label())
                    .ellipsis(Ellipsis::End)
                    .fill_width();
                self.build_buttons(ui);
                open_elf(ui, "board-elf");
            }),
            Tool::Register => field(ui, "Register", |ui| {
                input(
                    ui,
                    "board-register",
                    "Peripheral register, e.g. USART1.CR1",
                    &self.tools.register,
                    |s, v| s.tools.register = v,
                )
                .fill_width();
            }),
            Tool::Memory => field(ui, "Address", |ui| {
                input(
                    ui,
                    "board-address",
                    "RAM or flash address",
                    &self.tools.address,
                    |s, v| s.tools.address = v,
                )
                .fill_width();
                small(ui, "Bytes");
                input(
                    ui,
                    "board-length",
                    "Bytes to read (1–4096)",
                    &self.tools.length,
                    |s, v| s.tools.length = v,
                )
                .width(88.);
            }),
            _ => {}
        }
        self.error_label(ui);
        let mock = self.tools.simulated();
        line(ui).fill_width().show(|ui| {
            small(
                ui,
                match &self.tools.live {
                    Some(session) => format!(
                        "{}   ·   {}{}",
                        self.chip,
                        session.target().id,
                        if mock { "   ·   Simulated" } else { "" }
                    ),
                    None if mock => "STM32H723VG   ·   Simulated in memory".into(),
                    None => "Use a free probe or open Board tools from a live tab.".into(),
                },
            );
            ui.spacer();
            #[cfg(all(feature = "native", any(feature = "mock", test)))]
            if self.tools.live.is_none() {
                quiet(ui, if mock { "Reload fault" } else { "Mock board" })
                    .key("board-demo")
                    .on_click(|d, cx| {
                        d.open_mock_board(cx);
                        cx.notify();
                    });
            }
            let review = if shortcut {
                quiet(ui, "Review…")
            } else {
                ui.button("Review…")
            };
            review
                .key("board-review")
                .disabled(self.tools.live.is_none() && !mock && self.selected.is_none())
                .on_click(|d, cx| {
                    d.review_board(cx);
                    cx.notify();
                });
            if shortcut {
                ui.button(Tool::Flash.label())
                    .key("board-repeat")
                    .on_click(|d, cx| {
                        d.repeat_flash(cx);
                        cx.notify();
                    });
            }
        });
    }
}
fn back(ui: &mut FormUi<'_>) {
    quiet(ui, "Back")
        .margin_left(-13.)
        .key("board-back")
        .on_click(change(|s| {
            s.tools.phase = Phase::Edit;
        }));
}

impl Desk {
    pub(crate) fn page_hardware_tools(&self, ui: &mut FormUi<'_>) {
        let Some(s) = &self.setup else { return };
        let label = s.tools.tool.label();
        let mock = s.tools.simulated();
        let title = if mock {
            format!("{label}   ·   Mock board")
        } else {
            label.to_owned()
        };
        dialog_panel(ui)
            .gap(12.)
            .key("board-dialog")
            .accessibility_label(title.clone())
            .width(646.)
            .show(|ui| {
                header(ui, |ui| {
                    heading(ui, title);
                });
                match &s.tools.phase {
                    Phase::Edit => {}
                    Phase::Review(plan, review) => {
                        if let Some(flash) = &plan.flash {
                            flash_review(ui, flash, plan);
                        } else {
                            report(ui, &plan.summary);
                            small(ui, plan.effect.clone())
                                .wrap()
                                .fill_width()
                                .color(C::WARNING);
                        }
                        line(ui).fill_width().show(|ui| {
                            if s.tools.live.is_some() && s.tools.tool.no_inputs() {
                                quiet(ui, "Cancel")
                                    .margin_left(-13.)
                                    .key("board-cancel")
                                    .on_click(dismiss);
                            } else {
                                back(ui);
                            }
                            ui.spacer();
                            let review = review.clone();
                            ui.button(label)
                                .key("board-confirm")
                                .on_click(move |d, cx| {
                                    d.execute_board(&review, cx);
                                    cx.notify();
                                });
                        });
                    }
                    Phase::Running(progress) => {
                        let initial = if mock {
                            "Simulating…"
                        } else if s.tools.live.is_some() {
                            "Waiting for session…"
                        } else {
                            "Opening probe…"
                        };
                        let progress = progress.clone();
                        ui.part(move |_, ui| {
                            let text = progress.get();
                            mono(
                                ui,
                                if text.is_empty() {
                                    initial.to_owned()
                                } else {
                                    text
                                },
                            );
                        });
                        if !mock {
                            small(ui, "Keep the probe and board connected.").wrap();
                        }
                    }
                    Phase::Finished(result) => {
                        match result {
                            Ok(text) => report(ui, text),
                            Err(error) => {
                                heading(ui, "Operation failed").color(C::DANGER);
                                ui.scroll().fill_width().max_height(320.).show(|ui| {
                                    small(ui, error.clone())
                                        .wrap()
                                        .fill_width()
                                        .selectable()
                                        .color(C::DANGER);
                                });
                            }
                        }
                        line(ui).fill_width().show(|ui| {
                            if !s.tools.ended {
                                back(ui);
                            }
                            ui.spacer();
                            quiet(ui, "Close").key("board-close").on_click(dismiss);
                            if !mock && s.tools.live.is_none() {
                                ui.button("Return to SWD")
                                    .key("board-swd")
                                    .on_click(change(|s| {
                                        s.tools.phase = Phase::Edit;
                                        s.page = ConnectionPage::Swd;
                                    }));
                            }
                        });
                    }
                }
            });
    }
}
fn report(ui: &mut FormUi<'_>, text: &str) {
    ui.scroll()
        .axes(rxui::ScrollAxes::Both)
        .fill_width()
        .max_height(320.)
        .show(|ui| super::report_text(ui, text));
}
pub(in crate::view) fn report_text(ui: &mut FormUi<'_>, text: &str) {
    // Single-line labels flatten newlines. Keep register columns aligned and
    // let the enclosing scroll view handle long, unbroken source paths.
    let links = shell::shows_source();
    for (i, text) in text.lines().enumerate() {
        let Some((before, path, number)) = source_line(text).filter(|_| links) else {
            mono(ui, text.to_owned()).wrap().selectable();
            continue;
        };
        let shown = path.to_owned();
        line(ui).show(|ui| {
            mono(ui, before.to_owned()).wrap().selectable();
            quiet(ui, format!("{path}:{number}"))
                .key(format!("source-{i}"))
                .height(17.)
                .on_click(move |_, _| shell::show_source(&shown, number));
        });
    }
}

fn flash_review(
    ui: &mut FormUi<'_>,
    flash: &crate::hardware::tools::FlashReview,
    plan: &crate::hardware::tools::Plan,
) {
    use verlet_core::probe::board::BootImpact;
    let warning = match flash.boot {
        BootImpact::Replaced { .. } => "Flashing replaces the boot code, including any bootloader.",
        BootImpact::Kept { .. } => "The bootloader must start the new firmware after reset.",
        BootImpact::Unknown => {
            "The chip definition has no boot address. Check where this image starts."
        }
    };
    let sectors = if flash.sectors == 1 {
        "sector"
    } else {
        "sectors"
    };
    let size = |n: u64| {
        if n.is_multiple_of(1024) {
            format!("{} KiB", n / 1024)
        } else {
            format!("{n} B")
        }
    };
    ui.column().fill_width().gap(6.).show(|ui| {
        for (name, value) in [
            ("Firmware", flash.image.clone()),
            ("Target", flash.target.clone()),
            (
                "Flash",
                format!(
                    "Write {}   ·   Erase {} {} ({})",
                    size(flash.bytes),
                    flash.sectors,
                    sectors,
                    size(flash.erased)
                ),
            ),
        ] {
            line(ui).fill_width().show(|ui| {
                small(ui, name).width(72.);
                mono(ui, value).fill_width();
            });
        }
    });
    ui.column().fill_width().gap(4.).show(|ui| {
        if flash.changed {
            heading(ui, "The flash plan changed. Review it before continuing.");
        }
        small(ui, warning).wrap().color(C::WARNING);
        if flash.bytes < flash.erased {
            small(
                ui,
                "The board will reset. Any settings in the erased sectors will be lost.",
            )
            .wrap()
            .color(C::TEXT);
        }
        if let Some(p) = &flash.problem {
            small(ui, p.clone()).wrap().color(C::DANGER);
        }
        if flash.ends_session {
            small(
                ui,
                "This ends the session for all clients and revokes write access.",
            )
            .wrap()
            .color(C::WARNING);
        }
    });
    line(ui).fill_width().show(|ui| {
        quiet(ui, "Memory map and reset effects")
            .margin_left(-13.)
            .leading_icon(disclosure(flash.details))
            .key("flash-details")
            .accessibility_expanded(flash.details)
            .on_click(|d, cx| {
                if let Some(f) = flash_mut(d) {
                    f.details = !f.details;
                    cx.notify();
                }
            });
    });
    if flash.details {
        ui.scroll()
            .fill_width()
            .max_height(154.)
            .gap(6.)
            .show(|ui| {
                mono(ui, plan.summary.clone()).selectable().wrap();
                small(ui, plan.effect.clone()).selectable().wrap();
            });
    }
    if flash.shortcut.is_some() {
        let remember = rxui::controls::checkbox(
            Value::new(flash.remember),
            "Skip review for this ELF path and the same flash sectors",
        )
        .on_propose(ui, |d, v, cx| {
            if let Some(f) = flash_mut(d) {
                f.remember = v;
                cx.notify();
            }
        });
        ui.add(remember).key("flash-remember");
    }
}
fn flash_mut(app: &mut Desk) -> Option<&mut crate::hardware::tools::FlashReview> {
    let Phase::Review(plan, _) = &mut app.setup.as_mut()?.tools.phase else {
        return None;
    };
    plan.flash.as_deref_mut()
}
