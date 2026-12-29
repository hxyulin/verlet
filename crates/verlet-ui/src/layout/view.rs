//! The dividers between charts and the drag that moves a chart by its title.
//! RXUI's own split reports no double-click and has one pair of panes. These
//! dividers resize two neighbours inside a stack that can also scroll.
use super::{
    Chart, ChartId, Edge, Edit, Layout,
    rows::{Fit, GAP, Grip, MIN_WIDTH, Resize, Slot, shown_share},
};
use rxui::{Cursor, DragEvent, Key, PointerButton, Role, Ui, theme as C};
/// Pixels that an arrow key moves a divider.
const NUDGE: f32 = 16.;

/// A chart held by its title. Never part of layout or undo.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Moving {
    pub chart: ChartId,
    pub over: Option<(ChartId, Edge)>,
}

/// The payload of a title drag.
struct Title(ChartId);

pub trait Host: Sized + 'static {
    /// The chart being moved. `None` when no charts are shown.
    fn moving(&mut self) -> Option<&mut Option<Moving>>;
    fn resize(&mut self, step: Resize);
    fn arrange(&mut self, edit: Edit);
    /// Draft name and color of the trace being edited.
    fn trace_inputs(&mut self) -> Option<(&mut String, &mut String)>;
}

type Section<'a, V> = Box<dyn FnOnce(&mut Ui<'_, V>) + 'a>;

/// A chart ready to be placed in its row.
pub struct Piece<'a, V: 'static> {
    pub header: Section<'a, V>,
    pub body: Section<'a, V>,
    pub overlay: Section<'a, V>,
    pub drag: &'a crate::drag::TraceDrag,
    pub offsets: Vec<String>,
    /// Extra height below the plot for pins or trial controls.
    pub below: f32,
    /// Height that does not scale, such as a time axis.
    pub base: f32,
    /// Minimum height including `base`, before offsets and controls.
    pub content: f32,
}

/// A stack this wide puts the two charts of a row on top of each other. The
/// stored rows stay as they are.
pub fn narrow(width: f32) -> bool {
    width < 2. * MIN_WIDTH + GAP
}

/// Width of chart `i` of a row in a stack of this inner width.
pub fn chart_width(row: &[Chart], i: usize, width: f32) -> f32 {
    match row.get(1).and_then(|c| c.beside) {
        Some(stored) if !narrow(width) => {
            let pair = width - GAP;
            let left = shown_share(stored, pair);
            pair * if i == 0 { left } else { 1. - left }
        }
        _ => width,
    }
}

/// Lay out `pieces`, one for each chart of `rows` in order, with a divider
/// between neighbours. The parent is a column without a gap. `space` is its
/// inner size, once it is known.
pub fn arrange<V: Host + crate::drag::Host>(
    ui: &mut Ui<'_, V>,
    rows: &[&[Chart]],
    pieces: Vec<Piece<'_, V>>,
    space: [f32; 2],
) {
    let [width, height] = space;
    let stacked = narrow(width);
    let mut pieces = pieces.into_iter();
    let mut slots = vec![];
    let mut groups = vec![];
    for charts in rows {
        let mut pieces: Vec<_> = pieces.by_ref().take(charts.len()).collect();
        // Match both edges of the plots. A counter may need an offset
        // above one plot while the other has a footer below it.
        let offsets = !stacked && pieces.iter().any(|p| !p.offsets.is_empty());
        let below = pieces.iter().map(|p| p.below).fold(0., f32::max);
        for p in &mut pieces {
            if !p.offsets.is_empty() || offsets {
                p.content += crate::chart::LINE + crate::chart::GAP;
            }
            p.content += if stacked { p.below } else { below };
        }
        let bases = pieces.iter().map(|p| p.base);
        let contents = pieces.iter().map(|p| p.content);
        let (base, content, lanes) = if stacked {
            let gaps = GAP * (pieces.len() - 1) as f32;
            (
                bases.sum::<f32>() + gaps,
                contents.sum::<f32>() + gaps,
                pieces.len() as u8,
            )
        } else {
            (bases.fold(0., f32::max), contents.fold(0., f32::max), 1)
        };
        let slot = Slot {
            chart: charts[0].id,
            base,
            content,
            lanes,
        };
        slots.push(slot);
        groups.push((pieces, offsets, below));
    }
    let fit = Fit {
        available: height - GAP * slots.len().saturating_sub(1) as f32,
        slots,
    };
    let weights = rows.iter().map(|r| r[0].weight).collect::<Vec<_>>();
    let (heights, _) = fit.heights(&weights);
    for (index, ((pieces, offsets, below), charts)) in groups.into_iter().zip(rows).enumerate() {
        let height = heights[index];
        let row = if stacked {
            ui.column().gap(GAP)
        } else {
            ui.row()
        };
        let extra = (height
            - GAP * pieces.len().saturating_sub(1) as f32
            - pieces.iter().map(|p| p.content).sum::<f32>())
            / pieces.len() as f32;
        row.key(format!("chart-row-{}", charts[0].id.0))
            .height(height)
            .fill_width()
            .show(|ui| {
                for (i, p) in pieces.into_iter().enumerate() {
                    if !stacked && i > 0 {
                        divider(
                            ui,
                            false,
                            Edit::Equalize(Some(charts[i].id)),
                            Grip::Column(charts[i].id, width - GAP),
                        )
                        .key(format!("column-divider-{}", charts[i].id.0))
                        .accessibility_label("Chart width")
                        .width(GAP)
                        .fill_height();
                    }
                    let h = if stacked { p.content + extra } else { height };
                    p.drag
                        .chart(charts[i].id, ui.stack())
                        .key(format!("group-{}", charts[i].id.0))
                        .width(chart_width(charts, i, width))
                        .height(h)
                        .show(|ui| {
                            ui.column().fill().gap(crate::chart::GAP).show(|ui| {
                                (p.header)(ui);
                                if offsets || !p.offsets.is_empty() {
                                    crate::style::mono(ui, p.offsets.join("    "))
                                        .color(C::TEXT_MUTED)
                                        .selectable()
                                        .height(crate::chart::LINE);
                                }
                                (p.body)(ui);
                                if !stacked && p.below < below {
                                    ui.block()
                                        .height((below - p.below - crate::chart::GAP).max(0.));
                                }
                            });
                            (p.overlay)(ui);
                        });
                }
            });
        if index + 1 < rows.len() {
            let id = charts[0].id;
            divider(ui, true, Edit::Equalize(None), Grip::Row(id, fit.clone()))
                .key(format!("row-divider-{}", id.0))
                .accessibility_label("Row height")
                .fill_width()
                .height(GAP);
        }
    }
}

fn divider<'a, 'u, V: Host>(
    ui: &'a mut Ui<'u, V>,
    vertical: bool,
    even: Edit,
    grip: Grip,
) -> rxui::Element<'a, Ui<'u, V>, rxui::kinds::Block> {
    let along = move |[x, y]: [f32; 2]| if vertical { y } else { x };
    let on_key = grip.clone();
    let on_enter = even.clone();
    ui.block()
        .focusable(true)
        .radius(2.)
        .accessibility_role(Role::Splitter)
        .cursor(if vertical {
            Cursor::RowResize
        } else {
            Cursor::ColumnResize
        })
        .on_double_click(move |host, cx| {
            host.arrange(even.clone());
            cx.notify();
        })
        .on_pointer_down(move |host, e, cx| {
            if e.button == Some(PointerButton::Primary) {
                cx.capture_pointer();
                host.resize(Resize::Begin(grip.clone()));
                cx.notify();
            }
        })
        .on_pointer_move(move |host, e, cx| {
            if let Some(d) = e.drag {
                host.resize(Resize::To(along(d)));
                cx.notify();
            }
        })
        .on_pointer_up(|host, e, cx| {
            host.resize(if e.is_cancelled {
                Resize::Cancel
            } else {
                Resize::End
            });
            cx.notify();
        })
        .on_key(move |host, e, cx| {
            match (e.key, vertical) {
                (Key::Up, true) | (Key::Left, false) => {
                    host.resize(Resize::Nudge(on_key.clone(), -NUDGE))
                }
                (Key::Down, true) | (Key::Right, false) => {
                    host.resize(Resize::Nudge(on_key.clone(), NUDGE))
                }
                (Key::Enter, _) => host.arrange(on_enter.clone()),
                (Key::Escape, _) => host.resize(Resize::Cancel),
                _ => return,
            }
            cx.prevent_default();
            cx.notify();
        })
        .on_raw_key(|host, e, cx| {
            if !e.is_pressed {
                host.resize(Resize::End);
                cx.notify();
            }
        })
        .on_focus(|host, focused, cx| {
            if !focused {
                host.resize(Resize::End);
                cx.notify();
            }
        })
}
pub fn title<'a, 'u, V: Host>(
    ui: &'a mut Ui<'u, V>,
    id: ChartId,
    name: String,
) -> rxui::Element<'a, Ui<'u, V>, rxui::kinds::Label> {
    crate::style::heading(ui, name.clone())
        .key(format!("title-{}", id.0))
        .cursor(Cursor::Grab)
        .on_double_click(move |host, cx| {
            host.arrange(Edit::Maximize(id));
            cx.notify();
        })
        .on_drag_start(move |host, _, cx| {
            if let Some(m) = host.moving() {
                *m = Some(Moving {
                    chart: id,
                    over: None,
                });
                let name = name.clone();
                cx.start_drag(Title(id), move |_, ui| {
                    crate::style::heading(ui, name.clone())
                        .key("drag-cursor")
                        .padding(8.)
                        .width(192.)
                        .raised();
                });
                cx.notify();
            }
        })
        .on_drag_end(|host, _, cx| {
            if let Some(m) = host.moving() {
                *m = None;
                cx.notify();
            }
        })
}
pub fn zones<V: Host, P>(
    ui: &mut Ui<'_, V>,
    moving: Option<Moving>,
    layout: &Layout<P>,
    target: ChartId,
) {
    let Some(moving) = moving.filter(|m| m.chart != target) else {
        return;
    };
    let sides = layout.accepts(moving.chart, target, Edge::Left);
    let zone = |ui: &mut Ui<'_, V>, edge: Edge| {
        ui.block()
            .key(format!("drop-{}-{edge:?}", target.0))
            .fill()
            .on_drag_over(move |host, _: &DragEvent<Title>, cx| {
                if let Some(Some(m)) = host.moving()
                    && m.over != Some((target, edge))
                {
                    m.over = Some((target, edge));
                    cx.notify();
                }
            })
            .on_drag_leave(move |host, cx| {
                if let Some(Some(m)) = host.moving()
                    && m.over == Some((target, edge))
                {
                    m.over = None;
                    cx.notify();
                }
            })
            .on_drop(move |host, e: &DragEvent<Title>, cx| {
                host.arrange(Edit::Arrange(e.payload.0, target, edge));
                cx.notify();
            });
    };
    ui.row().fill().show(|ui| {
        if sides {
            zone(ui, Edge::Left);
        }
        ui.column()
            .width_fraction(if sides { 0.5 } else { 1. })
            .fill_height()
            .show(|ui| {
                zone(ui, Edge::Above);
                zone(ui, Edge::Below);
            });
        if sides {
            zone(ui, Edge::Right);
        }
    });
    if let Some((_, edge)) = moving.over.filter(|(id, _)| *id == target) {
        let mark = ui
            .block()
            .key("drop-preview")
            .pointer_events(false)
            .radius(4.)
            .border(1.)
            .border_color(C::FOCUS)
            .background(C::FOCUS.with_alpha(0.15));
        match edge {
            Edge::Above | Edge::Below => {
                mark.fill_width().height_fraction(0.5).align_self(
                    rxui::Align::Start,
                    if edge == Edge::Above {
                        rxui::Align::Start
                    } else {
                        rxui::Align::End
                    },
                );
            }
            Edge::Left | Edge::Right => {
                mark.fill_height().width_fraction(0.5).align_self(
                    if edge == Edge::Left {
                        rxui::Align::Start
                    } else {
                        rxui::Align::End
                    },
                    rxui::Align::Start,
                );
            }
        }
    }
}
pub fn chart_menu<V: Host, P>(
    ui: &mut Ui<'_, V>,
    layout: &Layout<P>,
    c: &Chart,
    rename: impl FnOnce(&mut Ui<'_, V>),
) {
    let id = c.id;
    let rows = layout.rows();
    let row = rows
        .iter()
        .position(|row| row.iter().any(|other| other.id == id))
        .expect("active chart menu");
    let paired = rows[row].len() == 2;
    // A drop beside the neighbour above, or below for the first row.
    let beside = if row == 0 {
        rows.get(1)
    } else {
        rows.get(row - 1)
    }
    .filter(|other| !paired && other.len() == 1)
    .map(|other| (other[0].id, other[0].name()));
    ui.column().gap(1.).show(|ui| {
        rename(ui);
        let mut action = |key: &str, text: &str, edit: Edit, disabled: bool| {
            crate::style::quiet(ui, text)
                .key(key)
                .fill_width()
                .text_align(rxui::Align::Start)
                .disabled(disabled)
                .on_click(move |host, cx| {
                    host.arrange(edit.clone());
                    cx.notify();
                });
        };
        action(
            "maximize",
            if layout.maximized.is_some() {
                "Restore"
            } else {
                "Maximize"
            },
            Edit::Maximize(id),
            false,
        );
        action("duplicate", "Duplicate", Edit::Duplicate(id), false);
        action("up", "Move up", Edit::Reorder(id, -1), row == 0 && !paired);
        action(
            "down",
            "Move down",
            Edit::Reorder(id, 1),
            row + 1 == rows.len() && !paired,
        );
        if let Some((other, name)) = beside {
            action(
                "beside",
                &format!("Place beside {name}"),
                Edit::Arrange(id, other, Edge::Right),
                false,
            );
        }
        if paired {
            action(
                "even-widths",
                "Equal widths",
                Edit::Equalize(Some(id)),
                false,
            );
        }
        if rows.len() > 1 {
            action("even-heights", "Equal heights", Edit::Equalize(None), false);
        }
        action(
            "taller",
            "Taller",
            Edit::Resize(id, c.height + 1),
            c.height == 4,
        );
        action(
            "shorter",
            "Shorter",
            Edit::Resize(id, c.height - 1),
            c.height == 1,
        );
        action("remove-chart", "Remove chart", Edit::Close(id), false);
    });
}
