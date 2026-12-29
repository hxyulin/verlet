use super::*;
use crate::{hardware::build::Form, shell};
use verlet_core::build::{Builder, Recipe};

fn row(ui: &mut FormUi<'_>, label: &str, controls: impl FnOnce(&mut FormUi<'_>)) {
    line(ui).fill_width().show(|ui| {
        small(ui, label.to_owned())
            .width(74.)
            .ellipsis(Ellipsis::End);
        controls(ui);
    });
}
fn recipe(s: &mut Setup) -> &mut Recipe {
    &mut s.build.as_mut().unwrap().recipe
}

impl Setup {
    pub(super) fn build_buttons(&self, ui: &mut FormUi<'_>) {
        line(ui).show(|ui| {
            if let Some(image) = &self.image {
                let path = image.path.clone();
                quiet(ui, "Reload ELF")
                    .key("reload-elf")
                    .on_click(move |d, cx| {
                        d.load_elf(path.clone(), cx);
                        cx.notify();
                    });
            }
            if shell::builds() {
                quiet(ui, "Build…")
                    .key("open-build")
                    .accessibility_label("Build firmware")
                    .on_click(|d, cx| {
                        d.open_build();
                        cx.notify();
                    });
            }
        });
    }
    pub(super) fn build_dialog(&self, ui: &mut FormUi<'_>, form: &Form) {
        let r = &form.recipe;
        let busy = form.running.is_some();
        ui.scroll()
            .raised()
            .padding(14.)
            .gap(10.)
            .key("build-dialog")
            .width(604.)
            .max_height(570.)
            .accessibility_label("Build firmware")
            .show(|ui| {
                header(ui, |ui| {
                    heading(ui, "Build firmware");
                    ui.spacer();
                    quiet(ui, if busy { "Cancel" } else { "Back" })
                        .margin_right(-13.)
                        .key("close-build")
                        .on_click(|d, cx| {
                            d.close_build();
                            cx.notify();
                        });
                });
                if self.picker.is_some() {
                    small(ui, "Choosing a file or folder…");
                    return;
                }
                if busy {
                    small(
                        ui,
                        if r.plan().is_ok() {
                            "Building firmware…"
                        } else {
                            "Reading project…"
                        },
                    );
                    return;
                }
                line(ui).fill_width().show(|ui| {
                    small(
                        ui,
                        if r.dir.as_os_str().is_empty() {
                            "Choose a trusted folder. Build tools can run project code.".to_string()
                        } else {
                            r.dir.display().to_string()
                        },
                    )
                    .selectable()
                    .fill_width();
                    quiet(ui, "Choose folder…")
                        .margin_right(-13.)
                        .key("choose-project")
                        .on_click(|d, cx| {
                            d.choose_project(cx);
                            cx.notify();
                        });
                });
                if let Some(builder) = r.builder {
                    row(ui, "Builder", |ui| {
                        let builders = select(&Value::new(builder))
                            .options(r.builders.iter().map(|b| (*b, b.label())))
                            .on_propose(ui, |d, b, cx| {
                                if let Some(form) = d.setup.as_ref().and_then(|s| s.build.as_ref())
                                {
                                    d.read_project(form.recipe.dir.clone(), Some(b), cx);
                                    cx.notify();
                                }
                            });
                        ui.add(builders)
                            .key("builder")
                            .accessibility_label("Builder")
                            .fill_width();
                        quiet(ui, "Refresh")
                            .margin_right(-13.)
                            .key("refresh-project")
                            .on_click(|d, cx| {
                                if let Some(form) = d.setup.as_ref().and_then(|s| s.build.as_ref())
                                {
                                    d.read_project(
                                        form.recipe.dir.clone(),
                                        form.recipe.builder,
                                        cx,
                                    );
                                    cx.notify();
                                }
                            });
                    });
                }
                if !r.binaries.is_empty() {
                    cargo_options(ui, r);
                }
                if let Some(fw) = &r.polyfw {
                    build_choice(
                        ui,
                        "Firmware",
                        fw.firmwares.keys().cloned().collect(),
                        &r.name,
                        Recipe::choose,
                    );
                    if let Some(f) = fw.firmwares.get(&r.name) {
                        build_choice(
                            ui,
                            "Profile",
                            f.artifacts.keys().cloned().collect(),
                            &r.options.profile,
                            |r, v| r.options.profile = v,
                        );
                    }
                }
                if !r.presets.is_empty() {
                    build_choice(
                        ui,
                        "Preset",
                        r.presets.keys().cloned().collect(),
                        &r.name,
                        Recipe::choose,
                    );
                    if let Some(preset) = r.presets.get(&r.name)
                        && !preset.vars.is_empty()
                    {
                        ui.column().fill_width().gap(6.).show(|ui| {
                            for (key, var) in &preset.vars {
                                let value = &r.vars[key];
                                let choices = var.choices();
                                let name = key.clone();
                                if choices.is_empty() {
                                    row(ui, key, |ui| {
                                        input(
                                            ui,
                                            format!("build-var-{key}"),
                                            key,
                                            value,
                                            move |s, v| {
                                                recipe(s).vars.insert(name.clone(), v);
                                            },
                                        )
                                        .fill_width();
                                    });
                                } else {
                                    build_choice(ui, key, choices, value, move |r, v| {
                                        r.vars.insert(name.clone(), v);
                                    });
                                }
                            }
                        });
                    }
                }
                if r.builder == Some(Builder::Command) {
                    row(ui, "Command", |ui| {
                        input(
                            ui,
                            "build-command",
                            "Program and arguments, e.g. make all",
                            &r.command,
                            |s, v| recipe(s).command = v,
                        )
                        .fill_width();
                    });
                }
                if r.builder == Some(Builder::Command) || r.presets.contains_key(&r.name) {
                    row(ui, "Output ELF", |ui| {
                        input(
                            ui,
                            "build-output",
                            if r.builder == Some(Builder::Command) {
                                "Path relative to the working directory"
                            } else {
                                "Use preset path"
                            },
                            &r.output,
                            |s, v| recipe(s).output = v,
                        )
                        .fill_width();
                        quiet(ui, "Browse…")
                            .margin_right(-13.)
                            .key("browse-output")
                            .on_click(|d, cx| {
                                d.choose_output(cx);
                                cx.notify();
                            });
                    });
                }
                ui.part(|d, ui| {
                    if let Some(s) = &d.setup
                        && let Some(form) = &s.build
                    {
                        s.edits.get();
                        s.preview(ui, form);
                    }
                });
            });
    }
    fn preview(&self, ui: &mut FormUi<'_>, form: &Form) {
        let recipe = &form.recipe;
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
                    small(
                        ui,
                        format!("Build targets {chip}. Selected chip stays {}.", self.chip),
                    )
                    .color(C::DANGER);
                } else {
                    preview.push_str(&format!("\nChip  {chip}"));
                }
            }
            if let Some(speed) = p.speed_khz {
                preview.push_str(&format!("\nSuggested SWD clock  {speed} kHz"));
            }
            if !preview.is_empty() {
                ui.scroll()
                    .fill_width()
                    .max_height(if form.details { 138. } else { 80. })
                    .show(|ui| {
                        mono(ui, preview).selectable();
                    });
            }
        } else if self.error.is_none()
            && recipe.builder.is_some()
            && let Err(e) = &plan
        {
            small(ui, e.clone());
        }
        if let Some(error) = &self.error {
            ui.scroll().fill_width().max_height(150.).show(|ui| {
                mono(ui, error.clone()).selectable().color(C::DANGER);
            });
        }
        if recipe.builder.is_none() {
            return;
        }
        line(ui).fill_width().show(|ui| {
            if self.error.is_some() {
                quiet(ui, "Open ELF…")
                    .margin_left(-13.)
                    .key("build-open-elf")
                    .on_click(|d, cx| {
                        d.close_build();
                        d.choose_elf(cx);
                        cx.notify();
                    });
            }
            if plan.is_ok() {
                quiet(
                    ui,
                    if form.details {
                        "Hide details"
                    } else {
                        "Build details"
                    },
                )
                .margin_left(if self.error.is_some() { 0. } else { -13. })
                .key("build-details")
                .on_click(change(|s| {
                    if let Some(form) = &mut s.build {
                        form.details = !form.details;
                    }
                }));
            }
            if let Some(text) = self.error.clone() {
                quiet(ui, "Copy error")
                    .key("copy-build-error")
                    .on_click(move |d, cx| {
                        if !cx.write_clipboard(&text)
                            && let Some(s) = &mut d.setup
                        {
                            s.error = Some(format!("Copy failed\n{text}"));
                            cx.notify();
                        }
                    });
            }
            ui.spacer();
            ui.button("Build")
                .key("build-firmware")
                .disabled(plan.is_err())
                .on_click(|d, cx| {
                    d.build_firmware(cx);
                    cx.notify();
                });
        });
    }
}
fn cargo_options(ui: &mut FormUi<'_>, r: &Recipe) {
    let opts = &r.options;
    row(ui, "Binary", |ui| {
        let bins = select(&Value::new(r.selected))
            .options(
                r.binaries
                    .iter()
                    .enumerate()
                    .map(|(i, b)| (Some(i), format!("{} / {}", b.package, b.bin))),
            )
            .on_propose(ui, |d, i, cx| {
                if let Some(s) = &mut d.setup {
                    recipe(s).selected = i;
                    s.error = None;
                    cx.notify();
                }
            });
        ui.add(bins)
            .key("cargo-bin")
            .accessibility_label("Package and binary")
            .fill_width();
    });
    if let Some(bin) = r.binary()
        && !bin.required_features.is_empty()
    {
        small(
            ui,
            format!("Requires features: {}", bin.required_features.join(", ")),
        );
    }
    row(ui, "Profile", |ui| {
        input(ui, "cargo-profile", "dev", &opts.profile, |s, v| {
            recipe(s).options.profile = v
        })
        .width(112.);
        small(ui, "Target");
        input(
            ui,
            "cargo-triple",
            "Project target",
            &opts.triple,
            |s, v| recipe(s).options.triple = v,
        )
        .fill_width();
    });
    row(ui, "Features", |ui| {
        let features = input(
            ui,
            "cargo-features",
            "Comma-separated features",
            &opts.features,
            |s, v| recipe(s).options.features = v,
        )
        .fill_width();
        if let Some(bin) = r.binary()
            && !bin.features.is_empty()
        {
            features.tooltip(format!("Available features: {}", bin.features.join(", ")));
        }
        toggle(ui, "No defaults", opts.no_default_features)
            .key("cargo-no-defaults")
            .on_click(change(|s| {
                let opts = &mut recipe(s).options;
                opts.no_default_features = !opts.no_default_features;
                s.error = None;
            }));
        toggle(ui, "Locked", opts.locked)
            .key("cargo-locked")
            .on_click(change(|s| {
                let opts = &mut recipe(s).options;
                opts.locked = !opts.locked;
                s.error = None;
            }));
    });
}
fn build_choice(
    ui: &mut FormUi<'_>,
    label: &str,
    values: Vec<String>,
    current: &str,
    set: impl Fn(&mut Recipe, String) + 'static,
) {
    row(ui, label, |ui| {
        let choices = select(&Value::new(current.to_owned()))
            .options(values.into_iter().map(|v| (v.clone(), v)))
            .on_propose(ui, move |d, v, cx| {
                if let Some(s) = &mut d.setup {
                    set(recipe(s), v);
                    s.error = None;
                    cx.notify();
                }
            });
        ui.add(choices)
            .key(("build-choice", label))
            .accessibility_label(label.to_owned())
            .fill_width();
    });
}
