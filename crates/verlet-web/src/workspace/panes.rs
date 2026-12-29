use rxui::{ListValue, controls::TreeState};
use verlet_ui::tracks::{Tracks, stream_name};
#[derive(Clone, PartialEq)]
struct TreeNode {
    key: String,
    parent: Option<String>,
    label: String,
    branch: bool,
}
fn stream_key(stream: usize) -> String {
    format!("stream-{stream}")
}

/// A stream with several fields is a branch. A scalar stream is a leaf.
fn tree(tracks: &Tracks, query: &str) -> TreeState<TreeNode, String> {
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
            key: index.to_string(),
            parent: grouped.then(|| stream_key(t.stream)),
            label: field.map_or_else(|| t.name.clone(), str::to_owned),
            branch: false,
        });
    }

    let values = ListValue::new();
    values.replace(nodes, |node| node.key.clone());
    let state = TreeState::with_branches(
        &values,
        |n| n.key.clone(),
        |n| n.parent.clone(),
        |n| n.branch,
    );
    state.replace_open(branches);
    state
}
use super::{Panel, Session, Workspace};
use rxui::{Align, ElementRef, Entity, Icon, Selection, Ui, Value, View, theme as C};
use verlet_core::WatchEvent;
use verlet_ui::{
    board::{Board, Host},
    drag::{self, Origin},
    layout::SignalId,
    measure::Metric,
    style::{self, dot, heading, line, mono, panel, small},
};

struct Reveal(ElementRef, rxui::RowId, std::cell::Cell<bool>);
impl View for Reveal {
    fn build(&self, ui: &mut Ui<'_, Self>) {
        ui.on_mount(|r, cx| {
            if !r.2.replace(true) {
                cx.reveal(&r.0);
                cx.reveal_row(&r.0, r.1);
            }
        });
    }
}

pub(super) struct Browser {
    search: Value<String>,
    tree: TreeState<TreeNode, String>,
    selected: Option<usize>,
    selection: Selection,
    reference: ElementRef,
    reveal: Option<Entity<Reveal>>,
}
impl Browser {
    pub(super) fn new(tracks: &Tracks) -> Self {
        Self {
            tree: tree(tracks, ""),
            search: Value::new(String::new()),
            selected: None,
            selection: Selection::new(),
            reference: ElementRef::new(),
            reveal: None,
        }
    }
    pub(super) fn selected(&self) -> Option<usize> {
        self.selection
            .get()
            .and_then(|id| self.tree.rows().get(id))
            .and_then(|n| n.key.parse().ok())
            .or(self.selected)
    }
    #[cfg(test)]
    pub(super) fn rows(&self) -> usize {
        self.tree.rows().len()
    }
    pub(super) fn filter(&mut self, tracks: &Tracks, text: String) {
        self.selected = self.selected();
        self.tree = tree(tracks, &text);
        self.search.set(text);
        self.selection.set(
            self.selected
                .and_then(|i| self.tree.uncover(&i.to_string())),
        );
        self.reveal = None;
    }
    pub(super) fn reveal(&mut self, tracks: &Tracks, track: usize) {
        let key = track.to_string();
        if self.tree.uncover(&key).is_none() {
            let collapsed = (0..self.tree.rows().len())
                .filter_map(|i| self.tree.rows().get_at(i))
                .filter(|n| n.branch && !self.tree.is_open(&n.key))
                .map(|n| n.key.clone())
                .collect::<Vec<_>>();
            self.filter(tracks, String::new());
            for key in collapsed {
                self.tree.set_open(key, false);
            }
        }
        self.selected = Some(track);
        if let Some(row) = self.tree.uncover(&key) {
            self.selection.set(Some(row));
            self.reveal = Some(Entity::new(Reveal(
                self.reference.clone(),
                row,
                Default::default(),
            )));
        }
    }
    pub(super) fn view(&self, ui: &mut Ui<'_, Workspace>, s: &Session, _: &Board) {
        let scroll = ui.keep("browser-scroll", rxui::ScrollHandle::new);
        ui.scroll().fill().scroll_handle(&scroll).show(|ui| {
            ui.column()
                .fill_width()
                .height(scroll.area_size()[1].max(300.))
                .background(C::SURFACE)
                .key("browser")
                .show(|ui| {
                    ui.column().padding(10.).gap(6.).fill_width().show(|ui| {
                        line(ui).fill_width().show(|ui| {
                            heading(ui, "Recorded signals");
                            ui.spacer();
                            small(ui, s.replay.tracks.tracks.len().to_string());
                        });
                        ui.text_input(&self.search)
                            .key("search-file")
                            .accessibility_label("Search recorded signals")
                            .placeholder("Search signals")
                            .fill_width()
                            .on_propose(|w, text, _| {
                                if let Some(s) = w.session_mut() {
                                    s.browser.filter(&s.replay.tracks, text);
                                }
                            });
                    });
                    ui.column().fill().padding_x(6.).show(|ui| {
                        ui.part(|w, ui| {
                            if let Some(s) = w.session() {
                                s.browser.signals(ui);
                            }
                        });
                    });
                    ui.part(|w, ui| {
                        if let Some(s) = w.session()
                            && let Some(b) = &s.board
                        {
                            s.browser.inspector(ui, s, b);
                        }
                    });
                });
        });
    }
    fn signals(&self, ui: &mut Ui<'_, Workspace>) {
        self.search.get();
        if self.tree.rows().is_empty() {
            small(ui, "No matching signals")
                .key("no-signals")
                .padding(10.);
            return;
        }
        let rows = rxui::controls::tree(&self.tree, |ui| {
            ui.part(|w: &Workspace, node, ui| {
                let Some(s) = w.session() else { return };
                let Some(board) = &s.board else { return };
                let Ok(track) = node.key.parse::<usize>() else {
                    line(ui).key(node.key.clone()).gap(5.).show(|ui| {
                        ui.icon(Icon::FOLDER)
                            .width(14.)
                            .height(14.)
                            .color(C::TEXT_MUTED);
                        ui.label(node.label.clone())
                            .font_size(13.)
                            .ellipsis(rxui::Ellipsis::End)
                            .fill_width()
                            .font_weight(600);
                    });
                    return;
                };
                let Some(t) = s.replay.tracks.tracks.get(track) else {
                    return;
                };
                let color = board
                    .trace(track)
                    .filter(|_| board.visible(track))
                    .map_or(C::BORDER, |trace| trace.color.ink(&ui.theme()));
                let item = line(ui)
                    .fill_width()
                    .gap(6.)
                    .padding_right(19.)
                    .key(format!("track-{track}"))
                    .on_pointer_down(move |w, e, cx| {
                        if e.button != Some(rxui::PointerButton::Primary) {
                            return;
                        }
                        if let Some(s) = w.session_mut() {
                            cx.stop_propagation();
                            let b = &mut s.browser;
                            cx.focus(&b.reference);
                            b.selected = Some(track);
                            b.selection.set(b.tree.uncover(&track.to_string()));
                        }
                    });
                let source = board.source(track);
                drag::draggable(item, &t.label, Origin::Row, move |_| Ok(source.clone())).show(
                    |ui| {
                        dot(ui, color);
                        ui.label(node.label.clone())
                            .font_size(13.)
                            .ellipsis(rxui::Ellipsis::End)
                            .fill_width();
                        mono(ui, t.descriptor.ty.to_string())
                            .font_size(11.)
                            .color(C::TEXT_MUTED);
                    },
                );
            });
        })
        .selection(&self.selection)
        .row_height(24.);
        ui.add(rows)
            .fill()
            .reference(&self.reference)
            .accessibility_label("Recorded signals");
        if let Some(reveal) = &self.reveal {
            ui.view(reveal);
        }
    }
    fn inspector(&self, ui: &mut Ui<'_, Workspace>, s: &Session, board: &Board) {
        ui.column()
            .fill_width()
            .gap(6.)
            .padding(12.)
            .border_top(1.)
            .border_color(C::DIVIDER)
            .key("inspector")
            .show(|ui| {
                let tracks = &s.replay.tracks;
                let Some((track, t)) = self
                    .selected()
                    .and_then(|i| Some((i, tracks.tracks.get(i)?)))
                else {
                    small(ui, "Select a signal to inspect it.");
                    return;
                };
                let stream = &tracks.recording.streams()[t.stream];
                let unit = t
                    .descriptor
                    .unit
                    .as_ref()
                    .map(|u| format!(" · {u}"))
                    .unwrap_or_default();
                line(ui).fill_width().gap(4.).show(|ui| {
                    small(ui, "Inspector").font_size(11.).font_weight(600);
                    ui.spacer();
                    mono(ui, format!("{}{unit}", t.descriptor.ty))
                        .font_size(11.)
                        .color(C::TEXT_MUTED);
                });
                heading(ui, t.name.clone()).key("inspected").selectable();
                for path in t.detail().lines().skip(1) {
                    small(ui, path.to_owned())
                        .ellipsis(rxui::Ellipsis::End)
                        .selectable()
                        .tooltip(path.to_owned());
                }
                small(
                    ui,
                    format!(
                        "{} Hz  ·  {}  ·  {} clock",
                        stream.rate_hz, stream.binding, stream.clock
                    ),
                );
                ui.part(move |w, ui| {
                    if let Some(b) = w.charts().filter(|b| track < b.tracks().tracks.len()) {
                        mono(ui, reading(b, track).0)
                            .key("inspected-value")
                            .selectable();
                    }
                });
                let shown = board.visible(track);
                line(ui).fill_width().show(|ui| {
                    let plot = ui
                        .button(if shown { "Hide" } else { "Plot" })
                        .leading_icon(*style::CHART)
                        .fill_width()
                        .key("plot")
                        .on_click(move |w, cx| {
                            if let Some(s) = w.session_mut() {
                                s.panels.show(Panel::Analysis);
                                if let Some(b) = &mut s.board {
                                    b.toggle(track);
                                }
                                cx.notify();
                            }
                        });
                    if !shown {
                        plot.primary();
                    }
                    ui.button("Measure")
                        .leading_icon(*style::MEASURE)
                        .fill_width()
                        .key("measure-signal")
                        .disabled(!shown)
                        .on_click(move |w, cx| {
                            w.pause();
                            if let Some(s) = w.session_mut() {
                                s.panels.show(Panel::Analysis);
                                if let Some(board) = &mut s.board {
                                    let target = board
                                        .charts()
                                        .iter()
                                        .find(|c| c.shows(SignalId::Raw(track)))
                                        .map(|c| (c.id, SignalId::Raw(track)));
                                    board.start_measure(target, None);
                                }
                                cx.notify();
                            }
                        });
                });
            });
    }
}
fn reading(board: &Board, track: usize) -> (String, bool) {
    let descriptor = &board.tracks().tracks[track].descriptor;
    match board.reading(track) {
        Some(WatchEvent::Sample(s)) => (descriptor.display_value(&s.value), true),
        Some(WatchEvent::Gap { count, reason, .. }) => (format!("Gap ×{count} · {reason}"), false),
        None => ("—".into(), false),
    }
}
pub(super) fn watches(ui: &mut Ui<'_, Workspace>, s: &Session, board: &Board) {
    let theme = ui.theme();
    let selection = board.selection();
    let mut signals = Vec::new();
    for c in board.charts() {
        for t in &c.traces {
            if let Some(track) = t.signal.raw()
                && !signals.contains(&track)
            {
                signals.push(track);
            }
        }
    }
    panel(ui)
        .background(C::BACKGROUND)
        .key("watches")
        .show(|ui| {
            line(ui)
                .gap(6.)
                .fill_width()
                .height(30.)
                .padding_x(10.)
                .show(|ui| {
                    small(ui, "Signal");
                    small(ui, signals.len().to_string())
                        .padding_x(5.)
                        .background(C::ROW_SELECTED_INACTIVE)
                        .radius(4.);
                    ui.spacer();
                    small(
                        ui,
                        if selection.is_some() {
                            "At cursor"
                        } else {
                            "At playhead"
                        },
                    )
                    .width(132.)
                    .text_align(Align::End);
                    if selection.is_some() {
                        for label in ["Δy", "Mean"] {
                            small(ui, label).width(108.).text_align(Align::End);
                        }
                    }
                });
            ui.scroll().fill().key("watch-rows").show(|ui| {
                ui.column().fill_width().show(|ui| {
                    if signals.is_empty() {
                        small(ui, "Plot a signal from the browser to watch its value.")
                            .key("no-watches")
                            .padding(10.);
                    }
                    for track in signals {
                        let shown = board.visible(track);
                        let t = &s.replay.tracks.tracks[track];
                        let color = board
                            .trace(track)
                            .map(|trace| trace.color.ink(&theme))
                            .filter(|_| shown)
                            .unwrap_or(C::TEXT_MUTED);
                        let item = line(ui)
                            .gap(6.)
                            .fill_width()
                            .height(28.)
                            .padding_x(10.)
                            .accessibility_role(rxui::Role::Group)
                            .accessibility_label(format!("Watch {}", t.name))
                            .key(format!("watch-{track}"))
                            .border_top(1.)
                            .border_color(C::DIVIDER);
                        let item = if s.browser.selected() == Some(track) {
                            item.background(C::ROW_SELECTED_INACTIVE)
                        } else {
                            item
                        };
                        item.show(|ui| {
                            style::swatch(ui, 26., color)
                                .key(format!("watch-toggle-{track}"))
                                .accessibility_label(format!(
                                    "{} {}",
                                    if shown { "Hide" } else { "Show" },
                                    t.name
                                ))
                                .on_click(move |w, cx| {
                                    if let Some(b) = w.board() {
                                        b.toggle(track);
                                        cx.notify();
                                    }
                                });
                            let name = style::name_button(ui, t.label.clone())
                                .color(if shown { C::TEXT } else { C::TEXT_DISABLED })
                                .fill_width()
                                .key(format!("inspect-{track}"))
                                .accessibility_label(format!("Inspect {}", t.name))
                                .on_click(move |w, cx| {
                                    w.inspect(track);
                                    cx.notify();
                                });
                            let source = board.source(track);
                            drag::draggable(name, &t.label, Origin::Row, move |_| {
                                Ok(source.clone())
                            })
                            .tooltip(t.detail());
                            ui.part(move |w, ui| {
                                if let Some(b) =
                                    w.charts().filter(|b| track < b.tracks().tracks.len())
                                {
                                    let (value, real) = reading(b, track);
                                    mono(ui, value)
                                        .key(format!("watch-value-{track}"))
                                        .width(132.)
                                        .text_align(Align::End)
                                        .ellipsis(rxui::Ellipsis::End)
                                        .color(if real { C::TEXT } else { C::WARNING });
                                }
                            });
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
                                mono(ui, read(None))
                                    .width(108.)
                                    .text_align(Align::End)
                                    .ellipsis(rxui::Ellipsis::End)
                                    .key(format!("watch-delta-{track}"));
                                mono(ui, read(Some(Metric::Mean)))
                                    .width(108.)
                                    .text_align(Align::End)
                                    .ellipsis(rxui::Ellipsis::End);
                            }
                        });
                    }
                });
            });
        });
}
