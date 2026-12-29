use super::*;
use web_time::Duration;

impl Desk {
    pub(super) fn symbol_table(&self, cx: Ui<'_, '_>) -> Element {
        let tab = &self.tabs[self.current];
        let w = &tab.work;
        let sheet = &tab.sheet;
        let enabled = self.editing.contains_key(&w.id) && tab.connected;
        let busy = sheet.pending.is_some();
        let mut body =
            column()
                .fill_width()
                .fill_height()
                .on_key_down_capture(cx.listener(|_, e: &KeyInput, _| {
                    if e.event.repeat && e.event.key == KeyboardKey::Enter {
                        e.prevent_default();
                        e.stop_propagation();
                    }
                }))
                .padding(8.)
                .gap(5.)
                .child(
                    line()
                        .fill_width()
                        .gap(4.)
                        .child(
                            toggle("Allow editing", enabled)
                                .key("table-allow")
                                .disabled(!tab.connected || w.session.viewer())
                                .on_click(cx.listener(|app, _, _| app.toggle_editing())),
                        )
                        .child(spacer())
                        .child(quiet("Fill").key("table-fill").on_click(
                            cx.listener(|app, _, _| app.change_panels(Panels::table_only)),
                        )),
                );
        if !enabled {
            body = body.child(small(if w.session.viewer() {
                "Viewer · read only"
            } else if !tab.connected {
                "Disconnected"
            } else {
                "Read only · turn on Allow editing to write"
            }));
        }
        let search = text_input(sheet.query.clone())
            .key("table-add")
            .fill_width()
            .placeholder("Add symbol or capability")
            .disabled(!tab.connected || busy)
            .on_change(cx.listener(|app, e: &TextChangeEvent, _| {
                app.active().complete_table(e.value.clone())
            }))
            .on_key_down_capture(cx.listener(|app, e: &KeyInput, cx| {
                if e.event.key == KeyboardKey::Enter {
                    if !e.event.repeat {
                        app.table_add(0, cx)
                    }
                    e.prevent_default();
                    e.stop_propagation();
                }
            }));
        body = body.child(search);
        if let Some(e) = &sheet.error {
            body = body.child(small(e.clone()).color(C::Warning))
        }
        if busy {
            body = body.child(small("Pending…"))
        }
        let pane = w.charts.document.dock.width(Panel::Table).unwrap_or(800.);
        let narrow = pane < 460.;
        let wide = pane >= 720.;
        let gap = if narrow { 4. } else { 12. };
        let mut list = column().fill_width().gap(3.);
        for (n, c) in sheet.choices.iter().enumerate() {
            list = list.child(
                quiet(c.name().to_owned())
                    .fill_width()
                    .text_align(TextAlign::Left)
                    .on_click(cx.listener(move |app, _, cx| app.table_add(n, cx))),
            );
        }
        let width = if narrow { 79. } else { 132. };
        let mut header = line()
            .gap(gap)
            .fill_width()
            .child(grow(small("Name")))
            .child(small("Value").width(width))
            .child(small("Type").width(46.));
        if wide {
            header = header
                .child(small("Unit").width(66.))
                .child(small("Status").width(188.));
        }
        if !narrow {
            header = header.child(row().width(90.))
        }
        list = list.child(header);
        for (pos, r) in w.rows.iter().enumerate() {
            let i = r.node;
            let node = &w.nodes[i];
            let Some(signal) = &node.signal else { continue };
            let d = &signal.descriptor;
            let sample = match r.live.events.last() {
                Some(WatchEvent::Sample(s)) => Some(s.value.to_string()),
                _ => None,
            };
            let stale = !tab.connected
                || !r.running()
                || node.stale.is_some()
                || r.updated.is_none_or(|t| {
                    t.elapsed()
                        > Duration::from_millis(2500 / u64::from(r.options.rate_hz.max(1)).min(5))
                });
            let problem = tab.destination(i).err();
            let value = sample.clone().unwrap_or_else(|| "—".into());
            let cell = if enabled && problem.is_none() && !busy {
                let draft = sheet
                    .draft
                    .as_ref()
                    .filter(|(n, _)| *n == i)
                    .map(|(_, v)| v.clone())
                    .unwrap_or_default();
                text_input(draft)
                    .focus_handle(sheet.focus[pos].clone())
                    .placeholder(value)
                    .key(format!("table-value-{i}"))
                    .width(width)
                    .accessibility_label(format!("Edit {}", node.path))
                    .on_change(cx.listener(move |app, e: &TextChangeEvent, _| {
                        app.active().sheet.draft = Some((i, e.value.clone()))
                    }))
                    .on_focus_change(cx.listener(move |app, e: &rxui::FocusEvent, _| {
                        if !e.focused {
                            app.active().sheet.blur(i)
                        }
                    }))
                    .on_key_down_capture(cx.listener(move |app, e: &KeyInput, cx| {
                        match e.event.key {
                            KeyboardKey::Escape => app.active().sheet.blur(i),
                            KeyboardKey::Tab => {
                                let t = app.active();
                                t.sheet.blur(i);
                                let mut rows = t
                                    .work
                                    .rows
                                    .iter()
                                    .enumerate()
                                    .filter(|(_, r)| t.destination(r.node).is_ok());
                                let target = if e.event.modifiers.shift {
                                    rows.rfind(|(n, _)| *n < pos)
                                } else {
                                    rows.find(|(n, _)| *n > pos)
                                };
                                let Some((n, _)) = target else { return };
                                let _ = t.sheet.focus[n].focus(cx);
                            }
                            KeyboardKey::Enter => {
                                if !e.event.repeat {
                                    app.submit_cell(i, false, cx)
                                }
                            }
                            _ => return,
                        }
                        e.prevent_default();
                        e.stop_propagation();
                    }))
            } else {
                mono(value)
                    .width(width)
                    .text_overflow(TextOverflow::Ellipsis)
            };
            let mut controls = line().gap(0.).width(90.);
            for (icon, title, delta) in [
                (Icon::CHEVRON_UP, "up", -1isize),
                (Icon::CHEVRON_DOWN, "down", 1),
            ] {
                let target = pos.checked_add_signed(delta).filter(|&n| n < w.rows.len());
                controls = controls.child(
                    icon_button(icon)
                        .size(30., 26.)
                        .key(format!("table-{title}-{i}"))
                        .accessibility_label(format!("Move {} {title}", node.path))
                        .tab_stop(false)
                        .disabled(target.is_none() || busy)
                        .on_click(cx.listener(move |app, _, _| {
                            if let Some(n) = target {
                                app.active().work.rows.swap(pos, n)
                            }
                        })),
                );
            }
            controls = controls.child(
                icon_button(Icon::X)
                    .size(30., 26.)
                    .key(format!("table-remove-{i}"))
                    .accessibility_label(format!("Remove {}", node.path))
                    .tab_stop(false)
                    .disabled(busy)
                    .on_click(cx.listener(move |app, _, cx| {
                        app.request_watch_action(WatchAction::Remove(i), cx)
                    })),
            );
            let name = rxui::tooltip(
                cx,
                grow(mono(node.path.clone()).text_overflow(TextOverflow::Ellipsis)),
                node.path.clone(),
            );
            let mut cells = line()
                .fill_width()
                .gap(gap)
                .child(name)
                .child(cell)
                .child(small(d.ty.to_string()).width(46.));
            let mut info = line().gap(5.);
            let mut messages = vec![];
            if wide {
                cells = cells.child(
                    small(d.unit.as_ref().map(ToString::to_string).unwrap_or_default()).width(66.),
                );
            } else if let Some(u) = &d.unit {
                messages.push(u.to_string())
            }
            if sample.is_none() {
                messages.push(status(r))
            } else if stale {
                messages.push("Stale".into())
            }
            if enabled && let Some(reason) = problem {
                messages.push(reason)
            }
            if let Some(result) = sheet.results.get(&i) {
                messages.push(result.message.clone());
                if enabled && result.undo.is_some() {
                    info = info.child(
                        quiet("Undo")
                            .key(format!("table-undo-{i}"))
                            .tab_stop(false)
                            .disabled(busy)
                            .on_click(cx.listener(move |app, _, cx| app.submit_cell(i, true, cx))),
                    );
                }
            }
            let color = if stale || sample.is_none() {
                C::Warning
            } else {
                C::TextMuted
            };
            let text = messages.join(" · ");
            let status = grow(small(text.clone()).color(color));
            if wide {
                info = info.width(188.).child(rxui::tooltip(
                    cx,
                    status.text_overflow(TextOverflow::Ellipsis),
                    text,
                ));
                cells = cells.child(info).child(controls);
                list = list.child(cells.key(format!("table-row-{i}")));
            } else {
                if narrow {
                    info = info.child(controls);
                } else {
                    cells = cells.child(controls);
                }
                list = list.child(cells.key(format!("table-row-{i}")));
                if !messages.is_empty() || narrow {
                    list = list.child(info.fill_width().child(status));
                }
            }
            list = list.child(row().fill_width().height(1.).background(C::Divider));
        }
        body.child(grow(column().fill_width().scroll_y()).child(list))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{finish, frame, key, panel};
    use rxui::{TestUi, TextInputEvent::Insert, drawing::GraphicsContext};
    use std::sync::Arc;
    use verlet_core::Value;

    #[test]
    #[ignore = "requires a GPU adapter and system fonts"]
    fn native_table_add_edit_verify_and_undo() {
        let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
        let runtime = Arc::new(verlet_core::Runtime::new());
        let session = crate::open_tuning(&runtime).unwrap();
        let desk = Desk::new(
            runtime,
            crate::reader::Pump::new(|| true).unwrap(),
            Some(session),
        )
        .unwrap();
        let size = [960, 640];
        let mut ui = TestUi::new(&graphics, size, desk).unwrap();
        ui.runtime()
            .configure_tasks(
                Arc::new(rxui::ThreadPoolExecutor::new(1, 1).unwrap()),
                || {},
            )
            .unwrap();
        ui.painter_mut().fonts_mut().load_system_fonts();
        panel(&mut ui, Panel::Table);
        assert!(ui.click("table-fill").unwrap());
        assert!(ui.click("table-add").unwrap());
        ui.text_input(Insert("motor.config".into())).unwrap();
        key(&mut ui, KeyboardKey::Enter);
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
        assert!(ui.element(cell.clone()).unwrap().is_none());
        assert!(ui.click("table-allow").unwrap());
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
        assert!(ui.click(cell.clone()).unwrap());
        ui.text_input(Insert("1.2".into())).unwrap();
        assert!(ui.click("table-add").unwrap());
        assert!(ui.read(|d| d.tabs[0].sheet.draft.is_none()));
        assert_eq!(ui.read(gain), Value::F32(0.5));
        assert!(ui.click(cell.clone()).unwrap());
        ui.text_input(Insert("2".into())).unwrap();
        key(&mut ui, KeyboardKey::Escape);
        assert!(ui.read(|d| d.tabs[0].sheet.draft.is_none()));
        key(&mut ui, KeyboardKey::Tab);
        ui.text_input(Insert("3".into())).unwrap();
        ui.read(|d| {
            let t = &d.tabs[0];
            let (next, _) = t.sheet.draft.as_ref().unwrap();
            assert_eq!(t.work.nodes[*next].path, "motor.config.ki");
        });
        assert!(ui.click(cell).unwrap());
        ui.text_input(Insert("1.8".into())).unwrap();
        ui.key(rxui::KeyEvent {
            key: KeyboardKey::Enter,
            physical_key: Default::default(),
            pressed: true,
            repeat: true,
            modifiers: Default::default(),
        })
        .unwrap();
        assert!(ui.read(|d| d.tabs[0].sheet.pending.is_none()));
        key(&mut ui, KeyboardKey::Enter);
        finish(&mut ui);
        assert_eq!(ui.read(gain), Value::F32(1.8));
        assert_eq!(
            ui.read(|d| d.tabs[0].sheet.results[&i].message.clone()),
            "Verified"
        );
        let root = ui.entity().clone();
        ui.runtime().update(|cx| {
            root.update(cx, |d, _| {
                crate::tests::until(d, |w| {
                    matches!(w.row(i).unwrap().live.events.last(),
                        Some(WatchEvent::Sample(s)) if s.value == Value::F32(1.8))
                })
            })
        });
        frame(&mut ui, "symbol-table", size);
        assert!(ui.click(format!("table-undo-{i}")).unwrap());
        finish(&mut ui);
        assert_eq!(ui.read(gain), Value::F32(0.5));
        assert!(ui.click(format!("table-down-{i}")).unwrap());
        assert_eq!(ui.read(|d| d.tabs[0].work.rows.last().unwrap().node), i);
        assert!(ui.click(format!("table-remove-{i}")).unwrap());
        assert!(ui.read(|d| d.tabs[0].work.row(i).is_none()));
    }
}
