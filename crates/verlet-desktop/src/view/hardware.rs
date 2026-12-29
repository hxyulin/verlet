mod build;
mod tools;

// RXUI03-STUB C hardware
impl crate::Desk {
    pub(crate) fn page_hardware(&self, ui: &mut rxui::Ui<'_, Self>) {
        ui.label("Connection and firmware · unavailable during migration");
    }
}
