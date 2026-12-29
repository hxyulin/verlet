use super::Desk;
use rxui::Cx;
#[derive(Default)]
pub(crate) struct Tools {
    pub(super) message: Option<String>,
}

impl Tools {
    pub(super) fn check(&mut self, _: &mut Cx<'_, Desk>) {}
}

impl Tools {
    pub(super) fn is_open(&self) -> bool {
        false
    }
    pub(super) fn back(&mut self) {}
}
pub(super) fn open_release(_: &mut rxui::Ui<'_, Desk>, _: &str, _: String) {}
pub(super) fn command_button(_: &mut rxui::Ui<'_, Desk>) {}
impl Desk {
    pub(crate) fn page_tools(&self, ui: &mut rxui::Ui<'_, Self>) {
        verlet_ui::style::line(ui)
            .fill_width()
            .border_top(1.)
            .border_color(rxui::theme::BORDER)
            .padding_y(5.)
            .show(|ui| {
                verlet_ui::style::small(ui, format!("Verlet {}", crate::updates::CURRENT));
            });
    }
}
