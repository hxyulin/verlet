//! The same bounded view for a live reader and the replay playhead.
use super::{C, Tab, Ui, grow, line, mono, quiet, small, toggle};
use crate::{
    Desk,
    actions::{Actions, Entry},
    can::{Item, Options, Window},
};
use rxui::{Element, IntoElement, TextChangeEvent, column, text_input, virtual_list};
use std::collections::BTreeMap;
use verlet_core::can::{CapturedFrame, CapturedKind, Event};

#[derive(Clone, Copy)]
struct Row {
    item: Item,
    previous: Option<CapturedFrame>,
}

fn rows(window: &Window, options: &Options) -> Vec<Row> {
    let filter = options
        .filter
        .trim()
        .trim_start_matches("0x")
        .trim_start_matches("0X")
        .to_ascii_uppercase();
    let mut rows = Vec::new();
    let mut last = BTreeMap::new();
    let mut grouped = BTreeMap::new();
    for &item in &window.items {
        let Item::Event(Event::Frame(frame)) = item else {
            last.clear();
            if matches!(item, Item::Event(Event::Restarted)) {
                grouped.clear();
            }
            rows.push(Row {
                item,
                previous: None,
            });
            continue;
        };
        if !filter.is_empty() && !frame.id().to_string()[2..].contains(&filter) {
            continue;
        }
        let previous = last.insert(frame.id(), frame);
        let row = Row { item, previous };
        if options.grouped {
            grouped.insert(frame.id(), row);
        } else {
            rows.push(row);
        }
    }
    rows.reverse();
    if options.grouped {
        // Keep the newest discontinuity visible with the current ID summary.
        rows.truncate(1);
        rows.extend(grouped.into_values());
    }
    rows
}
fn rate(f: CapturedFrame, prev: Option<CapturedFrame>) -> Option<f64> {
    let us = f.time_us().checked_sub(prev?.time_us())?;
    (us > 0).then(|| 1e6 / us as f64)
}
fn render(row: &Row) -> Element {
    let mut line = line().height(22.).fill_width().gap(7.).padding_x(9.);
    let f = match row.item {
        Item::Expired(n) => {
            return line.child(small(format!("{n} host events expired")).color(C::Warning));
        }
        Item::Event(Event::Lost { count, cause, .. }) => {
            return line
                .child(small(format!("{count} frames missing · {cause}")).color(C::Warning));
        }
        Item::Event(Event::Restarted) => {
            return line.child(small("Firmware restarted").color(C::Warning));
        }
        Item::Event(Event::Frame(f)) => f,
    };
    let format = match f.kind() {
        CapturedKind::Classic { remote: true } => format!("RTR {}", f.dlc()),
        kind => kind.to_string(),
    };
    let hz = rate(f, row.previous).map_or_else(|| "—".into(), |v| format!("{v:.1}"));
    let len = if f.is_complete() {
        f.len().to_string()
    } else {
        format!("{}/{}", f.data().len(), f.len())
    };
    line = line
        .child(mono(f.time_us().to_string()).width(113.))
        .child(mono(f.id().to_string()).width(82.))
        .child(mono(format).width(88.).color(C::TextMuted))
        .child(mono(hz).width(71.))
        .child(mono(len).width(39.));
    let mut data = super::line().gap(5.).scroll_x();
    for (i, b) in f.data().iter().enumerate() {
        let changed = row
            .previous
            .and_then(|p| p.data().get(i).copied())
            .is_some_and(|old| old != *b);
        data = data.child(
            mono(format!("{b:02X}"))
                .color(if changed { C::Success } else { C::Text })
                .flex_shrink(0.),
        );
    }
    if !f.is_complete() {
        data = data.child(small("partial").color(C::Warning));
    }
    line.child(grow(data))
}
fn options(app: &mut Desk, replay: bool) -> &mut Options {
    if replay {
        &mut app.playback().can
    } else {
        &mut app.active().can.options
    }
}
fn table(
    cx: Ui<'_, '_>,
    toolbar: Element,
    w: &Window,
    opt: &Options,
    scroll: &rxui::ScrollHandle,
    replay: bool,
    error: Option<&str>,
) -> Element {
    let bar = toolbar
        .child(
            text_input(opt.filter.clone())
                .key("can-filter")
                .width(97.)
                .placeholder("Filter ID")
                .accessibility_label("Filter hexadecimal CAN IDs")
                .on_change(cx.listener(move |app, e: &TextChangeEvent, _| {
                    options(app, replay).filter.clone_from(&e.value)
                })),
        )
        .child(
            toggle("By ID", opt.grouped)
                .key("can-group")
                .on_click(cx.listener(move |app, _, _| {
                    let o = options(app, replay);
                    o.grouped = !o.grouped;
                })),
        );
    let mut panel = grow(column().fill_width()).child(bar);
    if let Some(e) = error {
        panel = panel.child(small(e).color(C::Danger).padding_x(9.));
    }
    if let Some(s) = w.stats {
        let counts = format!(
            "{}{} frames   {} B   {} errors   {} FIFO losses   {} queue drops   {} overwrites   {} restarts",
            if s.coherent { "" } else { "≈ " },
            s.frames,
            s.bytes,
            s.errors,
            s.fifo_losses,
            s.queue_drops,
            s.overwrites,
            s.restarts
        );
        panel = panel.child(small(counts).padding_x(9.));
    }
    let rows = rows(w, opt);
    if rows.is_empty() {
        return panel.child(
            small(if opt.filter.is_empty() {
                "No frames in this view"
            } else {
                "No matching IDs"
            })
            .padding(9.),
        );
    }
    let mut header = line()
        .height(23.)
        .gap(7.)
        .padding_x(9.)
        .border_bottom(1.)
        .border_color(C::Divider);
    for (text, width) in [
        ("Target µs", 113.),
        ("ID", 82.),
        ("Format", 88.),
        ("Hz", 71.),
        ("Bytes", 39.),
        ("Payload", 74.),
    ] {
        header = header.child(small(text).width(width));
    }
    let list = virtual_list(rows.len(), 22., scroll, cx, |i| render(&rows[i]));
    panel.child(header).child(list.into_element())
}
fn toolbar() -> Element {
    line()
        .fill_width()
        .height(34.)
        .padding_x(8.)
        .gap(6.)
        .scroll_x()
}
pub(super) fn replay(
    cx: Ui<'_, '_>,
    log: &verlet_recording::ObserverLog,
    pos: u64,
    opt: &Options,
    scroll: &rxui::ScrollHandle,
) -> Element {
    let w = Window::at(log, pos);
    table(
        cx,
        toolbar().child(mono(format!("CAN  {}", log.id))),
        &w,
        opt,
        scroll,
        true,
        log.failure.as_deref(),
    )
}
impl Tab {
    pub(super) fn can_view(&self, cx: Ui<'_, '_>, actions: &Actions) -> Element {
        let inspector = &self.can;
        let mut bar = toolbar();
        let running = inspector.running();
        let busy = inspector.picker.is_some();
        let refusal = actions.refusal(Entry::Can);
        let disabled = !self.connected || busy || refusal.is_some();
        for (i, o) in inspector.sources.iter().enumerate() {
            bar = bar.child(
                toggle(o.id.to_string(), inspector.selected == i)
                    .key(format!("can-source-{i}"))
                    .disabled(running || busy)
                    .on_click(cx.listener(move |app, _, _| app.active().can.select(i))),
            );
        }
        bar = bar.child(
            quiet(if inspector.recording() {
                "Stop recording"
            } else if running {
                "Stop"
            } else {
                "Start"
            })
            .key("can-start")
            .accessibility_label(if running {
                "Stop CAN reader"
            } else {
                "Start CAN reader"
            })
            .disabled(!running && disabled)
            .on_click(cx.listener(|app, _, _| app.toggle_can())),
        );
        if !running {
            bar = bar.child(
                quiet("Record…")
                    .key("can-record")
                    .disabled(disabled)
                    .on_click(cx.listener(|app, _, cx| app.record_can(cx))),
            );
        }
        table(
            cx,
            bar,
            &inspector.window,
            &inspector.options,
            &inspector.scroll,
            false,
            inspector.error.as_deref().or(refusal.as_deref()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compare_only_like_ids_in_one_unbroken_run() {
        let frame = |time, id, wide| {
            Item::Event(Event::Frame(
                CapturedFrame::new(
                    time,
                    time,
                    id,
                    if wide {
                        verlet_firmware::can::wire::EXTENDED
                    } else {
                        0
                    },
                    &[],
                )
                .unwrap(),
            ))
        };
        let mut w = Window::default();
        w.items.extend([
            frame(0, 0x201, false),
            frame(200, 0x201, true),
            frame(1000, 0x201, false),
            frame(1200, 0x222, false),
        ]);
        let opts = Options {
            filter: "0x201".into(),
            grouped: true,
        };
        let result = rows(&w, &opts);
        assert_eq!(result.len(), 2);
        let Item::Event(Event::Frame(latest)) = result[0].item else {
            panic!()
        };
        assert_eq!(rate(latest, result[0].previous), Some(1000.));
        assert!(result[1].previous.is_none());
        w.items
            .extend([Item::Expired(2), frame(3000, 0x201, false)]);
        assert!(rows(&w, &opts)[1].previous.is_none());
        w.items
            .extend([Item::Event(Event::Restarted), frame(0, 0x201, true)]);
        let after = rows(&w, &opts);
        assert_eq!(after.len(), 2);
        assert!(after[1].previous.is_none());
    }
}
