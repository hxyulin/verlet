//! A new boot gets a new session and fresh subscriptions. Only the desktop
//! that selected the probe has the information needed to open it again.
use super::{Desk, Image, Session, Tool};
use crate::SessionId;
use crate::hardware::{
    Action, Board, DEFAULT_POLL_HZ, Item, Memory, MemorySignal, Pending, Request, conflict, memory,
};
use std::sync::Arc;
use verlet_core::Runtime;

pub(super) struct Reconnect {
    board: Arc<Board>,
    session: Session,
    flashed: Option<Arc<Image>>,
}

pub(super) struct Fresh {
    pending: Pending,
    board: Arc<Board>,
}

impl Reconnect {
    pub(super) fn for_action(app: &Desk) -> Option<Self> {
        let setup = app.setup.as_ref()?;
        let session = setup.tools.live.as_ref()?;
        if !matches!(setup.tools.tool, Tool::Reset | Tool::Run | Tool::Flash)
            || session.remote().is_some_and(|remote| !remote.owner())
        {
            return None;
        }
        let tab = app.tabs.get(app.current)?;
        if Some(tab.work.id) != session.id() {
            return None;
        }
        let board = tab.work.board.clone()?;
        Some(Self {
            board,
            session: session.clone(),
            flashed: if setup.tools.tool == Tool::Flash {
                Some(setup.image.clone()?)
            } else {
                None
            },
        })
    }

    fn request(&self) -> Result<Request, String> {
        let mut board = self.board.as_ref().clone();
        let changed = self.flashed.as_ref().is_some_and(|image| {
            board.image.as_ref().is_none_or(|prev| {
                prev.index.artifact().fingerprint() != image.index.artifact().fingerprint()
            })
        });
        if let Some(image) = &self.flashed {
            board.image = Some(image.clone());
            if changed && board.rtt.is_some() {
                board.rtt = image.rtt.clone().ok().flatten();
            }
        }
        let service = self.session.remote().is_some();
        let old = std::mem::take(&mut board.origins);
        let discover = self.flashed.is_some()
            || old.values().any(|o| o.sdk_label().is_some())
            || self.board.image.as_ref().is_some_and(|i| i.has_can());
        let mut items = match &board.image {
            Some(image) if discover => image.sdk_items()?,
            _ => vec![],
        };
        let sdk = !items.is_empty() || board.image.as_ref().is_some_and(|image| image.has_can());
        // The new SDK catalog supplies its own storage, permissions and units.
        // Recreate extra ELF and address watches as read-only entries.
        let units: std::collections::HashMap<_, _> = self
            .session
            .discovery()
            .map(|(c, _)| {
                (
                    &c.id,
                    c.operations
                        .iter()
                        .find_map(|s| s.output())
                        .and_then(|d| d.unit.as_ref()),
                )
            })
            .collect();
        for (id, old) in old {
            if (sdk && old.sdk_label().is_some()) || items.iter().any(|i| conflict(&i.id, &id)) {
                continue;
            }
            let origin = if changed {
                let (Memory::Elf(symbol), Some(image)) = (&old.memory, &board.image) else {
                    continue;
                };
                let Ok(new) = image.resolve(symbol) else {
                    continue;
                };
                if !old.compatible_with(&new) {
                    continue;
                }
                new
            } else {
                old
            };
            let Some(&unit) = units.get(&id) else {
                continue;
            };
            let signal = MemorySignal {
                id: id.clone(),
                unit: unit.cloned(),
                read: origin.read.clone(),
                max_rate_hz: Some(verlet_core::MAX_RATE_HZ),
            };
            items.push(Item {
                id,
                unit: signal.unit.clone(),
                entry: origin.probe_entry(signal, false),
                origin,
                rate: DEFAULT_POLL_HZ,
            });
        }
        let action = if sdk {
            Action::Firmware
        } else if !items.is_empty() {
            Action::Watch
        } else if board.rtt.is_some()
            && !board.image.as_ref().is_some_and(|i| i.requires_identity())
        {
            Action::Console
        } else {
            return Err(
                "No compatible signals or RTT address. Select signals again in SWD.".into(),
            );
        };
        Ok(Request {
            board,
            action,
            items,
            service,
        })
    }

    pub(super) fn connect(self, runtime: Arc<Runtime>) -> Result<Fresh, String> {
        let request = self.request()?;
        let (mut pending, mut request) = request.connect(runtime)?;
        // The daemon builds SDK attachments from SDK declarations alone.
        if request.service && matches!(request.action, Action::Firmware) {
            let (signals, identity) = memory(
                request
                    .items
                    .iter()
                    .filter(|i| i.origin.sdk_label().is_none())
                    .map(|i| &i.entry),
            )?;
            if !signals.is_empty() {
                pending.session = pending
                    .session
                    .remote()
                    .ok_or("Service session closed")?
                    .extend(&signals, identity)?;
            }
        }
        for item in request.items {
            request.board.origins.insert(item.id, item.origin);
        }
        Ok(Fresh {
            pending,
            board: Arc::new(request.board),
        })
    }
}

impl Desk {
    pub(super) fn restore_session(
        &mut self,
        old: SessionId,
        mut fresh: Fresh,
    ) -> Result<String, String> {
        let session = fresh.pending.session();
        self.pump.track_firmware(session)?;
        let mut restored = 0;
        let mut missing = 0;
        let mut failed = Vec::new();
        for i in 0..self.tabs.len() {
            if self.tabs[i].work.id != old {
                continue;
            }
            match self.resume_tab(&self.tabs[i].work, session.clone(), fresh.board.clone()) {
                Ok(tab) => {
                    restored += tab.work.rows.len();
                    missing += tab.work.charts.document.missing.len();
                    self.tabs[i] = tab;
                }
                Err(e) => failed.push(e),
            }
        }
        let id = session.id().ok_or("New session closed")?;
        if !self.tabs.iter().any(|t| t.work.id == id) {
            return Err(failed.join("\n"));
        }
        fresh.pending.accept();
        let mut result = format!("Reconnected · session {id} · {restored} watches");
        if missing > 0 {
            result.push_str(&format!(" · {missing} unavailable"));
        }
        for e in failed {
            result.push_str(&format!("\nTab left disconnected · {e}"));
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::Setup;
    use std::path::PathBuf;

    #[test]
    fn reset_drops_ram_edit_authority_and_a_different_image_drops_manual_addresses() {
        let mut setup = Setup {
            chip: "STM32H723VG".into(),
            address: "0x24000000".into(),
            name: "manual.gain".into(),
            unit: "A".into(),
            ..Setup::default()
        };
        setup.refresh(vec!["1234:5678:rebuild".parse().unwrap()]);
        let request = setup.request(Action::EditRam).unwrap();
        let runtime = Runtime::new();
        let id = runtime
            .attach_mock_probe(
                request.layout().unwrap(),
                request.board.selector.clone(),
                request.board.speed,
                request.board.mode,
            )
            .unwrap();
        let mut board = request.board;
        for item in request.items {
            assert!(item.entry.memory_signal().is_none());
            board.origins.insert(item.id, item.origin);
        }
        let mut reconnect = Reconnect {
            board: Arc::new(board),
            session: runtime.client().open(id).unwrap().into(),
            flashed: None,
        };
        let reset = reconnect.request().unwrap();
        reset.layout().unwrap();
        let (signal, _) = reset.items[0].entry.memory_signal().expect("read-only");
        assert_eq!(signal.unit.unwrap().to_string(), "A");
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../verlet-firmware/tests/fixtures/identity.elf");
        reconnect.flashed = Some(Arc::new(Image::indexed(path).unwrap()));
        let fresh = reconnect.request().unwrap();
        assert!(matches!(fresh.action, Action::Firmware));
        assert!(!fresh.items.is_empty());
        assert!(
            fresh
                .items
                .iter()
                .all(|i| i.origin.sdk_label().is_some() && i.id.as_str() != "manual.gain")
        );
        fresh.layout().unwrap();
    }
}
