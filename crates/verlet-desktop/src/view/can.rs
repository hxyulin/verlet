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

    type Screen = rxui::TestUi<Desk, rxui::FixedMeasure>;

    fn data(sequence: u64, id: u32, stored: &[u8], dlc: u32) -> Item {
        let frame = CapturedFrame::new(sequence, 1000 * (sequence + 1), id, dlc, stored);
        Item::Event(Event::Frame(frame.unwrap()))
    }

    fn open(size: [u32; 2], items: Vec<Item>) -> Screen {
        let mut desk = crate::tests::demo_desk();
        desk.active().can.window.items.extend(items);
        desk.change_panels(|dock| dock.set_can(true, true));
        let mut ui = rxui::TestUi::with_measure(size, desk, rxui::FixedMeasure).unwrap();
        ui.settle().unwrap();
        ui
    }

    /// Label, left edge and width of the header or body cells in the table.
    fn cells(ui: &mut Screen, role: rxui::SemanticRole) -> Vec<(String, f32, f32)> {
        ui.settle().unwrap();
        ui.ui()
            .semantics()
            .filter(|n| n.role == role)
            .map(|n| {
                let b = n.bounds;
                let text = n.label.or(n.value).unwrap_or_default();
                (text.to_owned(), b.x, b.width)
            })
            .collect()
    }

    #[test]
    fn frames_align_with_resizable_headers_and_gaps_name_their_cause() {
        use rxui::{KeyboardKey, Modifiers, SemanticRole};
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
        ui.click("id").unwrap();
        ui.key(StringEvent {
            modifiers: Modifiers {
                shift: true,
                ..Modifiers::default()
            },
            key: KeyboardKey::ArrowRight,
            physical_key: Default::default(),
            pressed: true,
            repeat: false,
        })
        .unwrap();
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
        let body = cells(&mut ui, rxui::SemanticRole::TableCell);
        assert_eq!(body[0].0, "3 expired");
        assert!(body[0].1 >= 0. && body[0].1 + body[0].2 <= size[0] as f32);
        // The payload keeps its width beyond the edge, where the table scrolls.
        let payload = &body[5];
        assert!(payload.2 >= PAYLOAD - 20. && payload.1 + payload.2 > size[0] as f32);
    }

    #[test]
    fn many_frames_mount_only_the_visible_rows() {
        let items = (0..1000).map(|n| data(n, 0x201, &[n as u8], 1)).collect();
        let mut ui = open([1180, 780], items);
        let mounted = |ui: &mut Screen| {
            let cells = cells(ui, rxui::SemanticRole::TableCell);
            (cells.len() / 6, cells[0].0.clone())
        };
        let (count, newest) = mounted(&mut ui);
        assert!((5..60).contains(&count), "{count}");
        assert_eq!(newest, "1000000");
        let table = ui.element("can-frames").unwrap().unwrap().bounds;
        let over = [table.x + 40., table.y + 60.];
        ui.wheel(over, [0., 22. * 500.]).unwrap();
        let (_, top) = mounted(&mut ui);
        assert_ne!(top, newest);
    }
}

// RXUI03-STUB B can
impl crate::Desk {
    pub(crate) fn page_can(&self, ui: &mut rxui::Ui<'_, Self>) {
        ui.label("Can · unavailable during migration");
    }
}
