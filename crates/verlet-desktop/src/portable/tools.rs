//! The application that hosts this workbench installs its commands and updates.
use super::{C, Desk, Ui, line, small};
use crate::updates;
use rxui::{Context, Element, Overlay};

#[derive(Default)]
pub(crate) struct Tools {
    pub(super) message: Option<String>,
}

pub(super) fn actions(_: Ui<'_, '_>) -> Element {
    line()
        .fill_width()
        .border_top(1.)
        .border_color(C::Border)
        .padding_y(5.)
        .child(small(format!("Verlet {}", updates::CURRENT)))
}

pub(super) fn command_button(_: Ui<'_, '_>) -> Option<Element> {
    None
}

pub(super) fn open_release(_: Ui<'_, '_>, _: &str, _: String) -> Element {
    line()
}

impl Tools {
    pub(super) fn check(&mut self, _: &mut Context<'_, Desk>) {}

    pub(super) fn dialog(&self, _: Ui<'_, '_>) -> Option<Overlay> {
        None
    }
}
