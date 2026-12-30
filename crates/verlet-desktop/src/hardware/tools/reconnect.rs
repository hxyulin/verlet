//! A new boot gets a new session and fresh subscriptions. Only the desktop
//! that selected the probe has the information needed to open it again.
use super::{Desk, Image, Session, Tool};
use crate::hardware::{
    Action, Board, DEFAULT_POLL_HZ, Item, Memory, MemorySignal, Pending, Request, conflict, memory,
};
use crate::{SessionId, Tab};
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

impl Fresh {
    pub(super) const UNCONFIRMED: &str =
        "Cannot confirm the running build. Check the board, then choose Reconnect.";

    pub(super) fn id(&self) -> Option<SessionId> {
        self.pending.session().id()
    }

    /// Nobody watches an automatic reconnect, so the build ID has to match.
    pub(super) fn confirmed(self) -> Result<Self, String> {
        let status = self.pending.session().firmware_status();
        if status.is_some_and(|s| s.health == verlet_core::probe::Health::Matched) {
            Ok(self)
        } else {
            Err(Self::UNCONFIRMED.into())
        }
    }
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

    /// The attachment of a tab whose link ended. Joined sessions belong to
    /// another client, so this desktop cannot open them again.
    pub(super) fn for_tab(tab: &Tab) -> Option<Self> {
        let session = &tab.work.session;
        if tab.connected || session.remote().is_some_and(|remote| !remote.owner()) {
            return None;
        }
        Some(Self {
            board: tab.work.board.clone()?,
            session: session.clone(),
            flashed: None,
        })
    }

    /// Never reuse cached addresses if a rebuild left the ELF unreadable.
    fn reread(&mut self) -> Result<(), String> {
        let Some(old) = &self.board.image else {
            return Ok(());
        };
        let new = Image::indexed(old.path.clone())
            .map_err(|e| format!("Cannot reload {}. {e}", old.path.display()))?;
        if new.index.artifact().fingerprint() != old.index.artifact().fingerprint() {
            self.flashed = Some(Arc::new(new));
        }
        Ok(())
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
        } else {
            Action::Connect
        };
        Ok(Request {
            board,
            action,
            items,
            service,
        })
    }

    pub(super) async fn connect(self, runtime: Arc<Runtime>) -> Result<Fresh, String> {
        let request = self.request()?;
        let (mut pending, mut request) = request.connect(runtime).await?;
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
                let remote = pending.session.remote();
                let remote = remote.ok_or("Service session closed")?;
                pending.session = remote.extend(&signals, identity, false).await?;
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

impl Tab {
    /// Whether Reconnect can skip the workspace review. A saved address needs
    /// a new confirmation, and so does a field of an ELF that is not open.
    pub fn reopens_directly(&self) -> bool {
        let Some(board) = &self.work.board else {
            return false;
        };
        let open = board.image.as_ref().map(|i| &i.path);
        self.work.charts.document.loaded.is_none()
            || board.origins.values().all(|o| {
                matches!(o.memory, Memory::Elf(_))
                    && o.details.as_ref().is_some_and(|d| Some(&d.path) == open)
            })
    }
}

impl Desk {
    pub fn offer_rtt(&mut self) {
        let Some(tab) = self.tabs.get(self.current) else {
            return;
        };
        let Some(board) = &tab.work.board else { return };
        if !tab.connected
            || !tab.work.rtt_off()
            || self.opening.is_some()
            || tab.work.session.remote().is_some_and(|r| !r.owner())
        {
            return;
        }
        self.setup = Some(crate::hardware::Setup {
            rtt: true,
            rtt_reconnect: Some(tab.work.id),
            mode: board.mode,
            image: board.image.clone(),
            ..Default::default()
        });
    }

    fn rtt_plan(&self) -> Result<(SessionId, Reconnect), String> {
        let setup = self.setup.as_ref().ok_or("No RTT request")?;
        let old = setup.rtt_reconnect.ok_or("No RTT request")?;
        let tab = self
            .tabs
            .get(self.current)
            .filter(|t| t.connected && t.work.id == old && t.work.rtt_off())
            .ok_or("Session changed. Open RTT again.")?;
        if self.opening.is_some() || tab.work.session.remote().is_some_and(|r| !r.owner()) {
            return Err("Only the session owner can reconnect an idle probe.".into());
        }
        if self.media.job.as_ref().is_some_and(|j| j.session == old) {
            return Err("Stop recording before reconnecting.".into());
        }
        let mut board = tab.work.board.clone().ok_or("No probe")?;
        Arc::make_mut(&mut board).rtt = setup.console_address()?;
        let plan = Reconnect {
            board,
            session: tab.work.session.clone(),
            flashed: None,
        };
        // Check the address against the chip before releasing the current session.
        plan.request()?.layout()?;
        Ok((old, plan))
    }

    pub fn reconnect_rtt(&mut self, cx: &mut rxui::Cx<'_, Self>) {
        let (old, plan) = match self.rtt_plan() {
            Ok(plan) => plan,
            Err(error) => {
                if let Some(s) = &mut self.setup {
                    s.error = Some(error);
                }
                return;
            }
        };
        self.setup = None;
        self.retire_tabs(old, Ok(()));
        let runtime = self.runtime.clone();
        self.opening = Some(crate::job::request(
            cx,
            async move {
                if let Some(remote) = plan.session.remote() {
                    remote.leave().await?;
                } else if let SessionId::Local(id) = old
                    && !runtime
                        .detach_and_wait(id, web_time::Duration::from_secs(5))
                        .map_err(|e| e.to_string())?
                {
                    return Err("Timed out waiting for the probe to close.".into());
                }
                plan.connect(runtime).await
            },
            move |app, result, _| {
                app.opening = None;
                let fresh = result.map_err(|e| e.to_string()).and_then(|r| r);
                let new = fresh.as_ref().ok().and_then(|f| f.pending.session().id());
                app.finish_reconnect(old, fresh);
                if let Some(tab) = app.tabs.get_mut(app.current)
                    && Some(tab.work.id) == new
                {
                    tab.open_entry(crate::actions::Entry::Console);
                }
            },
        ));
    }

    /// Opens the same probe again for the current tab and every tab that
    /// shared its session. A failure leaves them as they are. A saved
    /// workspace goes to its review when the ELF on disk is another build.
    pub fn reconnect(&mut self, cx: &mut rxui::Cx<'_, Self>) {
        if self.opening.is_some() {
            return;
        }
        let Some(mut reconnect) = self.tabs.get(self.current).and_then(Reconnect::for_tab) else {
            return;
        };
        let old = self.tabs[self.current].work.id;
        let saved = self.tabs[self.current]
            .work
            .charts
            .document
            .loaded
            .is_some();
        self.relink.end(old);
        self.error = None;
        self.tabs[self.current].error = None;
        let runtime = self.runtime.clone();
        self.opening = Some(crate::job::request(
            cx,
            async move {
                #[cfg(target_family = "wasm")]
                if let Some(image) = &reconnect.board.image {
                    crate::shell::fetch(image.path.clone()).await;
                }
                let read = reconnect.reread();
                if saved && (read.is_err() || reconnect.flashed.is_some()) {
                    return Ok(None);
                }
                read?;
                reconnect.connect(runtime).await.map(Some)
            },
            move |app, result, cx| {
                app.opening = None;
                match result
                    .map_err(|e| e.to_string())
                    .and_then(|r| r)
                    .transpose()
                {
                    Some(result) => app.finish_reconnect(old, result),
                    None => app.review_changed_image(old, cx),
                }
            },
        ));
    }

    fn review_changed_image(&mut self, old: SessionId, cx: &mut rxui::Cx<'_, Self>) {
        let front = self.board_is_live()
            && !self.on_home()
            && self
                .tabs
                .get(self.current)
                .is_some_and(|t| t.work.id == old);
        if front {
            self.review_workspace(cx);
        } else if let Some(tab) = self.tabs.iter_mut().find(|t| t.work.id == old) {
            tab.error = Some("The ELF changed. Choose Workspace → Rebind to review it.".into());
        }
    }

    pub(super) fn finish_reconnect(&mut self, old: SessionId, fresh: Result<Fresh, String>) {
        match fresh.and_then(|fresh| self.restore_session(old, fresh)) {
            // One line per tab that could not follow.
            Ok(note) => self.error = note.split_once('\n').map(|(_, failed)| failed.to_owned()),
            Err(e) => {
                let message = format!("Reconnect failed. {e}");
                match self.tabs.iter_mut().find(|t| t.work.id == old) {
                    Some(tab) => tab.error = Some(message),
                    None => self.error = Some(message),
                }
            }
        }
    }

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
                Ok(mut tab) => {
                    tab.parameters.keep_drafts(&self.tabs[i].parameters);
                    let prev = &mut self.tabs[i];
                    let same = prev
                        .work
                        .board
                        .as_ref()
                        .is_some_and(|b| b.same_console(&fresh.board));
                    if same && tab.console.is_some() {
                        // Keep the text and settings. Reading starts by hand.
                        if let Some(mut console) = prev.console.take() {
                            console.stop();
                            tab.console = Some(console);
                        }
                    }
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
pub(super) mod tests {
    use super::*;
    use crate::docking::Panel;
    use crate::hardware::Setup;
    use crate::hardware::tests::{attached, currents};
    use std::path::{Path, PathBuf};

    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../verlet-");

    fn image(path: &str) -> PathBuf {
        PathBuf::from(format!("{FIXTURES}{path}"))
    }

    /// Opens the board again on the simulated probe, as `connect` does on USB.
    pub(in super::super) fn open(desk: &Desk, reconnect: &Reconnect) -> Fresh {
        let mut request = reconnect.request().unwrap();
        let id = desk
            .runtime
            .attach_mock_probe(
                request.layout().unwrap(),
                request.board.selector.clone(),
                request.board.speed,
                request.board.mode,
            )
            .unwrap();
        for item in request.items {
            request.board.origins.insert(item.id, item.origin);
        }
        Fresh {
            pending: Pending::local(desk.runtime.clone(), id).unwrap(),
            board: Arc::new(request.board),
        }
    }

    pub(in super::super) fn lose(desk: &mut Desk) -> SessionId {
        let id = desk.tabs[0].work.id;
        assert!(
            Reconnect::for_tab(&desk.tabs[0]).is_none(),
            "still connected"
        );
        desk.disconnect(id);
        id
    }

    #[test]
    fn an_unsaved_tab_reconnects_with_its_layout_and_watches() {
        let mut desk = attached(currents(), Action::Plot(None), "unsaved");
        crate::tests::until(&mut desk, |w| w.rows.iter().all(|r| r.live.total > 1));
        desk.change_panels(|dock| dock.toggle(Panel::Watches));
        let watches = |desk: &Desk| {
            let work = &desk.tabs[0].work;
            assert!(work.charts.document.loaded.is_none());
            let row = |r: &crate::model::Row| (work.nodes[r.node].path.clone(), r.options.rate_hz);
            let traces = |c: &crate::charts::Chart| {
                let path =
                    |t: &crate::charts::Trace| work.nodes[t.signal.raw().unwrap()].path.clone();
                c.traces.iter().map(path).collect::<Vec<_>>()
            };
            (
                work.rows.iter().map(row).collect::<Vec<_>>(),
                work.charts.list().iter().map(traces).collect::<Vec<_>>(),
            )
        };
        let before = watches(&desk);
        assert_eq!(before.0.len(), 2);
        let old = lose(&mut desk);

        // A failure leaves the tab, its data and the way to try again.
        desk.finish_reconnect(old, Err("probe is busy".into()));
        assert_eq!(
            desk.tabs[0].error.as_deref(),
            Some("Reconnect failed. probe is busy")
        );
        assert!(desk.tabs[0].work.rows[0].live.total > 1);

        let reconnect = Reconnect::for_tab(&desk.tabs[0]).unwrap();
        let fresh = open(&desk, &reconnect);
        // The same probe, chip and access mode. Nothing is picked again.
        assert_eq!(fresh.board.selector, reconnect.board.selector);
        assert_eq!(fresh.board.chip, reconnect.board.chip);
        assert_eq!(fresh.board.mode, reconnect.board.mode);
        desk.finish_reconnect(old, Ok(fresh));
        let tab = &desk.tabs[0];
        assert_eq!((&desk.error, &tab.error), (&None, &None));
        assert!(tab.connected && tab.work.id != old);
        assert_eq!(watches(&desk), before);
        assert!(
            !desk.tabs[0]
                .work
                .charts
                .document
                .dock
                .visible(Panel::Watches)
        );
        crate::tests::until(&mut desk, |w| w.rows.iter().all(|r| r.live.total > 1));
    }

    #[test]
    fn a_saved_tab_skips_the_review_only_for_fields_of_its_open_elf() {
        let mut desk = attached(currents(), Action::Plot(None), "direct");
        assert!(desk.tabs[0].reopens_directly());
        let dir = tempfile::tempdir().unwrap();
        desk.tabs[0].work.charts.document.loaded = Some(crate::workspace::saved(
            &desk.tabs[0].work,
            &dir.path().join("a.verlet.toml"),
        ));
        assert!(desk.tabs[0].reopens_directly());
        let old = lose(&mut desk);
        let fresh = open(&desk, &Reconnect::for_tab(&desk.tabs[0]).unwrap());
        desk.finish_reconnect(old, Ok(fresh));
        let tab = &mut desk.tabs[0];
        assert!(tab.connected && tab.work.rows.len() == 2);
        assert!(tab.work.charts.document.loaded.is_some());
        let board = Arc::make_mut(tab.work.board.as_mut().unwrap());
        let read = verlet_core::MemoryRead::at(0x2000_0000, verlet_core::MemoryType::F32);
        board.origins.insert(
            "manual.gain".parse().unwrap(),
            crate::hardware::Declaration::manual(read),
        );
        assert!(!tab.reopens_directly());
    }

    #[test]
    fn reconnecting_keeps_console_text_but_does_not_read_again() {
        let mut desk = attached(currents(), Action::Plot(None), "console");
        Arc::make_mut(desk.tabs[0].work.board.as_mut().unwrap()).rtt = Some(0x2000_0000);
        let mut console = crate::console::Console::new(0x2000_0000, None, None);
        console.partial = "last words".into();
        console.channel = "1".into();
        desk.tabs[0].console = Some(console);
        let old = lose(&mut desk);
        let fresh = open(&desk, &Reconnect::for_tab(&desk.tabs[0]).unwrap());
        desk.finish_reconnect(old, Ok(fresh));
        let console = desk.tabs[0].console.as_ref().unwrap();
        assert!(!console.running());
        assert_eq!((&*console.partial, &*console.channel), ("last words", "1"));
    }

    #[test]
    fn rtt_preflight_keeps_the_probe_until_an_address_is_valid() {
        let mut desk = attached(currents(), Action::Plot(None), "rtt-preflight-watches");
        let old = desk.tabs[0].work.id;
        desk.offer_rtt();
        assert!(desk.rtt_plan().is_err());
        desk.setup.as_mut().unwrap().rtt_address = "0x20000000".into();
        assert!(desk.rtt_plan().is_err());
        desk.setup.as_mut().unwrap().toggle_options();
        desk.setup.as_mut().unwrap().rtt_address = "0x08000000".into();
        assert!(desk.rtt_plan().is_err());
        assert!(desk.tabs[0].connected);
        assert_eq!(desk.tabs[0].work.id, old);
        desk.setup.as_mut().unwrap().rtt_address = "0x20000000".into();
        let (sid, reconnect) = desk.rtt_plan().unwrap();
        assert_eq!(sid, old);
        assert!(desk.tabs[0].work.board.as_ref().unwrap().rtt.is_none());
        assert_eq!(reconnect.board.rtt, Some(0x20000000));
        desk.setup = None;
        lose(&mut desk);
        let fresh = open(&desk, &reconnect);
        desk.finish_reconnect(old, Ok(fresh));
        assert!(desk.tabs[0].connected);
        assert_eq!(desk.tabs[0].work.rows.len(), 2);
        assert_eq!(desk.tabs[0].work.charts.list().len(), 1);
        assert!(!desk.tabs[0].console.as_ref().unwrap().running());
        assert!(!desk.tabs[0].work.rtt_off());
    }

    #[test]
    fn reconnect_before_the_first_watch_keeps_the_elf() {
        let mut desk = attached(currents(), Action::Connect, "reconnect-idle");
        assert!(desk.tabs[0].work.rows.is_empty());
        let old = lose(&mut desk);
        let fresh = open(&desk, &Reconnect::for_tab(&desk.tabs[0]).unwrap());
        desk.finish_reconnect(old, Ok(fresh));
        assert!(desk.tabs[0].connected);
        desk.browse_symbols();
        assert!(desk.tabs[0].symbols.is_some());
    }

    #[test]
    fn a_tab_without_watches_reconnects() {
        let mut setup = currents();
        setup.install(Arc::new(
            Image::indexed(image("firmware/tests/fixtures/swd.elf")).unwrap(),
        ));
        let mut desk = attached(setup, Action::Firmware, "empty");
        assert!(desk.tabs[0].work.rows.is_empty());
        let old = lose(&mut desk);
        let fresh = open(&desk, &Reconnect::for_tab(&desk.tabs[0]).unwrap());
        desk.finish_reconnect(old, Ok(fresh));
        assert_eq!(desk.tabs[0].error, None);
        assert!(desk.tabs[0].connected);
        assert_eq!(desk.tabs[0].parameters.rows.len(), 2);
    }

    #[test]
    fn reconnecting_a_ram_edit_tab_needs_the_edit_enabled_again() {
        let mut setup = Setup {
            chip: "STM32H723VG".into(),
            address: "0x20000000".into(),
            name: "bench.gain".into(),
            ..Setup::default()
        };
        setup.refresh(vec!["1234:5678:ram".parse().unwrap()]);
        let mut desk = attached(setup, Action::EditRam, "ram");
        let editable = |desk: &Desk| {
            let rows = &desk.tabs[0].parameters.rows;
            rows.iter().any(|r| r.spec.info.read_only.is_none())
        };
        assert!(editable(&desk));
        let old = lose(&mut desk);
        let fresh = open(&desk, &Reconnect::for_tab(&desk.tabs[0]).unwrap());
        desk.finish_reconnect(old, Ok(fresh));
        assert!(desk.tabs[0].connected && !editable(&desk));
    }

    #[test]
    fn a_rebuilt_image_keeps_only_the_watches_that_it_still_declares() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app.elf");
        let build = |from: &Path| std::fs::copy(from, &path).unwrap();
        build(&image("core/tests/fixtures/elf/app.elf"));
        let mut setup = currents();
        let picks = std::mem::take(&mut setup.browser.picks);
        setup.install(Arc::new(Image::indexed(path.clone()).unwrap()));
        setup.browser.picks = picks;
        let mut desk = attached(setup, Action::Plot(None), "rebuilt");
        assert_eq!(desk.tabs[0].work.rows.len(), 2);
        let old = lose(&mut desk);
        let mut reconnect = Reconnect::for_tab(&desk.tabs[0]).unwrap();
        // The same bytes are the same build.
        reconnect.reread().unwrap();
        assert!(reconnect.flashed.is_none());
        std::fs::write(&path, b"incomplete build").unwrap();
        assert!(reconnect.reread().unwrap_err().contains("app.elf"));
        build(&image("firmware/tests/fixtures/swd.elf"));
        reconnect.reread().unwrap();
        assert!(reconnect.flashed.is_some());
        let fresh = open(&desk, &reconnect);
        desk.finish_reconnect(old, Ok(fresh));
        let work = &desk.tabs[0].work;
        assert!(desk.tabs[0].connected && work.rows.is_empty());
        assert_eq!(work.charts.document.missing.len(), 2);
    }

    #[test]
    fn a_joined_session_belongs_to_its_owner() {
        use verlet_client::{Access, Attach};
        crate::tests::service::with_service(|cli, desktop| {
            let attached = cli.attach(Attach::Tuning, Access::User, true).unwrap();
            let session =
                verlet_client::wait(crate::session::Remote::open(desktop, attached.id, false))
                    .unwrap();
            let pump = crate::reader::Pump::new(|| true).unwrap();
            let mut desk = Desk::new(Arc::new(Runtime::new()), pump, None).unwrap();
            desk.accept_service(session).unwrap();
            // Even with a known board, only the owner may open the probe.
            let probe =
                super::super::super::tests::attached(currents(), Action::Plot(None), "owned");
            desk.tabs[0].work.board = probe.tabs[0].work.board.clone();
            let id = desk.tabs[0].work.id;
            desk.disconnect(id);
            assert!(!desk.tabs[0].connected);
            assert!(Reconnect::for_tab(&desk.tabs[0]).is_none());
            assert!(cli.open(attached.id).is_ok());
        });
    }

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
