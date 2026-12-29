//! Stage one reviewed layout and all of its readers before showing a live tab.
use super::{
    Desk, Destination, Loaded, MAX_ROWS, Preview, Tab, Workspace,
    bench::{Bench, Review},
};
use crate::hardware::{Board, Pending, ProbeLayout, Restore, Setup, extend_catalog};
use crate::job;
use crate::{Session, SessionId};
use rxui::Context;
use std::{collections::HashMap, sync::Arc};
use verlet_core::{
    MAX_RATE_HZ, Runtime,
    probe::{MemorySignal, ProbeEntry},
};

pub(super) enum Connection {
    New(Pending),
    /// A connected session, with the batch already in its catalog.
    Shared(SessionId, Session),
}

pub(super) struct Batch {
    token: Arc<()>,
    loaded: Loaded,
    skipped: Vec<Option<String>>,
    pub(super) signals: Vec<ProbeEntry>,
    board: Arc<Board>,
}

impl Bench {
    pub(super) fn batch(&self, mut board: Board, remaining: usize) -> Result<Batch, String> {
        if self.editing.is_some() {
            return Err("Apply or cancel the signal edit first".into());
        }
        let count = self.count();
        if count == 0 {
            return Err("Review at least one signal".into());
        }
        if count > remaining {
            return Err(format!(
                "This tab needs {count} watches. {remaining} of {MAX_ROWS} are available across all tabs. Skip rows or close another tab."
            ));
        }
        if !board.chip.eq_ignore_ascii_case(&self.hardware().chip) {
            return Err("Different chip".into());
        }
        let mut signals = Vec::with_capacity(count);
        let mut skipped = Vec::new();
        let mut selected = Vec::new();
        for (s, row) in self.loaded.file.signals.values().zip(&self.rows) {
            let Some(d) = row.ready() else {
                skipped.push(Some(match &row.review {
                    Review::Blocked(error) => error.clone(),
                    _ if row.skipped => "Skipped during review".into(),
                    _ => "Review required".into(),
                }));
                continue;
            };
            let id = s
                .capability
                .parse::<verlet_core::CapabilityId>()
                .map_err(|e| e.to_string())?;
            if selected
                .iter()
                .any(|old: &verlet_core::CapabilityId| crate::hardware::conflict(old, &id))
                || board
                    .origins
                    .keys()
                    .any(|old| old != &id && crate::hardware::conflict(old, &id))
            {
                return Err(format!("Conflicting signal path {id}. Choose another ID."));
            }
            if let Some(old) = board.origins.get(&id) {
                if !old.same_read(d) {
                    return Err(format!(
                        "{id} already reads another location or definition. Choose another ID or reconnect."
                    ));
                }
            } else {
                board.origins.insert(id.clone(), d.clone());
            }
            selected.push(id.clone());
            skipped.push(None);
            signals.push(d.probe_entry(
                MemorySignal {
                    id,
                    read: d.read.clone(),
                    unit: s.descriptor()?.unit,
                    max_rate_hz: Some(MAX_RATE_HZ),
                },
                false,
            ));
        }
        board.image = self.images.values().find_map(|v| v.as_ref().ok()).cloned();
        Ok(Batch {
            token: self.token.clone(),
            loaded: self.loaded.clone(),
            skipped,
            signals,
            board: Arc::new(board),
        })
    }
}

impl Batch {
    pub(super) fn layout(&self) -> Result<ProbeLayout, String> {
        let chip = &self.board.chip;
        let layout = self
            .board
            .memory()
            .and_then(|memory| memory.layout_entries(chip.parse()?, self.signals.clone()))
            .map_err(|e| e.to_string())?;
        for (s, skip) in self.loaded.file.signals.values().zip(&self.skipped) {
            if skip.is_none() {
                let id = s.capability.parse().map_err(|_| "Invalid signal ID")?;
                layout
                    .validate_request(&id, &[], Some(s.options()?))
                    .map_err(|e| e.to_string())?;
            }
        }
        Ok(layout)
    }

    async fn connect(
        self,
        runtime: Arc<Runtime>,
        service: bool,
    ) -> Result<(Self, Pending), String> {
        let pending = self
            .board
            .attach(
                runtime,
                self.layout()?,
                self.signals.iter().collect(),
                false,
                service,
            )
            .await?;
        Ok((self, pending))
    }

    fn stage(self, session: Session, app: &Desk) -> Result<Tab, String> {
        let mut w = Workspace::empty(session)?;
        w.board = Some(self.board);
        let count = self.signals.len();
        let mut preview = Preview::matching(self.loaded, Destination::Live(w), &self.skipped)?;
        for (m, skip) in preview.matches.iter().zip(self.skipped) {
            if skip.is_none()
                && let Err(reason) = &m.choice
            {
                return Err(reason.clone());
            }
        }
        preview.restore(&app.pump, MAX_ROWS.saturating_sub(app.count()))?;
        let Destination::Live(w) = preview.target else {
            unreachable!()
        };
        debug_assert_eq!(w.rows.len(), count);
        Ok(Tab::from_workspace(w))
    }
}

impl Desk {
    pub fn bench(&self) -> Option<&Bench> {
        self.dashboard.benches.get(self.dashboard.offline?)
    }

    pub fn bench_mut(&mut self) -> Option<&mut Bench> {
        self.dashboard.benches.get_mut(self.dashboard.offline?)
    }

    pub fn choose_bench_probe(&mut self, cx: &mut Context<'_, Self>) {
        let Some(bench) = self.bench() else { return };
        self.setup = Some(Setup {
            // Multiple images may describe different RTT control blocks.
            image: match bench.images.len() {
                1 => bench.images[0].as_ref().ok().cloned(),
                _ => None,
            },
            restore: Some(Restore {
                token: bench.token.clone(),
                ready: bench.count(),
                total: bench.rows.len(),
            }),
            chip: bench.hardware().chip.clone(),
            speed: bench.hardware().speed(),
            // The scan selects exactly this probe or none.
            missing_probe: bench.probe.clone(),
            ..Setup::default()
        });
        self.scan_probes(cx);
    }

    pub fn submit_bench(&mut self, cx: &mut Context<'_, Self>) -> Result<(), String> {
        let setup = self.setup.as_ref().ok_or("Select a probe")?;
        let bench = self
            .bench()
            .filter(|b| {
                setup
                    .restore
                    .as_ref()
                    .is_some_and(|t| Arc::ptr_eq(&t.token, &b.token))
            })
            .ok_or("Workspace closed")?;
        let board = Board {
            rtt: setup.console_address()?,
            chip: setup.chip.clone(),
            selector: setup
                .selected
                .and_then(|i| setup.probes.get(i))
                .ok_or("Select a probe")?
                .clone(),
            speed: setup.speed,
            mode: setup.mode,
            image: None,
            origins: HashMap::new(),
        };
        let batch = bench.batch(board, MAX_ROWS.saturating_sub(self.count()))?;
        let service = setup.service;
        let runtime = self.runtime.clone();
        self.setup.as_mut().expect("probe dialog").busy = Some(job::request(
            cx,
            batch.connect(runtime, service),
            |app, result, _| {
                let Some(setup) = app.setup.as_mut() else {
                    return;
                };
                setup.busy = None;
                let token = setup.restore.as_ref().map(|r| r.token.clone());
                let outcome = result.map_err(|e| e.to_string()).and_then(|r| r).and_then(
                    |(batch, pending)| {
                        if !token.as_ref().is_some_and(|t| Arc::ptr_eq(t, &batch.token)) {
                            return Err("Workspace changed".into());
                        }
                        app.finish_batch(batch, Connection::New(pending))
                    },
                );
                match outcome {
                    Ok(()) => app.setup = None,
                    Err(e) => {
                        if let Some(s) = app.setup.as_mut() {
                            s.error = Some(e)
                        }
                    }
                }
            },
        ));
        Ok(())
    }

    pub fn reuse_bench(
        &mut self,
        sid: SessionId,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), String> {
        let (batch, session) = self.shared_batch(sid)?;
        let runtime = self.runtime.clone();
        let extend = extend_catalog(runtime, session, batch.signals.clone());
        self.opening = Some(job::request(cx, extend, move |app, result, _| {
            app.opening = None;
            let result = result
                .map_err(|e| e.to_string())
                .and_then(|s| s)
                .and_then(|session| app.finish_batch(batch, Connection::Shared(sid, session)));
            if let Err(error) = result {
                match app.bench_mut() {
                    Some(bench) => bench.error = Some(error),
                    None => app.error = Some(error),
                }
            }
        }));
        Ok(())
    }

    pub(super) fn shared_batch(&self, sid: SessionId) -> Result<(Batch, Session), String> {
        let tab = self
            .tabs
            .iter()
            .find(|t| t.connected && t.work.id == sid)
            .ok_or("Session closed")?;
        let board = tab.work.board.as_deref().ok_or("Session closed")?;
        let batch = self
            .bench()
            .ok_or("Workspace closed")?
            .batch(board.clone(), MAX_ROWS.saturating_sub(self.count()))?;
        Ok((batch, tab.work.session.clone()))
    }

    pub(super) fn finish_batch(
        &mut self,
        batch: Batch,
        mut connection: Connection,
    ) -> Result<(), String> {
        let i = self.dashboard.offline.ok_or("Workspace closed")?;
        if !Arc::ptr_eq(&self.dashboard.benches[i].token, &batch.token) {
            return Err("Workspace changed".into());
        }
        if self.count() + batch.signals.len() > MAX_ROWS {
            return Err("Watch limit reached".into());
        }
        let session = match &connection {
            Connection::Shared(sid, session) => {
                let connected = |t: &crate::Tab| t.connected && t.work.id == *sid;
                if !self.tabs.iter().any(connected) {
                    return Err("Session closed".into());
                }
                self.publish_board(*sid, session.clone(), &batch.board);
                session.clone()
            }
            Connection::New(pending) => pending.session().clone(),
        };
        if matches!(connection, Connection::New(_)) {
            self.pump.track_firmware(&session)?;
        }
        let tab = batch.stage(session, self)?;
        self.dashboard.benches.remove(i);
        self.dashboard.offline = None;
        self.media.selected = None;
        self.current = self.tabs.len();
        self.tabs.push(tab);
        if let Connection::New(p) = &mut connection {
            p.accept();
        }
        Ok(())
    }
}
