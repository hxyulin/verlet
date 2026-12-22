//! Share-scoped reviews reuse the desktop plan. Only preflight and dispatch
//! outlive a socket request. Never hold the tuning book during target I/O.
use super::*;
use verlet_inspect::sets::{Preview, PreviewRow, ResultRow, Status};

const MAX_BATCHES: usize = 16;

#[derive(Default)]
pub(in crate::parameters) struct Batches(HashMap<EditId, Batch>);

struct Batch {
    share: ShareId,
    session: SessionId,
    at: Instant,
    selected: BTreeSet<String>,
    state: State,
}

enum State {
    Ready(Box<Review>),
    Running(Arc<Progress>),
    Finished(Arc<Report>),
}

impl Drop for Batch {
    fn drop(&mut self) {
        if let State::Running(progress) = &self.state {
            progress.cancel();
        }
    }
}

impl Batches {
    pub(in crate::parameters) fn forget(&mut self, sid: SessionId) {
        self.0.retain(|_, batch| batch.session != sid);
    }

    pub(in crate::parameters) fn revoke_except(&self, allowed: Option<ShareId>) {
        for batch in self.0.values() {
            if allowed != Some(batch.share)
                && let State::Running(progress) = &batch.state
            {
                progress.cancel();
            }
        }
    }

    #[cfg(test)]
    pub(super) fn expire(&mut self, id: EditId) {
        self.0.get_mut(&id).unwrap().at -= EDIT_TTL;
    }

    fn prune(&mut self) {
        self.0
            .retain(|_, b| matches!(b.state, State::Running(_)) || b.at.elapsed() < EDIT_TTL);
    }

    fn lookup(
        &mut self,
        id: EditId,
        share: ShareId,
        session: Option<SessionId>,
    ) -> Result<&mut Batch, Error> {
        self.prune();
        self.0
            .get_mut(&id)
            .filter(|b| b.share == share && Some(b.session) == session)
            .ok_or_else(|| {
                Error::new(
                    Code::EditExpired,
                    "Set review or attempt expired or unavailable for this tab",
                )
            })
    }
}

impl Batch {
    fn status(&self, attempt_id: EditId) -> Result<ParameterResult, Error> {
        let mut status = Status {
            attempt_id,
            completed: 0,
            total: self.selected.len(),
            cancelling: false,
            stopped: None,
            rows: None,
        };
        match &self.state {
            State::Ready(_) => return Err(invalid("This set has not been submitted")),
            State::Running(p) => {
                status.completed = p.completed();
                status.cancelling = p.cancelled();
            }
            State::Finished(r) => {
                status.completed = r
                    .rows
                    .iter()
                    .filter(|row| matches!(row.outcome, Outcome::Verified | Outcome::Unchanged))
                    .count();
                status.stopped = r.stopped.clone();
                status.rows = Some(
                    r.rows
                        .iter()
                        .map(|row| ResultRow {
                            id: row.proposed.id.clone(),
                            before: encode(&row.before.value()),
                            proposed: encode(&row.proposed.value()),
                            observed: row.observed.clone(),
                            outcome: row.outcome,
                            message: row.message.clone(),
                        })
                        .collect(),
                );
            }
        }
        Ok(ParameterResult::SetStatus(status))
    }
}

impl Endpoint {
    pub(in crate::parameters) fn restore_set(
        &self,
        share: ShareId,
        id: EditId,
        probe: Option<String>,
    ) -> Result<ParameterResult, Error> {
        let report = {
            let mut book = self.tuning.0.lock().unwrap();
            let batch = book.batches.lookup(id, share, self.session.id())?;
            let State::Finished(report) = &batch.state else {
                return Err(invalid("Check set status and wait for the final report"));
            };
            report.clone()
        };
        if report.verified() == 0 {
            return Err(invalid("No verified changes to restore"));
        }
        self.preview_set(share, report.undo(), Some(&report), probe)
    }

    pub(in crate::parameters) fn preview_set(
        &self,
        share: ShareId,
        desired: Document,
        undo: Option<&Report>,
        probe: Option<String>,
    ) -> Result<ParameterResult, Error> {
        desired.validate().map_err(|e| invalid(&e))?;
        let ids = desired
            .parameters
            .iter()
            .map(|e| e.id.clone())
            .collect::<Vec<_>>();
        let active = observe(&self.session, None, "Active".into(), &ids, Some(&desired))
            .map_err(|e| invalid(&e))?;
        let purpose = if undo.is_some() {
            Purpose::Undo
        } else {
            Purpose::Apply
        };
        let review =
            Review::new(&self.session, purpose, desired, active, undo).map_err(|e| invalid(&e))?;
        let plan_id = EditId::default();
        let mut rows = Vec::new();
        for diff in review.desired.compare(Some(&review.active)) {
            let blocked = match diff.decision {
                Decision::Changed
                    if review
                        .active
                        .evidence
                        .get(diff.id)
                        .is_some_and(|e| e.can_write(&self.session)) =>
                {
                    None
                }
                Decision::Changed => {
                    Some("Bulk writes require a boot-checked SDK parameter or mock")
                }
                Decision::Unchanged => Some("Unchanged"),
                Decision::UnitChanged => Some("Unit changed"),
                Decision::Incompatible => Some("Incompatible type or fields"),
                Decision::OutsideLimits => Some("Outside live limits"),
                Decision::Unavailable(reason) => Some(reason),
                _ => Some("Missing parameter"),
            };
            rows.push(PreviewRow {
                proposed: diff
                    .saved
                    .expect("reviews contain only proposed IDs")
                    .clone(),
                active: diff.other.cloned(),
                bounds_changed: diff.bounds_changed,
                blocked: blocked.map(str::to_owned),
            });
        }
        let preview = Preview {
            plan_id,
            expires_in_seconds: EDIT_TTL.as_secs(),
            name: review.desired.name.clone(),
            source: review.desired.source.clone(),
            target: self.session.target().id.to_string(),
            probe,
            build_id: self
                .session
                .firmware_identity()
                .map(|id| verlet_core::elf::hex(&id.build_id)),
            rows,
        };
        let mut book = self.tuning.0.lock().unwrap();
        if book.allowed != Some(share)
            || self.lifetime.upgrade().is_none()
            || !review.current(&self.session)
        {
            return Err(expired());
        }
        book.batches.prune();
        if book.batches.0.len() >= MAX_BATCHES {
            return Err(Error::new(
                Code::Busy,
                "Too many active reviews or recent attempts",
            ));
        }
        book.batches.0.insert(
            plan_id,
            Batch {
                share,
                session: self.session.id().ok_or_else(expired)?,
                at: Instant::now(),
                selected: BTreeSet::new(),
                state: State::Ready(Box::new(review)),
            },
        );
        Ok(ParameterResult::SetPreview(Box::new(preview)))
    }

    pub(in crate::parameters) fn set_status(
        &self,
        share: ShareId,
        id: EditId,
        cancel: bool,
    ) -> Result<ParameterResult, Error> {
        let mut book = self.tuning.0.lock().unwrap();
        let batch = book.batches.lookup(id, share, self.session.id())?;
        if cancel && let State::Running(p) = &batch.state {
            p.cancel();
        }
        batch.status(id)
    }

    pub(in crate::parameters) fn submit_set(
        &self,
        share: ShareId,
        id: EditId,
        ids: Vec<String>,
    ) -> Result<ParameterResult, Error> {
        let selected = ids.iter().cloned().collect::<BTreeSet<_>>();
        if ids.is_empty() || selected.len() != ids.len() || ids.len() > MAX_ROWS {
            return Err(invalid("Choose distinct parameter IDs from the preview"));
        }
        let mut book = self.tuning.0.lock().unwrap();
        if book.allowed != Some(share) || self.lifetime.upgrade().is_none() {
            return Err(expired());
        }
        let batch = book.batches.lookup(id, share, self.session.id())?;
        let State::Ready(review) = &mut batch.state else {
            return if batch.selected == selected {
                batch.status(id)
            } else {
                Err(invalid(
                    "This plan was submitted with a different selection",
                ))
            };
        };
        review.selected = selected.clone();
        let plan = review.plan(&self.session).map_err(|e| invalid(&e))?;
        let progress = plan.progress();
        // This is a complete typed replacement, not a single-edit token.
        // The book cancels its progress on deselection, dialog or revocation,
        // even when access returns before the next dispatch.
        let endpoint = Endpoint {
            remote: None,
            ..self.clone()
        };
        let running = progress.clone();
        std::thread::Builder::new()
            .name("verlet-apply-set".into())
            .spawn(move || {
                let report = plan.run(&endpoint, &running);
                let mut book = endpoint.tuning.0.lock().unwrap();
                if let Some(batch) = book.batches.0.get_mut(&id) {
                    batch.state = State::Finished(Arc::new(report));
                    batch.at = Instant::now();
                }
                drop(book);
                if let Some(wake) = &endpoint.wake {
                    wake();
                }
            })
            .map_err(|e| {
                Error::new(
                    Code::Internal,
                    &format!("Cannot start set application. {e}"),
                )
            })?;
        batch.selected = selected;
        batch.state = State::Running(progress);
        batch.status(id)
    }
}
