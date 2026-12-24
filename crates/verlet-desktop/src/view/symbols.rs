//! Shared ELF tree for the live sidebar, selection review and explicit rebinding.
use super::{
    C, Desk, Picker, Tab, Ui, grow, heading, line, mono, panel, quiet, small, spacer, toggle,
};
use crate::{
    charts::ChartId,
    hardware::{
        Action, Setup,
        browser::{PAGE, Pick},
    },
};
use rxui::{
    AccessibilityHandle, ChoiceEvent, Element, FocusHandle, IntoElement, Key, KeyInput,
    KeyboardKey, PointerInput, SemanticRole, TextChangeEvent, TextOverflow, button, choice, column,
    select_keyed, text_input, virtual_list,
};

const HEIGHT: f32 = 26.;

impl Setup {
    pub(super) fn symbol_panel(
        &self,
        cx: Ui<'_, '_>,
        tab: &Tab,
        modes: Element,
        focus: FocusHandle,
    ) -> Element {
        // The outer panel clips. Padding inside it leaves room for focus rings.
        let mut pane = column()
            .fill_width()
            .fill_height()
            .min_height(0.)
            .padding(super::browser::EDGE)
            .gap(6.)
            .child(modes);
        let mut source = line().fill_width().gap(4.);
        source = match &self.image {
            Some(image) => source.child(grow(rxui::tooltip(
                cx,
                small(image.label()).text_overflow(TextOverflow::Ellipsis),
                image.path.display().to_string(),
            ))),
            None => source.child(spacer()),
        };
        pane = pane.child(
            source.child(
                quiet("Raw address…")
                    .key("raw-address")
                    .padding_x(3.)
                    .on_click(cx.listener(|app, _, _| {
                        app.add_signal();
                        app.setup.as_mut().unwrap().manual = true;
                    })),
            ),
        );
        pane = pane.child(self.symbol_tree(cx, Some(focus)));
        if let Some(e) = &self.error {
            pane = pane.child(small(e.clone()).color(C::Danger));
        }
        let n = self.browser.picks.len();
        let apply = |label: &str, key: &'static str, action: Action| {
            button(format!("{label} {n}"))
                .key(key)
                .disabled(n == 0)
                .on_click(cx.listener(move |app, _, _| {
                    if app.apply_symbols(action) && matches!(action, Action::Plot(_)) {
                        app.show_chart_page();
                    }
                }))
        };
        pane = pane.child(
            rxui::toolbar()
                .key("symbol-actions")
                .accessibility_label("Checked symbols")
                .child(apply("Watch", "symbols-watch", Action::Watch))
                .child(
                    line()
                        .gap(1.)
                        .flex_shrink(0.)
                        .child(apply("Plot", "symbols-plot", Action::Plot(None)))
                        .child(
                            tab.plot_menu(
                                cx,
                                Picker::Symbols,
                                super::picker::arrow()
                                    .accessibility_label(format!(
                                        "Choose a chart for {}",
                                        verlet_ui::style::count(n as u64, "field")
                                    ))
                                    .disabled(n == 0),
                                || self.plot_sources(&tab.work),
                            ),
                        ),
                )
                .child(spacer())
                .child(rxui::tooltip(
                    cx,
                    quiet("Options…")
                        .key("review-symbols")
                        .padding_x(6.)
                        .disabled(n == 0)
                        .on_click(cx.listener(|app, _, _| {
                            let tab = app.active();
                            if let Some(mut s) = tab.symbols.take() {
                                s.browser.charts = tab
                                    .work
                                    .charts
                                    .list()
                                    .iter()
                                    .map(|c| (c.id, c.name()))
                                    .collect();
                                app.setup = Some(s);
                            }
                        })),
                    "Edit names, units, rates and chart placement, or enable a RAM edit.",
                ))
                .overflow_menu(cx),
        );
        panel().background(C::Surface).child(pane)
    }

    pub(super) fn symbol_tree(&self, cx: Ui<'_, '_>, focus: Option<FocusHandle>) -> Element {
        let b = &self.browser;
        let page = &b.page;
        let panel = focus.is_some();
        let mut query = text_input(self.query.clone())
            .placeholder("Find symbol or field")
            .accessibility_label("Find symbol or field")
            .on_submit(cx.listener(|app, _, cx| {
                let scope = app.picker_mut().and_then(|s| s.browser.page.scope);
                app.search_symbols(0, true, scope, cx);
            }))
            .on_change(cx.listener(|app, e: &TextChangeEvent, cx| {
                if let Some(s) = app.picker_mut() {
                    s.query = e.value.clone();
                    let scope = s.browser.page.scope;
                    let fields = s.browser.page.members;
                    app.search_symbols(0, fields, scope, cx);
                }
            }))
            .key("find-field")
            .fill_width();
        if let Some(focus) = focus {
            query = query.focus_handle(focus);
        }
        let mut body = column().fill_width().min_height(0.).gap(4.).child(query);
        let mut controls = line()
            .fill_width()
            .gap(3.)
            .child(rxui::tooltip(
                cx,
                toggle("Roots", !page.members)
                    .key("roots")
                    .on_click(cx.listener(|app, _, cx| app.search_symbols(0, false, None, cx))),
                "Search top-level variables. Expand one to see its fields.",
            ))
            .child(rxui::tooltip(
                cx,
                toggle("Fields", page.members && page.scope.is_none())
                    .key("members")
                    .on_click(cx.listener(|app, _, cx| app.search_symbols(0, true, None, cx))),
                "Search fields across the ELF. Press Enter in the search box to switch here.",
            ));
        if let Some(id) = b.focused().map(|n| n.id).or(page.scope) {
            controls = controls.child(rxui::tooltip(
                cx,
                toggle("Branch", page.scope.is_some())
                    .key("branch")
                    .on_click(
                        cx.listener(move |app, _, cx| app.search_symbols(0, true, Some(id), cx)),
                    ),
                "Search only within the focused branch.",
            ));
        }
        body = body.child(controls);
        let start = page.start;
        if !page.members && (start > 0 || page.more) {
            body = body.child(
                line()
                    .fill_width()
                    .child(
                        quiet("‹")
                            .accessibility_label("Previous roots")
                            .disabled(start == 0)
                            .on_click(cx.listener(move |app, _, cx| {
                                app.search_symbols(start.saturating_sub(PAGE), false, None, cx)
                            })),
                    )
                    .child(small(format!(
                        "{} – {}",
                        start + 1,
                        start + page.rows.iter().filter(|r| r.depth == 0).count()
                    )))
                    .child(
                        quiet("›")
                            .accessibility_label("Next roots")
                            .disabled(!page.more)
                            .on_click(cx.listener(move |app, _, cx| {
                                app.search_symbols(start + PAGE, false, None, cx)
                            })),
                    ),
            );
        }
        let rows = &page.rows;
        let active = AccessibilityHandle::new();
        let list = virtual_list(rows.len(), HEIGHT, &self.scroll, cx, |i| {
            let n = &rows[i];
            let checked = n.field.as_ref().is_some_and(|f| b.index(f).is_some());
            let mark = if n.branch {
                if n.expanded { "⌄" } else { "›" }
            } else if checked {
                "✓"
            } else if n.field.is_some() {
                "□"
            } else {
                "–"
            };
            let entry = line()
                .fill_width()
                .gap(4.)
                .padding_left((n.depth.min(6) * 10) as f32)
                .child(small(mark).width(13.).color(if checked {
                    C::Success
                } else {
                    C::TextMuted
                }))
                .child(grow(
                    mono(n.label.clone()).text_overflow(TextOverflow::Ellipsis),
                ))
                .child(
                    small(n.ty.clone())
                        .max_width(if panel { 50. } else { 108. })
                        .text_overflow(TextOverflow::Ellipsis),
                );
            let mut row = button(entry)
                .variant(rxui::ButtonVariant::Quiet)
                .key(format!("field-{i}"))
                .accessibility_role(SemanticRole::TreeItem)
                .accessibility_label(n.field.as_ref().map_or(&n.label, |f| &f.full).clone())
                .accessibility_level(n.depth + 1)
                // AccessKit maps a tree item click to Select. Selection tracks
                // keyboard focus independently of the checked leaves.
                .accessibility_selected(b.focus == Some(i))
                .on_semantic_action(cx.listener(move |app, _, _| {
                    if let Some(s) = app.picker_mut() {
                        s.click_symbol(i, false);
                    }
                }))
                .fill_width()
                .height(HEIGHT - 1.)
                .padding_x(4.)
                .on_pointer_down_capture(cx.listener(|app, e: &PointerInput, _| {
                    if let Some(s) = app.picker_mut() {
                        s.browser.shift = e.modifiers.shift;
                    }
                }))
                .on_click(cx.listener(move |app, _, _| {
                    if let Some(s) = app.picker_mut() {
                        let shift = std::mem::take(&mut s.browser.shift);
                        s.click_symbol(i, shift)
                    }
                }));
            if n.branch {
                row = row.accessibility_expanded(n.expanded);
            } else if n.field.is_some() {
                row = row.accessibility_checked(checked);
            }
            if b.focus == Some(i) {
                row = row
                    .background(C::RowSelectedInactive)
                    .accessibility_handle(active.clone());
            }
            // A different field can occupy this slot after filtering or expansion.
            rxui::tooltip(cx, row, n.detail.clone()).key(format!("{}:{:?}", n.id, n.path))
        })
        .fill_width()
        .fill_height()
        .into_element()
        .focusable(true)
        .key("symbol-tree")
        .accessibility_role(SemanticRole::Tree)
        .accessibility_label("ELF symbols")
        .accessibility_active_descendant(active)
        .accessibility_description(if self.rebind.is_some() {
            "Use arrow keys to navigate and Space to choose a field."
        } else {
            "Use arrow keys to navigate, Space to check a field and Shift-Space to select a range."
        })
        .on_key_down_capture(cx.listener(|app, e: &KeyInput, cx| {
            let Some(s) = app.picker_mut() else { return };
            let b = &mut s.browser;
            let len = b.page.rows.len();
            if len == 0 {
                return;
            }
            let i = b.focus.unwrap_or(0).min(len - 1);
            match e.event.key {
                KeyboardKey::ArrowDown => {
                    b.focus = Some(if b.focus.is_none() {
                        0
                    } else {
                        (i + 1).min(len - 1)
                    })
                }
                KeyboardKey::ArrowUp => b.focus = Some(i.saturating_sub(1)),
                KeyboardKey::ArrowLeft if !b.page.rows[i].expanded => {
                    let depth = b.page.rows[i].depth;
                    b.focus = Some(
                        (0..i)
                            .rev()
                            .find(|&j| b.page.rows[j].depth < depth)
                            .unwrap_or(i),
                    );
                }
                KeyboardKey::ArrowRight if b.page.rows[i].expanded => {
                    b.focus = Some((i + 1).min(len - 1))
                }
                KeyboardKey::ArrowLeft | KeyboardKey::ArrowRight if b.page.rows[i].branch => {
                    s.click_symbol(i, false)
                }
                KeyboardKey::Enter => b.focus = Some(i),
                KeyboardKey::Space if !e.event.repeat => s.click_symbol(i, e.event.modifiers.shift),
                _ => return,
            }
            let _ = s
                .scroll
                .reveal_span(cx, s.browser.focus.unwrap_or(0) as f32 * HEIGHT, HEIGHT);
            e.prevent_default();
            e.stop_propagation();
        }));
        let list = if b.search.is_some() {
            small("Searching…")
        } else if rows.is_empty() {
            small(if page.members {
                "No matching fields"
            } else {
                "No matching roots. Press Enter to search fields."
            })
        } else {
            list
        };
        body = body.child(if panel { grow(list) } else { list.height(166.) });
        if let Some(n) = b.focused() {
            body = body.child(rxui::tooltip(
                cx,
                small(n.detail.clone())
                    .selectable(true)
                    .text_overflow(TextOverflow::Ellipsis),
                n.detail.clone(),
            ));
            if let Some((start, count)) = n.range
                && count > PAGE
            {
                let mut nav = line().fill_width().gap(4.);
                for (label, action, pos) in [
                    ("‹", "Previous elements", start.saturating_sub(PAGE)),
                    ("›", "Next elements", start.saturating_add(PAGE)),
                ] {
                    nav = nav.child(
                        quiet(label)
                            .accessibility_label(action)
                            .disabled(pos == start || pos >= count)
                            .on_click(
                                cx.listener(move |app, _, cx| app.jump_symbol(Some(pos), cx)),
                            ),
                    );
                }
                body = body.child(
                    nav.child(grow(
                        text_input(b.jump.clone())
                            .placeholder(format!("0…{}", count - 1))
                            .accessibility_label("Jump to index")
                            .on_change(cx.listener(|app, e: &TextChangeEvent, _| {
                                if let Some(s) = app.picker_mut() {
                                    s.browser.jump = e.value.clone()
                                }
                            }))
                            .on_submit(cx.listener(|app, _, cx| app.jump_symbol(None, cx)))
                            .key("jump-index"),
                    )),
                );
            }
        }
        if page.members {
            body = body.child(small(if page.scope.is_some() {
                "Root only · Arrays over 64 skipped"
            } else {
                "All roots · Arrays over 64 skipped"
            }));
        }
        if panel { grow(body) } else { body }
    }

    pub(super) fn selection(&self, cx: Ui<'_, '_>) -> Element {
        let b = &self.browser;
        let count = b.picks.len();
        let hidden = b
            .picks
            .iter()
            .filter(|p| {
                !b.page.rows.iter().any(|n| {
                    n.field
                        .as_ref()
                        .is_some_and(|f| f.id == p.field.id && f.path == p.field.path)
                })
            })
            .count();
        let title = if hidden > 0 {
            format!("{count} selected · {hidden} hidden")
        } else {
            format!("{count} selected")
        };
        let mut body = column().fill_width().gap(5.).child(
            line()
                .fill_width()
                .child(heading(title))
                .child(spacer())
                .children(self.ram_edit(cx))
                .child(
                    crate::view::flush_end(quiet("Clear"), crate::view::QUIET_INSET)
                        .key("clear-fields")
                        .on_click(cx.listener(|app, _, _| {
                            app.setup.as_mut().unwrap().browser.picks.clear()
                        })),
                ),
        );
        let mut list = column().fill_width().gap(5.).height(181.).scroll_y();
        if count == 0 {
            list = list.child(small("Check fields to watch or plot."));
        }
        for (i, p) in b.picks.iter().enumerate() {
            let input = |label: &'static str, value: &str, get: fn(&mut Pick) -> &mut String| {
                text_input(value.to_owned())
                    .placeholder(label)
                    .accessibility_label(format!(
                        "{} for {}",
                        if label == "Hz" {
                            "Rate in hertz"
                        } else {
                            label
                        },
                        p.field.full
                    ))
                    .on_change(cx.listener(move |app, e: &TextChangeEvent, _| {
                        let setup = app.setup.as_mut().unwrap();
                        if let Some(p) = setup.browser.picks.get_mut(i) {
                            *get(p) = e.value.clone();
                        }
                        setup.error = None;
                    }))
                    .key(format!("pick-{label}-{i}"))
            };
            let text = format!(
                "{}{}  ·  {}   {:#x}",
                if p.field.union { "Union · " } else { "" },
                p.field.display,
                p.field.read.ty,
                p.field.read.address
            );
            list = list.child(
                column()
                    .key(format!("{}:{:?}", p.field.id, p.field.path))
                    .fill_width()
                    .flex_shrink(0.)
                    .child(rxui::tooltip(
                        cx,
                        small(text).text_overflow(TextOverflow::Ellipsis),
                        p.field.full.clone(),
                    ))
                    .child(
                        line()
                            .fill_width()
                            .gap(3.)
                            .child(grow(input("ID", &p.name, |p| &mut p.name)))
                            .child(input("Unit", &p.unit, |p| &mut p.unit).width(65.))
                            .child(input("Hz", &p.rate, |p| &mut p.rate).width(56.))
                            .child(
                                quiet("×")
                                    .accessibility_label(format!(
                                        "Remove {} from selection",
                                        p.field.full
                                    ))
                                    .padding_x(4.)
                                    .on_click(cx.listener(move |app, _, _| {
                                        app.setup.as_mut().unwrap().browser.picks.remove(i);
                                    })),
                            ),
                    ),
            );
        }
        let mut groups = std::collections::HashSet::new();
        let charts = b
            .picks
            .iter()
            .filter(|p| p.unit.trim().is_empty() || groups.insert(p.unit.trim()))
            .count();
        let target = select_keyed(cx, "chart-target")
            .accessibility_label("Plot destination")
            .option(choice(0usize, format!("New charts ({charts})")))
            .options(b.charts.iter().map(|(id, name)| choice(id.0, name.clone())))
            .selected(b.target.map_or(0, |id| id.0))
            .on_change(cx.listener(|app, e: &ChoiceEvent, _| {
                if let Key::Integer(n) = e.key {
                    app.setup.as_mut().unwrap().browser.target =
                        (n > 0).then_some(ChartId(n as usize));
                }
            }));
        body = body.child(list).child(
            line()
                .fill_width()
                .child(small("Default Hz"))
                .child(
                    text_input(self.rate.clone())
                        .accessibility_label("Default rate")
                        .on_change(cx.listener(|app, e: &TextChangeEvent, _| {
                            app.setup.as_mut().unwrap().rate = e.value.clone()
                        }))
                        .key("poll-rate")
                        .width(60.),
                )
                .child(grow(target.into_element())),
        );
        body
    }
}

impl Desk {
    fn jump_symbol(&mut self, position: Option<usize>, cx: &mut rxui::Context<'_, Self>) {
        let Some(s) = self.picker_mut() else { return };
        let Some(i) = s.browser.focus else { return };
        let Some(pos) = position.or_else(|| s.browser.jump.parse().ok()) else {
            s.error = Some("Enter an index".into());
            return;
        };
        s.error = s
            .browser
            .expand(s.image.as_ref().unwrap(), i, Some(pos))
            .err();
        if s.error.is_none() {
            let _ = s.scroll.reveal_span(cx, i as f32 * HEIGHT, 2. * HEIGHT);
        }
    }
}
