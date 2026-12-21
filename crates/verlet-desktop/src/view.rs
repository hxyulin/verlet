mod playback;
use crate::{
    Desk, Tab,
    model::{Index, Row},
    plot::{Color, Plot, Window, nearest},
    reader::WINDOW_US,
};
use rxui::{
    ButtonVariant, ChoiceEvent, Element, FontFamily, FontWeight, HoverEvent, Icon, IntoElement,
    Key, KeyInput, KeyboardKey, PointerButton, PointerInput, ResizeEvent, TextAlign,
    TextChangeEvent, TextOverflow, ThemeColor as C, TreeProposal, View, ViewContext, WheelInput,
    button, choice, column, custom, icon, icon_button, label, rgb8, row, segmented, select_keyed,
    split_column, split_row,
    taffy::prelude::{AlignItems, JustifyContent},
    text_input, virtual_list, virtual_tree,
};
use verlet_core::{ClockSource, Limits, WatchEvent};

type Ui<'a, 'b> = &'a ViewContext<'b, Desk>;

fn line() -> Element {
    row().align_items(AlignItems::CENTER).gap(8.)
}
fn grow(e: Element) -> Element {
    e.min_width(0.).min_height(0.).flex_basis(0.).flex_grow(1.)
}
fn spacer() -> Element {
    grow(row())
}
fn small(text: impl Into<String>) -> Element {
    label(text).font_size(12.).color(C::TextMuted)
}
fn heading(text: impl Into<String>) -> Element {
    label(text).font_size(14.).font_weight(FontWeight::SEMIBOLD)
}
fn mono(text: impl Into<String>) -> Element {
    label(text)
        .font_family(FontFamily::Monospace)
        .font_size(12.)
}
fn panel() -> Element {
    column()
        .fill_width()
        .fill_height()
        .min_height(0.)
        .min_width(0.)
        .clip()
}
fn quiet(text: impl Into<String>) -> Element {
    button(text.into())
        .variant(ButtonVariant::Quiet)
        .font_size(12.)
}
fn dot(color: impl Into<rxui::StyleColor>) -> Element {
    row()
        .size(8., 8.)
        .radius(4.)
        .background(color)
        .flex_shrink(0.)
}
fn ink(i: Index, cx: Ui<'_, '_>) -> Color {
    let dark = cx.theme().color(C::Background)[1] < 0.3;
    let palette = if dark {
        [
            (112, 166, 255),
            (49, 211, 183),
            (238, 173, 77),
            (190, 147, 255),
            (255, 125, 165),
        ]
    } else {
        [
            (40, 95, 222),
            (0, 138, 114),
            (190, 106, 15),
            (127, 75, 209),
            (193, 44, 105),
        ]
    };
    let (r, g, b) = palette[i % palette.len()];
    rgb8(r, g, b)
}

fn status(row: &Row) -> String {
    if row.failure.is_some() {
        return "Failed".into();
    }
    if !row.running() {
        return "Stopped".into();
    }
    match row.live.0.last() {
        None => "Waiting".into(),
        Some(WatchEvent::Gap { reason, count, .. }) => format!("Gap ×{count} · {reason}"),
        Some(_) => "Live".into(),
    }
}

impl View for Desk {
    fn view(&self, cx: &mut ViewContext<'_, Self>) -> impl IntoElement {
        let mut top = line()
            .fill_width()
            .height(48.)
            .padding_x(14.)
            .background(C::Surface)
            .border_bottom(1.)
            .border_color(C::Divider)
            .child(
                icon_button(Icon::PANEL_LEFT)
                    .accessibility_label("Toggle browser")
                    .on_click(cx.listener(|app, _, _| app.collapsed = !app.collapsed)),
            )
            .child(label("Verlet").font_weight(FontWeight::BOLD).font_size(17.))
            .child(row().width(1.).height(22.).background(C::Divider));
        let mut tabs = grow(line().scroll_x());
        for (i, tab) in self.tabs.iter().enumerate() {
            let title = format!("{}   /   {}", tab.work.session.target().id, tab.work.id);
            let mut item = button(
                line()
                    .child(dot(if tab.connected {
                        C::Success
                    } else {
                        C::TextMuted
                    }))
                    .child(label(title).font_size(12.)),
            )
            .key(tab.work.id.to_string())
            .variant(ButtonVariant::Quiet)
            .flex_shrink(0.)
            .on_click(cx.listener(move |app, _, _| {
                app.media.selected = None;
                app.current = i;
                app.refresh();
            }));
            if self.media.selected.is_none() && i == self.current {
                item = item.background(C::RowSelected);
            }
            tabs = tabs.child(item);
        }
        for (i, file) in self.media.files.iter().enumerate() {
            let mut item = quiet(format!("▷  {}", file.name))
                .key(format!("file-{i}"))
                .flex_shrink(0.)
                .on_click(cx.listener(move |app, _, _| app.media.selected = Some(i)));
            if self.media.selected == Some(i) {
                item = item.background(C::RowSelected);
            }
            tabs = tabs.child(item);
        }
        top = top.child(tabs).child(
            quiet(if self.opening.is_some() {
                "Opening…"
            } else {
                "Open MCAP"
            })
            .key("open-file")
            .disabled(self.opening.is_some())
            .on_click(cx.listener(|app, _, cx| app.pick_recording(cx))),
        );
        #[cfg(any(feature = "mock", test))]
        {
            top = top.child(
                button(line().child(icon(Icon::PLUS)).child(label("Demo")))
                    .key("new")
                    .disabled(self.opening.is_some())
                    .on_click(cx.listener(|app, _, cx| app.open(cx))),
            );
        }
        if let Some(job) = &self.media.job {
            top = top.child(
                button(line().child(dot(C::Danger)).child(label(if job.stopping() {
                    "Saving…".into()
                } else {
                    format!("Stop   {} s", job.start.elapsed().as_secs())
                })))
                .key("stop-record")
                .disabled(job.stopping())
                .on_click(cx.listener(|app, _, _| {
                    if let Some(job) = &app.media.job {
                        job.stop();
                    }
                })),
            );
        }
        let mut root = panel().background(C::Background);
        if let Some(i) = self.media.selected {
            let file = &self.media.files[i];
            top = top.child(
                icon_button(Icon::X)
                    .accessibility_label("Close recording")
                    .key("close-file")
                    .on_click(cx.listener(move |app, _, _| {
                        app.media.files.remove(i);
                        app.media.selected =
                            app.media.files.len().checked_sub(1).map(|last| i.min(last));
                        app.refresh();
                    })),
            );
            return root.child(top).child(grow(file.view(
                cx,
                self.collapsed,
                self.sidebar,
                self.error.as_deref(),
            )));
        }
        if let Some(tab) = self.tabs.get(self.current) {
            let sid = tab.work.id;
            let capturing = self.media.job.as_ref().is_some_and(|j| j.session == sid);
            if self.media.job.is_none() {
                top = top.child(
                    button(line().child(dot(C::Danger)).child(label("Record")))
                        .key("record")
                        .disabled(!tab.connected || !tab.work.rows.iter().any(Row::running))
                        .on_click(cx.listener(|app, _, cx| app.save_dialog(cx))),
                );
            }
            top = top
                .child(
                    quiet("Disconnect")
                        .key("disconnect")
                        .disabled(!tab.connected || capturing)
                        .on_click(cx.listener(move |app, _, _| app.disconnect(sid))),
                )
                .child(
                    icon_button(Icon::X)
                        .key("close")
                        .disabled(capturing)
                        .accessibility_label("Close session")
                        .on_click(cx.listener(|app, _, _| app.close())),
                );
            let main = split_column(tab.plots(cx), tab.table(cx))
                .position(self.console)
                .min_first(230.)
                .min_second(156.)
                .on_resize(cx.listener(|app, e: &ResizeEvent, _| app.console = e.position));
            let mut body = grow(column().fill_width()).key(sid.to_string());
            if self.collapsed {
                body = body.child(main);
            } else {
                body = body.child(
                    split_row(tab.browser(cx, self.search_focus.clone()), main)
                        .position(self.sidebar)
                        .min_first(232.)
                        .min_second(668.)
                        .on_resize(cx.listener(|app, e: &ResizeEvent, _| app.sidebar = e.position)),
                );
            }
            let active = tab.work.rows.iter().filter(|r| r.running()).count();
            let state = if tab.connected {
                "Mock"
            } else {
                "Disconnected"
            };
            let mut bottom = line()
                .height(32.)
                .fill_width()
                .padding_x(16.)
                .background(C::Surface)
                .border_top(1.)
                .border_color(C::Divider)
                .child(small(state))
                .child(small(format!("·   {active} active")));
            if let Some(error) = self.error.as_ref().or(tab.error.as_ref()) {
                bottom = bottom.child(grow(label(error.clone()).font_size(12.).color(C::Danger)));
            } else if let Some(job) = self.media.job.as_ref().filter(|j| j.session == sid) {
                bottom = bottom.child(grow(
                    small(format!("Recording   ·   {}", job.path.display()))
                        .text_overflow(TextOverflow::Ellipsis),
                ));
            } else if let Some(message) = &self.media.saved {
                bottom = bottom.child(grow(
                    small(message.clone()).text_overflow(TextOverflow::Ellipsis),
                ));
            } else {
                bottom = bottom.child(spacer()).child(small(if tab.work.frozen {
                    "View frozen   ·   Latest values continue updating"
                } else {
                    "Scroll to zoom   ·   Drag to pan   ·   Space to freeze"
                }));
            }
            root=root.child(top).child(body).child(bottom).on_key_down_capture(cx.listener(|app,e:&KeyInput,cx|{
                if e.event.modifiers.primary() && matches!(&e.event.key,KeyboardKey::Character(c) if c.eq_ignore_ascii_case("f")) && !app.collapsed {
                    let _=app.search_focus.focus(cx);
                    e.prevent_default();
                    e.stop_propagation();
                }
            }));
        } else {
            root = root.child(top).child(
                grow(
                    panel()
                        .gap(10.)
                        .align_items(AlignItems::CENTER)
                        .justify_content(JustifyContent::CENTER),
                )
                .child(heading("No open sessions"))
                .child(small(
                    self.error
                        .clone()
                        .unwrap_or_else(|| "Open an MCAP recording to inspect it offline.".into()),
                )),
            );
        }
        root
    }
}

impl Tab {
    fn browser(&self, cx: Ui<'_, '_>, focus: rxui::FocusHandle) -> Element {
        let height = cx.theme().sizes().row_height;
        let change = cx.listener(move |app, proposal: &TreeProposal, cx| {
            let tab = app.active();
            if proposal
                .accept(&mut tab.tree, &tab.scroll, height, cx)
                .unwrap_or(false)
            {
                let selected = match tab.tree.active() {
                    Some(Key::Integer(i)) => Some(*i as usize),
                    _ => None,
                };
                tab.inspect(selected);
            }
        });
        let tree = virtual_tree(
            &self.tree,
            height,
            &self.scroll,
            cx,
            change,
            |_, node, _| {
                let mut content = line();
                if let Key::Integer(i) = node.key
                    && let Some(r) = self.work.row(i as usize)
                {
                    content = content.child(dot(if r.running() {
                        ink(i as usize, cx)
                    } else {
                        cx.theme().color(C::TextMuted)
                    }));
                }
                content.child(
                    label(node.label.clone())
                        .font_size(13.)
                        .text_overflow(TextOverflow::Ellipsis),
                )
            },
        )
        .fill_width()
        .fill_height()
        .accessibility_label("Capabilities");
        let mut area = grow(column().fill_width().padding_x(6.));
        area = if self.tree.rows().is_empty() {
            area.child(small("No matching signals").padding(10.))
        } else {
            area.child(tree)
        };
        panel()
            .background(C::Surface)
            .child(
                column()
                    .padding(14.)
                    .gap(10.)
                    .fill_width()
                    .child(heading("Capabilities"))
                    .child(
                        text_input(self.search.clone())
                            .key("search")
                            .placeholder("Search signals")
                            .accessibility_label("Search signals")
                            .focus_handle(focus)
                            .fill_width()
                            .on_change(cx.listener(|app, e: &TextChangeEvent, cx| {
                                let tab = app.active();
                                tab.filter(e.value.clone());
                                let _ = tab.scroll.scroll_to(cx, [0., 0.]);
                            })),
                    ),
            )
            .child(area)
            .child(self.inspector(cx))
    }

    fn inspector(&self, cx: Ui<'_, '_>) -> Element {
        let mut pane = column()
            .fill_width()
            .gap(9.)
            .padding(14.)
            .border_top(1.)
            .border_color(C::Divider);
        let Some(index) = self.selected else {
            return pane.child(small("Select a signal to inspect it."));
        };
        let node = &self.work.nodes[index];
        pane = pane.child(heading(node.path.clone()).selectable(true));
        let Some(signal) = &node.signal else {
            return pane.child(small("Expand to select a field."));
        };
        let unit = signal
            .descriptor
            .unit
            .as_ref()
            .map(|u| format!("  ·  {u}"))
            .unwrap_or_default();
        let meta = format!("{}{unit}", signal.descriptor.ty);
        let mut summary = line().child(mono(meta)).child(spacer());
        if signal.readable {
            summary = summary.child(
                quiet("Read once")
                    .key("read")
                    .disabled(!self.connected || self.read_task.is_some())
                    .on_click(cx.listener(move |app, _, cx| app.read(index, cx))),
            );
        }
        pane = pane.child(summary);
        if let Some(limits) = signal.descriptor.limits {
            pane = pane.child(small(match limits {
                Limits::F32(min, max) => format!("Range   {min} to {max}"),
                Limits::U64(min, max) => format!("Range   {min} to {max}"),
            }));
        }
        if let Some(result) = &self.reading {
            pane = pane.child(mono(result.clone()).selectable(true));
        }
        if signal.routes.is_empty() {
            return pane.child(small("Read only"));
        }
        let binding = select_keyed(cx, ("route", index))
            .accessibility_label("Binding")
            .option(choice(0usize, "Automatic"))
            .options(
                signal
                    .routes
                    .iter()
                    .enumerate()
                    .map(|(i, r)| choice(i + 1, r.to_string())),
            )
            .selected(
                signal
                    .routes
                    .iter()
                    .position(|r| Some(r) == self.route.as_ref())
                    .map_or(0, |i| i + 1),
            )
            .fill_width()
            .on_change(cx.listener(move |app, e: &ChoiceEvent, _| {
                if let Key::Integer(i) = e.key {
                    let tab = app.active();
                    tab.route = tab.work.nodes[index]
                        .signal
                        .as_ref()
                        .and_then(|s| (i as usize).checked_sub(1).and_then(|n| s.routes.get(n)))
                        .cloned();
                }
            }));
        pane = pane.child(small("Binding")).child(binding).child(
            line()
                .child(small("Rate"))
                .child(spacer())
                .child(
                    text_input(self.rate.clone())
                        .key("rate")
                        .accessibility_label("Rate in hertz")
                        .width(86.)
                        .on_change(cx.listener(|app, e: &TextChangeEvent, _| {
                            app.active().rate = e.value.clone()
                        })),
                )
                .child(small("Hz")),
        );
        if let Some(row) = self.work.row(index) {
            pane = pane.child(small(format!(
                "{}  ·  {}  ·  {} clock",
                row.binding, row.acquisition, row.clock
            )));
            if let Some(error) = &row.failure {
                pane = pane.child(small(error.clone()).color(C::Danger));
            }
        }
        let action = match self.work.row(index) {
            Some(r) if r.running() => "Apply",
            Some(_) => "Restart",
            None => "Watch",
        };
        pane.child(
            line()
                .fill_width()
                .child(
                    grow(button(action))
                        .key("watch")
                        .disabled(!self.connected)
                        .on_click(cx.listener(move |app, _, _| app.watch(index, false))),
                )
                .child(
                    grow(button("Plot"))
                        .key("plot")
                        .variant(ButtonVariant::Primary)
                        .disabled(!self.connected)
                        .on_click(cx.listener(move |app, _, _| app.watch(index, true))),
                ),
        )
    }
}

impl Tab {
    fn table(&self, cx: Ui<'_, '_>) -> Element {
        let header = line()
            .fill_width()
            .height(32.)
            .padding_x(14.)
            .child(grow(heading(format!("Watches   {}", self.work.rows.len()))))
            .child(small("Latest").width(166.).text_align(TextAlign::Right))
            .child(small("Type").width(32.))
            .child(small("Binding").width(63.))
            .child(small("Rate").width(51.))
            .child(small("State").width(52.))
            .child(row().width(92.));
        let table = virtual_list(self.work.rows.len(), 38., &self.table, cx, |i| {
            let r = &self.work.rows[i];
            let idx = r.node;
            let node = &self.work.nodes[idx];
            let desc = &node.signal.as_ref().expect("watched scalar").descriptor;
            let value = match r.live.0.last() {
                Some(WatchEvent::Sample(s)) => match &desc.unit {
                    Some(unit) => format!("{} {unit}", s.value),
                    None => s.value.to_string(),
                },
                _ => "—".into(),
            };
            let mut item = line()
                .fill_width()
                .padding_x(14.)
                .key(idx)
                .border_top(1.)
                .border_color(C::Divider);
            if self.selected == Some(idx) {
                item = item.background(C::RowSelectedInactive);
            }
            item.child(grow(
                line().gap(4.).child(dot(ink(idx, cx))).child(
                    grow(quiet(node.path.clone()).padding_x(2.))
                        .key(format!("inspect-{idx}"))
                        .text_align(TextAlign::Left)
                        .text_overflow(TextOverflow::Ellipsis)
                        .on_click(cx.listener(move |app, _, _| {
                            app.collapsed = false;
                            let tab = app.active();
                            if !tab.search.is_empty() {
                                tab.filter(String::new());
                            }
                            tab.tree
                                .set_expanded((0..tab.work.nodes.len()).map(Key::from));
                            tab.select(idx);
                        })),
                ),
            ))
            .child(
                mono(value)
                    .width(166.)
                    .text_align(TextAlign::Right)
                    .selectable(true),
            )
            .child(small(desc.ty.to_string()).width(32.))
            .child(small(r.binding.to_string()).width(63.))
            .child(small(format!("{} Hz", r.options.rate_hz)).width(51.))
            .child(
                small(status(r))
                    .width(52.)
                    .text_overflow(TextOverflow::Ellipsis)
                    .color(if r.failure.is_some() {
                        C::Danger
                    } else if !r.running() {
                        C::TextMuted
                    } else if matches!(r.live.0.last(), Some(WatchEvent::Gap { .. })) {
                        C::Warning
                    } else {
                        C::Success
                    }),
            )
            .child(
                line()
                    .width(92.)
                    .gap(1.)
                    .child(
                        icon_button(if r.plotted { Icon::EYE } else { Icon::EYE_OFF })
                            .key(format!("visible-{idx}"))
                            .accessibility_label(if r.plotted { "Hide plot" } else { "Show plot" })
                            .on_click(cx.listener(move |app, _, _| {
                                if let Some(row) =
                                    app.active().work.rows.iter_mut().find(|r| r.node == idx)
                                {
                                    row.plotted = !row.plotted;
                                }
                            })),
                    )
                    .child(
                        icon_button(if r.running() {
                            Icon::SQUARE
                        } else {
                            Icon::PLAY
                        })
                        .key(format!("stop-{idx}"))
                        .accessibility_label(if r.running() {
                            "Stop watch"
                        } else {
                            "Restart watch"
                        })
                        .disabled(!self.connected)
                        .on_click(cx.listener(move |app, _, _| {
                            let tab = app.active();
                            if let Some(row) = tab.work.rows.iter_mut().find(|r| r.node == idx) {
                                if row.running() {
                                    row.stop();
                                } else {
                                    tab.select(idx);
                                    app.watch(idx, false);
                                }
                            }
                        })),
                    )
                    .child(
                        icon_button(Icon::X)
                            .key(format!("remove-{idx}"))
                            .accessibility_label("Remove watch")
                            .on_click(cx.listener(move |app, _, _| {
                                app.active().work.rows.retain(|r| r.node != idx)
                            })),
                    ),
            )
        });
        let mut panel = panel().background(C::Surface).child(header);
        if self.work.rows.is_empty() {
            panel = panel.child(small("Select a signal and choose Watch or Plot.").padding(16.));
        }
        panel.child(table)
    }

    fn plots(&self, cx: Ui<'_, '_>) -> Element {
        let work = &self.work;
        let toolbar = line()
            .padding_x(16.)
            .fill_width()
            .height(46.)
            .flex_shrink(0.)
            .child(heading(if work.frozen { "Frozen" } else { "Plots" }))
            .child(spacer())
            .child(
                segmented()
                    .accessibility_label("Time window")
                    .options([1u64, 2, 5, 10].map(|s| choice(s * 1_000_000, format!("{s} s"))))
                    .selected(work.span)
                    .on_change(cx.listener(|app, e: &ChoiceEvent, _| {
                        if let Key::Integer(span) = e.key {
                            let w = &mut app.active().work;
                            w.span = span as u64;
                            w.host_offset = 0;
                            w.target_offset = 0;
                        }
                    })),
            )
            .child(
                button(
                    line()
                        .gap(5.)
                        .child(icon(if work.frozen { Icon::PLAY } else { Icon::PAUSE }))
                        .child(label(if work.frozen { "Live" } else { "Freeze" })),
                )
                .width(98.)
                .key("freeze")
                .variant(if work.frozen {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Default
                })
                .on_click(cx.listener(|app, _, _| app.active().work.toggle_freeze())),
            );
        let mut lanes = grow(
            column()
                .fill_width()
                .scroll_y()
                .gap(10.)
                .padding_x(16.)
                .padding_y(8.),
        );
        if !work.rows.iter().any(|r| r.plotted) {
            lanes = lanes
                .justify_content(JustifyContent::CENTER)
                .align_items(AlignItems::CENTER)
                .child(heading("No visible plots"))
                .child(small(
                    "Choose Plot in the browser or show a trace in Watches.",
                ));
        }
        for clock in [ClockSource::Target, ClockSource::Host] {
            let rows = || work.rows.iter().filter(|r| r.plotted && r.clock == clock);
            let latest = rows()
                .filter(|r| r.running())
                .filter_map(|r| r.visible().latest())
                .max()
                .unwrap_or_default();
            for row in rows() {
                let end = if row.running() {
                    latest
                } else {
                    row.visible().latest().unwrap_or_default()
                };
                let window = Window::new(end, work.span, work.offset(clock));
                lanes = lanes.child(self.lane(cx, row, window, end));
            }
        }
        panel().child(toolbar).child(lanes)
    }

    fn lane(&self, cx: Ui<'_, '_>, r: &Row, window: Window, end: u64) -> Element {
        let color = ink(r.node, cx);
        let clock = r.clock;
        let node = &self.work.nodes[r.node];
        let desc = &node.signal.as_ref().expect("plotted scalar").descriptor;
        let unit = desc
            .unit
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default();
        let snapshot = r.visible();
        let isolated = (!r.running()).then_some(r.node);
        let cursor = self
            .work
            .cursor
            .filter(|(c, _, source)| *c == clock && *source == isolated)
            .map(|(_, f, _)| f);
        let plot = Plot::new(
            snapshot.clone(),
            window,
            color,
            cx.theme().color(C::Divider),
            cx.theme().color(C::Warning),
            cursor,
        );
        let axis = plot.axis;
        let event = match cursor {
            Some(f) => nearest(&snapshot.0, window.at(f)),
            None => plot.last(),
        };
        let reading = match event {
            Some(WatchEvent::Sample(s)) => {
                format!("{} {unit}   ·   {:.3} s", s.value, s.time_us as f64 / 1e6)
            }
            Some(WatchEvent::Gap { count, reason, .. }) => format!("Gap ×{count} · {reason}"),
            None => "—".into(),
        };
        let mut header = line()
            .fill_width()
            .child(row().size(16., 3.).radius(1.5).background(color))
            .child(heading(node.path.clone()))
            .child(small(format!("{clock} clock")));
        if !r.running() {
            header = header.child(small(status(r)));
        }
        if axis.base != 0 {
            header = header.child(mono(format!("Δ from {}", axis.base)));
        }
        header = header.child(spacer()).child(mono(reading));
        let graph = grow(custom(plot))
            .fill_height()
            .clip()
            .focusable(true)
            .key(format!("chart-{}", r.node))
            .accessibility_label(format!("{} {unit} over time", node.path))
            .on_key_down(cx.listener(|app, e: &KeyInput, _| {
                if e.event.key == KeyboardKey::Space && !e.event.repeat {
                    app.active().work.toggle_freeze();
                    e.prevent_default();
                }
            }))
            .on_pointer_down(cx.listener(move |app, e: &PointerInput, _| {
                if e.button == Some(PointerButton::Primary) {
                    let w = &mut app.active().work;
                    w.dragging = Some(w.offset(clock));
                    w.cursor = Some((clock, fraction(e), isolated));
                    e.capture_pointer();
                    e.focus();
                }
            }))
            .on_pointer_move(cx.listener(move |app, e: &PointerInput, _| {
                let w = &mut app.active().work;
                w.cursor = Some((clock, fraction(e), isolated));
                if let Some(origin) = w.dragging
                    && let Some(delta) = e.drag_delta()
                    && delta[0].abs() > 2.
                {
                    w.freeze();
                    let shift = (delta[0] / e.bounds.width.max(1.) * w.span as f32) as i64;
                    w.pan(clock, end, origin.saturating_add_signed(shift));
                }
            }))
            .on_pointer_up(cx.listener(|app, _, _| app.active().work.dragging = None))
            .on_pointer_cancel(cx.listener(|app, _, _| app.active().work.dragging = None))
            .on_hover(cx.listener(|app, e: &HoverEvent, _| {
                let w = &mut app.active().work;
                if !e.hovered && !w.frozen {
                    w.cursor = None;
                }
            }))
            .on_wheel(cx.listener(move |app, e: &WheelInput, _| {
                if e.delta[1] == 0. {
                    return;
                }
                let w = &mut app.active().work;
                let pivot = cursor.unwrap_or(0.5);
                let span = ((w.span as f64) * (f64::from(e.delta[1]) * 0.005).exp())
                    .clamp(100_000., WINDOW_US as f64) as u64;
                w.zoom(clock, end, pivot, span);
                e.prevent_default();
            }));
        chart(r.node, header, graph, axis, window)
    }
}

fn chart(
    key: usize,
    header: Element,
    graph: Element,
    axis: crate::plot::Axis,
    window: Window,
) -> Element {
    let labels = column()
        .width(64.)
        .fill_height()
        .justify_content(JustifyContent::SPACE_BETWEEN)
        .children([axis.high, (axis.high + axis.low) / 2., axis.low].map(|v| {
            mono(tick(v))
                .font_size(11.)
                .color(C::TextMuted)
                .text_align(TextAlign::Right)
        }));
    let ticks = line()
        .fill_width()
        .padding_left(72.)
        .justify_content(JustifyContent::SPACE_BETWEEN)
        .children((0..=4).map(|i| {
            let us = window.at(i as f64 / 4.);
            mono(format!("{:.3} s", us as f64 / 1e6))
                .font_size(11.)
                .color(C::TextMuted)
        }));
    column()
        .fill_width()
        .flex_grow(1.)
        .flex_basis(0.)
        .min_height(148.)
        .gap(6.)
        .key(key)
        .child(header)
        .child(grow(line().fill_width()).child(labels).child(graph))
        .child(ticks)
}

fn fraction(e: &PointerInput) -> f64 {
    f64::from((e.local_position[0] / e.bounds.width.max(1.)).clamp(0., 1.))
}

fn tick(n: f64) -> String {
    if n.abs() >= 1e5 || (n != 0. && n.abs() < 0.001) {
        format!("{n:.1e}")
    } else {
        format!("{n:.3}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .into()
    }
}
