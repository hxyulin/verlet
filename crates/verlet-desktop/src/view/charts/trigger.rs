use super::*;
use crate::{
    acquire::Status,
    model::{Index, Workspace},
    scope::Draft,
    trigger::Slope,
};

impl Desk {
    pub(super) fn edit_trigger(&mut self, node: Index) {
        self.charts().menu = None;
        let scope = &mut self.active().work.trigger;
        let last = scope.last.clone().filter(|d| d.node == node);
        scope.draft = Some(last.unwrap_or_else(|| Draft::new(node)));
    }
    fn arm_trigger(&mut self) {
        let tab = &mut self.tabs[self.current];
        let scope = &tab.work.trigger;
        let Some(draft) = scope.draft.clone().or_else(|| scope.last.clone()) else {
            return;
        };
        if let Err(error) = tab.work.arm(draft.clone(), &self.pump) {
            tab.work.trigger.draft = Some(Draft {
                error: Some(error),
                ..draft
            });
        }
    }
}
fn label(w: &Workspace, node: Index) -> &str {
    w.nodes[node].signal.as_ref().map_or("", |s| &s.label)
}
fn summary(w: &Workspace, draft: &Draft) -> String {
    let arrow = match draft.slope {
        Slope::Rising => '↑',
        Slope::Falling => '↓',
    };
    let mut text = format!("{} {arrow}", label(w, draft.node));
    if !w.digital(draft.node) {
        text.push_str(&format!(" {}", draft.fields[0].trim()));
        if let Some(unit) = w.nodes[draft.node]
            .signal
            .as_ref()
            .and_then(|s| s.descriptor.unit.as_ref())
        {
            text.push_str(&format!(" {unit}"));
        }
    }
    text
}
#[cfg(test)]
mod tests {
    use crate::{
        Desk,
        acquire::Status,
        tests::{demo_desk, until},
    };
    use rxui::{TestUi, TextInputEvent::Insert, drawing::GraphicsContext};
    use std::sync::Arc;
    use web_time::{Duration, Instant};

    fn refresh(ui: &mut TestUi<Desk>) {
        let root = ui.entity().clone();
        ui.runtime()
            .update(|cx| root.update(cx, |desk, _| desk.refresh()));
    }

    #[test]
    #[ignore = "requires a GPU adapter and system fonts"]
    fn native_controls_for_triggers() {
        let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
        let mut desk = demo_desk();
        until(&mut desk, |w| {
            w.rows.iter().all(|r| r.live.latest().is_some())
        });
        let node = desk.tabs[0].work.rows[0].node;
        let mut ui = TestUi::new(&graphics, [1180, 780], desk).unwrap();
        ui.runtime()
            .configure_tasks(
                Arc::new(rxui::ThreadPoolExecutor::new(1, 1).unwrap()),
                || {},
            )
            .unwrap();
        ui.painter_mut().fonts_mut().load_system_fonts();
        ui.render().unwrap();
        assert!(ui.element("trigger-strip").unwrap().is_none());
        assert!(ui.click(format!("trace-1-{node}")).unwrap());
        assert!(ui.click("trigger-trace").unwrap());
        assert!(ui.read(|d| d.tabs[0].work.charts.menu.is_none()));

        // A blank level stays in the form with its reason.
        assert!(ui.click("arm-trigger").unwrap());
        assert!(ui.element("trigger-error").unwrap().is_some());
        assert!(ui.read(|d| d.tabs[0].work.trigger.status().is_none()));
        assert!(ui.click("trigger-falling").unwrap());
        assert!(ui.click("trigger-rising").unwrap());
        assert!(ui.click("trigger-field-0").unwrap());
        ui.text_input(Insert("10".into())).unwrap();
        assert!(ui.click("trigger-field-1").unwrap());
        ui.text_input(Insert("0.5".into())).unwrap();
        assert!(ui.click("arm-trigger").unwrap());
        assert!(ui.read(|d| matches!(d.tabs[0].work.trigger.status(), Some(Status::Armed))));
        assert!(ui.element("stop-trigger").unwrap().is_some());
        assert!(ui.read(|d| !d.tabs[0].work.frozen));

        let start = Instant::now();
        while ui.read(|d| d.tabs[0].work.trigger.capture.is_none()) {
            refresh(&mut ui);
            assert!(start.elapsed() < Duration::from_secs(6), "trigger timeout");
            std::thread::sleep(Duration::from_millis(4));
        }
        ui.render().unwrap();
        assert!(ui.read(|d| d.tabs[0].work.frozen && d.tabs[0].work.charts.pinned.is_some()));
        assert!(ui.element("show-capture").unwrap().is_none());

        // The toolbar resumes live data. The strip keeps the capture.
        assert!(ui.click("freeze").unwrap());
        refresh(&mut ui);
        assert!(ui.read(|d| !d.tabs[0].work.frozen && d.tabs[0].work.span == 5_000_000));
        assert!(ui.click("show-capture").unwrap());
        assert!(ui.read(|d| d.tabs[0].work.frozen && d.tabs[0].work.trigger.shown));

        assert!(ui.click("edit-trigger").unwrap());
        assert_eq!(
            ui.read(|d| d.tabs[0].work.trigger.draft.clone().unwrap().fields[0].clone()),
            "10"
        );
        assert!(ui.click("cancel-trigger").unwrap());
        assert!(ui.click("rearm-trigger").unwrap());
        assert!(ui.read(|d| {
            let w = &d.tabs[0].work;
            !w.frozen && w.trigger.capture.is_none() && w.trigger.status().is_some()
        }));
        assert!(ui.click("stop-trigger").unwrap());
        ui.render().unwrap();
        assert!(ui.element("trigger-strip").unwrap().is_none());
    }
}

// RXUI03-STUB A page_trigger
impl crate::Desk {
    pub(crate) fn page_trigger(&self, ui: &mut rxui::Ui<'_, Self>) {
        ui.label("Trigger · unavailable during migration");
    }
}
