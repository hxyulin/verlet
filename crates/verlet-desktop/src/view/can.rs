const PAYLOAD: f32 = 176.;
// The same bounded view for a live reader and the replay playhead.
use crate::{
    Desk,
    actions::Entry,
    can::{Item, Options, Window},
};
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
#[cfg(test)]
mod tests {
    use super::*;
    use rxui::Find;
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
            ..Options::default()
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

    type Screen = rxui::TestUi<Desk>;

    fn data(sequence: u64, id: u32, stored: &[u8], dlc: u32) -> Item {
        let frame = CapturedFrame::new(sequence, 1000 * (sequence + 1), id, dlc, stored);
        Item::Event(Event::Frame(frame.unwrap()))
    }

    fn open(size: [u32; 2], items: Vec<Item>) -> Screen {
        let mut desk = crate::tests::demo_desk();
        desk.active().can.window.items.extend(items);
        desk.change_panels(|dock| dock.set_can(true, true));
        let mut ui = rxui::TestUi::new(desk, size.map(|v| v as f32));
        ui.settle();
        ui
    }

    /// Label, left edge and width of the header or body cells in the table.
    fn cells(ui: &mut Screen, role: rxui::Role) -> Vec<(String, f32, f32)> {
        ui.settle();
        let labels = ui.find_all(Find::role(rxui::Role::Label).inside(role));
        ui.find_all(role)
            .into_iter()
            .map(|n| {
                let text = if role == rxui::Role::TableCell {
                    let [x, y, w, h] = n.rect;
                    labels
                        .iter()
                        .find(|label| {
                            let [left, top] = label.center();
                            left >= x && left < x + w && top >= y && top < y + h
                        })
                        .map(|l| l.text.clone())
                        .unwrap_or_default()
                } else {
                    n.name
                };
                (text, n.rect[0], n.rect[2])
            })
            .collect()
    }

    #[test]
    fn frames_align_with_resizable_headers_and_gaps_name_their_cause() {
        use rxui::Role as SemanticRole;
        let lost = Item::Event(Event::Lost {
            first: 1,
            count: 5,
            cause: verlet_core::can::LossCause::Overwritten,
        });
        let mut ui = open(
            [1180, 780],
            vec![
                data(0, 0x201, &[1, 2], 2),
                Item::Expired(3),
                lost,
                data(6, 0x201, &[1, 9], 8),
                Item::Event(Event::Restarted),
            ],
        );
        let heads = cells(&mut ui, SemanticRole::ColumnHeader);
        let titles: Vec<_> = heads.iter().map(|h| h.0.as_str()).collect();
        assert_eq!(
            titles,
            ["Target µs", "ID", "Format", "Hz", "Bytes", "Payload"]
        );
        let body = cells(&mut ui, SemanticRole::TableCell);
        assert_eq!(body.len(), 5 * heads.len());
        let inset = body[0].1 - heads[0].1;
        for row in body.chunks(heads.len()) {
            for (cell, head) in row.iter().zip(&heads) {
                assert!((cell.1 - inset - head.1).abs() < 0.1, "{cell:?} {head:?}");
            }
        }
        // Newest first, with the gap between the frames around it.
        let first: Vec<_> = body.chunks(6).map(|r| r[0].0.as_str()).collect();
        assert_eq!(
            first,
            ["Restarted", "7000", "5 missing", "3 expired", "1000"]
        );
        assert_eq!(body[2 * 6 + 5].0, "5 frames missing · overwritten");
        assert_eq!(body[6 + 4].0, "2/8");
        // The keys that resize go to the focused header.
        ui.click(Find::key("id"));
        ui.key(Key::Right.with_shift());
        let wider = cells(&mut ui, SemanticRole::ColumnHeader);
        assert_eq!(wider[1].2, heads[1].2 + 8.);
        assert_eq!(wider[2].1, heads[2].1 + 8.);
        ui.read(|d| {
            let options = &d.tabs[d.current].can.options;
            assert_eq!(options.widths.len(), 1);
            assert!(options.filter.is_empty() && !options.grouped);
        });
    }

    #[test]
    fn a_narrow_pane_still_flags_a_gap() {
        let size = [420, 660];
        let mut ui = open(size, vec![data(0, 0x201, &[1], 1), Item::Expired(3)]);
        let body = cells(&mut ui, rxui::Role::TableCell);
        assert_eq!(body[0].0, "3 expired");
        assert!(body[0].1 >= 0. && body[0].1 + body[0].2 <= size[0] as f32);
        // The payload keeps its width beyond the edge, where the table scrolls.
        let horizontal = ui.read(|d| d.tabs[d.current].can.options.horizontal.clone());
        horizontal.scroll_to_end();
        ui.settle();
        let body = cells(&mut ui, rxui::Role::TableCell);
        let payload = body
            .iter()
            .find(|cell| cell.0 == "3 host events expired")
            .unwrap();
        let original_left = payload.1 + horizontal.offset()[0] as f32;
        assert!(payload.2 >= PAYLOAD - 20. && original_left + payload.2 > size[0] as f32);
    }

    #[test]
    fn many_frames_mount_only_the_visible_rows() {
        let items = (0..1000).map(|n| data(n, 0x201, &[n as u8], 1)).collect();
        let mut ui = open([1180, 780], items);
        let mounted = |ui: &mut Screen| {
            let cells = cells(ui, rxui::Role::TableCell);
            (cells.len() / 6, cells[0].0.clone())
        };
        let (count, newest) = mounted(&mut ui);
        assert!((5..60).contains(&count), "{count}");
        assert_eq!(newest, "1000000");
        let table = ui.find(Find::key("can-frames")).rect;
        let over = [table[0] + 40., table[1] + 60.];
        ui.window().pointer_moved(over);
        ui.window().wheel([0., 22. * 500.]);
        ui.settle();
        let (_, top) = mounted(&mut ui);
        assert_ne!(top, newest);
    }
}

use rxui::{
    Align, Cursor, Key, ListValue, PointerButton, Role, ScrollAxes, ScrollHandle, Ui, Value,
    theme as C,
};
use verlet_ui::style::{line, mono, quiet, small, toggle};
const COLUMNS: [(&str, &str, f32); 5] = [
    ("time", "Target µs", 128.),
    ("id", "ID", 96.),
    ("format", "Format", 104.),
    ("rate", "Hz", 80.),
    ("bytes", "Bytes", 56.),
];
fn options(app: &mut Desk, replay: bool) -> &mut Options {
    if replay {
        &mut app.playback().can
    } else {
        &mut app.active().can.options
    }
}

fn cell(row: &Row, column: usize, ui: &mut Ui<'_, Desk>) {
    let marker = |ui: &mut Ui<'_, Desk>, flag: String, text: String| {
        small(
            ui,
            match column {
                0 => flag,
                5 => text,
                _ => String::new(),
            },
        )
        .color(C::WARNING);
    };
    let f = match row.item {
        Item::Expired(n) => {
            return marker(
                ui,
                format!("{n} expired"),
                format!("{n} host events expired"),
            );
        }
        Item::Event(Event::Lost { count, cause, .. }) => {
            return marker(
                ui,
                format!("{count} missing"),
                format!("{count} frames missing · {cause}"),
            );
        }
        Item::Event(Event::Restarted) => {
            return marker(ui, "Restarted".into(), "Firmware restarted".into());
        }
        Item::Event(Event::Frame(f)) => f,
    };
    let text = match column {
        0 => f.time_us().to_string(),
        1 => f.id().to_string(),
        2 => match f.kind() {
            CapturedKind::Classic { remote: true } => format!("RTR {}", f.dlc()),
            kind => kind.to_string(),
        },
        3 => rate(f, row.previous).map_or_else(|| "—".into(), |v| format!("{v:.1}")),
        4 if f.is_complete() => f.len().to_string(),
        4 => format!("{}/{}", f.data().len(), f.len()),
        _ => {
            ui.scroll().axes(ScrollAxes::Horizontal).fill().show(|ui| {
                line(ui).gap(5.).fill_height().show(|ui| {
                    for (i, b) in f.data().iter().enumerate() {
                        let changed = row
                            .previous
                            .and_then(|p| p.data().get(i).copied())
                            .is_some_and(|old| old != *b);
                        mono(ui, format!("{b:02X}")).color(if changed {
                            C::SUCCESS
                        } else {
                            C::TEXT
                        });
                    }
                    if !f.is_complete() {
                        small(ui, "partial").color(C::WARNING);
                    }
                });
            });
            return;
        }
    };
    mono(ui, text).color(if column == 2 { C::TEXT_MUTED } else { C::TEXT });
}

#[derive(Default)]
struct FrameCache {
    items: std::collections::VecDeque<Item>,
    filter: String,
    grouped: bool,
    rows: ListValue<Row>,
}

// The stock table owns both scroll handles. Keep the vertical one on the
// inspector so that a dock switch can unmount the table without losing it.
fn frames(
    ui: &mut Ui<'_, Desk>,
    w: &Window,
    opt: &Options,
    scroll: &ScrollHandle,
    replay: bool,
    error: Option<&str>,
    bar: impl FnOnce(&mut Ui<'_, Desk>),
) {
    ui.column().fill().show(|ui| {
        ui.scroll().axes(ScrollAxes::Horizontal).fill_width().height(34.).show(|ui| {
            line(ui).fill_height().padding_x(8.).gap(6.).show(|ui| {
                bar(ui);
                let filter = ui.keep("can-filter", || Value::new(opt.filter.clone()));
                filter.set(opt.filter.clone());
                ui.text_input(&filter)
                    .key("can-filter")
                    .width(97.)
                    .placeholder("Filter ID")
                    .accessibility_label("Filter hexadecimal CAN IDs")
                    .on_propose(move |d, v, cx| {
                        filter.set(v.clone());
                        options(d, replay).filter = v;
                        cx.notify();
                    });
                toggle(ui, "By ID", opt.grouped).key("can-group").on_click(move |d, cx| {
                    let o = options(d, replay);
                    o.grouped = !o.grouped;
                    cx.notify();
                });
            });
        });
        if let Some(e) = error {
            small(ui, e.to_owned()).wrap().color(C::DANGER).padding_x(9.);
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
            small(ui, counts).padding_x(9.);
        }
        let cache = ui.keep("frames", || std::rc::Rc::new(std::cell::RefCell::new(FrameCache::default())));
        let mut cached=cache.borrow_mut();
        if cached.items!=w.items || cached.filter!=opt.filter || cached.grouped!=opt.grouped {
            cached.items.clone_from(&w.items);
            cached.filter.clone_from(&opt.filter);
            cached.grouped=opt.grouped;
            cached.rows=ListValue::from(rows(w,opt));
        }
        let list=&cached.rows;
        if list.is_empty() {
            small(ui, if opt.filter.is_empty() { "No frames in this view" } else { "No matching IDs" }).wrap().padding(9.);
            return;
        }
        let widths = COLUMNS.map(|(key, _, initial)| ui.keep(key, || Value::new(opt.widths.get(key).copied().unwrap_or(initial))));
        let horizontal = opt.horizontal.clone();
        let area = horizontal.clone();
        let sizes = widths.clone();
        let width = rxui::derive(move || area.area_size()[0].max(PAYLOAD + sizes.iter().map(Value::get).sum::<f32>()));
        ui.scroll()
            .axes(ScrollAxes::Horizontal)
            .scroll_handle(&horizontal)
            .key("can-frames")
            .fill()
            .accessibility_label("CAN frames")
            .show(|ui| {
                line(ui).width(&width).gap(0.).height(26.).show(|ui| {
                    for ((key, title, _), size) in COLUMNS.into_iter().zip(&widths) {
                        let change = size.clone();
                        let resize = move |d: &mut Desk, n: f32| {
                            let n = n.max(32.);
                            change.set(n);
                            options(d, replay).widths.insert(key.into(), n);
                        };
                        let keyboard = resize.clone();
                        let current = size.clone();
                        let held = ui.keep(("resize", key), || Value::new(None::<f32>));
                        ui.stack()
                            .key(key)
                            .width(size)
                            .fill_height()
                            .focusable(true)
                            .accessibility_role(Role::ColumnHeader)
                            .accessibility_label(title)
                            .on_key(move |d, e, cx| {
                                if e.modifiers.shift && matches!(e.key, Key::Left | Key::Right) {
                                    keyboard(d, current.get() + if e.key == Key::Left { -8. } else { 8. });
                                    cx.prevent_default();
                                    cx.stop_propagation();
                                }
                            })
                            .show(|ui| {
                                small(ui, title).padding_x(8.).align_self(Align::Start, Align::Center);
                                let start = held.clone();
                                let drag = held.clone();
                                let before = size.clone();
                                let update = resize.clone();
                                ui.block()
                                    .fill_height()
                                    .width(8.)
                                    .align_self(Align::End, Align::Start)
                                    .cursor(Cursor::ColumnResize)
                                    .hover_background(C::ACCENT_SUBTLE)
                                    .accessibility_role(Role::Splitter)
                                    .accessibility_label(title)
                                    .on_pointer_down(move |_, e, cx| {
                                        if e.button == Some(PointerButton::Primary) {
                                            start.set(Some(before.get()));
                                            cx.capture_pointer();
                                        }
                                    })
                                    .on_pointer_move(move |d, e, _| {
                                        if let (Some(initial), Some([x, _])) = (drag.get(), e.drag) {
                                            update(d, initial + x);
                                        }
                                    })
                                    .on_pointer_up(move |d, e, _| {
                                        if let Some(initial) = held.take()
                                            && e.is_cancelled
                                        {
                                            resize(d, initial);
                                        }
                                    });
                            });
                    }
                    small(ui, "Payload").padding_x(8.).fill_width().accessibility_role(Role::ColumnHeader);
                });
                ui.list(list, 22., move |ui| {
                    ui.row().fill().align(Align::Center).accessibility_role(Role::TableRow).show(|ui| {
                        for col in 0..6 {
                            let slot = ui.row().fill_height().align(Align::Center).padding_x(8.).clip().accessibility_role(Role::TableCell);
                            let slot = if let Some(size) = widths.get(col) { slot.width(size) } else { slot.fill_width() };
                            slot.show(|ui| {
                                ui.part(move |_, row, ui| cell(row, col, ui));
                            });
                        }
                    });
                })
                .scroll_handle(scroll)
                .width(&width)
                .fill_height();
            });
    });
}

pub(super) fn replay(
    ui: &mut Ui<'_, Desk>,
    log: &verlet_recording::ObserverLog,
    pos: u64,
    opt: &Options,
    scroll: &ScrollHandle,
) {
    frames(
        ui,
        &Window::at(log, pos),
        opt,
        scroll,
        true,
        log.failure.as_deref(),
        |ui| {
            mono(ui, format!("CAN  {}", log.id));
        },
    );
}
impl Desk {
    pub(crate) fn page_can(&self, ui: &mut Ui<'_, Self>) {
        let Some(t) = self.tabs.get(self.current) else {
            return;
        };
        let can = &t.can;
        let running = can.running();
        let busy = can.picker.is_some();
        let refusal = t.work.session.actions().refusal(Entry::Can);
        let disabled = !t.connected || busy || refusal.is_some();
        frames(
            ui,
            &can.window,
            &can.options,
            &can.scroll,
            false,
            can.error.as_deref().or(refusal.as_deref()),
            |ui| {
                for (i, o) in can.sources.iter().enumerate() {
                    toggle(ui, o.id.to_string(), can.selected == i)
                        .key(format!("can-source-{i}"))
                        .disabled(running || busy)
                        .on_click(move |d, cx| {
                            d.active().can.select(i);
                            cx.notify();
                        });
                }
                quiet(
                    ui,
                    if can.recording() {
                        "Stop recording"
                    } else if running {
                        "Stop"
                    } else {
                        "Start"
                    },
                )
                .key("can-start")
                .accessibility_label(if running {
                    "Stop CAN reader"
                } else {
                    "Start CAN reader"
                })
                .disabled(!running && disabled)
                .on_click(|d, cx| {
                    d.toggle_can();
                    cx.notify();
                });
                if !running {
                    quiet(ui, "Record…")
                        .key("can-record")
                        .disabled(disabled)
                        .on_click(|d, cx| {
                            d.record_can(cx);
                            cx.notify();
                        });
                }
            },
        );
    }
}
