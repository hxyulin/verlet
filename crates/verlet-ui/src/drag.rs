//! Drag a signal into a chart, or move a placement by its legend name.
//! RXUI carries the signal as a typed payload. It finds the target, scrolls near
//! an edge and cancels. A target decides whether it takes the signal and says why.
use crate::{
    Side,
    layout::{Chart, ChartId, Edit, Source},
    style::small,
};
use rxui::{
    DragEndEvent, DragEvent, DragLeaveEvent, DragStartEvent, Element, IntoElement, Modifiers,
    PointerEvents, ThemeColor as C, ViewContext, row,
};
use std::sync::{Arc, Weak};

/// Transient state of one chart workspace. Never part of layout or undo.
#[derive(Default)]
pub struct TraceDrag {
    /// RXUI owns the signal while the drag runs. A workspace that was left
    /// during the drag therefore keeps nothing.
    held: Weak<Signal>,
    over: Option<Over>,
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

#[derive(PartialEq)]
struct Over {
    target: Target,
    /// What a drop does, or why the target refuses it.
    hint: Result<String, String>,
}

struct Signal {
    name: String,
    source: Result<Source, String>,
    from: Origin,
}

/// The payload that RXUI gives to the targets.
struct Dragged(Arc<Signal>);

fn copies(modifiers: Modifiers) -> bool {
    modifiers.alt || modifiers.control
}

/// The desktop may have to start a watch. Recorded signals are already available.
pub trait Host: Sized + 'static {
    fn trace_drag(&mut self) -> Option<&mut TraceDrag>;
    /// The charts of the same workspace.
    fn trace_charts(&mut self) -> &[Chart];
    fn drop_trace(&mut self, edit: Edit);
    /// Only the live Browser offers this destination.
    fn drop_watch(&mut self, _index: usize) {}
}

impl Signal {
    fn place(&self, host: &mut impl Host, target: Target, copy: bool) {
        let Ok(source) = self.source.clone() else {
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
            Origin::Legend(id) if copy => Edit::Copy(id, source.id, to),
            Origin::Legend(id) => Edit::Move(id, source.id, to),
            _ => Edit::Place(source, to),
        };
        host.drop_trace(edit);
    }

    fn hint(&self, target: Target, copy: bool, charts: &[Chart]) -> Result<String, String> {
        let source = self.source.as_ref().map_err(Clone::clone)?;
        let id = match target {
            Target::Watches => {
                return match self.from {
                    Origin::Browser { watched: false } => Ok("Add to Watches".into()),
                    _ => Err("Already watching".into()),
                };
            }
            Target::New | Target::AddButton => return Ok("New chart".into()),
            Target::Chart(id) => id,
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
            Origin::Legend(_) if copy => "Copy",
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

/// Resolve only metadata when the drag starts. A press that stays in place still
/// clicks. A listener that prevents the default of the press also prevents the drag.
pub fn draggable<V: Host>(
    cx: &ViewContext<'_, V>,
    element: Element,
    name: &str,
    from: Origin,
    source: impl Fn(&mut V) -> Result<Source, String> + 'static,
) -> Element {
    let name = name.to_owned();
    element
        .on_drag_start(cx.listener(move |host, e: &DragStartEvent, _| {
            let source = source(host);
            if let Some(drag) = host.trace_drag() {
                let signal = Arc::new(Signal {
                    name: name.clone(),
                    source,
                    from,
                });
                *drag = TraceDrag {
                    held: Arc::downgrade(&signal),
                    over: None,
                };
                e.start(Dragged(signal));
            }
        }))
        .on_drag_end(cx.listener(|host, _: &DragEndEvent, _| {
            if let Some(drag) = host.trace_drag() {
                *drag = TraceDrag::default();
            }
        }))
}

impl TraceDrag {
    pub fn active(&self) -> bool {
        self.held.strong_count() > 0
    }

    /// The signal came from this workspace. Its ids mean nothing in another one.
    fn holds(&self, signal: &Arc<Signal>) -> bool {
        self.held
            .upgrade()
            .is_some_and(|held| Arc::ptr_eq(&held, signal))
    }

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
        let body = body
            .on_drag_over(cx.listener(move |host, e: &DragEvent<Dragged>, cx| {
                let signal = &e.payload.0;
                if !host.trace_drag().is_some_and(|d| d.holds(signal)) {
                    e.reject();
                    cx.unchanged();
                    return;
                }
                let hint = signal.hint(target, copies(e.modifiers), host.trace_charts());
                if hint.is_err() {
                    e.reject();
                }
                let over = Some(Over { target, hint });
                match host.trace_drag() {
                    Some(drag) if drag.over != over => drag.over = over,
                    _ => cx.unchanged(),
                }
            }))
            .on_drag_leave(cx.listener(
                move |host, _: &DragLeaveEvent, cx| match host.trace_drag() {
                    Some(drag) if drag.over.as_ref().is_some_and(|o| o.target == target) => {
                        drag.over = None;
                    }
                    _ => cx.unchanged(),
                },
            ))
            .on_drop(cx.listener(move |host, e: &DragEvent<Dragged>, _| {
                e.payload.0.place(host, target, copies(e.modifiers));
            }));
        let Some(signal) = self
            .held
            .upgrade()
            .filter(|_| self.over.as_ref().is_some_and(|o| o.target == target))
        else {
            return body;
        };
        if matches!((signal.from, target), (Origin::Legend(id), Target::Chart(to)) if id == to) {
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

    pub fn cursor(&self) -> Option<Element> {
        let signal = self.held.upgrade()?;
        let hint = self.over.as_ref().and_then(|over| match &over.hint {
            Ok(text) if text.is_empty() => None,
            Ok(text) => Some((text, C::TextMuted)),
            Err(reason) => Some((reason, C::Warning)),
        });
        let content = rxui::column()
            .gap(2.)
            .child(
                rxui::label(signal.name.clone())
                    .font_size(13.)
                    .color(C::Text)
                    .text_overflow(rxui::TextOverflow::Ellipsis),
            )
            .children(
                hint.map(|(text, tone)| small(text.clone()).key("trace-drop-preview").color(tone)),
            );
        Some(cursor(content))
    }
}

/// Follows the pointer without another evaluation of the view.
pub(crate) fn cursor(content: Element) -> Element {
    rxui::drag_preview(content)
        .padding(8.)
        .width(192.)
        .key("drag-cursor")
        .into_element()
}
