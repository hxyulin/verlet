//! A review belongs to one tab. Only consuming it can start an attempt.
use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use verlet_core::{Device, probe::FirmwareIdentity};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Capture,
    Compare,
    Apply,
    Restore,
    Undo,
    Remaining,
    /// Every typed value that was not written yet.
    Drafts,
}

#[derive(Clone)]
pub(super) struct Evidence {
    pub spec: Spec,
    pub snapshot: ParameterSnapshot,
}

impl Evidence {
    fn matches(&self, current: &ParameterSnapshot) -> bool {
        self.snapshot.value().identical(current.value())
            && self.snapshot.revision() == current.revision()
            && self.snapshot.firmware_identity() == current.firmware_identity()
    }

    pub(super) fn can_write(&self, session: &Session) -> bool {
        match session.target().connection.device {
            Device::Mock => true,
            Device::Serial => false,
            Device::Probe => {
                self.spec.info.write_binding.as_deref() == Some("swd-parameter")
                    && self.snapshot.revision().is_some()
                    && self
                        .snapshot
                        .firmware_identity()
                        .is_some_and(|fw| fw.boot_id != 0)
            }
        }
    }
}

pub struct Review {
    pub purpose: Purpose,
    pub desired: Document,
    pub active: Observations,
    pub selected: BTreeSet<String>,
    session: SessionId,
    firmware: Option<FirmwareIdentity>,
    pub legacy: bool,
    pub same_build: bool,
    pub target_changed: bool,
}

impl Review {
    pub(super) fn new(
        session: &Session,
        purpose: Purpose,
        desired: Document,
        mut active: Observations,
        undo: Option<&Report>,
    ) -> Result<Self, String> {
        let sid = session.id().ok_or("A managed session is required")?;
        let firmware = session.firmware_identity();
        let legacy = session.target().connection.device == Device::Probe && firmware.is_none();
        let source = desired.source.as_ref();
        let same_build = firmware.is_some_and(|id| {
            source.and_then(|s| s.build_id.as_ref()) == Some(&verlet_core::elf::hex(&id.build_id))
        });
        let target_changed = source
            .and_then(|s| s.target.as_deref())
            .is_some_and(|id| id != session.target().id.as_str());
        if purpose == Purpose::Undo {
            let report = undo.ok_or("No verified changes to undo")?;
            if sid != report.session || firmware != report.firmware {
                return Err("Attachment changed. Review a saved baseline instead.".into());
            }
            for row in &report.rows {
                let id = &row.proposed.id;
                if let Some(evidence) = active.evidence.get(id)
                    && !row.can_undo(evidence)
                {
                    active
                        .errors
                        .insert(id.clone(), "Changed since Apply".into());
                    active.evidence.remove(id);
                }
            }
        }
        Ok(Self {
            purpose,
            desired,
            active,
            session: sid,
            firmware,
            legacy,
            same_build,
            target_changed,
            selected: BTreeSet::new(),
        })
    }

    pub fn current(&self, session: &Session) -> bool {
        session.id() == Some(self.session) && session.firmware_identity() == self.firmware
    }

    pub fn compatible(&self, row: &Diff<'_>) -> bool {
        !self.legacy
            && self.same_build
            && !self.target_changed
            && !row.bounds_changed
            && row.decision == Decision::Changed
            && self.active.evidence.contains_key(row.id)
    }

    /// Selects every change. The user just typed these values.
    pub(super) fn select_changed(&mut self) {
        self.selected = self
            .desired
            .compare(Some(&self.active))
            .into_iter()
            .filter(|row| row.decision == Decision::Changed)
            .map(|row| row.id.to_owned())
            .collect();
    }

    pub fn select_compatible(&mut self, filter: &str) {
        let matches = self
            .desired
            .compare(Some(&self.active))
            .into_iter()
            .filter(|row| self.compatible(row) && row.id.to_lowercase().contains(filter))
            .map(|r| r.id.to_owned())
            .collect::<Vec<_>>();
        self.selected.extend(matches);
    }

    pub(super) fn plan(&self, session: &Session) -> Result<Plan, String> {
        if !self.current(session) || self.legacy || self.selected.is_empty() {
            return Err("Read the set again and select compatible changes".into());
        }
        let mut rows = Vec::new();
        let mut selected = self.selected.clone();
        for diff in self.desired.compare(Some(&self.active)) {
            if !selected.remove(diff.id) {
                continue;
            }
            if diff.decision != Decision::Changed {
                return Err(format!("{} is no longer eligible", diff.id));
            }
            let evidence = self
                .active
                .evidence
                .get(diff.id)
                .cloned()
                .ok_or("Missing checked observation")?;
            let proposed = diff.saved.expect("changed rows have a proposal").clone();
            if !evidence.can_write(session)
                || evidence.spec.set_problem().is_some()
                || !evidence.spec.descriptor.accepts_input(&proposed.value())
            {
                return Err(format!("{} cannot be applied", diff.id));
            }
            rows.push(ResultRow {
                before: diff
                    .other
                    .expect("changed rows have an observation")
                    .clone(),
                proposed,
                evidence,
                outcome: Outcome::NotSent,
                message: None,
                observed: None,
            });
        }
        if !selected.is_empty() {
            return Err("Selection contains missing parameters".into());
        }
        Ok(Plan(Report {
            session: self.session,
            firmware: self.firmware,
            source: self.active.doc.source.clone(),
            proposed_source: self.desired.source.clone(),
            purpose: self.purpose,
            rows,
            stopped: None,
        }))
    }
}

pub struct ResultRow {
    pub before: Entry,
    pub proposed: Entry,
    evidence: Evidence,
    pub outcome: Outcome,
    pub message: Option<String>,
    pub observed: Option<ParameterValue>,
}

impl ResultRow {
    fn can_undo(&self, now: &Evidence) -> bool {
        // Core verifies exactly one wrapping revision increment before it
        // returns a successful SDK readback. Never adopt a later revision.
        self.outcome == Outcome::Verified
            && self.evidence.spec.routes == now.spec.routes
            && self.evidence.spec.descriptor == now.spec.descriptor
            && self.proposed.value().identical(now.snapshot.value())
            && self.evidence.snapshot.firmware_identity() == now.snapshot.firmware_identity()
            && self.evidence.snapshot.revision().map(|v| v.wrapping_add(1))
                == now.snapshot.revision()
    }
}

pub struct Report {
    session: SessionId,
    firmware: Option<FirmwareIdentity>,
    source: Option<Source>,
    proposed_source: Option<Source>,
    pub purpose: Purpose,
    pub rows: Vec<ResultRow>,
    pub stopped: Option<String>,
}

impl Report {
    pub fn verified(&self) -> usize {
        self.rows
            .iter()
            .filter(|r| r.outcome == Outcome::Verified)
            .count()
    }

    pub(super) fn undo(&self) -> Document {
        Document {
            version: 1,
            name: "Undo last apply".into(),
            source: self.source.clone(),
            parameters: self
                .rows
                .iter()
                .filter(|r| r.outcome == Outcome::Verified)
                .map(|r| r.before.clone())
                .collect(),
        }
    }

    pub(super) fn remaining(&self) -> Document {
        Document {
            version: 1,
            name: "Remaining changes".into(),
            source: self.proposed_source.clone(),
            parameters: self
                .rows
                .iter()
                .filter(|r| !matches!(r.outcome, Outcome::Verified | Outcome::Unchanged))
                .map(|r| r.proposed.clone())
                .collect(),
        }
    }
}

pub struct Progress {
    cancelled: AtomicBool,
    completed: AtomicUsize,
    pub total: usize,
}

impl Progress {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }
    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
    pub fn completed(&self) -> usize {
        self.completed.load(Ordering::Acquire)
    }
}

pub(super) struct Plan(Report);

impl Plan {
    pub fn progress(&self) -> Arc<Progress> {
        Arc::new(Progress {
            cancelled: AtomicBool::new(false),
            completed: AtomicUsize::new(0),
            total: self.0.rows.len(),
        })
    }

    pub async fn run(self, endpoint: &Endpoint, progress: &Progress) -> Report {
        let mut report = self.0;
        let authorized = || {
            !progress.cancelled()
                && endpoint.lifetime.upgrade().is_some()
                && endpoint.session.id() == Some(report.session)
                && endpoint.session.firmware_identity() == report.firmware
        };
        // Refresh every selected row before dispatch. Keep the original
        // snapshot as the write guard even after successful preflight.
        let specs = discover(&endpoint.session);
        for row in &mut report.rows {
            if !authorized() {
                report.stopped = Some("Cancelled before dispatch".into());
                return report;
            }
            let prior = &row.evidence.spec;
            let fresh = specs
                .iter()
                .find(|s| {
                    s.id == prior.id
                        && s.routes == prior.routes
                        && s.descriptor == prior.descriptor
                        && s.set_problem().is_none()
                })
                .ok_or_else(|| invalid("Parameter binding changed"));
            let fresh = match fresh {
                Ok(spec) => endpoint.refresh(spec).await,
                Err(e) => Err(e),
            };
            match fresh {
                Ok((now, _)) if row.evidence.matches(&now) => continue,
                Ok((now, _)) => {
                    row.outcome = Outcome::Conflict;
                    row.observed = Some(encode(now.value()));
                    row.message = Some("Value, revision or boot changed".into());
                }
                Err(e) => row.message = Some(e.to_string()),
            }
            report.stopped = Some("Preflight failed. Nothing sent.".into());
        }
        if report.stopped.is_some() {
            return report;
        }
        for row in &mut report.rows {
            if !authorized() {
                report.stopped = Some("Cancelled or attachment changed".into());
                break;
            }
            let base = Baseline {
                value: row.evidence.snapshot.value().clone(),
                checked: Some(row.evidence.snapshot.clone()),
            };
            let replacement = (base, row.proposed.value());
            match endpoint
                .apply_if(
                    &row.evidence.spec,
                    EditId::default(),
                    Vec::new(),
                    Some(replacement),
                    authorized,
                )
                .await
            {
                Ok(attempt) => {
                    row.outcome = attempt.outcome;
                    row.message = attempt.message;
                    row.observed = attempt.observed;
                }
                Err(e) => row.message = Some(e.to_string()),
            }
            if !matches!(row.outcome, Outcome::Verified | Outcome::Unchanged) {
                report.stopped = Some(format!("Stopped at {}", row.proposed.id));
                break;
            }
            progress.completed.fetch_add(1, Ordering::Release);
            if let Some(wake) = &endpoint.wake {
                wake();
            }
        }
        report
    }
}
