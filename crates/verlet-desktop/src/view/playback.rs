mod captures;
mod writes;

// RXUI03-STUB E page_playback
impl crate::Desk {
    pub(crate) fn page_playback(&self, ui: &mut rxui::Ui<'_, Self>) {
        ui.label("Recording · unavailable during migration");
    }
}
