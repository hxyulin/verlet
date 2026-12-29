//! Drag a signal into a chart, or move a placement by its legend name.
//! RXUI carries the signal as a typed payload. It finds the target, scrolls near
//! an edge and cancels. A target decides whether it takes the signal and says why.
use crate::{
    Side,
    layout::{Chart, ChartId, Edit, Source},
    style::small,
};
use rxui::{DragEvent, Element, Modifiers, Ui, Value, theme as C};
use std::sync::{Arc, Weak};

/// Transient state of one chart workspace. Never part of layout or undo.
#[derive(Default)]
pub struct TraceDrag {
    /// RXUI owns the signal while the drag runs. A workspace that was left
    /// during the drag therefore keeps nothing.
    held: Weak<Signal>,
    over: Value<Option<Over>>,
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

#[derive(Clone, PartialEq)]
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
pub fn legend<'a, 'u, V: Host, K>(
    element: Element<'a, Ui<'u, V>, K>,
    chart: &Chart,
    trace: &crate::layout::Trace,
    name: &str,
) -> Element<'a, Ui<'u, V>, K> {
    let source = Source {
        id: trace.signal,
        clock: chart.clock,
        unit: trace.unit.clone(),
    };
    draggable(element, name, Origin::Legend(chart.id), move |_| {
        Ok(source.clone())
    })
}

/// Resolve only metadata when the drag starts. A press that stays in place still
/// clicks. A listener that prevents the default of the press also prevents the drag.
pub fn draggable<'a, 'u, V: Host, K>(
    element: Element<'a, Ui<'u, V>, K>,
    name: &str,
    from: Origin,
    source: impl Fn(&mut V) -> Result<Source, String> + 'static,
) -> Element<'a, Ui<'u, V>, K> {
    let name = name.to_owned();
    element
        .on_drag_start(move |host, _, cx| {
            let source = source(host);
            if let Some(drag) = host.trace_drag() {
                let signal = Arc::new(Signal {
                    name: name.clone(),
                    source,
                    from,
                });
                drag.held = Arc::downgrade(&signal);
                drag.over.set(None);
                let over = drag.over.clone();
                let name = name.clone();
                cx.start_drag(Dragged(signal), move |_, ui| {
                    ui.column()
                        .key("drag-cursor")
                        .raised()
                        .padding(8.)
                        .width(192.)
                        .gap(2.)
                        .show(|ui| {
                            ui.label(name.clone()).font_size(13.).color(C::TEXT);
                            let over = over.clone();
                            ui.part(move |_, ui| {
                                if let Some(o) = over.get() {
                                    let (text, tone) = match o.hint {
                                        Ok(text) => (text, C::TEXT_MUTED),
                                        Err(reason) => (reason, C::WARNING),
                                    };
                                    if !text.is_empty() {
                                        small(ui, text).key("trace-drop-preview").color(tone);
                                    }
                                }
                            });
                        });
                });
                cx.notify();
            }
        })
        .on_drag_end(|host, _, cx| {
            if let Some(drag) = host.trace_drag() {
                drag.held = Weak::new();
                drag.over.set(None);
                cx.notify();
            }
        })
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

    pub fn chart<'a, 'u, V: Host, K>(
        &self,
        id: ChartId,
        body: Element<'a, Ui<'u, V>, K>,
    ) -> Element<'a, Ui<'u, V>, K> {
        self.target(Target::Chart(id), body)
    }
    pub fn add_button<'a, 'u, V: Host, K>(
        &self,
        body: Element<'a, Ui<'u, V>, K>,
    ) -> Element<'a, Ui<'u, V>, K> {
        self.target(Target::AddButton, body)
    }
    pub fn new_chart<'a, 'u, V: Host, K>(
        &self,
        body: Element<'a, Ui<'u, V>, K>,
    ) -> Element<'a, Ui<'u, V>, K> {
        self.target(Target::New, body)
    }
    pub fn watches<'a, 'u, V: Host, K>(
        &self,
        body: Element<'a, Ui<'u, V>, K>,
    ) -> Element<'a, Ui<'u, V>, K> {
        self.target(Target::Watches, body)
    }

    fn target<'a, 'u, V: Host, K>(
        &self,
        target: Target,
        body: Element<'a, Ui<'u, V>, K>,
    ) -> Element<'a, Ui<'u, V>, K> {
        let body = body
            .on_drag_over(move |host, e: &DragEvent<Dragged>, cx| {
                let signal = &e.payload.0;
                if !host.trace_drag().is_some_and(|d| d.holds(signal)) {
                    cx.prevent_default();
                    return;
                }
                let hint = signal.hint(target, copies(e.modifiers), host.trace_charts());
                if hint.is_err() {
                    cx.prevent_default();
                }
                if let Some(drag) = host.trace_drag() {
                    drag.over.set(Some(Over { target, hint }));
                }
            })
            .on_drag_leave(move |host, _| {
                if let Some(drag) = host.trace_drag()
                    && drag
                        .over
                        .with(|o| o.as_ref().is_some_and(|o| o.target == target))
                {
                    drag.over.set(None);
                }
            })
            .on_drop(move |host, e: &DragEvent<Dragged>, cx| {
                if host.trace_drag().is_some_and(|d| d.holds(&e.payload.0)) {
                    e.payload.0.place(host, target, copies(e.modifiers));
                    cx.notify();
                }
            });
        let over = self.over.clone();
        let held = self.held.clone();
        let active = move |_: &V| {
            held.upgrade().is_some_and(|s| {
                !matches!((s.from,target),(Origin::Legend(id),Target::Chart(to)) if id==to)
                    && over.with(|o| o.as_ref().is_some_and(|o| o.target == target))
            })
        };
        if target == Target::AddButton {
            body.bind_background(move |v| {
                if active(v) {
                    C::ROW_SELECTED
                } else {
                    rxui::Color::NONE
                }
            })
        } else {
            body.border(1.).bind_border_color(move |v| {
                if active(v) {
                    C::FOCUS
                } else {
                    rxui::Color::NONE
                }
            })
        }
    }
}
