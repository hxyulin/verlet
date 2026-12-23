//! Keep the native confirmation separate from the editable request.
use super::*;
use crate::hardware::tools::{Phase, Tool};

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
    pub(super) fn tools_form(&self, cx: Ui<'_, '_>) -> Element {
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
        #[cfg(any(feature = "mock", test))]
        let footer = footer.children(self.tools.live.is_none().then(|| {
            quiet(if mock { "Reload fault" } else { "Mock board" })
                .key("board-demo")
                .on_click(cx.listener(|app, _, cx| app.open_mock_board(cx)))
        }));
        form.child(
            footer.child(
                button("Review…")
                    .key("board-review")
                    .disabled(self.tools.live.is_none() && !mock && self.selected.is_none())
                    .on_click(cx.listener(|app, _, cx| app.review_board(cx))),
            ),
        )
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
            Phase::Review(plan) => body
                .child(report(&plan.summary))
                .child(small(plan.effect.clone()).fill_width().color(C::Warning))
                .child(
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
                ),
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
                    Ok(text) => body.child(report(text)),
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

fn report(text: &str) -> Element {
    column()
        .fill_width()
        .max_height(320.)
        .scroll_y()
        .scroll_x()
        .child(mono(text.to_owned()).selectable(true).flex_shrink(0.))
}
