//! The dividers between charts and the drag that moves a chart by its title.
//! RXUI's own split reports no double-click and has one pair of panes. These
//! dividers resize two neighbours inside a stack that can also scroll.
use super::{
    Chart, ChartId, Edge, Edit, Layout,
    rows::{Fit, GAP, Grip, MIN_WIDTH, Resize, Slot, UNIT, shown_share},
};
use rxui::{
    Axis, Cursor, Element, FocusEvent, HoverEvent, IntoElement, KeyInput, KeyboardKey, PaintStyle,
    PointerButton, PointerCancelReason, PointerEvents, PointerInput, SemanticRole, ThemeColor as C,
    ViewContext, column, row,
};

/// Pixels that an arrow key moves a divider.
const NUDGE: f32 = 16.;
/// Pointer travel that turns a press on a title into a drag.
const SLOP: f32 = 5.;

/// A chart held by its title. Never part of layout or undo.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Moving {
    pub chart: ChartId,
    position: [f32; 2],
    pub over: Option<(ChartId, Edge)>,
}

impl Moving {
    pub fn cursor(&self, charts: &[Chart]) -> Option<Element> {
        let chart = charts.iter().find(|c| c.id == self.chart)?;
        Some(crate::drag::cursor(
            self.position,
            crate::style::heading(chart.name()).text_overflow(rxui::TextOverflow::Ellipsis),
        ))
    }
}

pub trait Host: Sized + 'static {
    /// The chart being moved. `None` when no charts are shown.
    fn moving(&mut self) -> Option<&mut Option<Moving>>;
    fn resize(&mut self, step: Resize);
    fn arrange(&mut self, edit: Edit);
    /// Draft name and color of the trace being edited.
    fn trace_inputs(&mut self) -> Option<(&mut String, &mut String)>;
}

/// A chart ready to be placed in its row.
pub struct Piece {
    /// The outer column with its single-line header.
    pub element: Element,
    pub offsets: Vec<String>,
    /// Plot, time labels, optional controls and drop zones in paint order.
    pub children: Vec<Element>,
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
pub fn arrange<V: Host>(
    cx: &ViewContext<'_, V>,
    rows: &[&[Chart]],
    pieces: Vec<Piece>,
    space: Option<[f32; 2]>,
) -> Vec<Element> {
    let [width, height] = space.unwrap_or_default();
    let stacked = space.is_some_and(|[width, _]| narrow(width));
    let mut pieces = pieces.into_iter();
    let mut slots = vec![];
    let mut elements = vec![];
    for charts in rows {
        let mut pieces: Vec<_> = pieces.by_ref().take(charts.len()).collect();
        // Match both edges of the plots. A counter may need an offset
        // above one plot while the other has a footer below it.
        let offsets = !stacked && pieces.iter().any(|p| !p.offsets.is_empty());
        let below = pieces.iter().map(|p| p.below).fold(0., f32::max);
        for p in &mut pieces {
            if !p.offsets.is_empty() || offsets {
                let line = if p.offsets.is_empty() {
                    row()
                } else {
                    crate::style::mono(p.offsets.join("    "))
                        .color(C::TextMuted)
                        .text_overflow(rxui::TextOverflow::Ellipsis)
                        .selectable(true)
                };
                p.children.insert(0, line.height(crate::chart::LINE));
                p.content += crate::chart::LINE + crate::chart::GAP;
            }
            if !stacked && p.below < below {
                let padding = below - p.below;
                p.children
                    .push(row().height((padding - crate::chart::GAP).max(0.)));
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
        let weight = charts[0].weight;
        let mut line = if stacked { column().gap(GAP) } else { row() }
            .key(format!("chart-row-{}", charts[0].id.0))
            .fill_width()
            .flex_shrink(0.)
            .flex_grow(slot.grow(weight))
            .flex_basis(base)
            .min_height(slot.floor(weight));
        let pair = (width - GAP).max(0.);
        let share = charts
            .get(1)
            .and_then(|c| c.beside)
            .map_or(1., |stored| shown_share(stored, pair));
        for (i, (chart, piece)) in charts.iter().zip(pieces).enumerate() {
            let element = piece.element.min_width(0.).children(piece.children);
            if stacked {
                line = line.child(
                    element
                        .flex_grow(1.)
                        .flex_basis(piece.base)
                        .min_height(piece.content),
                );
                continue;
            }
            if i > 0 {
                line = line.child(column_divider(cx, chart.id, pair));
            }
            let grow = if i == 0 { share } else { 1. - share };
            line = line.child(element.flex_basis(0.).flex_grow(grow * f32::from(UNIT)));
        }
        slots.push(slot);
        elements.push(line);
    }
    let fit = Fit {
        available: height - GAP * slots.len().saturating_sub(1) as f32,
        slots,
    };
    let last = elements.len().saturating_sub(1);
    let mut out = vec![];
    for (i, element) in elements.into_iter().enumerate() {
        out.push(element);
        if i < last {
            out.push(row_divider(cx, fit.slots[i].chart, fit.clone()));
        }
    }
    out
}

/// The divider below the row that starts with `above`.
fn row_divider<V: Host>(cx: &ViewContext<'_, V>, above: ChartId, fit: Fit) -> Element {
    divider(
        cx,
        Axis::Vertical,
        Edit::Equalize(None),
        Grip::Row(above, fit),
    )
    .key(format!("row-divider-{}", above.0))
    .accessibility_label("Row height")
    .fill_width()
    .height(GAP)
}

/// The divider left of `right`, the second chart of a pair. `width` is what
/// the two charts share.
fn column_divider<V: Host>(cx: &ViewContext<'_, V>, right: ChartId, width: f32) -> Element {
    divider(
        cx,
        Axis::Horizontal,
        Edit::Equalize(Some(right)),
        Grip::Column(right, width),
    )
    .key(format!("column-divider-{}", right.0))
    .accessibility_label("Chart width")
    .width(GAP)
}

fn divider<V: Host>(cx: &ViewContext<'_, V>, axis: Axis, even: Edit, grip: Grip) -> Element {
    let vertical = axis == Axis::Vertical;
    let along = move |[x, y]: [f32; 2]| if vertical { y } else { x };
    let on_key = grip.clone();
    let on_enter = even.clone();
    row()
        .flex_shrink(0.)
        .radius(2.)
        .focusable(true)
        .cursor(if vertical {
            Cursor::ResizeRow
        } else {
            Cursor::ResizeColumn
        })
        .hover_style(PaintStyle::new().background(C::Divider))
        .accessibility_role(SemanticRole::Splitter)
        .accessibility_description("Arrow keys resize. Enter makes both sides equal.")
        .on_pointer_down(cx.listener(move |host: &mut V, e: &PointerInput, _| {
            if e.button != Some(PointerButton::Primary) {
                return;
            }
            if e.click_count == 2 {
                host.arrange(even.clone());
                return;
            }
            e.capture_pointer();
            host.resize(Resize::Begin(grip.clone()));
        }))
        .on_pointer_move(cx.listener(move |host: &mut V, e: &PointerInput, _| {
            if e.buttons.contains(PointerButton::Primary)
                && let Some(delta) = e.drag_delta()
            {
                host.resize(Resize::To(along(delta)));
            }
        }))
        .on_pointer_up(cx.listener(|host: &mut V, _: &PointerInput, _| {
            host.resize(Resize::End);
        }))
        .on_pointer_cancel(cx.listener(|host: &mut V, e: &PointerInput, _| {
            host.resize(if e.cancel_reason == Some(PointerCancelReason::Escape) {
                Resize::Cancel
            } else {
                Resize::End
            });
        }))
        .on_key_down(cx.listener(move |host: &mut V, e: &KeyInput, _| {
            let delta = match (&e.event.key, vertical) {
                (KeyboardKey::ArrowUp, true) | (KeyboardKey::ArrowLeft, false) => -NUDGE,
                (KeyboardKey::ArrowDown, true) | (KeyboardKey::ArrowRight, false) => NUDGE,
                (KeyboardKey::Enter, _) => {
                    host.arrange(on_enter.clone());
                    e.prevent_default();
                    return;
                }
                _ => return,
            };
            host.resize(Resize::Nudge(on_key.clone(), delta));
            e.prevent_default();
        }))
        // Holding an arrow key is one gesture.
        .on_key_up(cx.listener(|host: &mut V, _: &KeyInput, _| host.resize(Resize::End)))
        .on_focus_change(cx.listener(|host: &mut V, e: &FocusEvent, _| {
            if !e.focused {
                host.resize(Resize::End);
            }
        }))
}

/// Drag a chart by its title. A double-click maximizes or restores it.
pub fn title<V: Host>(cx: &ViewContext<'_, V>, id: ChartId, name: Element) -> Element {
    name.key(format!("title-{}", id.0))
        .cursor(Cursor::Grab)
        .on_pointer_down(cx.listener(move |host: &mut V, e: &PointerInput, _| {
            if e.button != Some(PointerButton::Primary) {
                return;
            }
            if e.click_count == 2 {
                host.arrange(Edit::Maximize(id));
            } else {
                e.capture_pointer();
            }
        }))
        .on_pointer_move(cx.listener(move |host: &mut V, e: &PointerInput, _| {
            if e.drag_delta().is_some_and(|[x, y]| x.hypot(y) >= SLOP)
                && let Some(moving) = host.moving()
            {
                moving
                    .get_or_insert(Moving {
                        chart: id,
                        position: e.position,
                        over: None,
                    })
                    .position = e.position;
            }
        }))
        .on_pointer_up(cx.listener(|host: &mut V, _: &PointerInput, _| {
            if let Some(Moving {
                chart,
                over: Some((target, edge)),
                ..
            }) = host.moving().and_then(Option::take)
            {
                host.arrange(Edit::Arrange(chart, target, edge));
            }
        }))
        .on_pointer_cancel(cx.listener(|host: &mut V, _: &PointerInput, _| {
            if let Some(moving) = host.moving() {
                *moving = None;
            }
        }))
}

/// Drop zones over one chart while another is held. The chart element adds
/// them last. They exist only during the drag, so a plot keeps its input.
pub fn zones<V: Host, P>(
    cx: &ViewContext<'_, V>,
    moving: Option<Moving>,
    layout: &Layout<P>,
    target: ChartId,
) -> Option<Element> {
    let moving = moving.filter(|m| m.chart != target)?;
    let zone = |edge: Edge| {
        row()
            .key(format!("drop-{}-{edge:?}", target.0))
            .min_width(0.)
            .min_height(0.)
            .flex_basis(0.)
            .flex_grow(1.)
            .on_hover(cx.listener(move |host: &mut V, e: &HoverEvent, _| {
                if let Some(Some(m)) = host.moving() {
                    if e.hovered {
                        m.over = Some((target, edge));
                    } else if m.over == Some((target, edge)) {
                        m.over = None;
                    }
                }
            }))
    };
    let middle = column()
        .flex_basis(0.)
        .flex_grow(2.)
        .fill_height()
        .child(zone(Edge::Above).fill_width())
        .child(zone(Edge::Below).fill_width());
    let mut layer = row().absolute().inset(0.);
    layer = if layout.accepts(moving.chart, target, Edge::Left) {
        layer
            .child(zone(Edge::Left).fill_height())
            .child(middle)
            .child(zone(Edge::Right).fill_height())
    } else {
        layer.child(middle)
    };
    if let Some((_, edge)) = moving.over.filter(|(id, _)| *id == target) {
        let mark = row()
            .key("drop-preview")
            .absolute()
            .pointer_events(PointerEvents::None)
            .radius(4.)
            .border(1., C::Focus)
            .child(
                row()
                    .absolute()
                    .inset(0.)
                    .background(C::Focus)
                    .opacity(0.15),
            );
        layer = layer.child(match edge {
            Edge::Above => mark.top(0.).left(0.).fill_width().height_percent(0.5),
            Edge::Below => mark.bottom(0.).left(0.).fill_width().height_percent(0.5),
            Edge::Left => mark.top(0.).left(0.).fill_height().width_percent(0.5),
            Edge::Right => mark.top(0.).right(0.).fill_height().width_percent(0.5),
        });
    }
    Some(layer)
}

/// The chart menu has the same layout commands in live and recorded views.
/// The host supplies the title editor because it owns the draft.
pub fn chart_menu<V: Host, P>(
    cx: &ViewContext<'_, V>,
    layout: &Layout<P>,
    c: &Chart,
    rename: Element,
) -> Element {
    let action = |key: &'static str, text: &str, edit: Edit| {
        crate::style::quiet(text)
            .key(key)
            .fill_width()
            .text_align(rxui::TextAlign::Left)
            .on_click(cx.listener(move |host: &mut V, _, _| host.arrange(edit.clone())))
    };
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
    column()
        .fill_width()
        .gap(1.)
        .child(rename)
        .child(action(
            "maximize",
            if layout.maximized.is_some() {
                "Restore"
            } else {
                "Maximize"
            },
            Edit::Maximize(id),
        ))
        .child(action("duplicate", "Duplicate", Edit::Duplicate(id)))
        .child(action("up", "Move up", Edit::Reorder(id, -1)).disabled(row == 0 && !paired))
        .child(
            action("down", "Move down", Edit::Reorder(id, 1))
                .disabled(row + 1 == rows.len() && !paired),
        )
        .children(beside.map(|(other, name)| {
            action(
                "beside",
                &format!("Place beside {name}"),
                Edit::Arrange(id, other, Edge::Right),
            )
        }))
        .children(paired.then(|| action("even-widths", "Equal widths", Edit::Equalize(Some(id)))))
        .children(
            (rows.len() > 1).then(|| action("even-heights", "Equal heights", Edit::Equalize(None))),
        )
        .child(action("taller", "Taller", Edit::Resize(id, c.height + 1)).disabled(c.height == 4))
        .child(action("shorter", "Shorter", Edit::Resize(id, c.height - 1)).disabled(c.height == 1))
        .child(action("remove-chart", "Remove chart", Edit::Close(id)))
}
