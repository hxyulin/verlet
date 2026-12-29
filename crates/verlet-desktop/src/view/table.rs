#[cfg(test)]
use crate::{Desk, docking::Panel};
#[cfg(test)]
use rxui::Key as KeyboardKey;
#[cfg(test)]
use verlet_core::WatchEvent;
#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{finish, frame, key, panel};
    use rxui::{TestUi, TextInputEvent::Insert, drawing::GraphicsContext};
    use std::sync::Arc;
    use verlet_core::Value;

    #[test]
    #[ignore = "requires a GPU adapter and system fonts"]
    fn native_table_add_edit_verify_and_undo() {
        let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
        let runtime = Arc::new(verlet_core::Runtime::new());
        let session = crate::open_tuning(&runtime).unwrap();
        let desk = Desk::new(
            runtime,
            crate::reader::Pump::new(|| true).unwrap(),
            Some(session),
        )
        .unwrap();
        let size = [960, 640];
        let mut ui = TestUi::new(&graphics, size, desk).unwrap();
        ui.runtime()
            .configure_tasks(
                Arc::new(rxui::ThreadPoolExecutor::new(1, 1).unwrap()),
                || {},
            )
            .unwrap();
        ui.painter_mut().fonts_mut().load_system_fonts();
        panel(&mut ui, Panel::Table);
        assert!(ui.click("table-fill").unwrap());
        assert!(ui.click("table-add").unwrap());
        ui.text_input(Insert("motor.config".into())).unwrap();
        key(&mut ui, KeyboardKey::Enter);
        ui.read(|d| {
            let sheet = &d.tabs[0].sheet;
            assert!(
                sheet.query.is_empty() && sheet.error.is_none(),
                "query {:?}, error {:?}",
                sheet.query,
                sheet.error
            );
        });
        let i = ui.read(|d| {
            d.tabs[0]
                .work
                .rows
                .iter()
                .find(|r| d.tabs[0].work.nodes[r.node].path == "motor.config.kp")
                .expect("motor.config expands into kp and ki")
                .node
        });
        let cell = format!("table-value-{i}");
        assert!(ui.element(cell.clone()).unwrap().is_none());
        assert!(ui.click("table-allow").unwrap());
        let gain = |d: &Desk| {
            let Value::Record(fields) = d.tabs[0]
                .work
                .session
                .local()
                .read_fresh(&"motor.config".parse().unwrap())
                .unwrap()
                .value
            else {
                panic!()
            };
            fields["kp"].clone()
        };
        assert!(ui.click(cell.clone()).unwrap());
        ui.text_input(Insert("1.2".into())).unwrap();
        assert!(ui.click("table-add").unwrap());
        assert!(ui.read(|d| d.tabs[0].sheet.draft.is_none()));
        assert_eq!(ui.read(gain), Value::F32(0.5));
        assert!(ui.click(cell.clone()).unwrap());
        ui.text_input(Insert("2".into())).unwrap();
        key(&mut ui, KeyboardKey::Escape);
        assert!(ui.read(|d| d.tabs[0].sheet.draft.is_none()));
        key(&mut ui, KeyboardKey::Tab);
        ui.text_input(Insert("3".into())).unwrap();
        ui.read(|d| {
            let t = &d.tabs[0];
            let (next, _) = t.sheet.draft.as_ref().unwrap();
            assert_eq!(t.work.nodes[*next].path, "motor.config.ki");
        });
        assert!(ui.click(cell).unwrap());
        ui.text_input(Insert("1.8".into())).unwrap();
        ui.key(rxui::KeyEvent {
            key: KeyboardKey::Enter,
            physical_key: Default::default(),
            pressed: true,
            repeat: true,
            modifiers: Default::default(),
        })
        .unwrap();
        assert!(ui.read(|d| d.tabs[0].sheet.pending.is_none()));
        key(&mut ui, KeyboardKey::Enter);
        finish(&mut ui);
        assert_eq!(ui.read(gain), Value::F32(1.8));
        assert_eq!(
            ui.read(|d| d.tabs[0].sheet.results[&i].message.clone()),
            "Verified"
        );
        let root = ui.entity().clone();
        ui.runtime().update(|cx| {
            root.update(cx, |d, _| {
                crate::tests::until(d, |w| {
                    matches!(w.row(i).unwrap().live.events.last(),
                        Some(WatchEvent::Sample(s)) if s.value == Value::F32(1.8))
                })
            })
        });
        frame(&mut ui, "symbol-table", size);
        assert!(ui.click(format!("table-undo-{i}")).unwrap());
        finish(&mut ui);
        assert_eq!(ui.read(gain), Value::F32(0.5));
        assert!(ui.click(format!("table-down-{i}")).unwrap());
        assert_eq!(ui.read(|d| d.tabs[0].work.rows.last().unwrap().node), i);
        assert!(ui.click(format!("table-remove-{i}")).unwrap());
        assert!(ui.read(|d| d.tabs[0].work.row(i).is_none()));
    }
}

// RXUI03-STUB B page_table
impl crate::Desk {
    pub(crate) fn page_table(&self, ui: &mut rxui::Ui<'_, Self>) {
        ui.label("Table · unavailable during migration");
    }
}
