//! Board tools without the probe driver. A review needs the chip's memory map
//! and a flash plan, which only the driver can make.
use super::*;

pub(super) enum Request {}

impl Setup {
    pub fn board_image_label(&self) -> String {
        self.image
            .as_ref()
            .map_or_else(|| "Choose a firmware image".into(), |i| i.label())
    }

    pub(super) fn board_request(&self) -> Result<Request, String> {
        Err("Use the Verlet desktop for board tools".into())
    }
}

impl Request {
    pub(super) fn prepare(self, _: Option<flash::Destination>) -> Result<Plan, String> {
        match self {}
    }
}
