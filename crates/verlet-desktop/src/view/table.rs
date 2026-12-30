use super::{Desk, Panel, Panels, Tab, Ui, WatchAction, WatchEvent, status};
use crate::model::Index;
use rxui::{Align, Icon, Key, Value, theme as C};
use verlet_ui::style::{line, mono, quiet, small, toggle};
use web_time::Duration;

impl Tab {
    pub(super) fn panel_id(&self) -> usize {
        self.work.charts.document.dock.id()
    }
}

impl Desk {
    pub(super) fn live_panel(&self, id: usize) -> Option<&Tab> {
        self.tabs
            .get(self.current)
            .filter(|t| self.board_is_live() && t.panel_id() == id)
    }

    pub(crate) fn page_table(&self, ui: &mut Ui<'_, Self>) {
        let Some(tab) = self.tabs.get(self.current) else {
            return;
        };
        let sheet = &tab.sheet;
        let scroll = tab.panel_scroll(ui, "symbol-table", &sheet.scroll, |t, h| t.sheet.scroll = h);
        let id = tab.panel_id();
        let enabled = self.editing.contains_key(&tab.work.id) && tab.connected;
        let busy = sheet.pending.is_some();
        ui.column()
            .fill()
            .padding(8.)
            .gap(5.)
            .on_key_capture(|_, e, cx| {
                if e.is_repeat && e.key == Key::Enter {
                    cx.prevent_default();
                    cx.stop_propagation();
                }
            })
            .show(|ui| {
                line(ui).fill_width().gap(4.).show(|ui| {
                    toggle(ui, "Allow editing", enabled)
                        .key("table-allow")
                        .disabled(!tab.connected || tab.work.session.viewer())
                        .on_click(move |d, cx| {
                            if d.live_panel(id).is_some() {
                                d.toggle_editing();
                                cx.notify();
                            }
                        });
                    small(ui, if busy { "Pending…" } else { "" });
                    ui.spacer();
                    quiet(ui, "Fill").key("table-fill").on_click(|d, cx| {
                        d.change_panels(Panels::table_only);
                        cx.notify();
                    });
                });
                if !enabled {
                    small(
                        ui,
                        if tab.work.session.viewer() {
                            "Viewer · read only"
                        } else if !tab.connected {
                            "Disconnected"
                        } else {
                            "Read only · turn on Allow editing to write"
                        },
                    );
                }
                let query = ui.keep(("table-add", id), || Value::new(sheet.query.clone()));
                query.set(sheet.query.clone());
                ui.text_input(&query)
                    .key("table-add")
                    .fill_width()
                    .placeholder("Add symbol or capability")
                    .disabled(!tab.connected || busy)
                    .on_propose(move |d, text, cx| {
                        if d.live_panel(id).is_some() {
                            query.set(text.clone());
                            d.active().complete_table(text);
                            cx.notify();
                        }
                    })
                    .on_submit(move |d, cx| {
                        if d.live_panel(id).is_some() {
                            d.table_add(0, cx);
                            cx.notify();
                        }
                    });
                if let Some(e) = &sheet.error {
                    small(ui, e.clone()).wrap().color(C::WARNING);
                }
                let pane = tab
                    .work
                    .charts
                    .document
                    .dock
                    .width(Panel::Table)
                    .unwrap_or(800.);
                let narrow = pane < 460.;
                let wide = pane >= 720.;
                let gap = if narrow { 4. } else { 12. };
                let width = if narrow { 79. } else { 132. };
                ui.scroll().fill().scroll_handle(&scroll).show(|ui| {
                    ui.column().fill_width().gap(3.).show(|ui| {
                        for (n, c) in sheet.choices.iter().enumerate() {
                            quiet(ui, c.name().to_owned())
                                .fill_width()
                                .text_align(Align::Start)
                                .on_click(move |d, cx| {
                                    if d.live_panel(id).is_some() {
                                        d.table_add(n, cx);
                                        cx.notify();
                                    }
                                });
                        }
                        line(ui).gap(gap).fill_width().show(|ui| {
                            small(ui, "Name").fill_width();
                            small(ui, "Value").width(width);
                            small(ui, "Type").width(46.);
                            if wide {
                                small(ui, "Unit").width(66.);
                                small(ui, "Status").width(188.);
                            }
                            if !narrow {
                                ui.block().width(90.);
                            }
                        });
                        for (pos, r) in tab.work.rows.iter().enumerate() {
                            let i = r.node;
                            let node = &tab.work.nodes[i];
                            let Some(signal) = &node.signal else { continue };
                            let desc = &signal.descriptor;
                            let problem = tab.destination(i).err();
                            let controls = |ui: &mut Ui<'_, Desk>| {
                                line(ui).gap(0.).width(90.).show(|ui| {
                                    for (icon, title, delta) in [
                                        (Icon::CHEVRON_UP, "up", -1isize),
                                        (Icon::CHEVRON_DOWN, "down", 1),
                                    ] {
                                        let target = pos
                                            .checked_add_signed(delta)
                                            .filter(|&n| n < tab.work.rows.len());
                                        ui.icon_button(icon, title)
                                            .width(30.)
                                            .height(26.)
                                            .key(format!("table-{title}-{i}"))
                                            .accessibility_label(format!(
                                                "Move {} {title}",
                                                node.path
                                            ))
                                            .tab_stop(false)
                                            .disabled(target.is_none() || busy)
                                            .on_click(move |d, cx| {
                                                if let Some(n) = target
                                                    && let Some(t) = d.live_panel(id)
                                                    && t.work
                                                        .rows
                                                        .get(pos)
                                                        .is_some_and(|r| r.node == i)
                                                    && n < t.work.rows.len()
                                                    && t.sheet.pending.is_none()
                                                {
                                                    d.active().work.rows.swap(pos, n);
                                                    cx.notify();
                                                }
                                            });
                                    }
                                    ui.icon_button(Icon::X, "Remove")
                                        .width(30.)
                                        .height(26.)
                                        .key(format!("table-remove-{i}"))
                                        .accessibility_label(format!("Remove {}", node.path))
                                        .tab_stop(false)
                                        .disabled(busy)
                                        .on_click(move |d, cx| {
                                            if d.live_panel(id).is_some_and(|t| {
                                                t.sheet.pending.is_none() && t.work.row(i).is_some()
                                            }) {
                                                d.request_watch_action(WatchAction::Remove(i), cx);
                                                cx.notify();
                                            }
                                        });
                                });
                            };
                            let info = |ui: &mut Ui<'_, Desk>| {
                                let info = line(ui).gap(5.);
                                let info = if wide {
                                    info.width(188.)
                                } else {
                                    info.fill_width()
                                };
                                info.show(|ui| {
                                    if narrow {
                                        controls(ui);
                                    }
                                    if enabled
                                        && sheet.results.get(&i).is_some_and(|r| r.undo.is_some())
                                    {
                                        quiet(ui, "Undo")
                                            .key(format!("table-undo-{i}"))
                                            .tab_stop(false)
                                            .disabled(busy)
                                            .on_click(move |d, cx| {
                                                if d.live_panel(id).is_some() {
                                                    d.submit_cell(i, true, cx);
                                                    cx.notify();
                                                }
                                            });
                                    }
                                    ui.part(move |d, ui| {
                                        let Some(t) = d.live_panel(id) else { return };
                                        let Some(row) = t.work.row(i) else { return };
                                        row.revision.get();
                                        if row.running() && t.connected {
                                            super::session::second_clock(ui);
                                        }
                                        let node = &t.work.nodes[i];
                                        let stale = !t.connected
                                            || !row.running()
                                            || node.stale.is_some()
                                            || row.updated.is_none_or(|time| {
                                                time.elapsed()
                                                    > Duration::from_millis(
                                                        2500 / u64::from(
                                                            row.options.rate_hz.max(1),
                                                        )
                                                        .min(5),
                                                    )
                                            });
                                        let missing = !matches!(
                                            row.live.events.last(),
                                            Some(WatchEvent::Sample(_))
                                        );
                                        let mut messages = vec![];
                                        if !wide
                                            && let Some(unit) = node
                                                .signal
                                                .as_ref()
                                                .and_then(|s| s.descriptor.unit.as_ref())
                                        {
                                            messages.push(unit.to_string());
                                        }
                                        if missing {
                                            messages.push(status(row));
                                        } else if stale {
                                            messages.push("Stale".into());
                                        }
                                        if enabled && let Err(e) = t.destination(i) {
                                            messages.push(e);
                                        }
                                        if let Some(result) = t.sheet.results.get(&i) {
                                            messages.push(result.message.clone());
                                        }
                                        let text = messages.join(" · ");
                                        if wide || !text.is_empty() {
                                            small(ui, text.clone())
                                                .color(if stale || missing {
                                                    C::WARNING
                                                } else {
                                                    C::TEXT_MUTED
                                                })
                                                .fill_width()
                                                .ellipsis(rxui::Ellipsis::End)
                                                .tooltip(text);
                                        }
                                    });
                                });
                            };
                            line(ui)
                                .fill_width()
                                .gap(gap)
                                .key(format!("table-row-{i}"))
                                .show(|ui| {
                                    mono(ui, node.path.clone())
                                        .fill_width()
                                        .ellipsis(rxui::Ellipsis::End)
                                        .tooltip(node.path.clone());
                                    ui.part(move |d, ui| {
                                        d.table_value(
                                            ui,
                                            id,
                                            i,
                                            width,
                                            enabled && problem.is_none(),
                                        )
                                    });
                                    small(ui, desc.ty.to_string()).width(46.);
                                    if wide {
                                        small(
                                            ui,
                                            desc.unit
                                                .as_ref()
                                                .map(ToString::to_string)
                                                .unwrap_or_default(),
                                        )
                                        .width(66.);
                                        info(ui);
                                    }
                                    if !narrow {
                                        controls(ui);
                                    }
                                });
                            if !wide {
                                info(ui);
                            }
                            ui.block().fill_width().height(1.).background(C::DIVIDER);
                        }
                    });
                });
            });
    }

    fn table_value(&self, ui: &mut Ui<'_, Self>, id: usize, i: Index, width: f32, editable: bool) {
        let Some(t) = self.live_panel(id) else { return };
        let Some(r) = t.work.row(i) else { return };
        r.revision.get();
        let value = match r.live.events.last() {
            Some(WatchEvent::Sample(s)) => s.value.to_string(),
            _ => "—".into(),
        };
        let Some(permit) = self.editing.get(&t.work.id).filter(|_| editable) else {
            mono(ui, value).width(width).ellipsis(rxui::Ellipsis::End);
            return;
        };
        let target = crate::parameters::table::CellTarget::new(t, i, permit);
        let captured = target.clone();
        let valid = move |d: &Desk| {
            d.live_panel(id).is_some_and(|t| {
                d.editing
                    .get(&t.work.id)
                    .is_some_and(|permit| captured.matches(t, i, permit))
                    && t.destination(i).is_ok()
            })
        };
        let accept = valid.clone();
        let ready = valid.clone();
        let pos = t.work.rows.iter().position(|r| r.node == i).unwrap();
        let text = ui.keep((id, i), || Value::new(String::new()));
        text.set(
            t.sheet
                .draft
                .as_ref()
                .filter(|(n, _)| *n == i)
                .map(|(_, v)| v.clone())
                .unwrap_or_default(),
        );
        ui.text_input(&text)
            .reference(&t.sheet.focus[pos])
            .placeholder(&value)
            .key(format!("table-value-{i}"))
            .width(width)
            .accessibility_label(format!("Edit {}", t.work.nodes[i].path))
            .on_propose(move |d, v, _| {
                if accept(d) {
                    text.set(v.clone());
                    d.active().sheet.propose(i, v, target.clone());
                }
            })
            .on_focus(move |d, focus, cx| {
                if !focus
                    && d.live_panel(id)
                        .is_some_and(|t| t.sheet.draft.as_ref().is_some_and(|(n, _)| *n == i))
                {
                    d.active().sheet.blur(i);
                    cx.notify();
                }
            })
            // Enter that confirms an input method's text never writes.
            .on_submit(move |d, cx| {
                if ready(d) {
                    d.submit_cell(i, false, cx);
                    cx.notify();
                }
            })
            .on_key_capture(move |d, e, cx| {
                if !valid(d) {
                    return;
                }
                match e.key {
                    Key::Escape => d.active().sheet.blur(i),
                    Key::Tab => {
                        let t = d.active();
                        t.sheet.blur(i);
                        let mut rows = t
                            .work
                            .rows
                            .iter()
                            .enumerate()
                            .filter(|(_, r)| t.destination(r.node).is_ok());
                        let next = if e.modifiers.shift {
                            rows.rfind(|(n, _)| *n < pos)
                        } else {
                            rows.find(|(n, _)| *n > pos)
                        };
                        let Some((n, _)) = next else {
                            cx.notify();
                            return;
                        };
                        cx.focus(&t.sheet.focus[n]);
                    }
                    _ => return,
                }
                cx.prevent_default();
                cx.stop_propagation();
                cx.notify();
            });
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{finish, frame, key, panel};
    use rxui::Find;
    use std::sync::Arc;
    use verlet_core::Value;

    #[test]
    #[ignore = "requires a GPU adapter and system fonts"]
    fn native_table_add_edit_verify_and_undo() {
        let runtime = Arc::new(verlet_core::Runtime::new());
        let session = crate::open_tuning(&runtime).unwrap();
        let desk = Desk::new(
            runtime,
            crate::reader::Pump::new(|| true).unwrap(),
            Some(session),
        )
        .unwrap();
        let size = [960, 640];
        let mut ui = crate::tests::rendered(desk, size.map(|v| v as f32));

        panel(&mut ui, Panel::Table);
        ui.click(Find::key("table-fill"));
        ui.click(Find::key("table-add"));
        ui.write("motor.config");
        key(&mut ui, Key::Enter);
        ui.read(|d| {
            let sheet = &d.tabs[0].sheet;
            assert!(
                sheet.query.is_empty() && sheet.error.is_none(),
                "query {:?}, error {:?}",
                sheet.query,
                sheet.error
            );
        });
        let i = ui.read(|d| {
            d.tabs[0]
                .work
                .rows
                .iter()
                .find(|r| d.tabs[0].work.nodes[r.node].path == "motor.config.kp")
                .expect("motor.config expands into kp and ki")
                .node
        });
        let cell = format!("table-value-{i}");
        assert!(!ui.has(Find::key(cell.clone())));
        ui.click(Find::key("table-allow"));
        let gain = |d: &Desk| {
            let Value::Record(fields) = d.tabs[0]
                .work
                .session
                .local()
                .read_fresh(&"motor.config".parse().unwrap())
                .unwrap()
                .value
            else {
                panic!()
            };
            fields["kp"].clone()
        };
        ui.click(Find::key(cell.clone()));
        ui.write("1.2");
        ui.click(Find::key("table-add"));
        assert!(ui.read(|d| d.tabs[0].sheet.draft.is_none()));
        assert_eq!(ui.read(gain), Value::F32(0.5));
        ui.click(Find::key(cell.clone()));
        ui.write("2");
        key(&mut ui, Key::Escape);
        assert!(ui.read(|d| d.tabs[0].sheet.draft.is_none()));
        key(&mut ui, Key::Tab);
        ui.write("3");
        ui.read(|d| {
            let t = &d.tabs[0];
            let (next, _) = t.sheet.draft.as_ref().unwrap();
            assert_eq!(t.work.nodes[*next].path, "motor.config.ki");
        });
        ui.click(Find::key(cell));
        ui.write("1.8");
        let mut repeat = rxui::KeyEvent::from(Key::Enter);
        repeat.is_repeat = true;
        ui.key(repeat);
        ui.compose("9");
        ui.key(Key::Enter);
        finish(&mut ui);
        assert_eq!(ui.read(gain), Value::F32(0.5));
        ui.compose("");
        assert!(ui.read(|d| d.tabs[0].sheet.pending.is_none()));
        key(&mut ui, Key::Enter);
        finish(&mut ui);
        assert_eq!(ui.read(gain), Value::F32(1.8));
        assert_eq!(
            ui.read(|d| d.tabs[0].sheet.results[&i].message.clone()),
            "Verified"
        );
        ui.update(|d, cx| {
            cx.notify();
            crate::tests::until(d, |w| {
                matches!(w.row(i).unwrap().live.events.last(),
                        Some(WatchEvent::Sample(s)) if s.value == Value::F32(1.8))
            })
        });
        frame(&mut ui, "symbol-table", size);
        ui.click(Find::key(format!("table-undo-{i}")));
        finish(&mut ui);
        assert_eq!(ui.read(gain), Value::F32(0.5));
        ui.click(Find::key(format!("table-down-{i}")));
        assert_eq!(ui.read(|d| d.tabs[0].work.rows.last().unwrap().node), i);
        ui.click(Find::key(format!("table-remove-{i}")));
        assert!(ui.read(|d| d.tabs[0].work.row(i).is_none()));
    }
}
