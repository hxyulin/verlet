//! The panes beside the charts: the signal tree with its inspector, and the
//! table of plotted signals.
use super::{Panel, Session, Ui, Workspace};
use rxui::{
    ButtonVariant, Element, FontWeight, Icon, IntoElement, Key, ScrollHandle, SelectionMode,
    TextAlign, TextChangeEvent, TextOverflow, ThemeColor as C, TreeData, TreeNode, TreeProposal,
    TreeState, button, column, icon, label, text_input, virtual_tree,
};
use verlet_core::WatchEvent;
use verlet_ui::{
    board::Board,
    layout::SignalId,
    measure::Metric,
    style::{self, dot, grow, heading, line, mono, panel, small, spacer},
    tracks::{Tracks, stream_name},
};

const ROW: f32 = 24.;

fn stream_key(stream: usize) -> Key {
    format!("stream-{stream}").into()
}

/// A stream with several fields is a branch. A scalar stream is a leaf.
fn tree(tracks: &Tracks, query: &str) -> TreeState {
    let query = query.trim().to_lowercase();
    let streams = tracks.recording.streams();
    let mut fields = vec![0usize; streams.len()];
    for t in &tracks.tracks {
        fields[t.stream] += 1;
    }
    let mut nodes = Vec::new();
    let mut branches = Vec::new();
    let mut open = None;
    for (index, t) in tracks.tracks.iter().enumerate() {
        if !t.matches(&query) {
            continue;
        }
        let name = stream_name(&streams[t.stream]);
        let grouped = fields[t.stream] > 1;
        if grouped && open != Some(t.stream) {
            open = Some(t.stream);
            branches.push(stream_key(t.stream));
            nodes.push(TreeNode {
                key: stream_key(t.stream),
                parent: None,
                label: name.clone(),
                branch: true,
            });
        }
        // A field drops the stream path that its branch already shows.
        let field = t
            .name
            .strip_prefix(name.as_str())
            .map(|rest| rest.trim_start_matches('.'))
            .filter(|rest| grouped && !rest.is_empty());
        nodes.push(TreeNode {
            key: index.into(),
            parent: grouped.then(|| stream_key(t.stream)),
            label: field.map_or_else(|| t.name.clone(), str::to_owned),
            branch: false,
        });
    }
    let mut state = TreeState::new(
        TreeData::new(nodes).expect("each branch precedes its fields"),
        SelectionMode::Single,
    );
    state.set_expanded(branches);
    state
}

/// The signal tree of one recording, its search and the inspected signal.
pub(super) struct Browser {
    search: String,
    tree: TreeState,
    scroll: ScrollHandle,
    selected: Option<usize>,
}

impl Browser {
    pub(super) fn new(tracks: &Tracks) -> Self {
        Self {
            search: String::new(),
            tree: tree(tracks, ""),
            scroll: ScrollHandle::new(),
            selected: None,
        }
    }

    pub(super) fn selected(&self) -> Option<usize> {
        self.selected
    }

    #[cfg(test)]
    pub(super) fn rows(&self) -> usize {
        self.tree.rows().len()
    }

    pub(super) fn filter(&mut self, tracks: &Tracks, text: String) {
        self.tree = tree(tracks, &text);
        self.search = text;
        self.select_key();
    }

    /// Keep the inspected signal selected in a rebuilt tree.
    fn select_key(&mut self) {
        if let Some(track) = self.selected {
            let key = Key::from(track);
            if self.tree.data().contains(&key) {
                self.tree
                    .set_selection([key.clone()], Some(key.clone()), Some(key));
            }
        }
    }

    /// Inspect a signal that another pane names. A search that hides it
    /// is cleared.
    pub(super) fn reveal(&mut self, tracks: &Tracks, track: usize) {
        self.selected = Some(track);
        if !self.tree.data().contains(&Key::from(track)) {
            self.tree = tree(tracks, "");
            self.search.clear();
        }
        self.select_key();
    }

    pub(super) fn view(&self, cx: Ui<'_, '_>, s: &Session, board: &Board) -> Element {
        let theme = cx.theme();
        let tracks = &s.replay.tracks;
        let change = cx.listener(|app: &mut Workspace, proposal: &TreeProposal, cx| {
            let Some(s) = app.session_mut() else { return };
            let browser = &mut s.browser;
            if proposal
                .accept(&mut browser.tree, &browser.scroll, ROW, cx)
                .unwrap_or(false)
                && let Some(Key::Integer(track)) = browser.tree.active()
            {
                browser.selected = Some(*track as usize);
            }
        });
        let tree = virtual_tree(&self.tree, ROW, &self.scroll, cx, change, |_, node, _| {
            let name = label(node.label.clone())
                .font_size(13.)
                .text_overflow(TextOverflow::Ellipsis);
            let Key::Integer(track) = node.key else {
                return line()
                    .gap(5.)
                    .child(icon(Icon::FOLDER).size(14., 14.).color(C::TextMuted))
                    .child(grow(name.font_weight(FontWeight::SEMIBOLD)));
            };
            let track = track as usize;
            let t = &tracks.tracks[track];
            let mark = match board.trace(track).filter(|_| board.visible(track)) {
                Some(trace) => dot(trace.color.ink(&theme)),
                None => dot(C::Border),
            };
            let item = line()
                .fill_width()
                .gap(6.)
                .padding_right(19.)
                .key(format!("track-{track}"))
                .child(mark)
                .child(grow(name))
                .child(
                    mono(t.descriptor.ty.to_string())
                        .font_size(11.)
                        .color(C::TextMuted),
                );
            let source = board.source(track);
            verlet_ui::drag::draggable(
                cx,
                item,
                &t.label,
                verlet_ui::drag::Origin::Row,
                move |_| Ok(source.clone()),
            )
        })
        .fill_width()
        .fill_height()
        .accessibility_label("Recorded signals");
        let mut area = grow(column().fill_width().padding_x(6.));
        area = if self.tree.rows().is_empty() {
            area.child(small("No matching signals").key("no-signals").padding(10.))
        } else {
            area.child(tree)
        };
        panel()
            .background(C::Surface)
            .key("browser")
            .child(
                column()
                    .padding(10.)
                    .gap(6.)
                    .fill_width()
                    .child(
                        line()
                            .fill_width()
                            .child(heading("Recorded signals"))
                            .child(spacer())
                            .child(small(tracks.tracks.len().to_string())),
                    )
                    .child(
                        text_input(self.search.clone())
                            .key("search-file")
                            .accessibility_label("Search recorded signals")
                            .placeholder("Search signals")
                            .fill_width()
                            .on_change(cx.listener(
                                |app: &mut Workspace, e: &TextChangeEvent, cx| {
                                    let Some(s) = app.session_mut() else { return };
                                    s.browser.filter(&s.replay.tracks, e.value.clone());
                                    let _ = s.browser.scroll.scroll_to(cx, [0., 0.]);
                                },
                            )),
                    ),
            )
            .child(area)
            .child(self.inspector(cx, s, board))
    }

    fn inspector(&self, cx: Ui<'_, '_>, s: &Session, board: &Board) -> Element {
        let mut pane = column()
            .fill_width()
            .flex_shrink(0.)
            .gap(6.)
            .padding(12.)
            .border_top(1.)
            .border_color(C::Divider)
            .key("inspector");
        let tracks = &s.replay.tracks;
        let Some((track, t)) = self.selected.and_then(|i| Some((i, tracks.tracks.get(i)?))) else {
            return pane.child(small("Select a signal to inspect it."));
        };
        let stream = &tracks.recording.streams()[t.stream];
        let unit = t
            .descriptor
            .unit
            .as_ref()
            .map(|u| format!(" · {u}"))
            .unwrap_or_default();
        pane = pane
            .child(
                line()
                    .fill_width()
                    .gap(4.)
                    .child(
                        small("Inspector")
                            .font_size(11.)
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(spacer())
                    .child(
                        mono(format!("{}{unit}", t.descriptor.ty))
                            .font_size(11.)
                            .color(C::TextMuted),
                    ),
            )
            .child(heading(t.name.clone()).key("inspected").selectable(true));
        // The symbol path of a field that the recorder read from an ELF.
        for path in t.detail().lines().skip(1) {
            pane = pane.child(rxui::tooltip(
                cx,
                small(path.to_owned())
                    .text_overflow(TextOverflow::Ellipsis)
                    .selectable(true),
                path.to_owned(),
            ));
        }
        pane = pane
            .child(small(format!(
                "{} Hz  ·  {}  ·  {} clock",
                stream.rate_hz, stream.binding, stream.clock
            )))
            .child(
                mono(reading(board, track).0)
                    .key("inspected-value")
                    .selectable(true),
            );
        let shown = board.visible(track);
        pane.child(
            line()
                .fill_width()
                .child(
                    grow(
                        button(if shown { "Hide" } else { "Plot" })
                            .leading_icon(style::CHART.clone()),
                    )
                    .key("plot")
                    .variant(if shown {
                        ButtonVariant::Default
                    } else {
                        ButtonVariant::Primary
                    })
                    .on_click(cx.listener(move |app: &mut Workspace, _, _| {
                        if let Some(s) = app.session_mut() {
                            s.panels.show(Panel::Analysis);
                            if let Some(board) = &mut s.board {
                                board.toggle(track);
                            }
                        }
                    })),
                )
                .child(
                    grow(button("Measure").leading_icon(style::MEASURE.clone()))
                        .key("measure-signal")
                        .disabled(!shown)
                        .on_click(cx.listener(move |app: &mut Workspace, _, _| {
                            use verlet_ui::board::Host;
                            app.pause();
                            let Some(s) = app.session_mut() else { return };
                            s.panels.show(Panel::Analysis);
                            if let Some(board) = &mut s.board {
                                let target = board
                                    .charts()
                                    .iter()
                                    .find(|c| c.shows(SignalId::Raw(track)))
                                    .map(|c| (c.id, SignalId::Raw(track)));
                                board.start_measure(target, None);
                            }
                        })),
                ),
        )
    }
}

/// What a signal reads at the cursor or the playhead, and whether that is
/// a value.
fn reading(board: &Board, track: usize) -> (String, bool) {
    let unit = board.tracks().tracks[track].descriptor.unit.as_ref();
    match board.reading(track) {
        Some(WatchEvent::Sample(s)) => (
            match unit {
                Some(unit) => format!("{} {unit}", s.value),
                None => s.value.to_string(),
            },
            true,
        ),
        Some(WatchEvent::Gap { count, reason, .. }) => (format!("Gap ×{count} · {reason}"), false),
        None => ("—".into(), false),
    }
}

/// Every plotted signal with its reading and, while measuring, the change
/// and the mean between the cursors.
pub(super) fn watches(cx: Ui<'_, '_>, s: &Session, board: &Board) -> Element {
    let theme = cx.theme();
    let selection = board.selection();
    let mut signals: Vec<(usize, bool)> = Vec::new();
    for c in board.charts() {
        for t in &c.traces {
            if let Some(track) = t.signal.raw()
                && !signals.iter().any(|(i, _)| *i == track)
            {
                signals.push((track, board.visible(track)));
            }
        }
    }
    let number = |text: String| {
        mono(text)
            .width(108.)
            .flex_shrink(0.)
            .text_align(TextAlign::Right)
            .text_overflow(TextOverflow::Ellipsis)
    };
    let column_name = |text: &str, width: f32| {
        small(text)
            .width(width)
            .flex_shrink(0.)
            .text_align(TextAlign::Right)
    };
    let mut header = line()
        .gap(6.)
        .fill_width()
        .height(30.)
        .flex_shrink(0.)
        .padding_x(10.)
        .child(small("Signal"))
        .child(
            small(signals.len().to_string())
                .padding_x(5.)
                .background(C::RowSelectedInactive)
                .radius(4.),
        )
        .child(spacer())
        .child(column_name(
            if selection.is_some() {
                "At cursor"
            } else {
                "At playhead"
            },
            132.,
        ));
    if selection.is_some() {
        header = header
            .child(column_name("Δy", 108.))
            .child(column_name("Mean", 108.));
    }
    let mut list = grow(column().fill_width().scroll_y()).key("watch-rows");
    if signals.is_empty() {
        list = list.child(
            small("Plot a signal from the browser to watch its value.")
                .key("no-watches")
                .padding(10.),
        );
    }
    for (track, shown) in signals {
        let t = &s.replay.tracks.tracks[track];
        let color = board
            .trace(track)
            .map(|trace| trace.color.ink(&theme))
            .filter(|_| shown);
        let (value, real) = reading(board, track);
        let mut item = line()
            .gap(6.)
            .fill_width()
            .height(28.)
            .flex_shrink(0.)
            .padding_x(10.)
            .accessibility_role(rxui::SemanticRole::Group)
            .accessibility_label(format!("Watch {}", t.name))
            .key(format!("watch-{track}"))
            .border_top(1.)
            .border_color(C::Divider);
        if s.browser.selected() == Some(track) {
            item = item.background(C::RowSelectedInactive);
        }
        item = item
            .child(
                style::swatch(26., color.unwrap_or_else(|| theme.color(C::TextMuted)))
                    .key(format!("watch-toggle-{track}"))
                    .accessibility_label(format!(
                        "{} {}",
                        if shown { "Hide" } else { "Show" },
                        t.name
                    ))
                    .on_click(cx.listener(move |app: &mut Workspace, _, _| {
                        use verlet_ui::board::Host;
                        if let Some(board) = app.board() {
                            board.toggle(track);
                        }
                    })),
            )
            .child(rxui::tooltip(
                cx,
                verlet_ui::drag::draggable(
                    cx,
                    grow(style::name_button(t.label.clone()).color(if shown {
                        C::Text
                    } else {
                        C::TextDisabled
                    }))
                    .key(format!("inspect-{track}"))
                    .accessibility_label(format!("Inspect {}", t.name))
                    .on_click(cx.listener(move |app: &mut Workspace, _, _| app.inspect(track))),
                    &t.label,
                    verlet_ui::drag::Origin::Row,
                    {
                        let source = board.source(track);
                        move |_| Ok(source.clone())
                    },
                ),
                t.detail(),
            ))
            .child(
                number(value)
                    .key(format!("watch-value-{track}"))
                    .width(132.)
                    .color(if real { C::Text } else { C::Warning }),
            );
        if let Some(selection) = selection {
            let stats = selection.stats(SignalId::Raw(track));
            let read = |metric: Option<Metric>| {
                stats.as_ref().map_or_else(
                    || "—".into(),
                    |stats| match metric {
                        Some(metric) => stats.read(metric),
                        None => stats.delta(),
                    },
                )
            };
            item = item
                .child(number(read(None)).key(format!("watch-delta-{track}")))
                .child(number(read(Some(Metric::Mean))));
        }
        list = list.child(item);
    }
    panel()
        .background(C::Background)
        .key("watches")
        .child(header)
        .child(list)
}
