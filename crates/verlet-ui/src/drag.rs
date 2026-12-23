//! Drag a signal into a chart, or move a placement by its legend name.
//! The receiving plot supplies the hit test. RXUI tracks hover through
//! pointer capture, including scrolling, clipping and floating menus.
use crate::{
    Side,
    layout::{Chart, ChartId, Edit, Source},
    style::small,
};
use rxui::{
    Element, HoverEvent, IntoElement, PointerButton, PointerEvents, PointerInput, ThemeColor as C,
    ViewContext, row,
};

/// Transient state of one chart workspace. Never part of layout or undo.
#[derive(Default)]
pub struct TraceDrag {
    gesture: Option<Gesture>,
}

#[derive(Clone, Copy)]
pub enum Origin {
    Browser { watched: bool },
    Row,
    Legend(ChartId),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Chart(ChartId),
    New,
    AddButton,
    Watches,
}

struct Gesture {
    name: String,
    position: [f32; 2],
    source: Result<Source, String>,
    from: Origin,
    over: Option<Target>,
    moved: bool,
    copy: bool,
}

/// The desktop may have to start a watch. Recorded signals are already available.
pub trait Host: Sized + 'static {
    fn trace_drag(&mut self) -> Option<&mut TraceDrag>;
    fn drop_trace(&mut self, edit: Edit);
    /// Only the live Browser offers this destination.
    fn drop_watch(&mut self, _index: usize) {}
}

impl Gesture {
    fn update(&mut self, e: &PointerInput) {
        if let Some([x, y]) = e.drag_delta() {
            self.moved |= x.hypot(y) >= 5.;
        }
        self.position = e.position;
        self.copy = e.modifiers.alt || e.modifiers.control;
    }

    fn finish(self, host: &mut impl Host) {
        let (Some(target), Ok(source)) = (self.over, self.source) else {
            return;
        };
        let to = match target {
            Target::Watches => {
                if matches!(self.from, Origin::Browser { watched: false })
                    && let Some(i) = source.id.raw()
                {
                    host.drop_watch(i);
                }
                return;
            }
            Target::New | Target::AddButton => None,
            Target::Chart(id) => Some(id),
        };
        let edit = match self.from {
            Origin::Legend(id) if Some(id) == to => return,
            Origin::Legend(id) if self.copy => Edit::Copy(id, source.id, to),
            Origin::Legend(id) => Edit::Move(id, source.id, to),
            _ => Edit::Place(source, to),
        };
        host.drop_trace(edit);
    }

    fn preview(&self, charts: &[Chart]) -> Result<String, String> {
        let source = self.source.as_ref().map_err(Clone::clone)?;
        let id = match self.over {
            None => return Ok(String::new()),
            Some(Target::Watches) => {
                return match self.from {
                    Origin::Browser { watched: false } => Ok("Add to Watches".into()),
                    _ => Err("Already watching".into()),
                };
            }
            Some(Target::New | Target::AddButton) => return Ok("New chart".into()),
            Some(Target::Chart(id)) => id,
        };
        if matches!(self.from, Origin::Legend(from) if from == id) {
            return Ok(String::new());
        }
        let chart = charts.iter().find(|c| c.id == id).ok_or("Chart removed")?;
        let axis = match chart.placement(source)? {
            Side::Left => "left",
            Side::Right => "right",
        };
        let action = match self.from {
            Origin::Legend(_) if self.copy => "Copy",
            Origin::Legend(_) => "Move",
            _ => "Add",
        };
        let unit = source
            .unit
            .as_ref()
            .map(|u| format!(" · {u}"))
            .unwrap_or_default();
        Ok(format!("{action} to {axis} axis{unit}"))
    }
}

/// A legend drag moves its existing placement, including its style and pins.
pub fn legend<V: Host>(
    cx: &ViewContext<'_, V>,
    element: Element,
    chart: &Chart,
    trace: &crate::layout::Trace,
    name: &str,
) -> Element {
    let source = Source {
        id: trace.signal,
        clock: chart.clock,
        unit: trace.unit.clone(),
    };
    draggable(cx, element, name, Origin::Legend(chart.id), move |_| {
        Ok(source.clone())
    })
}

/// Resolve only metadata on press. A click still triggers the original control.
pub fn draggable<V: Host>(
    cx: &ViewContext<'_, V>,
    element: Element,
    name: &str,
    from: Origin,
    source: impl Fn(&mut V) -> Result<Source, String> + 'static,
) -> Element {
    let name = name.to_owned();
    element
        .on_pointer_down(cx.listener(move |host, e: &PointerInput, _| {
            if e.button != Some(PointerButton::Primary) {
                return;
            }
            let source = source(host);
            if let Some(drag) = host.trace_drag() {
                e.capture_pointer();
                drag.gesture = Some(Gesture {
                    name: name.clone(),
                    position: e.position,
                    source,
                    from,
                    over: None,
                    moved: false,
                    copy: false,
                });
            }
        }))
        .on_pointer_move(cx.listener(|host, e: &PointerInput, _| {
            if let Some(g) = host.trace_drag().and_then(|d| d.gesture.as_mut()) {
                g.update(e);
            }
        }))
        .on_pointer_cancel(cx.listener(|host, _, _| {
            if let Some(drag) = host.trace_drag() {
                drag.gesture = None;
            }
        }))
        .on_pointer_up(cx.listener(|host, e: &PointerInput, _| {
            if e.button != Some(PointerButton::Primary) {
                return;
            }
            let Some(mut gesture) = host.trace_drag().and_then(|d| d.gesture.take()) else {
                return;
            };
            gesture.update(e);
            if gesture.moved {
                e.prevent_default();
                gesture.finish(host);
            }
        }))
}

impl TraceDrag {
    pub fn chart<V: Host>(&self, cx: &ViewContext<'_, V>, id: ChartId, body: Element) -> Element {
        self.target(cx, Target::Chart(id), body)
    }

    pub fn add_button<V: Host>(&self, cx: &ViewContext<'_, V>, button: Element) -> Element {
        self.target(cx, Target::AddButton, button)
    }

    pub fn new_chart<V: Host>(&self, cx: &ViewContext<'_, V>, body: Element) -> Element {
        self.target(cx, Target::New, body)
    }

    pub fn watches<V: Host>(&self, cx: &ViewContext<'_, V>, body: Element) -> Element {
        self.target(cx, Target::Watches, body)
    }

    fn target<V: Host>(&self, cx: &ViewContext<'_, V>, target: Target, body: Element) -> Element {
        let body = body.on_hover(cx.listener(move |host, e: &HoverEvent, _| {
            if let Some(g) = host.trace_drag().and_then(|d| d.gesture.as_mut()) {
                if e.hovered {
                    g.over = Some(target);
                } else if g.over == Some(target) {
                    g.over = None;
                }
            }
        }));
        let Some(g) = self
            .gesture
            .as_ref()
            .filter(|g| g.moved && g.over == Some(target))
        else {
            return body;
        };
        if matches!((g.from,target), (Origin::Legend(id),Target::Chart(to)) if id == to) {
            return body;
        }
        if target == Target::AddButton {
            return body.background(C::RowSelected);
        }
        body.child(
            row()
                .absolute()
                .inset(0.)
                .pointer_events(PointerEvents::None)
                .border(1., C::Focus)
                .radius(4.),
        )
    }

    pub fn cursor(&self, charts: &[Chart]) -> Option<Element> {
        let g = self.gesture.as_ref().filter(|g| g.moved)?;
        let (text, tone) = match g.preview(charts) {
            Ok(text) => (text, C::TextMuted),
            Err(reason) => (reason, C::Warning),
        };
        let content = rxui::column()
            .gap(2.)
            .child(
                rxui::label(g.name.clone())
                    .font_size(13.)
                    .color(C::Text)
                    .text_overflow(rxui::TextOverflow::Ellipsis),
            )
            .children((!text.is_empty()).then(|| {
                small(text.clone())
                    .key("trace-drop-preview")
                    .accessibility_label(text)
                    .color(tone)
            }));
        Some(cursor(g.position, content))
    }
}

pub(crate) fn cursor([x, y]: [f32; 2], content: Element) -> Element {
    rxui::popover([x + 12., y], content)
        .autofocus(false)
        .gap(16.)
        .padding(8.)
        .width(192.)
        .key("drag-cursor")
        .into_element()
        .pointer_events(PointerEvents::None)
}
