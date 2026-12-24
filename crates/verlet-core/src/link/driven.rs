//! A link that one task drives, for a host that cannot block.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use web_time::Duration;

use super::client::{Client, Info, LinkError, MemberId, Pipe, TraceRecord};
use super::session::{Report, Serve, Stream, publish, source_error};
use crate::owner::SessionOwner;
use crate::provider::StreamHandle;
use crate::{CapabilityId, Error, Reading, Selector, Session, SourceError, Target, Value};

enum Command {
    Start {
        watch: u64,
        handle: u16,
        period: u16,
        sink: Stream,
    },
    Stop(u64),
}

/// What the session asks of the task, and what the task has read for it.
#[derive(Default)]
struct Desk {
    commands: VecDeque<Command>,
    next_watch: u64,
    values: HashMap<u16, (u64, Value)>,
}

#[derive(Default)]
struct Shared(Mutex<Desk>);

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Desk> {
        self.0.lock().expect("link queue poisoned")
    }
}

impl Serve for Shared {
    fn read(&self, handle: u16) -> Result<(u64, Value), SourceError> {
        let value = self.lock().values.get(&handle).cloned();
        value.ok_or_else(|| SourceError::Failed("only the task of this link can read".into()))
    }

    fn start(
        self: Arc<Self>,
        handle: u16,
        period: u16,
        sink: Stream,
    ) -> Result<StreamHandle, Error> {
        let watch = {
            let mut desk = self.lock();
            desk.next_watch += 1;
            let watch = desk.next_watch;
            desk.commands.push_back(Command::Start {
                watch,
                handle,
                period,
                sink,
            });
            watch
        };
        Ok(StreamHandle::from(move || {
            self.lock().commands.push_back(Command::Stop(watch));
        }))
    }
}

/// A live link and its session, both used from one task. Dropping it closes
/// the session.
///
/// A new watch takes effect in the next [`Self::service`]. If the device then
/// refuses it, the watch ends with that error.
pub struct Driven<P> {
    owner: SessionOwner,
    client: Client<P>,
    report: Arc<Report>,
    shared: Arc<Shared>,
    members: HashMap<u64, MemberId>,
}

impl<P: Pipe> Driven<P> {
    /// As [`attach`](super::attach), with a random lease ID that is not zero.
    ///
    /// # Errors
    /// As [`attach`](super::attach).
    pub async fn attach(pipe: P, lease: u32, target: Target) -> Result<Self, LinkError> {
        let client = Client::attach(pipe, lease).await?;
        let report = Report::new(client.info().clone(), None);
        let shared = Arc::new(Shared::default());
        let owner = publish(target, Arc::clone(&report), client.entries(), &shared)?;
        Ok(Self {
            owner,
            client,
            report,
            shared,
            members: HashMap::new(),
        })
    }

    /// The session. It can watch and record. Read through [`Self::read`].
    pub fn session(&self) -> &Session {
        &self.owner.session
    }

    /// The limits and identity that the device reported for this lease.
    pub fn info(&self) -> &Info {
        self.client.info()
    }

    /// Reads capabilities with one target timestamp.
    ///
    /// # Errors
    /// As [`Session::read_many`].
    pub async fn read(&mut self, ids: &[CapabilityId]) -> Result<Vec<Reading<'_>>, Error> {
        self.fetch(ids).await?;
        let readings = self.owner.session.read_many(ids);
        self.shared.lock().values.clear();
        readings
    }

    /// Reads part of a capability.
    ///
    /// # Errors
    /// As [`Session::read_selected`].
    pub async fn read_selected(
        &mut self,
        id: &CapabilityId,
        path: &[Selector],
    ) -> Result<Reading<'_>, Error> {
        self.fetch(std::slice::from_ref(id)).await?;
        let reading = self.owner.session.read_selected(id, path);
        self.shared.lock().values.clear();
        reading
    }

    async fn fetch(&mut self, ids: &[CapabilityId]) -> Result<(), Error> {
        let mut handles = Vec::with_capacity(ids.len());
        for id in ids {
            let entries = self.client.entries();
            let row = entries.iter().position(|e| e.read && e.id == id.as_str());
            // The session reports an unknown or unreadable capability.
            handles.extend(row.map(|row| row as u16).filter(|h| !handles.contains(h)));
        }
        if handles.is_empty() {
            return Ok(());
        }
        let result = self.client.read(&handles).await;
        let (time_us, values) = result.map_err(|error| self.settle(error))?;
        let values = values.into_iter().map(|value| (time_us, value));
        self.shared.lock().values = handles.into_iter().zip(values).collect();
        Ok(())
    }

    /// Ends the session after a fatal failure.
    fn settle(&self, error: LinkError) -> Error {
        if error.is_fatal() {
            self.owner.session.shared.disconnect();
        }
        Error::Source(source_error(error))
    }

    /// As [`Session::drain_trace`].
    ///
    /// # Errors
    /// As [`Session::drain_trace`].
    pub async fn drain_trace(&mut self, limit: u16) -> Result<Vec<TraceRecord>, Error> {
        let result = self.client.drain_trace(limit).await;
        self.report.traced(limit, result)
    }

    /// As [`Session::rewind_trace`].
    pub fn rewind_trace(&mut self) {
        self.client.rewind_trace();
    }

    /// Applies new and stopped watches, receives samples for up to `wait` and
    /// renews the lease once a second. Call it in a loop.
    ///
    /// # Errors
    /// As [`Attached::service`](super::Attached::service).
    pub async fn service(&mut self, wait: Duration) -> Result<(), LinkError> {
        let mut result = Ok(());
        while result.is_ok() {
            let Some(command) = self.shared.lock().commands.pop_front() else {
                result = self.client.service(wait).await;
                break;
            };
            result = self.apply(command).await;
        }
        self.report.update(self.client.diagnostics().clone());
        if result.as_ref().is_err_and(LinkError::is_fatal) {
            self.owner.session.shared.disconnect();
        }
        result
    }

    /// Ends the device's streams before the link drops. The device drops the
    /// lease by itself.
    ///
    /// # Errors
    /// Reports a device that did not answer.
    pub async fn release(&mut self) -> Result<(), LinkError> {
        self.client.release().await
    }

    async fn apply(&mut self, command: Command) -> Result<(), LinkError> {
        match command {
            Command::Stop(watch) => match self.members.remove(&watch) {
                Some(member) => self.client.unwatch(member).await,
                None => Ok(()),
            },
            Command::Start {
                watch,
                handle,
                period,
                sink,
            } => {
                let refused = sink.0.clone();
                match self.client.watch(handle, period, Box::new(sink)).await {
                    Ok(member) => {
                        self.members.insert(watch, member);
                        Ok(())
                    }
                    Err(error) if error.is_fatal() => Err(error),
                    Err(error) => {
                        let _ = refused.fail(error.to_string());
                        Ok(())
                    }
                }
            }
        }
    }
}
