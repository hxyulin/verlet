//! Shared ELF tree for the live sidebar, selection review and explicit rebinding.
use super::{Desk, Picker, Tab, Ui};
use crate::{
    charts::ChartId,
    hardware::{
        Action, Setup,
        browser::{PAGE, Pick},
    },
};
use rxui::{ElementRef, Icon, Key, ListValue, Role, Value, controls::select, theme as C};
use verlet_ui::style::{heading, line, mono, quiet, small, toggle};

const HEIGHT: f32 = 26.;

impl Setup {
    pub(super) fn symbol_panel(&self, ui: &mut Ui<'_, Desk>, tab: &Tab, focus: &ElementRef) {
        ui.column().fill().padding(super::browser::EDGE).gap(6.).background(C::SURFACE).show(|ui| {
            quiet(ui, "Back to signals").leading_icon(Icon::ARROW_LEFT).key("show-capabilities").on_click(|d, cx| {
                d.active().show_symbols = false;
                cx.notify();
            });
            line(ui).fill_width().gap(4.).show(|ui| {
                if let Some(image) = &self.image {
                    small(ui, image.label())
                        .fill_width()
                        .ellipsis(rxui::Ellipsis::End)
                        .tooltip(image.path.display().to_string());
                } else {
                    ui.spacer();
                }
                quiet(ui, "Raw address…").key("raw-address").padding_x(3.).on_click(|d, cx| {
                    d.add_signal();
                    if let Some(s) = &mut d.setup {
                        s.manual = true;
                    }
                    cx.notify();
                });
            });
            self.symbol_tree(ui, Some(focus));
            if let Some(e) = &self.error {
                small(ui, e.clone()).wrap().color(C::DANGER);
            }
            let n = self.browser.picks.len();
            let id = tab.panel_id();
            let bar = rxui::controls::toolbar(|bar| {
                bar.content(ui.content(move |d, ui| {
                    let Some(tab) = d.live_panel(id) else { return };
                    line(ui).gap(1.).show(|ui| {
                        for (label, key, action) in [("Watch", "symbols-watch", Action::Watch), ("Plot", "symbols-plot", Action::Plot(None))] {
                            ui.button(format!("{label} {n}")).key(key).disabled(n == 0).on_click(move |d, cx| {
                                if d.live_panel(id).is_some() {
                                    d.apply_symbols(action, cx);
                                    d.watch_changed();
                                    cx.notify();
                                }
                            });
                        }
                        tab.plot_menu(ui, Picker::Symbols, n == 0, false);
                    });
                }));
                let review = move |d: &mut Desk, cx: &mut rxui::Cx<'_, Desk>| {
                    if d.live_panel(id).is_none() {
                        return;
                    }
                    let t = d.active();
                    if let Some(mut s) = t.symbols.take() {
                        s.browser.charts = t.work.charts.list().iter().map(|c| (c.id, c.name())).collect();
                        d.setup = Some(s);
                        cx.notify();
                    }
                };
                bar.content_or(
                    ui.content(move |_, ui| {
                        quiet(ui, "Options…")
                            .key("review-symbols")
                            .padding_x(6.)
                            .disabled(n == 0)
                            .tooltip("Edit names, units, rates and chart placement, or enable a RAM edit.")
                            .on_click(review);
                    }),
                    rxui::MenuItem::new("Options…").disabled(n == 0).on_click(ui, review),
                );
            });
            ui.add(bar).fill_width().key("symbol-actions").accessibility_label("Checked symbols");
        });
    }

    pub(crate) fn symbol_tree(&self, ui: &mut Ui<'_, Desk>, focus: Option<&ElementRef>) {
        let b = &self.browser;
        let page = &b.page;
        let panel = focus.is_some();
        let body = ui.column().fill_width().gap(4.);
        let body = if panel { body.fill_height() } else { body };
        body.show(|ui| {
            let query = ui.keep("find-field", || Value::new(self.query.clone()));
            query.set(self.query.clone());
            let input = ui
                .text_input(&query)
                .placeholder("Find symbol or field")
                .accessibility_label("Find symbol or field")
                .on_submit(|d, cx| {
                    let scope = d.picker_mut().and_then(|s| s.browser.page.scope);
                    d.search_symbols(0, true, scope, cx);
                    cx.notify();
                })
                .on_propose(move |d, v, cx| {
                    if let Some(s) = d.picker_mut() {
                        if s.query == v {
                            return;
                        }
                        query.set(v.clone());
                        s.query = v;
                        let (members, scope) = (s.browser.page.members, s.browser.page.scope);
                        d.search_symbols(0, members, scope, cx);
                        cx.notify();
                    }
                })
                .key("find-field")
                .fill_width();
            if let Some(focus) = focus {
                input.reference(focus);
            }
            line(ui).fill_width().gap(3.).show(|ui| {
                toggle(ui, "Roots", !page.members)
                    .key("roots")
                    .tooltip("Search top-level variables. Expand one to see its fields.")
                    .on_click(|d, cx| {
                        d.search_symbols(0, false, None, cx);
                        cx.notify();
                    });
                toggle(ui, "Fields", page.members && page.scope.is_none())
                    .key("members")
                    .tooltip("Search fields across the ELF. Press Enter in the search box to switch here.")
                    .on_click(|d, cx| {
                        d.search_symbols(0, true, None, cx);
                        cx.notify();
                    });
                if let Some(id) = b.focused().map(|n| n.id).or(page.scope) {
                    toggle(ui, "Branch", page.scope.is_some())
                        .key("branch")
                        .tooltip("Search only within the focused branch.")
                        .on_click(move |d, cx| {
                            d.search_symbols(0, true, Some(id), cx);
                            cx.notify();
                        });
                }
            });
            let start = page.start;
            if !page.members && (start > 0 || page.more) {
                line(ui).fill_width().show(|ui| {
                    quiet(ui, "‹").accessibility_label("Previous roots").disabled(start == 0).on_click(move |d, cx| {
                        d.search_symbols(start.saturating_sub(PAGE), false, None, cx);
                        cx.notify();
                    });
                    small(ui, format!("{} – {}", start + 1, start + page.rows.iter().filter(|r| r.depth == 0).count()));
                    quiet(ui, "›").accessibility_label("Next roots").disabled(!page.more).on_click(move |d, cx| {
                        d.search_symbols(start + PAGE, false, None, cx);
                        cx.notify();
                    });
                });
            }
            let area = ui.column().fill_width();
            let area = if panel { area.fill_height() } else { area.height(166.) };
            area.show(|ui| {
                if b.search.is_some() {
                    small(ui, "Searching…");
                    return;
                }
                if page.rows.is_empty() {
                    small(
                        ui,
                        if page.members {
                            "No matching fields"
                        } else {
                            "No matching roots. Press Enter to search fields."
                        },
                    ).wrap();
                    return;
                }
                let len = page.rows.len();
                let rows = ui.keep(("symbol-tree", len), || ListValue::from((0..len).collect::<Vec<_>>()));
                ui.list(&rows, HEIGHT, move |ui| {
                    ui.part(move |d, row, ui| {
                        let s = if panel {
                            d.tabs.get(d.current).and_then(|t| t.symbols.as_ref())
                        } else {
                            d.setup.as_ref()
                        };
                        if let Some(s) = s {
                            s.symbol_row(ui, **row, panel);
                        }
                    });
                })
                .fill()
                .scroll_handle(&self.scroll)
                .focusable(true)
                .key("symbol-tree")
                .accessibility_role(Role::Tree)
                .accessibility_label("ELF symbols")
                .accessibility_description(if self.rebind.is_some() {
                    "Use arrow keys to navigate and Space to choose a field."
                } else {
                    "Use arrow keys to navigate, Space to check a field and Shift-Space to select a range."
                })
                .on_key_capture(|app, e, cx| {
                    let Some(s) = app.picker_mut() else { return };
                    let b = &mut s.browser;
                    let len = b.page.rows.len();
                    if len == 0 {
                        return;
                    }
                    let i = b.focus.unwrap_or(0).min(len - 1);
                    match e.key {
                        Key::Down => b.focus = Some(if b.focus.is_none() { 0 } else { (i + 1).min(len - 1) }),
                        Key::Up => b.focus = Some(i.saturating_sub(1)),
                        Key::Left if !b.page.rows[i].expanded => {
                            let depth = b.page.rows[i].depth;
                            b.focus = Some((0..i).rev().find(|&j| b.page.rows[j].depth < depth).unwrap_or(i));
                        }
                        Key::Right if b.page.rows[i].expanded => b.focus = Some((i + 1).min(len - 1)),
                        Key::Left | Key::Right if b.page.rows[i].branch => s.click_symbol(i, false),
                        Key::Enter => b.focus = Some(i),
                        Key::Char(' ') if !e.is_repeat => s.click_symbol(i, e.modifiers.shift),
                        _ => return,
                    }
                    s.reveal_symbol(s.browser.focus.unwrap_or(0), 1);
                    cx.prevent_default();
                    cx.stop_propagation();
                    cx.notify();
                });
            });
            if let Some(n) = b.focused() {
                small(ui, n.detail.clone()).selectable().ellipsis(rxui::Ellipsis::End).tooltip(n.detail.clone());
                if let Some((start, count)) = n.range
                    && count > PAGE
                {
                    line(ui).fill_width().gap(4.).show(|ui| {
                        for (label, action, pos) in [("‹", "Previous elements", start.saturating_sub(PAGE)), ("›", "Next elements", start.saturating_add(PAGE))] {
                            quiet(ui, label).accessibility_label(action).disabled(pos == start || pos >= count).on_click(move |d, cx| {
                                d.jump_symbol(Some(pos));
                                cx.notify();
                            });
                        }
                        let jump = ui.keep("jump-index", || Value::new(b.jump.clone()));
                        jump.set(b.jump.clone());
                        ui.text_input(&jump)
                            .fill_width()
                            .placeholder(&format!("0…{}", count - 1))
                            .accessibility_label("Jump to index")
                            .on_propose(move |d, v, _| {
                                if let Some(s) = d.picker_mut() {
                                    jump.set(v.clone());
                                    s.browser.jump = v;
                                }
                            })
                            .on_submit(|d, cx| {
                                d.jump_symbol(None);
                                cx.notify();
                            })
                            .key("jump-index");
                    });
                }
            }
            if page.members {
                small(
                    ui,
                    if page.scope.is_some() {
                        "Root only · Arrays over 64 skipped"
                    } else {
                        "All roots · Arrays over 64 skipped"
                    },
                ).wrap();
            }
        });
    }

    fn reveal_symbol(&self, i: usize, lines: usize) {
        let [x, y] = self.scroll.offset();
        let h = f64::from(self.scroll.area_size()[1]);
        let top = i as f64 * f64::from(HEIGHT);
        let bottom = top + lines as f64 * f64::from(HEIGHT);
        self.scroll.set_offset([x, y.max(bottom - h).min(top)]);
    }

    fn symbol_row(&self, ui: &mut Ui<'_, Desk>, i: usize, panel: bool) {
        let b = &self.browser;
        let Some(n) = b.page.rows.get(i) else { return };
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
        ui.column()
            .key(format!("{}:{:?}", n.id, n.path))
            .fill_width()
            .show(|ui| {
                let row = line(ui)
                    .pressable()
                    .key(format!("field-{i}"))
                    .accessibility_role(Role::TreeItem)
                    .accessibility_label(n.field.as_ref().map_or(&n.label, |f| &f.full).clone())
                    .accessibility_level((n.depth + 1) as u32)
                    .accessibility_selected(b.focus == Some(i))
                    .accessibility_active(b.focus == Some(i))
                    .fill_width()
                    .height(HEIGHT - 1.)
                    .padding_x(4.)
                    .gap(4.)
                    .padding_left(4. + (n.depth.min(6) * 10) as f32)
                    .tooltip(n.detail.clone())
                    .on_pointer_down_capture(|d, e, _| {
                        if let Some(s) = d.picker_mut() {
                            s.browser.shift = e.modifiers.shift;
                        }
                    })
                    .on_click(move |d, cx| {
                        if let Some(s) = d.picker_mut() {
                            let shift = std::mem::take(&mut s.browser.shift);
                            s.click_symbol(i, shift);
                            cx.notify();
                        }
                    });
                let row = if n.branch {
                    row.accessibility_expanded(n.expanded)
                } else if n.field.is_some() {
                    row.accessibility_checked(checked)
                } else {
                    row
                };
                let row = if b.focus == Some(i) {
                    row.background(C::ROW_SELECTED_INACTIVE)
                } else {
                    row
                };
                row.show(|ui| {
                    small(ui, mark).width(13.).color(if checked {
                        C::SUCCESS
                    } else {
                        C::TEXT_MUTED
                    });
                    mono(ui, n.label.clone())
                        .fill_width()
                        .ellipsis(rxui::Ellipsis::End);
                    small(ui, n.ty.clone())
                        .max_width(if panel { 50. } else { 108. })
                        .ellipsis(rxui::Ellipsis::End);
                });
            });
    }

    pub(crate) fn selection(&self, ui: &mut Ui<'_, Desk>) {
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
        ui.column().fill_width().gap(5.).show(|ui| {
            line(ui).fill_width().show(|ui| {
                heading(ui, title);
                ui.spacer();
                self.ram_edit(ui);
                quiet(ui, "Clear").key("clear-fields").on_click(|d, cx| {
                    if let Some(s) = &mut d.setup {
                        s.browser.picks.clear();
                        cx.notify();
                    }
                });
            });
            ui.scroll().fill_width().height(181.).show(|ui| {
                if count == 0 {
                    small(ui, "Check fields to watch or plot.");
                }
                for (i, p) in b.picks.iter().enumerate() {
                    let identity = format!("{}:{:?}", p.field.id, p.field.path);
                    ui.column()
                        .key(&identity)
                        .fill_width()
                        .padding_bottom(5.)
                        .show(|ui| {
                            let text = format!(
                                "{}{}  ·  {}   {:#x}",
                                if p.field.union { "Union · " } else { "" },
                                p.field.display,
                                p.field.read.ty,
                                p.field.read.address
                            );
                            small(ui, text)
                                .ellipsis(rxui::Ellipsis::End)
                                .tooltip(p.field.full.clone());
                            line(ui).fill_width().gap(3.).show(|ui| {
                                let mut input =
                                    |label: &'static str,
                                     value: &str,
                                     get: fn(&mut Pick) -> &mut String,
                                     width: Option<f32>| {
                                        let text = ui.keep((&identity, label), || {
                                            Value::new(value.to_owned())
                                        });
                                        text.set(value.to_owned());
                                        let field = ui
                                            .text_input(&text)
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
                                            .on_propose(move |d, v, cx| {
                                                if let Some(s) = &mut d.setup
                                                    && let Some(p) = s.browser.picks.get_mut(i)
                                                {
                                                    text.set(v.clone());
                                                    *get(p) = v;
                                                    s.error = None;
                                                    cx.notify();
                                                }
                                            })
                                            .key(format!("pick-{label}-{i}"));
                                        if let Some(w) = width {
                                            field.width(w);
                                        } else {
                                            field.fill_width();
                                        }
                                    };
                                input("ID", &p.name, |p| &mut p.name, None);
                                input("Unit", &p.unit, |p| &mut p.unit, Some(65.));
                                input("Hz", &p.rate, |p| &mut p.rate, Some(56.));
                                quiet(ui, "×")
                                    .accessibility_label(format!(
                                        "Remove {} from selection",
                                        p.field.full
                                    ))
                                    .padding_x(4.)
                                    .on_click(move |d, cx| {
                                        if let Some(s) = &mut d.setup
                                            && i < s.browser.picks.len()
                                        {
                                            s.browser.picks.remove(i);
                                            cx.notify();
                                        }
                                    });
                            });
                        });
                }
            });
            let mut groups = std::collections::HashSet::new();
            let charts = b
                .picks
                .iter()
                .filter(|p| p.unit.trim().is_empty() || groups.insert(p.unit.trim()))
                .count();
            line(ui).fill_width().show(|ui| {
                small(ui, "Default Hz");
                let rate = ui.keep("poll-rate", || Value::new(self.rate.clone()));
                rate.set(self.rate.clone());
                ui.text_input(&rate)
                    .accessibility_label("Default rate")
                    .on_propose(move |d, v, _| {
                        if let Some(s) = &mut d.setup {
                            rate.set(v.clone());
                            s.rate = v;
                        }
                    })
                    .key("poll-rate")
                    .width(60.);
                let target = Value::new(b.target.map_or(0, |id| id.0));
                ui.add(
                    select(&target)
                        .option(0, format!("New charts ({charts})"))
                        .options(b.charts.iter().map(|(id, name)| (id.0, name.clone())))
                        .on_propose(ui, |d, n, cx| {
                            if let Some(s) = &mut d.setup {
                                s.browser.target = (n > 0).then_some(ChartId(n));
                                cx.notify();
                            }
                        }),
                )
                .accessibility_label("Plot destination")
                .fill_width();
            });
        });
    }
}
impl Desk {
    fn jump_symbol(&mut self, position: Option<usize>) {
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
            s.reveal_symbol(i, 2);
        }
    }
}
