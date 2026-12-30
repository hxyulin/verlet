use super::*;
use crate::docking::Panel;
use rxui::{ScrollAxes, ScrollHandle, controls::select};
#[cfg(test)]
thread_local! { static STACK_RUNS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

impl Desk {
    pub(super) fn display_board(&self) -> Board<'_> {
        match self.chart_board() {
            Board::Live(w) => {
                if !w.frozen {
                    self.readings.get();
                }
                Board::Live(w)
            }
            Board::Replay(p, _) => Board::Replay(p, p.playhead()),
        }
    }
    pub(crate) fn plot_tools(&self, ui: &mut Ui<'_, Self>) {
        if self.board().is_none() {
            return;
        }
        let board = self.chart_board();
        let book = board.charts();
        let guided = board.lesson().is_some();
        // A shared strip needs room for two full tabs, including both close buttons.
        // Keep the toolbar scrollable when a narrow split cannot fit both.
        let dock = &book.document.dock;
        let weight = if dock.siblings(Panel::Analysis).next().is_some() {
            let strip = dock.width(Panel::Analysis).unwrap_or_default();
            (strip / 200. - 1.).clamp(1.5, 3.5)
        } else {
            3.5
        };
        let toolbar = ui.keep("chart-tools", ScrollHandle::new);
        let width = toolbar.area_size()[0];
        // Leave room for the optional third page and the active measurement control.
        let compact = width
            < if cfg!(feature = "experimental-model") {
                490.
            } else {
                440.
            };
        ui.scroll()
            .axes(ScrollAxes::Horizontal)
            .height(36.)
            .key("chart-toolbar")
            .fill_width_weight(weight)
            .scroll_handle(&toolbar)
            .show(|ui| {
                line(ui)
                    .height(36.)
                    .min_width(width)
                    .padding_x(if width < 570. { 4. } else { 10. })
                    .gap(if width < 570. { 2. } else { 3. })
                    .show(|ui| {
                        let short = width
                            < if cfg!(feature = "experimental-model") {
                                360.
                            } else {
                                315.
                            };
                        for (name, page, icon) in [
                            ("Charts", Page::Charts, *style::CHART),
                            ("States", Page::States, *style::SIGNAL),
                            ("Model", Page::Model, Icon::LAYOUT_GRID),
                        ] {
                            if page != Page::Model || cfg!(feature = "experimental-model") {
                                let button = if short {
                                    toggle(ui, "", book.page == page)
                                        .leading_icon(icon)
                                        .padding_x(0.)
                                        .width(26.)
                                        .accessibility_label(name)
                                        .tooltip(name)
                                } else {
                                    toggle(ui, name, book.page == page).padding_x(if compact {
                                        5.
                                    } else {
                                        9.
                                    })
                                };
                                button
                                    .inert(guided)
                                    .opacity(dim(guided))
                                    .key(format!("page-{}", name.to_lowercase()))
                                    .on_click(move |app, cx| {
                                        app.turn_page(page);
                                        cx.notify();
                                    });
                            }
                        }
                        ui.spacer();
                        let icons = width < 570.;
                        if book.page == Page::Charts
                            && let Some(clock) = board.shared_clock()
                        {
                            if icons {
                                let text = format!("{clock} clock");
                                ui.icon(*style::CLOCK)
                                    .size(13.)
                                    .accessibility_label(text.clone())
                                    .tooltip(text);
                            } else {
                                clock_tag(ui, clock);
                            }
                        }
                        if let Board::Live(w) = board {
                            let spans = [1000000, 2000000, 5000000, 10000000];
                            let name = |us: u64| {
                                if us >= 1_000_000 {
                                    format!("{} s", chart::tick(us as f64 / 1e6))
                                } else {
                                    format!("{} ms", us / 1000)
                                }
                            };
                            let mut range = select(Value::new(w.span))
                                .options(spans.map(|span| (span, name(span))));
                            if !spans.contains(&w.span) {
                                range = range.option(w.span, name(w.span));
                            }
                            let range = range.on_propose(ui, |app: &mut Desk, span, cx| {
                                let w = &mut app.active().work;
                                w.span = span;
                                w.host_offset = 0;
                                w.target_offset = 0;
                                cx.notify();
                            });
                            ui.add(range)
                                .width(if compact { 64. } else { 76. })
                                .margin_left(4.)
                                .key("time-window")
                                .accessibility_label("Time window")
                                .inert(guided)
                                .opacity(dim(guided));
                            let (name, icon) = if w.frozen {
                                ("Live", Icon::PLAY)
                            } else {
                                ("Freeze", Icon::PAUSE)
                            };
                            let row = ui
                                .row()
                                .inert(!w.allows(Control::Freeze))
                                .opacity(dim(!w.allows(Control::Freeze)));
                            let row = if let Some(l) = board.lesson() {
                                row.reference(&l.anchors.freeze)
                            } else {
                                row
                            };
                            row.show(|ui| {
                                let button = if compact {
                                    ui.icon_button(icon, name).tooltip(name)
                                } else {
                                    quiet(ui, name).leading_icon(icon)
                                };
                                let button = button.key("freeze").on_click(|app, cx| {
                                    app.toggle_freeze();
                                    app.guide_progress
                                        .set(app.guide_progress.get().wrapping_add(1));
                                    cx.notify();
                                });
                                let button = if w.frozen { button.primary() } else { button };
                                if let Some(l) = board.lesson() {
                                    button.reference(&l.freeze);
                                }
                            });
                        }
                        if let Board::Live(w) = board
                            && book.page == Page::States
                            && !board.state_signals().0.is_empty()
                        {
                            let adding = w.charts.states.adding;
                            quiet(
                                ui,
                                if adding {
                                    "Back to timeline"
                                } else {
                                    "+ State"
                                },
                            )
                            .key("add-state")
                            .on_click(on(|b| b.states.adding = !b.states.adding));
                        }
                        if book.page == Page::Charts {
                            let measuring = book.selection.is_some();
                            let button = if icons && (!measuring || compact) {
                                let label = if measuring { "Done" } else { "Measure" };
                                let button = ui.icon_button(*style::MEASURE, label).tooltip(label);
                                if measuring { button.primary() } else { button }
                            } else {
                                quiet(ui, if measuring { "Done" } else { "Measure" })
                                    .leading_icon(*style::MEASURE)
                                    .padding_x(5.)
                            };
                            button
                                .inert(guided)
                                .opacity(dim(guided))
                                .key("measure")
                                .disabled(!measuring && book.list().is_empty())
                                .on_click(move |app, cx| {
                                    if measuring {
                                        app.charts().selection = None;
                                    } else {
                                        app.start_measure(None, None);
                                    }
                                    cx.notify();
                                });
                            ui.icon_button(Icon::ROTATE_CCW, "Undo chart edit")
                                .inert(guided)
                                .opacity(dim(guided))
                                .key("undo-chart")
                                .disabled(!book.can_undo())
                                .on_click(|app, cx| {
                                    app.charts().undo();
                                    if app.media.selected.is_some() {
                                        app.playback().release_hidden();
                                    }
                                    cx.notify();
                                });
                            book.trace_drag
                                .add_button(
                                    (if compact {
                                        ui.icon_button(Icon::PLUS, "+ Chart")
                                    } else {
                                        quiet(ui, "+ Chart").padding_x(5.)
                                    })
                                    .key("add-chart")
                                    .inert(guided)
                                    .opacity(dim(guided)),
                                )
                                .on_click(on(|b| b.open_menu(Menu::Add(None))));
                            board.popup(ui, Menu::Add(None));
                        }
                    });
            });
    }
    pub(crate) fn page_plots(&self, ui: &mut Ui<'_, Self>) {
        if self.board().is_none() {
            return;
        }
        let book = self.chart_board().charts();
        panel(ui).background(C::BACKGROUND).show(|ui| {
            match book.page {
                Page::States => ui.part(Desk::page_states),
                Page::Model => ui.part(Desk::page_rig),
                Page::Charts => ui.part(Desk::chart_stack),
            };
        });
    }
    fn chart_stack(&self, ui: &mut Ui<'_, Desk>) {
        #[cfg(test)]
        STACK_RUNS.set(STACK_RUNS.get() + 1);
        if self.board().is_none() {
            return;
        }
        let board = self.chart_board();
        let book = board.charts();
        if book.page != Page::Charts {
            return;
        }

        // One worker drains all formula results together. Chart publishers observe
        // its revision so raw inputs and their derived outputs advance together.
        let batch = book.definitions().next().map(|_| FormulaBatch::default());
        if let Some(ready) = batch.clone() {
            ui.part(move |app, ui| {
                if app.board().is_none() {
                    return;
                }
                let board = app.display_board();
                let book = board.charts();
                if board.prepare() {
                    // The worker publishes raw and derived samples as a single batch. A frozen
                    // window may never see another sample, so poll until that batch settles.
                    fn tick(_: &mut Value<u64>, cx: &mut Cx<'_, Value<u64>>) {
                        cx.after(web_time::Duration::from_millis(16), |wake, cx| {
                            wake.set(wake.get().wrapping_add(1));
                            tick(wake, cx);
                        })
                        .detach();
                    }
                    let wake = ui.keep("formula-ready", || Value::new(0u64));
                    ui.control(wake.clone(), |_, ui| ui.on_mount(tick));
                    wake.get();
                }
                if let Some(error) = book.error.as_ref().or(book.calculation_error().as_ref()) {
                    small(ui, error.clone())
                        .wrap()
                        .key("chart-error")
                        .padding_x(16.)
                        .color(C::DANGER);
                }
                ready.set(book.derived_ids().map(|id| book.calculated(id)).collect());
            })
            .fill_width();
        } else if let Some(error) = &book.error {
            small(ui, error.clone())
                .wrap()
                .key("chart-error")
                .padding_x(16.)
                .color(C::DANGER);
        }
        if matches!(board, Board::Live(w) if w.trigger.status().is_some()) {
            ui.part(|app, ui| {
                if let Some(crate::workspace::Active::Live(w)) = app.board() {
                    // The acquisition thread can change status between drawing and
                    // hit testing. Keep it consistent with the published sample batch.
                    let status = ui.keep((w.charts.document.view_id, app.readings.get()), || {
                        w.trigger.status().map(std::rc::Rc::new)
                    });
                    Board::Live(w).trigger_strip(ui, status.as_deref());
                }
            })
            .fill_width();
        } else {
            board.trigger_strip(ui, None);
        }
        if let Some(selection) = &book.selection {
            board.strip(selection, ui);
            if selection.more {
                let backdrop = style::dialog(&ui.theme());
                ui.dialog(&Value::new(Some(())), |host, _, ui| {
                    if host.board().is_some() {
                        let b = host.chart_board();
                        if let Some(s) = &b.charts().selection {
                            b.details(s, ui);
                        }
                    }
                })
                .backdrop(backdrop)
                .on_close_request(on(|b| {
                    if let Some(s) = &mut b.selection {
                        s.more = false;
                    }
                }));
            }
        }
        ui.sized(move |app, [w, h], ui| {
            if app.board().is_none() {
                return;
            }
            let board = app.chart_board();
            let book = board.charts();
            let batch = batch.clone();
            let space = [(w - 24.).max(0.), (h - 8.).max(0.)];
            let stack = ui
                .scroll()
                .key("chart-stack")
                .fill()
                .padding_x(12.)
                .padding_y(4.);
            if book.list().is_empty() {
                book.trace_drag.new_chart(stack).show(|ui| {
                    ui.column()
                        .height(space[1])
                        .justify(rxui::Justify::Center)
                        .align(rxui::Align::Center)
                        .show(|ui| {
                            if let Board::Live(w) = board
                                && !w.has_signals()
                                && let Some(device) = &w.board
                            {
                                let (title, hint, action) = if device.image.is_some() {
                                    (
                                        "No signals declared by the firmware",
                                        "Choose a variable in Symbols, then select Watch or Plot.",
                                        "Browse symbols",
                                    )
                                } else {
                                    (
                                        "No signals yet",
                                        "Open a firmware ELF or enter a RAM address.",
                                        "Add a signal…",
                                    )
                                };
                                heading(ui, title);
                                small(ui, hint).wrap();
                                quiet(ui, action).key("charts-symbols").on_click(|app, cx| {
                                    app.browse_symbols();
                                    cx.notify();
                                });
                            } else {
                                heading(ui, "No charts");
                                small(ui, "Drag a signal here or choose + Chart.").wrap();
                            }
                        });
                });
            } else {
                stack.show(|ui| board.stack(ui, space, batch));
            }
        })
        .fill();
    }
}
impl Board<'_> {
    fn shared_clock(self) -> Option<ClockSource> {
        let mut clocks = self.shown().map(|c| c.clock);
        clocks.next().filter(|first| clocks.all(|c| c == *first))
    }
    fn stack(self, ui: &mut Ui<'_, Desk>, size: [f32; 2], batch: Option<FormulaBatch>) {
        let book = self.charts();
        let shared = self.shared_clock();
        let space = Some(size);
        let theme = ui.theme();
        let pointer = ui.keep(
            ("chart-pointer", book.document.view_id),
            chart::Pointer::default,
        );
        let right = self.shown().any(|c| c.axis(Side::Right).is_some());
        let mut host = None;
        let mut target = None;
        let views: Vec<_> = self.shown().collect();
        let shown: Vec<_> = match book.maximized() {
            Some(_) => views.iter().map(|c| std::slice::from_ref(*c)).collect(),
            None => book.layout().rows(),
        };
        let stacked = space.is_some_and(|[width, _]| rows::narrow(width));
        let mut pieces = vec![];
        for (row, charts) in shown.iter().enumerate() {
            let full = |row: usize| stacked || shown.get(row).is_none_or(|r| r.len() == 1);
            for (i, c) in charts.iter().enumerate() {
                let group = match c.clock {
                    ClockSource::Host => &mut host,
                    ClockSource::Target => &mut target,
                };
                let view = self.chart_view(c, *group.get_or_insert_with(|| self.viewport(c.clock)));
                // Neighbours on the same time window share the axis below
                // them. Charts of different widths do not line up.
                let next = views.get(pieces.len() + 1);
                let axis = view.isolated.is_some()
                    || !full(row)
                    || !full(row + 1)
                    || next.is_none_or(|next| {
                        next.clock != c.clock || self.chart_view(next, view).isolated.is_some()
                    });
                let layout = Layout {
                    width: space.map(|[width, _]| rows::chart_width(charts, i, width)),
                    right,
                    tag: shared.is_none(),
                    axis,
                    floor: if views.len() > 3 { 128. } else { 100. },
                };

                let pointer = if view.isolated.is_some() {
                    ui.keep(("isolated", c.id.0), chart::Pointer::default)
                } else {
                    pointer.clone()
                };
                pointer.set(
                    book.cursor
                        .filter(|(_, _, isolated)| *isolated == view.isolated)
                        .map(|(clock, x, _)| (clock, x)),
                );
                pieces.push(self.chart(c, view, layout, pointer, &theme, batch.clone()));
            }
        }
        rows::arrange(ui, &shown, pieces, size);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{demo_desk, until};
    use rxui::{Find, TestUi};

    #[test]
    fn chart_menu_focus_and_escape() {
        let mut ui = TestUi::new(demo_desk(), [1180., 780.]);
        ui.click(Find::key("menu-1"));
        assert!(ui.find(Find::key("rename-input")).has_focus);
        ui.key(Key::Escape);
        assert!(!ui.has(Find::key("chart-popup")));
        assert!(ui.read(|d| d.chart_board().charts().menu.is_none()));
        assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
    }
    #[test]
    fn playback_moves_without_rebuilding_the_chart_stack() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("playhead.mcap");
        crate::tests::sample_file(&path);
        let mut desk = demo_desk();
        desk.media.files.push(Playback::open(&path).unwrap());
        desk.media.selected = Some(0);
        let mut ui = TestUi::new(desk, [1180., 780.]);
        assert!(ui.has(Find::key("chart-1")));
        ui.window().set_checks(false);
        let stacks = STACK_RUNS.get();
        for us in [10_000, 20_000, 30_000, 40_000] {
            ui.update(|desk, _| desk.playback().seek(us));
            assert_eq!(STACK_RUNS.get(), stacks);
        }
        ui.window().set_checks(true);
        assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
    }

    #[test]
    fn two_chart_update_boundaries() {
        let mut desk = demo_desk();
        until(&mut desk, |w| {
            w.rows.iter().all(|r| r.live.events.len() > 30)
        });
        // Keep independent watch sparklines out of the chart canvas counts.
        desk.change_panels(|dock| {
            if dock.visible(crate::docking::Panel::Watches) {
                dock.toggle(crate::docking::Panel::Watches);
            }
        });
        let mut ui = TestUi::new(desk, [1180., 780.]);
        assert_eq!(ui.read(|d| d.chart_board().shown().count()), 2);
        let [x, y] = ui.find(Find::key("chart-1")).center();
        // Debug verification replays every mounted part offscreen. Count only
        // the work that a release frame would schedule.
        ui.window().set_checks(false);
        let frames = |ui: &mut TestUi<Desk>| {
            let mut total = ui.frame();
            for _ in 0..8 {
                if !ui.window().needs_frame() {
                    return total;
                }
                let next = ui.frame();
                total.parts += next.parts;
                total.canvases += next.canvases;
            }
            panic!("chart update did not settle");
        };
        let sample = |ui: &mut TestUi<Desk>| {
            ui.view().update(|app, _| {
                app.refresh();
                app.readings.set(app.readings.get().wrapping_add(1));
            });
            let counts = frames(ui);
            ui.settle();
            counts
        };
        let wait = |ui: &TestUi<Desk>| {
            // A control wake may already be pending. Give both 100 Hz rows
            // a sample period before measuring the next batch.
            std::thread::sleep(std::time::Duration::from_millis(20));
            let start = Instant::now();
            while !ui.read(|app| app.pump.pending()) {
                assert!(
                    start.elapsed() < std::time::Duration::from_secs(3),
                    "reader timeout"
                );
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        };
        // One wake can bring samples of a single row, which draws a single chart.
        // Count a wake that brought samples of every row.
        let every_row = |ui: &mut TestUi<Desk>, step: &dyn Fn(&mut TestUi<Desk>) -> u32| {
            let latest = |ui: &TestUi<Desk>| -> Vec<_> {
                ui.read(|d| {
                    let rows = d.tabs[0].work.rows.iter();
                    rows.map(|r| r.live.latest()).collect()
                })
            };
            let start = Instant::now();
            loop {
                let before = latest(ui);
                wait(ui);
                let canvases = step(ui);
                if latest(ui).iter().zip(&before).all(|(now, old)| now > old) {
                    return canvases;
                }
                assert!(
                    start.elapsed() < std::time::Duration::from_secs(10),
                    "reader timeout"
                );
            }
        };
        let stacks = STACK_RUNS.get();
        let live = every_row(&mut ui, &|ui| sample(ui).canvases);
        assert_eq!(STACK_RUNS.get(), stacks);
        assert!(live >= 2);
        let worker = every_row(&mut ui, &|ui| {
            ui.view().update(Desk::woken);
            let counts = frames(ui);
            ui.settle();
            counts.canvases
        });
        assert_eq!(STACK_RUNS.get(), stacks);
        assert!(worker >= 2);
        ui.window().pointer_moved([x, y]);
        ui.settle();
        ui.window().pointer_moved([x + 12., y]);
        let pointer = frames(&mut ui);
        ui.settle();
        ui.window().set_checks(true);
        ui.click(Find::key("freeze"));
        let frozen = sample(&mut ui);
        ui.click(Find::key("freeze"));
        ui.update(|app, cx| {
            app.change_panels(|p| p.toggle(crate::docking::Panel::Analysis));
            cx.notify();
        });
        assert!(!ui.has(Find::key("chart-stack")));
        let hidden = sample(&mut ui);
        eprintln!(
            "counts live={live:?} worker={worker:?} pointer={pointer:?} frozen={frozen:?} hidden={hidden:?}"
        );
        assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
        assert_eq!(pointer.canvases, 2);
        assert_eq!(hidden.canvases, 0);
        assert_eq!(frozen.canvases, 0);
    }
}
