use super::Desk;
use rxui::Cx;
#[derive(Default)]
pub(crate) struct Tools {
    pub(super) message: Option<String>,
}

impl Tools {
    pub(super) fn check(&mut self, _: &mut Cx<'_, Desk>) {}
}

// RXUI03-STUB C page_tools
impl crate::Desk {
    pub(crate) fn page_tools(&self, ui: &mut rxui::Ui<'_, Self>) {
        ui.label("Tools · unavailable during migration");
    }
}
