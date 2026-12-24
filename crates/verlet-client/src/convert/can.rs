//! CAN observers and what a session read from them.

use verlet_core::can::{Batch, Observer, Observers, Problem, ProblemKind, Stats};

use super::{identity, parse_identity};
use crate::Error;
use verlet_wire::session::pb;

pub fn observers(can: &Observers) -> pb::CanObservers {
    pb::CanObservers {
        identity: can.identity().map(identity),
        observers: can
            .observers()
            .iter()
            .map(|o| pb::CanObserver {
                id: o.id.to_string(),
                instance: o.instance.clone(),
                capacity: o.capacity,
                payload: o.payload,
                address: o.address,
            })
            .collect(),
        problems: can
            .problems()
            .iter()
            .map(|p| pb::CanProblem {
                kind: p.kind.to_string(),
                resource: p.resource.clone(),
                message: p.message.clone(),
            })
            .collect(),
    }
}

/// An observer that fails a check becomes a problem in the result.
pub fn parse_observers(can: pb::CanObservers) -> Result<Observers, Error> {
    let mut problems: Vec<_> = can
        .problems
        .into_iter()
        .map(|p| Problem {
            // A later version can report a kind this one does not know.
            kind: p.kind.parse().unwrap_or(ProblemKind::Malformed),
            resource: p.resource,
            message: p.message,
        })
        .collect();
    let mut observers = Vec::new();
    for o in can.observers {
        match o.id.parse() {
            Ok(id) => observers.push(Observer {
                id,
                instance: o.instance,
                capacity: o.capacity,
                payload: o.payload,
                address: o.address,
            }),
            Err(_) => problems.push(Problem {
                kind: ProblemKind::Malformed,
                resource: o.id,
                message: "not a capability ID".into(),
            }),
        }
    }
    let identity = can.identity.map(parse_identity).transpose()?;
    Ok(Observers::new(identity, observers, problems))
}

pub use verlet_wire::can::{batch, stats};
pub fn parse_stats(s: pb::CanStats) -> Result<Stats, Error> {
    verlet_wire::can::parse_stats(s).map_err(|_| Error::malformed())
}
pub fn parse_batch(
    b: pb::CanBatch,
    observer: &Observer,
    cursor: Option<u64>,
    limit: usize,
) -> Result<Batch, Error> {
    verlet_wire::can::parse_batch(b, observer, cursor, limit).map_err(|_| Error::malformed())
}

#[cfg(test)]
mod tests {
    use super::*;
    use verlet_core::Identity;
    use verlet_core::can::Event;

    fn observer(capacity: u32, payload: u32) -> Observer {
        Observer {
            id: "bus".parse().unwrap(),
            instance: Some("FDCAN1".into()),
            capacity,
            payload,
            address: 0x2400_0000,
        }
    }

    fn reply() -> pb::CanBatch {
        let frame = |sequence| pb::CanEvent {
            body: Some(pb::can_event::Body::Frame(pb::CanFrame {
                sequence,
                time_us: 5,
                id: 0x201,
                // An FD frame of 12 bytes, of which the ring keeps 8.
                flags: 1 << 6 | 9,
                data: vec![1; 8],
            })),
        };
        pb::CanBatch {
            position: 7,
            missed: 3,
            events: vec![
                frame(20),
                pb::CanEvent {
                    body: Some(pb::can_event::Body::Lost(pb::CanLost {
                        first: 21,
                        count: 4,
                        cause: "overwritten".into(),
                    })),
                },
                frame(25),
                pb::CanEvent {
                    body: Some(pb::can_event::Body::Restarted(
                        verlet_wire::pb::ObserverRestart {},
                    )),
                },
                frame(0),
            ],
            more: true,
            stats: Some(pb::CanStats {
                frames: 1,
                last_us: Some(5),
                ..Default::default()
            }),
        }
    }

    #[test]
    fn events_survive_the_wire() {
        let parsed = parse_batch(reply(), &observer(64, 8), Some(4), 5).unwrap();
        assert_eq!(batch(&parsed), reply());
        assert_eq!(parsed.next(), 12);
        let Event::Frame(frame) = parsed.events[0] else {
            panic!("{parsed:?}")
        };
        assert_eq!((frame.data().len(), frame.len()), (8, 12));
    }

    #[test]
    fn a_reply_that_does_not_answer_the_request_is_refused() {
        type Change = fn(&mut pb::CanBatch);
        fn frame(b: &mut pb::CanBatch, index: usize) -> &mut pb::CanFrame {
            match b.events[index].body.as_mut() {
                Some(pb::can_event::Body::Frame(f)) => f,
                other => panic!("{other:?}"),
            }
        }
        fn lost(b: &mut pb::CanBatch) -> &mut pb::CanLost {
            match b.events[1].body.as_mut() {
                Some(pb::can_event::Body::Lost(l)) => l,
                other => panic!("{other:?}"),
            }
        }
        let changes: [Change; 14] = [
            |b| b.position = 8,
            |b| b.missed = 8,
            |b| (b.position, b.missed) = (u64::MAX, u64::MAX - 4),
            |b| b.events.push(pb::CanEvent { body: None }),
            |b| b.events[0].body = None,
            |b| b.stats = None,
            |b| b.stats.as_mut().unwrap().last_us = None,
            |b| frame(b, 0).sequence = 19,
            |b| frame(b, 4).sequence = 1,
            |b| frame(b, 0).id = 0x800,
            |b| frame(b, 0).flags |= 1 << 20,
            |b| frame(b, 0).data.truncate(7),
            |b| lost(b).cause = "unknown".into(),
            |b| (lost(b).first, lost(b).count) = (21, u64::MAX),
        ];
        for (index, change) in changes.iter().enumerate() {
            let mut bad = reply();
            change(&mut bad);
            let result = parse_batch(bad, &observer(64, 8), Some(4), 5);
            assert!(result.is_err(), "change {index}");
        }
        for (observer, cursor, limit) in [
            (observer(64, 8), Some(4), 4),
            (observer(64, 8), None, 5),
            (observer(64, 64), Some(4), 5),
            (observer(64, 0), Some(4), 5),
            (observer(0, 0), Some(4), 5),
        ] {
            let result = parse_batch(reply(), &observer, cursor, limit);
            assert!(result.is_err(), "{observer:?} {cursor:?} {limit}");
        }
    }

    #[test]
    fn declarations_are_checked_again_after_the_wire() {
        let identity = Identity {
            address: 0x2400_1000,
            build_id: [7; 20],
        };
        let sent = Observers::new(
            Some(identity),
            vec![observer(64, 8), observer(63, 8)],
            vec![],
        );
        assert_eq!(parse_observers(observers(&sent)).unwrap(), sent);

        let mut wire = observers(&sent);
        wire.observers[0].address += 2;
        wire.observers.push(pb::CanObserver::default());
        let received = parse_observers(wire.clone()).unwrap();
        assert!(received.observers().is_empty());
        assert_eq!(received.problems().len(), sent.problems().len() + 2);
        wire.identity.as_mut().unwrap().build_id.pop();
        assert!(parse_observers(wire).is_err());
    }
}
