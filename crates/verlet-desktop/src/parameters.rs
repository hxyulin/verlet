//! One copy of the observed parameter state per session. Drafts belong to tabs.
mod editor;
pub mod sets;
pub(crate) mod table;
#[cfg(test)]
mod tests;
use crate::job::{self, Worker};
use crate::{
    Desk, Session, SessionId,
    session::{ParameterSnapshot, VIEWER},
};
pub use editor::{Panel, Row};
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    sync::{Arc, Mutex, Weak},
};
use verlet_client::CheckedWrite;
use verlet_core::{
    Availability, Binding, CapabilityId, Descriptor, Limits, Operation, Role, Signature, Type,
    Value,
};
use verlet_inspect::{
    Attempt, Change, Code, EditId, Error, Outcome, Parameter, ParameterAction, ParameterField,
    ParameterReply, ParameterResult, ParameterValue, ShareId,
    snapshot::{Scalar, ViewId},
};
use web_time::{Duration, Instant};

fn invalid(message: &str) -> Error {
    Error::new(Code::InvalidRequest, message)
}
fn expired() -> Error {
    Error::new(
        Code::EditExpired,
        "Edit expired or unavailable for this tab. Read the parameter again.",
    )
}
fn busy() -> Error {
    Error::new(Code::Busy, "This parameter is busy")
}

#[derive(Clone)]
pub struct Spec {
    pub id: CapabilityId,
    pub info: Parameter,
    descriptor: Descriptor,
    // Retain the exact discovered routes when comparing an edit with the current catalog.
    routes: Vec<Binding>,
}

fn scalar(v: &Value) -> Scalar {
    match *v {
        Value::U8(x) => Scalar::U8(x),
        Value::U16(x) => Scalar::U16(x),
        Value::U32(x) => Scalar::U32(x),
        Value::U64(x) => Scalar::U64(x),
        Value::I8(x) => Scalar::I8(x),
        Value::I16(x) => Scalar::I16(x),
        Value::I32(x) => Scalar::I32(x),
        Value::Bool(x) => Scalar::Bool(x),
        Value::F32(x) => Scalar::F32(x),
        _ => unreachable!("only scalar fields enter the editor"),
    }
}

fn encode(v: &Value) -> ParameterValue {
    if let Value::Record(map) = v {
        ParameterValue::Record(map.iter().map(|(k, v)| (k.clone(), scalar(v))).collect())
    } else {
        ParameterValue::Scalar(scalar(v))
    }
}

fn field(name: Option<String>, d: &Descriptor) -> Option<ParameterField> {
    let Type::Scalar(ty) = d.ty else { return None };
    Some(ParameterField {
        field: name,
        ty: ty.to_string(),
        unit: d.unit.as_ref().map(ToString::to_string),
        limits: match d.limits {
            Some(Limits::F32(a, b)) => Some([Scalar::F32(a), Scalar::F32(b)]),
            Some(Limits::U64(a, b)) => Some([Scalar::U64(a), Scalar::U64(b)]),
            _ => None,
        },
        choices: match d.limits {
            Some(Limits::F32Either(a, b)) => Some([Scalar::F32(a), Scalar::F32(b)]),
            _ => None,
        },
    })
}

pub fn discover(session: &Session) -> Vec<Spec> {
    session
        .discovery()
        .filter_map(|(cap, bindings)| {
            let read = cap.signature(Operation::Read)?.output()?;
            let input = cap.signature(Operation::Write).and_then(Signature::input);
            if input.is_none() && !cap.roles.contains(&Role::Parameter) {
                return None;
            }
            let route_problem = |op| {
                let Some(route) = bindings.iter().find(|b| b.operation == op) else {
                    return Some(format!("No {op} binding"));
                };
                (route.status != Availability::Available).then(|| {
                    route
                        .status
                        .reason()
                        .map_or_else(|| route.status.to_string(), str::to_owned)
                })
            };
            let mut read_only =
                route_problem(Operation::Read).or_else(|| route_problem(Operation::Write));
            let descriptor = match input {
                Some(input) if input.compatible_with(read) => input,
                Some(_) => {
                    read_only = Some("Read and write types or units differ".into());
                    read
                }
                None => read,
            };
            let fields = match &descriptor.ty {
                Type::Record { fields, .. } => fields
                    .iter()
                    .map(|f| field(Some(f.name.clone()), &f.value))
                    .collect::<Option<Vec<_>>>()
                    .unwrap_or_default(),
                _ => field(None, descriptor).into_iter().collect(),
            };
            if fields.is_empty() {
                read_only = Some("Only scalars and flat records are supported".into());
            }
            if session.viewer() {
                read_only = Some(VIEWER.into());
            }
            Some(Spec {
                id: cap.id.clone(),
                descriptor: descriptor.clone(),
                routes: bindings.to_vec(),
                info: Parameter {
                    id: cap.id.to_string(),
                    path: cap.path.clone(),
                    fields,
                    write_binding: bindings
                        .iter()
                        .find(|b| b.operation == Operation::Write)
                        .map(|b| b.id.to_string()),
                    read_only,
                },
            })
        })
        .collect()
}

fn parse(d: &Descriptor, text: &str) -> Option<Value> {
    let Type::Scalar(ty) = d.ty else { return None };
    ty.parse_input(text).filter(|v| d.accepts_input(v))
}

impl Spec {
    fn member(&self, name: Option<&str>) -> Option<&Descriptor> {
        match (&self.descriptor.ty, name) {
            (Type::Record { fields, .. }, Some(k)) => {
                fields.iter().find(|f| f.name == k).map(|f| &f.value)
            }
            (Type::Scalar(_), None) => Some(&self.descriptor),
            _ => None,
        }
    }

    fn replace(&self, base: &Value, changes: &[Change]) -> Result<Value, Error> {
        if let Some(reason) = &self.info.read_only {
            return Err(invalid(reason));
        }
        if changes.is_empty() {
            return Err(invalid("Supply at least one change"));
        }
        let mut next = base.clone();
        let mut seen = HashSet::new();
        for change in changes {
            let name = change.field.as_deref();
            if !seen.insert(name) {
                return Err(invalid("Duplicate parameter field"));
            }
            let d = self
                .member(name)
                .ok_or_else(|| invalid("Unknown parameter field"))?;
            let value = parse(d, &change.value).ok_or_else(|| {
                invalid(&format!(
                    "Invalid {} or outside limits for {}",
                    d.ty,
                    name.unwrap_or("value")
                ))
            })?;
            if let (Some(key), Value::Record(fields)) = (name, &mut next) {
                fields.insert(key.to_owned(), value);
            } else {
                next = value;
            }
        }
        if !self.descriptor.accepts_input(&next) {
            return Err(invalid(
                "Complete replacement violates the write descriptor",
            ));
        }
        Ok(next)
    }
}

type Key = (SessionId, CapabilityId);

#[derive(Default, Clone)]
struct State {
    active: Option<Value>,
    checked: Option<ParameterSnapshot>,
    previous: Option<Value>,
    last: Option<Attempt>,
    busy: bool,
    needs_read: bool,
}

#[derive(Clone)]
pub(crate) struct Baseline {
    pub value: Value,
    pub checked: Option<ParameterSnapshot>,
}

struct Edit {
    share: ShareId,
    key: Key,
    spec: Spec,
    baseline: Baseline,
    at: Instant,
    attempt: Option<(Vec<Change>, Attempt)>,
}

#[derive(Default)]
struct Book {
    changed: bool,
    states: HashMap<Key, State>,
    edits: HashMap<EditId, Edit>,
    allowed: Option<ShareId>,
    permits: Vec<Weak<verlet_client::WritePermit>>,
    batches: sets::Batches,
}

const EDIT_TTL: Duration = Duration::from_secs(120);
const MAX_EDITS: usize = 128;

impl Book {
    fn prune(&mut self) {
        self.edits.retain(|_, e| {
            e.at.elapsed() < EDIT_TTL
                || e.attempt
                    .as_ref()
                    .is_some_and(|(_, a)| a.outcome == Outcome::Pending)
        });
    }
    fn issue(&mut self, edit: Edit) -> Result<EditId, Error> {
        self.prune();
        if self.edits.len() >= MAX_EDITS {
            let oldest = self
                .edits
                .iter()
                .filter(|(_, e)| e.attempt.is_none())
                .min_by_key(|(_, e)| e.at)
                .map(|(id, _)| *id)
                .ok_or_else(|| Error::new(Code::Busy, "Too many recent edits"))?;
            self.edits.remove(&oldest);
        }
        let id = EditId::default();
        self.edits.insert(id, edit);
        Ok(id)
    }
}

#[derive(Clone, Default)]
pub struct Tuning(Arc<Mutex<Book>>);

#[derive(Clone)]
struct Endpoint {
    session: Session,
    lifetime: Weak<()>,
    tuning: Tuning,
    remote: Option<ShareId>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Endpoint {
    fn key(&self, spec: &Spec) -> Key {
        (self.session.id().unwrap(), spec.id.clone())
    }

    async fn read(&self, spec: &Spec) -> Result<ParameterResult, Error> {
        let (snapshot, edit_id) = self.refresh(spec).await?;
        Ok(ParameterResult::Read {
            descriptor: spec.info.clone(),
            active: encode(snapshot.value()),
            edit_id,
        })
    }

    async fn refresh(&self, spec: &Spec) -> Result<(ParameterSnapshot, Option<EditId>), Error> {
        if spec.info.fields.is_empty() {
            return Err(invalid("Unsupported parameter shape"));
        }
        let key = self.key(spec);
        {
            let mut book = self.tuning.0.lock().unwrap();
            let state = book.states.entry(key.clone()).or_default();
            if state.busy {
                return Err(busy());
            }
            state.busy = true;
        }
        let result = self.session.read_parameter(&spec.id).await;
        let mut book = self.tuning.0.lock().unwrap();
        book.changed = true;
        let state = book.states.entry(key.clone()).or_default();
        state.busy = false;
        let snapshot = result.map_err(|e| {
            state.needs_read = true;
            invalid(&format!("{} ({})", e, e.code()))
        })?;
        let active = snapshot.value().clone();
        state.checked = snapshot.revision().map(|_| snapshot.clone());
        let checked = state.checked.clone();
        state.active = Some(active.clone());
        state.needs_read = false;
        let edit_id = if let Some(share) = self.remote
            && spec.info.read_only.is_none()
        {
            Some(book.issue(Edit {
                share,
                key,
                spec: spec.clone(),
                baseline: Baseline {
                    value: active.clone(),
                    checked,
                },
                at: Instant::now(),
                attempt: None,
            })?)
        } else {
            None
        };
        Ok((snapshot, edit_id))
    }

    async fn apply(
        &self,
        spec: &Spec,
        edit_id: EditId,
        changes: Vec<Change>,
        local: Option<Baseline>,
    ) -> Result<Attempt, Error> {
        let local = if let Some(base) = local {
            let next = spec.replace(&base.value, &changes)?;
            Some((base, next))
        } else {
            None
        };
        self.apply_if(spec, edit_id, changes, local, || true).await
    }

    async fn apply_if(
        &self,
        spec: &Spec,
        edit_id: EditId,
        changes: Vec<Change>,
        local: Option<(Baseline, Value)>,
        proceed: impl FnOnce() -> bool + Send,
    ) -> Result<Attempt, Error> {
        let key = self.key(spec);
        let (base, next, mut attempt) = {
            let mut book = self.tuning.0.lock().unwrap();
            book.prune();
            let (base, next) = if let Some(share) = self.remote {
                let edit = book
                    .edits
                    .get(&edit_id)
                    .filter(|e| {
                        e.share == share
                            && e.key == key
                            && e.spec.descriptor == spec.descriptor
                            && e.spec.routes == spec.routes
                    })
                    .ok_or_else(expired)?;
                if let Some((prior, a)) = &edit.attempt {
                    return if *prior == changes {
                        Ok(a.clone())
                    } else {
                        Err(invalid("Edit already submitted with different input"))
                    };
                }
                let next = spec.replace(&edit.baseline.value, &changes)?;
                (edit.baseline.clone(), next)
            } else {
                local.ok_or_else(expired)?
            };
            let state = book.states.entry(key.clone()).or_default();
            if state.busy {
                return Err(busy());
            }
            if state.needs_read {
                return Err(invalid("Read the active value again before applying"));
            }
            let attempt = Attempt {
                edit_id,
                id: spec.info.id.clone(),
                proposed: encode(&next),
                outcome: Outcome::Pending,
                observed: None,
                code: None,
                message: None,
            };
            state.busy = true;
            state.last = Some(attempt.clone());
            book.changed = true;
            if self.remote.is_some() {
                book.edits.get_mut(&edit_id).unwrap().attempt = Some((changes, attempt.clone()));
            }
            (base, next, attempt)
        };

        if let Some(wake) = &self.wake {
            wake()
        }
        let result = self
            .session
            .replace(&spec.id, &base, next.clone(), |permit| {
                if !proceed() || self.lifetime.upgrade().is_none() {
                    return false;
                }
                let Some(share) = self.remote else {
                    return true;
                };
                let mut book = self.tuning.0.lock().unwrap();
                if book.allowed != Some(share) {
                    return false;
                }
                if let Some(p) = permit {
                    book.permits.retain(|w| w.strong_count() > 0);
                    book.permits.push(Arc::downgrade(p));
                }
                true
            })
            .await;
        let mut book = self.tuning.0.lock().unwrap();
        book.changed = true;
        let state = book.states.entry(key).or_default();
        // CheckedWrite reports a value, not a new edit token. Never pair
        // that value with the revision from the previous read.
        if base
            .checked
            .as_ref()
            .is_some_and(|s| s.revision().is_some())
            && !matches!(result, Ok(CheckedWrite::Unchanged))
        {
            state.checked = None;
            state.needs_read = true;
        }
        let base = base.value;
        state.busy = false;
        let mut failure = None;
        attempt.outcome = match result {
            Ok(CheckedWrite::Conflict(observed)) => {
                attempt.observed = Some(encode(&observed));
                state.active = Some(observed);
                Outcome::Conflict
            }
            Ok(CheckedWrite::Unchanged) => {
                attempt.observed = Some(encode(&base));
                state.active = Some(base);
                Outcome::Unchanged
            }
            Ok(CheckedWrite::Applied { readback }) => {
                state.previous = Some(base);
                match readback {
                    Ok(v) => {
                        let matches = v.identical(&next);
                        attempt.observed = Some(encode(&v));
                        state.active = Some(v);
                        if matches {
                            Outcome::Verified
                        } else {
                            Outcome::Applied
                        }
                    }
                    Err(e) => {
                        failure = Some(e);
                        state.needs_read = true;
                        Outcome::Applied
                    }
                }
            }
            Err(e) => {
                let outcome = match e.code() {
                    "rejected" => Outcome::Rejected,
                    "outcome_unknown" => {
                        state.needs_read = true;
                        Outcome::Unknown
                    }
                    _ => Outcome::NotSent,
                };
                failure = Some(e);
                outcome
            }
        };
        if let Some(e) = failure {
            attempt.code = Some(e.code().into());
            attempt.message = Some(e.to_string());
        }
        state.last = Some(attempt.clone());
        if let Some(edit) = book.edits.get_mut(&edit_id) {
            edit.at = Instant::now();
            if let Some((_, a)) = &mut edit.attempt {
                *a = attempt.clone()
            }
        }
        Ok(attempt)
    }

    async fn remote_request(
        &self,
        share_id: ShareId,
        request: ParameterAction,
        probe: Option<String>,
    ) -> Result<ParameterReply, Error> {
        use ParameterAction::*;
        let find = |id: &str| {
            discover(&self.session)
                .into_iter()
                .find(|s| s.info.id == id)
                .ok_or_else(|| invalid("Unknown parameter"))
        };
        let parameter = match request {
            PreviewSet { set } => self.preview_set(share_id, *set, None, probe).await?,
            RestoreSet { attempt_id } => {
                self.restore_set(
                    share_id,
                    attempt_id.ok_or_else(|| invalid("No captured baseline in this tab"))?,
                    probe,
                )
                .await?
            }
            ApplySet { plan_id, ids } => self.submit_set(share_id, plan_id, ids)?,
            SetStatus { attempt_id } => self.set_status(share_id, attempt_id, false)?,
            CancelSet { attempt_id } => self.set_status(share_id, attempt_id, true)?,
            List {} => ParameterResult::List {
                parameters: discover(&self.session)
                    .into_iter()
                    .map(|s| s.info)
                    .collect(),
            },
            Read { id } => self.read(&find(&id)?).await?,
            Apply {
                id,
                edit_id,
                changes,
            } => ParameterResult::Status(self.apply(&find(&id)?, edit_id, changes, None).await?),
            Status { edit_id } => {
                let mut book = self.tuning.0.lock().unwrap();
                book.prune();
                let e = book
                    .edits
                    .get(&edit_id)
                    .filter(|e| e.share == share_id && Some(e.key.0) == self.session.id())
                    .ok_or_else(expired)?;
                ParameterResult::Status(
                    e.attempt
                        .as_ref()
                        .ok_or_else(|| invalid("Edit has not been submitted"))?
                        .1
                        .clone(),
                )
            }
        };
        Ok(ParameterReply {
            share_id,
            parameter,
        })
    }
}

/// The book refuses new edits already. This also stops those that wait in the
/// service, without holding up the window.
fn revoke(permits: Vec<Weak<verlet_client::WritePermit>>) {
    let permits: Vec<_> = permits.into_iter().filter_map(|p| p.upgrade()).collect();
    if permits.is_empty() {
        return;
    }
    let _ = Worker::start("verlet-revoke", async move {
        for permit in permits {
            let _ = permit.revoke_async().await;
        }
    });
}

impl Desk {
    pub fn sync_parameter_access(&self) {
        if self.inspection.is_none() {
            return;
        }
        let allowed = if self.control_dialog_open() || self.intro.is_some() {
            None
        } else {
            self.selected_view_id()
                .and_then(|id| self.inspection.as_ref()?.share_id(id))
        };
        let mut book = self.tuning.0.lock().unwrap();
        book.batches.revoke_except(allowed);
        if book.allowed != allowed {
            book.allowed = allowed;
            let permits = std::mem::take(&mut book.permits);
            drop(book);
            revoke(permits);
        }
    }

    pub fn stop_parameter_sharing(&self) {
        let mut book = self.tuning.0.lock().unwrap();
        book.allowed = None;
        book.edits.clear();
        book.batches = sets::Batches::default();
        let permits = std::mem::take(&mut book.permits);
        drop(book);
        revoke(permits);
    }

    pub fn forget_parameters(&self, sid: SessionId) {
        let mut book = self.tuning.0.lock().unwrap();
        book.batches.forget(sid);
        book.states.retain(|k, _| k.0 != sid);
        book.edits.retain(|_, v| v.key.0 != sid);
    }

    pub fn parameter_request(
        &self,
        view: ViewId,
        share: ShareId,
        request: ParameterAction,
    ) -> Result<impl Future<Output = Result<ParameterReply, Error>> + Send + use<>, Error> {
        self.sync_parameter_access();
        let tab = self
            .tabs
            .iter()
            .find(|t| t.work.charts.document.view_id == view)
            .ok_or_else(|| invalid("Parameters require a live tab"))?;
        if !tab.connected
            && !matches!(
                request,
                ParameterAction::Status { .. }
                    | ParameterAction::SetStatus { .. }
                    | ParameterAction::CancelSet { .. }
            )
        {
            return Err(invalid("Session disconnected"));
        }
        if matches!(
            request,
            ParameterAction::Apply { .. }
                | ParameterAction::PreviewSet { .. }
                | ParameterAction::RestoreSet { .. }
                | ParameterAction::ApplySet { .. }
        ) && self.tuning.0.lock().unwrap().allowed != Some(share)
        {
            return Err(invalid(
                "Select the live tab and close any dialog before applying",
            ));
        }
        let request = match request {
            ParameterAction::RestoreSet { attempt_id: None } => ParameterAction::PreviewSet {
                set: Box::new(
                    tab.parameters
                        .sets
                        .baseline
                        .clone()
                        .ok_or_else(|| invalid("Capture a baseline in this tab first"))?,
                ),
            },
            other => other,
        };
        let probe = tab
            .work
            .board
            .as_ref()
            .map(|board| board.selector.to_string());
        let endpoint = Endpoint {
            session: tab.work.session.clone(),
            lifetime: Arc::downgrade(&tab.parameters.lifetime),
            tuning: self.tuning.clone(),
            remote: Some(share),
            wake: self.inspect_wake.clone(),
        };
        let wake = self.inspect_wake.clone();
        Ok(async move {
            let result = endpoint.remote_request(share, request, probe).await;
            if let Some(wake) = wake {
                wake()
            }
            result
        })
    }
}
