//! A shortcut remembers the scope of a previous flash, never permission to
//! execute in the background. Only the explicit Flash & run button uses it.
#[cfg(feature = "native")]
use super::plan::Firmware;
use super::{Desk, Session, Tool};
use serde::{Deserialize, Serialize};
use verlet_core::probe::board::BootImpact;
#[cfg(feature = "native")]
use verlet_core::probe::board::FlashPlan;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Destination {
    chip: String,
    probe: Option<String>, // None is reserved for the mock.
    live: bool,
    image: String,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlashShortcut {
    destination: Destination,
    sectors: Vec<(u64, u64)>,
    boot: u64,
    replaces_boot: bool,
}

pub struct FlashReview {
    pub target: String,
    pub image: String,
    pub bytes: u64,
    pub erased: u64,
    pub sectors: usize,
    pub boot: BootImpact,
    pub problem: Option<String>,
    pub ends_session: bool,
    pub details: bool,
    pub remember: bool,
    pub changed: bool,
    pub shortcut: Option<FlashShortcut>,
}

impl FlashReview {
    pub(super) fn save_choice(self, prefs: &mut crate::preferences::Preferences) {
        let Some(shortcut) = self.shortcut else {
            return;
        };
        let saved = prefs.flash_shortcut.as_ref() == Some(&shortcut);
        if self.remember != saved {
            prefs.flash_shortcut = self.remember.then_some(shortcut);
            prefs.save();
        }
    }

    #[cfg(feature = "native")]
    pub(super) fn new(
        plan: &FlashPlan,
        image: &Firmware,
        target: String,
        ends_session: bool,
    ) -> Self {
        Self {
            target,
            image: image.label(),
            bytes: plan.image_bytes(),
            erased: plan.erased_bytes(),
            sectors: plan.sectors().len(),
            boot: plan.boot(),
            problem: plan.vector_warning().map(str::to_owned),
            ends_session,
            details: false,
            remember: false,
            changed: false,
            shortcut: None,
        }
    }
}

#[cfg(feature = "native")]
impl FlashShortcut {
    pub(super) fn new(destination: Destination, plan: &FlashPlan) -> Option<Self> {
        if plan.vector_warning().is_some() {
            return None;
        }
        let (boot, replaces_boot) = match plan.boot() {
            BootImpact::Replaced { address } => (address, true),
            BootImpact::Kept { address } => (address, false),
            BootImpact::Unknown => return None,
        };
        Some(Self {
            destination,
            sectors: plan.sectors().iter().map(|s| (s.address, s.size)).collect(),
            boot,
            replaces_boot,
        })
    }
}

impl Desk {
    pub(super) fn flash_destination(&self) -> Option<Destination> {
        let s = self.setup.as_ref()?;
        if s.tools.tool != Tool::Flash {
            return None;
        }
        let probe = if s.tools.simulated() {
            None
        } else {
            let selector = match &s.tools.live {
                // A flash here would retire other clients' sessions.
                Some(Session::Service(_)) => return None,
                Some(session) => {
                    let id = session.id()?;
                    &self
                        .tabs
                        .iter()
                        .find(|t| t.work.id == id)?
                        .work
                        .board
                        .as_ref()?
                        .selector
                }
                None => s.probes.get(s.selected?)?,
            };
            selector.serial_number()?;
            Some(selector.to_string())
        };
        let image = &s.image.as_ref()?.path;
        if !image.is_absolute() {
            return None;
        }
        Some(Destination {
            chip: s.chip.trim().to_owned(),
            probe,
            live: s.tools.live.is_some(),
            image: image.to_str()?.into(),
        })
    }

    pub(crate) fn offers_flash_shortcut(&self) -> bool {
        self.prefs
            .flash_shortcut
            .as_ref()
            .is_some_and(|saved| self.flash_destination().as_ref() == Some(&saved.destination))
    }
}
