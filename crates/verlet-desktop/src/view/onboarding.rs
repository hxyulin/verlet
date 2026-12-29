#[cfg(any(feature = "mock", test))]
mod guide;
#[cfg(any(feature = "mock", test))]
pub(crate) mod pointer;

// RXUI03-STUB E page_onboarding
impl crate::Desk {
    pub(crate) fn page_onboarding(&self, ui: &mut rxui::Ui<'_, Self>) {
        ui.label("Welcome · unavailable during migration");
    }
}
