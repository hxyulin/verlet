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
    pub(super) fn tools_form(&self, cx: Ui<'_, '_>, shortcut: bool) -> Element {
        let mut form = column().fill_width().gap(10.).child(field(
            "Action",
            select_keyed(cx, "board-tool")
                .accessibility_label("Board action")
                .options(TOOLS.iter().enumerate().map(|(i, t)| choice(i, t.label())))
                .selected(TOOLS.iter().position(|t| *t == self.tools.tool).unwrap())
                .width(182.)
                .on_change(cx.listener(|app, e: &ChoiceEvent, _| {
                    if let Key::Integer(i) = e.key {
                        let s = app.setup.as_mut().unwrap();
                        s.tools.tool = TOOLS[i as usize];
                        s.error = None;
                    }
                }))
                .into_element()
                .key("board-tool"),
        ));
        match self.tools.tool {
            Tool::Flash | Tool::Verify | Tool::Backtrace => {
                form = form.child(
                    line()
                        .fill_width()
                        .child(small("ELF").width(58.).flex_shrink(0.))
                        .child(grow(
                            mono(self.board_image_label()).text_overflow(TextOverflow::Ellipsis),
                        ))
                        .child(self.build_buttons(cx))
                        .child(
                            flush_end(quiet("Open ELF…"), QUIET_INSET)
                                .key("board-elf")
                                .on_click(cx.listener(|app, _, cx| app.choose_elf(cx))),
                        ),
                );
            }
            Tool::Register => {
                form = form.child(
                    line()
                        .fill_width()
                        .child(small("Register").width(58.).flex_shrink(0.))
                        .child(grow(self.input(
                            cx,
                            "board-register",
                            "Peripheral register, e.g. USART1.CR1",
                            |s| &mut s.tools.register,
                            &self.tools.register,
                        ))),
                );
            }
            Tool::Memory => {
                form = form.child(
                    line()
                        .fill_width()
                        .child(small("Address").width(58.).flex_shrink(0.))
                        .child(grow(self.input(
                            cx,
                            "board-address",
                            "RAM or flash address",
                            |s| &mut s.tools.address,
                            &self.tools.address,
                        )))
                        .child(small("Bytes"))
                        .child(
                            self.input(
                                cx,
                                "board-length",
                                "Bytes to read (1–4096)",
                                |s| &mut s.tools.length,
                                &self.tools.length,
                            )
                            .width(88.),
                        ),
                );
            }
            _ => {}
        }
        if let Some(error) = &self.error {
            form = form.child(small(error.clone()).color(C::Danger).selectable(true));
        }
        let mock = self.tools.simulated();
        let footer = line()
            .fill_width()
            .child(small(match &self.tools.live {
                Some(session) => format!(
                    "{}   ·   {}{}",
                    self.chip,
                    session.target().id,
                    if mock { "   ·   Simulated" } else { "" }
                ),
                None if mock => "STM32H723VG   ·   Simulated in memory".into(),
                None => "Use a free probe or open Board tools from a live tab.".into(),
            }))
            .child(spacer());
        #[cfg(all(feature = "native", any(feature = "mock", test)))]
        let footer = footer.children(self.tools.live.is_none().then(|| {
            quiet(if mock { "Reload fault" } else { "Mock board" })
                .key("board-demo")
                .on_click(cx.listener(|app, _, cx| app.open_mock_board(cx)))
        }));
        let review = if shortcut {
            quiet("Review…")
        } else {
            button("Review…")
        }
        .key("board-review")
        .disabled(self.tools.live.is_none() && !mock && self.selected.is_none())
        .on_click(cx.listener(|app, _, cx| app.review_board(cx)));
        form.child(footer.child(review).children(shortcut.then(|| {
            button(Tool::Flash.label())
                .key("board-repeat")
                .on_click(cx.listener(|app, _, cx| app.repeat_flash(cx)))
        })))
    }

    pub(super) fn board_dialog(&self, cx: Ui<'_, '_>) -> Overlay {
        let label = self.tools.tool.label();
        let mock = self.tools.simulated();
        let title = if mock {
            format!("{label}   ·   Mock board")
        } else {
            label.to_owned()
        };
        let back = flush_start(quiet("Back"), QUIET_INSET)
            .key("board-back")
            .on_click(cx.listener(|app, _, _| {
                let s = app.setup.as_mut().unwrap();
                s.tools.phase = Phase::Edit;
            }));
        let mut body = column()
            .fill_width()
            .padding(14.)
            .gap(12.)
            .child(dialog_header().child(heading(title.clone())));
        body = match &self.tools.phase {
            Phase::Edit => unreachable!(),
            Phase::Review(plan) => {
                let body = if let Some(flash) = &plan.flash {
                    body.child(flash_review(cx, flash, plan))
                } else {
                    body.child(report(cx, &plan.summary))
                        .child(small(plan.effect.clone()).fill_width().color(C::Warning))
                };
                body.child(
                    line()
                        .fill_width()
                        .child(
                            if self.tools.live.is_some() && self.tools.tool.no_inputs() {
                                flush_start(quiet("Cancel"), QUIET_INSET)
                                    .key("board-cancel")
                                    .on_click(cx.listener(|app, _, _| app.dismiss_picker()))
                            } else {
                                back
                            },
                        )
                        .child(spacer())
                        .child(
                            button(label)
                                .key("board-confirm")
                                .on_click(cx.listener(|app, _, cx| app.execute_board(cx))),
                        ),
                )
            }
            Phase::Running(progress) => {
                let text = progress.lock().unwrap().clone();
                body.child(mono(if text.is_empty() {
                    if mock {
                        "Simulating…".into()
                    } else if self.tools.live.is_some() {
                        "Waiting for session…".into()
                    } else {
                        "Opening probe…".into()
                    }
                } else {
                    text
                }))
                .children((!mock).then(|| small("Keep the probe and board connected.")))
            }
            Phase::Finished(result) => {
                body = match result {
                    Ok(text) => body.child(report(cx, text)),
                    Err(error) => body
                        .child(heading("Operation failed").color(C::Danger))
                        .child(
                            column().fill_width().max_height(320.).scroll_y().child(
                                small(error.clone())
                                    .fill_width()
                                    .selectable(true)
                                    .color(C::Danger),
                            ),
                        ),
                };
                body.child(
                    line()
                        .fill_width()
                        .children((!self.tools.ended).then_some(back))
                        .child(spacer())
                        .child(
                            quiet("Close")
                                .key("board-close")
                                .on_click(cx.listener(|app, _, _| app.dismiss_picker())),
                        )
                        .children((!mock && self.tools.live.is_none()).then(|| {
                            button("Return to SWD")
                                .key("board-swd")
                                .on_click(cx.listener(|app, _, _| {
                                    let s = app.setup.as_mut().unwrap();
                                    s.tools.phase = Phase::Edit;
                                    s.page = ConnectionPage::Swd;
                                }))
                        })),
                )
            }
        };
        modal(body)
            .key("board-dialog")
            .accessibility_label(title)
            .width(646.)
            .on_dismiss(cx.listener(|app, _, _| app.dismiss_picker()))
    }
}

fn report(cx: Ui<'_, '_>, text: &str) -> Element {
    column()
        .fill_width()
        .max_height(320.)
        .scroll_y()
        .scroll_x()
        .child(report_text(cx, text))
}

/// A diagnostic report. Beside an editor, each source line leads to its file.
pub(in crate::view) fn report_text(cx: Ui<'_, '_>, text: &str) -> Element {
    let plain = |text: &str| mono(text.to_owned()).selectable(true).flex_shrink(0.);
    if !shell::shows_source() {
        return plain(text);
    }
    let lines = text.lines().enumerate().map(|(i, text)| {
        let Some((before, path, number)) = source_line(text) else {
            return plain(text);
        };
        let shown = path.to_owned();
        let source = quiet(format!("{path}:{number}"))
            .key(format!("source-{i}"))
            .height(17.)
            .on_click(cx.listener(move |_, _, _| shell::show_source(&shown, number)));
        line()
            .flex_shrink(0.)
            .child(plain(before))
            .child(source.flex_shrink(0.))
    });
    column().flex_shrink(0.).children(lines.collect::<Vec<_>>())
}

fn flash_review(
    cx: Ui<'_, '_>,
    flash: &crate::hardware::tools::FlashReview,
    plan: &crate::hardware::tools::Plan,
) -> Element {
    use verlet_core::probe::board::BootImpact;
    let detail = |name: &str, value: String| {
        line()
            .fill_width()
            .child(small(name).width(72.))
            .child(grow(mono(value)))
    };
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
    let mut view = column().fill_width().gap(10.)
        .child(column().fill_width().gap(6.)
            .child(detail("Firmware", flash.image.clone()))
            .child(detail("Target", flash.target.clone()))
            .child(detail("Flash", format!("Write {}   ·   Erase {} {} ({})", size(flash.bytes), flash.sectors, sectors, size(flash.erased)))))
        .child(column().fill_width().gap(4.)
            .children(flash.changed.then(|| heading("The flash plan changed. Review it before continuing.")))
            .child(small(warning).color(C::Warning))
            .children((flash.bytes < flash.erased).then(|| small("The board will reset. Any settings in the erased sectors will be lost.").color(C::Text)))
            .children(flash.problem.as_ref().map(|p| small(p.clone()).color(C::Danger)))
            .children(flash.ends_session.then(|| small("This ends the session for all clients and revokes write access.").color(C::Warning))))
        .child(line().fill_width().child(
            flush_start(quiet("Memory map and reset effects"), QUIET_INSET)
                .leading_icon(if flash.details { rxui::Icon::CHEVRON_DOWN } else { rxui::Icon::CHEVRON_RIGHT })
                .key("flash-details")
                .on_click(cx.listener(|app, _, _| {
                    if let Some(flash) = flash_mut(app) { flash.details = !flash.details; }
                }))));
    if flash.details {
        view = view.child(
            column()
                .fill_width()
                .max_height(154.)
                .scroll_y()
                .gap(6.)
                .child(mono(plan.summary.clone()).selectable(true).flex_shrink(0.))
                .child(small(plan.effect.clone()).selectable(true).flex_shrink(0.)),
        );
    }
    if flash.shortcut.is_some() {
        view = view.child(
            rxui::checkbox(
                flash.remember,
                "Skip review for this ELF path and the same flash sectors",
            )
            .key("flash-remember")
            .on_change(cx.listener(|app, _, _| {
                if let Some(flash) = flash_mut(app) {
                    flash.remember = !flash.remember;
                }
            }))
            .into_element(),
        );
    }
    view
}

fn flash_mut(app: &mut Desk) -> Option<&mut crate::hardware::tools::FlashReview> {
    let Phase::Review(plan) = &mut app.setup.as_mut()?.tools.phase else {
        return None;
    };
    plan.flash.as_deref_mut()
}
