use super::*;
use crate::{hardware::build::Form, shell};
use verlet_core::build::{Builder, Recipe};

impl Setup {
    pub(super) fn build_buttons(&self, cx: Ui<'_, '_>) -> Element {
        let mut buttons = line();
        if let Some(image) = &self.image {
            let path = image.path.clone();
            buttons = buttons.child(
                quiet("Reload ELF")
                    .key("reload-elf")
                    .on_click(cx.listener(move |app, _, cx| app.load_elf(path.clone(), cx))),
            );
        }
        if !shell::builds() {
            return buttons;
        }
        buttons.child(
            quiet("Build…")
                .key("open-build")
                .accessibility_label("Build firmware")
                .on_click(cx.listener(|app, _, _| app.open_build())),
        )
    }

    pub(super) fn build_dialog(&self, form: &Form, cx: Ui<'_, '_>) -> Overlay {
        let recipe = &form.recipe;
        let opts = &recipe.options;
        let busy = form.running.is_some();
        let mut body = column().fill_width().padding(14.).gap(10.).child(
            dialog_header()
                .child(heading("Build firmware"))
                .child(spacer())
                .child(
                    flush_end(quiet(if busy { "Cancel" } else { "Back" }), QUIET_INSET)
                        .key("close-build")
                        .on_click(cx.listener(|app, _, _| app.close_build())),
                ),
        );
        if busy || self.picker.is_some() {
            body = body.child(small(if recipe.plan().is_ok() {
                "Building firmware…"
            } else {
                "Reading project…"
            }));
        } else {
            body = body.child(
                line()
                    .fill_width()
                    .child(grow(
                        small(if recipe.dir.as_os_str().is_empty() {
                            "Choose a trusted folder. Build tools can run project code.".to_string()
                        } else {
                            recipe.dir.display().to_string()
                        })
                        .selectable(true),
                    ))
                    .child(
                        flush_end(quiet("Choose folder…"), QUIET_INSET)
                            .key("choose-project")
                            .on_click(cx.listener(|app, _, cx| app.choose_project(cx))),
                    ),
            );
            if let Some(builder) = recipe.builder {
                let mut select = select_keyed(cx, "builder")
                    .accessibility_label("Builder")
                    .options(
                        recipe
                            .builders
                            .iter()
                            .enumerate()
                            .map(|(i, b)| choice(i, b.label())),
                    )
                    .on_change(cx.listener(|app, e: &ChoiceEvent, cx| {
                        if let Key::Integer(i) = e.key {
                            let r = &app.setup.as_ref().unwrap().build.as_ref().unwrap().recipe;
                            app.read_project(
                                r.dir.clone(),
                                r.builders.get(i as usize).copied(),
                                cx,
                            );
                        }
                    }));
                if let Some(i) = recipe.builders.iter().position(|b| *b == builder) {
                    select = select.selected(i);
                }
                body = body.child(
                    line()
                        .fill_width()
                        .child(small("Builder").width(74.))
                        .child(grow(select.into_element()))
                        .child(
                            flush_end(quiet("Refresh"), QUIET_INSET)
                                .key("refresh-project")
                                .on_click(cx.listener(|app, _, cx| {
                                    let r =
                                        &app.setup.as_ref().unwrap().build.as_ref().unwrap().recipe;
                                    app.read_project(r.dir.clone(), r.builder, cx);
                                })),
                        ),
                );
            }
            if !recipe.binaries.is_empty() {
                let bins = select_keyed(cx, "cargo-bin")
                    .accessibility_label("Package and binary")
                    .options(
                        recipe
                            .binaries
                            .iter()
                            .enumerate()
                            .map(|(i, b)| choice(i, format!("{} / {}", b.package, b.bin))),
                    )
                    .on_change(cx.listener(|app, e: &ChoiceEvent, _| {
                        if let Key::Integer(i) = e.key {
                            let s = app.setup.as_mut().unwrap();
                            s.build.as_mut().unwrap().recipe.selected = Some(i as usize);
                            s.error = None;
                        }
                    }));
                let bins = if let Some(i) = recipe.selected {
                    bins.selected(i)
                } else {
                    bins
                };
                body = body.child(
                    line()
                        .fill_width()
                        .child(small("Binary").width(74.))
                        .child(grow(bins.into_element())),
                );
                if let Some(bin) = recipe.binary()
                    && !bin.required_features.is_empty()
                {
                    body = body.child(small(format!(
                        "Requires features: {}",
                        bin.required_features.join(", ")
                    )));
                }
                body = body.child(
                    line()
                        .fill_width()
                        .child(small("Profile").width(74.))
                        .child(
                            self.input(
                                cx,
                                "cargo-profile",
                                "dev",
                                |s| &mut s.build.as_mut().unwrap().recipe.options.profile,
                                &opts.profile,
                            )
                            .width(112.),
                        )
                        .child(small("Target"))
                        .child(grow(self.input(
                            cx,
                            "cargo-triple",
                            "Project target",
                            |s| &mut s.build.as_mut().unwrap().recipe.options.triple,
                            &opts.triple,
                        ))),
                );
                let features = self.input(
                    cx,
                    "cargo-features",
                    "Comma-separated features",
                    |s| &mut s.build.as_mut().unwrap().recipe.options.features,
                    &opts.features,
                );
                let features = if let Some(bin) = recipe.binary()
                    && !bin.features.is_empty()
                {
                    rxui::tooltip(
                        cx,
                        features,
                        format!("Available features: {}", bin.features.join(", ")),
                    )
                } else {
                    features
                };
                body = body.child(
                    line()
                        .fill_width()
                        .child(small("Features").width(74.))
                        .child(grow(features))
                        .child(
                            toggle("No defaults", opts.no_default_features)
                                .key("cargo-no-defaults")
                                .on_click(cx.listener(|app, _, _| {
                                    let s = app.setup.as_mut().unwrap();
                                    let opts = &mut s.build.as_mut().unwrap().recipe.options;
                                    opts.no_default_features = !opts.no_default_features;
                                    s.error = None;
                                })),
                        )
                        .child(toggle("Locked", opts.locked).key("cargo-locked").on_click(
                            cx.listener(|app, _, _| {
                                let s = app.setup.as_mut().unwrap();
                                let opts = &mut s.build.as_mut().unwrap().recipe.options;
                                opts.locked = !opts.locked;
                                s.error = None;
                            }),
                        )),
                );
            }
            if let Some(fw) = &recipe.polyfw {
                body = body.child(build_choice(
                    cx,
                    "Firmware",
                    fw.firmwares.keys().cloned().collect(),
                    &recipe.name,
                    Recipe::choose,
                ));
                if let Some(f) = fw.firmwares.get(&recipe.name) {
                    body = body.child(build_choice(
                        cx,
                        "Profile",
                        f.artifacts.keys().cloned().collect(),
                        &opts.profile,
                        |r, v| r.options.profile = v,
                    ));
                }
            }
            if !recipe.presets.is_empty() {
                body = body.child(build_choice(
                    cx,
                    "Preset",
                    recipe.presets.keys().cloned().collect(),
                    &recipe.name,
                    Recipe::choose,
                ));
                if let Some(preset) = recipe.presets.get(&recipe.name) {
                    let mut vars = column().fill_width().gap(6.);
                    for (key, var) in &preset.vars {
                        let value = &recipe.vars[key];
                        let choices = var.choices();
                        let name = key.clone();
                        if choices.is_empty() {
                            vars = vars.child(
                                line()
                                    .fill_width()
                                    .child(
                                        small(key.clone())
                                            .width(74.)
                                            .text_overflow(TextOverflow::Ellipsis),
                                    )
                                    .child(grow(
                                        text_input(value.clone())
                                            .key(format!("build-var-{key}"))
                                            .accessibility_label(key.clone())
                                            .on_change(cx.listener(
                                                move |app, e: &TextChangeEvent, _| {
                                                    let s = app.setup.as_mut().unwrap();
                                                    s.build
                                                        .as_mut()
                                                        .unwrap()
                                                        .recipe
                                                        .vars
                                                        .insert(name.clone(), e.value.clone());
                                                    s.error = None;
                                                },
                                            )),
                                    )),
                            );
                        } else {
                            vars =
                                vars.child(build_choice(cx, key, choices, value, move |r, v| {
                                    r.vars.insert(name.clone(), v);
                                }));
                        }
                    }
                    if !preset.vars.is_empty() {
                        body = body.child(vars);
                    }
                }
            }
            if recipe.builder == Some(Builder::Command) {
                body = body.child(
                    line()
                        .fill_width()
                        .child(small("Command").width(74.))
                        .child(grow(self.input(
                            cx,
                            "build-command",
                            "Program and arguments, e.g. make all",
                            |s| &mut s.build.as_mut().unwrap().recipe.command,
                            &recipe.command,
                        ))),
                );
            }
            if recipe.builder == Some(Builder::Command) || recipe.presets.contains_key(&recipe.name)
            {
                body = body.child(
                    line()
                        .fill_width()
                        .child(small("Output ELF").width(74.))
                        .child(grow(self.input(
                            cx,
                            "build-output",
                            if recipe.builder == Some(Builder::Command) {
                                "Path relative to the working directory"
                            } else {
                                "Use preset path"
                            },
                            |s| &mut s.build.as_mut().unwrap().recipe.output,
                            &recipe.output,
                        )))
                        .child(
                            flush_end(quiet("Browse…"), QUIET_INSET)
                                .key("browse-output")
                                .on_click(cx.listener(|app, _, cx| app.choose_output(cx))),
                        ),
                );
            }
            let plan = recipe.plan();
            if let Ok(p) = &plan {
                let argv = shlex::try_join(p.argv.iter().map(String::as_str))
                    .unwrap_or_else(|_| format!("{:?}", p.argv));
                let mut preview = if recipe.builder == Some(Builder::Cargo) && !form.details {
                    String::new()
                } else {
                    argv
                };
                if let Some(path) = p.output() {
                    preview.push_str(&format!("\nELF  {}", path.display()));
                }
                if form.details {
                    preview.push_str(&format!("\nDirectory  {}", p.directory.display()));
                    for (key, value) in &p.environment {
                        preview.push_str(&format!("\n{key}={value}"));
                    }
                }
                if let Some(chip) = &p.chip {
                    if !self.chip.is_empty() && !chip.eq_ignore_ascii_case(&self.chip) {
                        body = body.child(
                            small(format!(
                                "Build targets {chip}. Selected chip stays {}.",
                                self.chip
                            ))
                            .color(C::Danger),
                        );
                    } else {
                        preview.push_str(&format!("\nChip  {chip}"));
                    }
                }
                if let Some(speed) = p.speed_khz {
                    preview.push_str(&format!("\nSuggested SWD clock  {speed} kHz"));
                }
                if !preview.is_empty() {
                    body = body.child(
                        column()
                            .fill_width()
                            .max_height(if form.details { 138. } else { 80. })
                            .scroll_y()
                            .child(mono(preview).selectable(true)),
                    );
                }
            } else if self.error.is_none()
                && recipe.builder.is_some()
                && let Err(e) = &plan
            {
                body = body.child(small(e.clone()));
            }
            if let Some(error) = &self.error {
                body = body.child(
                    column()
                        .fill_width()
                        .max_height(150.)
                        .scroll_y()
                        .child(mono(error.clone()).selectable(true).color(C::Danger)),
                );
            }
            if recipe.builder.is_some() {
                let mut actions = line().fill_width();
                if self.error.is_some() {
                    actions = actions.child(
                        flush_start(quiet("Open ELF…"), QUIET_INSET)
                            .key("build-open-elf")
                            .on_click(cx.listener(|app, _, cx| {
                                app.close_build();
                                app.choose_elf(cx);
                            })),
                    );
                }
                if plan.is_ok() {
                    actions = actions.child(
                        flush_start(
                            quiet(if form.details {
                                "Hide details"
                            } else {
                                "Build details"
                            }),
                            if self.error.is_some() {
                                0.
                            } else {
                                QUIET_INSET
                            },
                        )
                        .key("build-details")
                        .on_click(cx.listener(|app, _, _| {
                            let form = app.setup.as_mut().unwrap().build.as_mut().unwrap();
                            form.details = !form.details;
                        })),
                    );
                }
                if let Some(error) = &self.error {
                    let text = error.clone();
                    actions = actions.child(quiet("Copy error").key("copy-build-error").on_click(
                        cx.listener(move |app, _, cx| {
                            if let Err(e) = cx.write_clipboard_text(&text) {
                                app.setup.as_mut().unwrap().error =
                                    Some(format!("Copy failed: {e}\n{text}"));
                            }
                        }),
                    ));
                }
                body = body.child(
                    actions.child(spacer()).child(
                        button("Build")
                            .key("build-firmware")
                            .disabled(plan.is_err())
                            .on_click(cx.listener(|app, _, cx| app.build_firmware(cx))),
                    ),
                );
            }
        }
        modal(body.max_height(570.).scroll_y())
            .key("build-dialog")
            .width(604.)
            .accessibility_label("Build firmware")
            .on_dismiss(cx.listener(|app, _, _| app.close_build()))
    }
}

fn build_choice(
    cx: Ui<'_, '_>,
    label: &str,
    values: Vec<String>,
    current: &str,
    set: impl Fn(&mut Recipe, String) + 'static,
) -> Element {
    let selected = values.iter().position(|v| v == current);
    let mut select = select_keyed(cx, ("build-choice", label))
        .accessibility_label(label.to_owned())
        .options(values.iter().enumerate().map(|(i, v)| choice(i, v.clone())))
        .on_change(cx.listener(move |app, e: &ChoiceEvent, _| {
            if let Key::Integer(i) = e.key
                && let Some(value) = values.get(i as usize)
            {
                let s = app.setup.as_mut().unwrap();
                set(&mut s.build.as_mut().unwrap().recipe, value.clone());
                s.error = None;
            }
        }));
    if let Some(i) = selected {
        select = select.selected(i);
    }
    line()
        .fill_width()
        .child(
            small(label.to_owned())
                .width(74.)
                .text_overflow(TextOverflow::Ellipsis),
        )
        .child(grow(select.into_element()))
}
