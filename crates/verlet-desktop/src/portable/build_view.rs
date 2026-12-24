//! No build controls beside the ELF picker.
use super::*;
use crate::hardware::build::Form;

impl Setup {
    pub(super) fn build_buttons(&self, _: Ui<'_, '_>) -> Element {
        line()
    }

    pub(super) fn build_dialog(&self, form: &Form, _: Ui<'_, '_>) -> Overlay {
        match *form {}
    }
}
