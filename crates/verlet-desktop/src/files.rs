//! RXUI sends file drops to the window. The open screen decides what to accept.
use crate::shell::FileDropEvent;
use crate::{
    Desk,
    hardware::{ConnectionPage, tools::Tool},
};
use rxui::Context;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target {
    Replay,
    Firmware,
}

impl Desk {
    pub(crate) fn drop_target(&self) -> Option<Target> {
        let Some(s) = &self.setup else {
            return (!self.control_dialog_open()).then_some(Target::Replay);
        };
        // Only forms offering Open ELF may change the selected image.
        if s.busy.is_some()
            || s.picker.is_some()
            || s.build.is_some()
            || s.rtt_reconnect.is_some()
            || s.restore.is_some()
            || s.rebind.is_some()
        {
            return None;
        }
        let accepts = match s.page {
            ConnectionPage::Swd => s.session.is_none() || s.image.is_none(),
            ConnectionPage::Tools => {
                s.tools.editing()
                    && matches!(s.tools.tool, Tool::Flash | Tool::Verify | Tool::Backtrace)
            }
            ConnectionPage::Serial | ConnectionPage::Join => false,
        };
        accepts.then_some(Target::Firmware)
    }

    pub(crate) fn file_drop(&mut self, event: &FileDropEvent, cx: &mut Context<'_, Self>) {
        self.file_hover = matches!(event, FileDropEvent::Hovered(_));
        // Some platforms send only Dropped. The existing background loaders
        // check the contents, including firmware with no filename extension.
        if let FileDropEvent::Dropped(path) = event {
            match self.drop_target() {
                Some(Target::Replay) => {
                    self.menu = None;
                    self.load_recording(path.clone(), cx);
                }
                Some(Target::Firmware) => self.load_elf(path.clone(), cx),
                None => {}
            }
        }
    }
}
