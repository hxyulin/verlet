//! Managed probe I/O. The session mutex guards admission, deadlines and
//! cancellation together. The device thread executes one transfer at a time.

use std::collections::VecDeque;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use super::{Claim, SessionOwner, SessionState, SubscriptionId, disconnected};
use crate::provider::Snapshot;
use crate::{Error, Operation, Session, Value};

const MAX_PENDING: usize = 32;
type Reply = Result<(u64, Arc<Value>), Error>;

#[derive(Default)]
pub(super) struct ReadQueue {
    pending: VecDeque<(Snapshot, mpsc::Sender<Reply>)>,
    // Disconnect drops all senders, including for a transfer still in USB.
    in_flight: Option<mpsc::Sender<Reply>>,
}

impl ReadQueue {
    pub(super) fn submit(&mut self, snapshot: Snapshot) -> Result<mpsc::Receiver<Reply>, Error> {
        if self.pending.len() == MAX_PENDING {
            return Err(Error::QueueFull);
        }
        let (send, recv) = mpsc::channel();
        self.pending.push_back((snapshot, send));
        Ok(recv)
    }
}

#[derive(Default)]
struct Schedule {
    last_poll: Option<SubscriptionId>,
    prefer_read: bool,
}

enum Work {
    Read(Snapshot),
    Poll(Claim),
    Wait(Option<Duration>),
    Closed,
}

impl Schedule {
    fn next(&mut self, state: &mut SessionState) -> Work {
        let Some(live) = &mut state.live else {
            return Work::Closed;
        };
        let queue = live.queue.as_mut().expect("managed probe has a read queue");
        let now = live.driver.now();
        let pending = !queue.pending.is_empty();
        if !pending || !self.prefer_read {
            // Start after the last serviced subscription, wrapping at the end.
            let due = state
                .subscriptions
                .iter()
                .filter(|(_, active)| active.next_due_us().is_some_and(|t| t <= now))
                .map(|(&id, _)| id)
                .min_by_key(|&id| (Some(id) <= self.last_poll, id));
            if let Some(id) = due {
                let active = state
                    .subscriptions
                    .get_mut(&id)
                    .expect("selected under lock");
                let claim = live.claim(id, active, now).expect("due probe poll");
                self.last_poll = Some(id);
                self.prefer_read = true;
                return Work::Poll(claim);
            }
        }
        if let Some((snapshot, reply)) = queue.pending.pop_front() {
            self.prefer_read = false;
            queue.in_flight = Some(reply);
            return Work::Read(snapshot);
        }
        Work::Wait(
            state
                .next_due_us()
                .map(|t| Duration::from_micros(t.saturating_sub(now))),
        )
    }
}

impl SessionOwner {
    pub(crate) fn enable_queue(&self) -> Result<Session, Error> {
        let mut state = self.session.shared.lock();
        let live = state.live.as_mut().ok_or_else(disconnected)?;
        live.queue = Some(ReadQueue::default());
        Ok(self.session.clone())
    }

    pub(crate) fn run_probe(self) {
        let shared = &self.session.shared;
        let wake = &shared.0.schedule;
        let mut schedule = Schedule::default();
        let mut state = shared.lock();
        loop {
            match schedule.next(&mut state) {
                Work::Closed => return,
                Work::Wait(None) => state = wake.wait(state).expect("session state lock poisoned"),
                Work::Wait(Some(delay)) => {
                    (state, _) = wake
                        .wait_timeout(state, delay)
                        .expect("session state lock poisoned");
                }
                Work::Poll(claim) => {
                    drop(state);
                    self.execute(std::slice::from_ref(&claim));
                    state = shared.lock();
                }
                Work::Read(snapshot) => {
                    drop(state);
                    let result = shared.observe(&snapshot, Operation::Read);
                    state = shared.lock();
                    if let Some(reply) = state
                        .live
                        .as_mut()
                        .and_then(|live| live.queue.as_mut())
                        .and_then(|queue| queue.in_flight.take())
                    {
                        let _ = reply.send(result);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
impl super::Shared {
    pub(crate) fn queued_reads(&self) -> usize {
        self.lock()
            .live()
            .unwrap()
            .queue
            .as_ref()
            .unwrap()
            .pending
            .len()
    }
}
