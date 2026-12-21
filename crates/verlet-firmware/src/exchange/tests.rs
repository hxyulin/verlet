use super::*;
use crate::Parameter;
use std::{
    collections::VecDeque,
    sync::atomic::{AtomicBool, AtomicU32},
    thread,
};

fn request(id: u32, value: u32, expect: u32) -> Request {
    Request::new(id, 0, value, expect)
}

#[test]
fn replies_come_back_in_request_order_with_the_deciding_tick() {
    let mut gain = Parameter::new(0.5_f32).limits(0.0, 100.0);
    let mut flag = Parameter::new(false);
    let mut exchange = Exchange::<4>::new();
    let (gain_writer, gain) = gain.split();
    let (flag_writer, flag) = flag.split();
    let (mut client, mut control) = exchange.split([gain_writer, flag_writer]);

    assert_eq!(control.service(1), None);
    assert_eq!(client.take(), None);
    client.submit(Request::new(10, 0, 1.8_f32, 0)).unwrap();
    client.submit(Request::new(11, 1, true, 0)).unwrap();
    client.submit(Request::new(12, 0, 500.0_f32, 1)).unwrap();
    // Nothing changes or comes back before the control tick runs.
    assert_eq!((gain.get(), flag.get(), client.take()), (0.5, false, None));

    let first = control.service(7).unwrap();
    assert_eq!(
        first,
        Reply {
            id: 10,
            handle: 0,
            result: Ok(()),
            bits: 1.8_f32.to_bits(),
            revision: 1,
            tick: 7,
        }
    );
    assert_eq!(first.value::<f32>(), Some(1.8));
    // One request per call: the flag waits for the next tick.
    assert_eq!((gain.get(), flag.get()), (1.8, false));
    assert_eq!(client.take(), Some(first));
    assert_eq!(client.take(), None);

    let second = control.service(8).unwrap();
    assert_eq!((second.id, second.handle, second.tick), (11, 1, 8));
    assert_eq!(second.value::<bool>(), Some(true));
    let third = control.service(9).unwrap();
    assert_eq!(third.result, Err(Reject::OutOfRange));
    assert_eq!((third.value::<f32>(), third.revision), (Some(1.8), 1));
    assert_eq!(control.service(10), None);

    assert_eq!(client.take(), Some(second));
    assert_eq!(client.take(), Some(third));
    assert_eq!(client.take(), None);
    assert_eq!(gain.state().unwrap().tick, 7);
}

#[test]
fn an_accepted_request_keeps_room_for_its_reply() {
    let mut count = Parameter::new(0_u32);
    let mut exchange = Exchange::<2>::new();
    let (writer, _) = count.split();
    let (mut client, mut control) = exchange.split([writer]);

    client.submit(request(1, 5, 0)).unwrap();
    client.submit(request(2, 6, 1)).unwrap();
    assert_eq!(client.submit(request(3, 7, 2)), Err(SubmitError::Full));
    // Decided replies still hold their slots until the client takes them.
    assert!(control.service(1).is_some() && control.service(2).is_some());
    assert_eq!(control.service(3), None);
    assert_eq!(client.submit(request(3, 7, 2)), Err(SubmitError::Full));

    assert_eq!(client.take().unwrap().id, 1);
    client.submit(request(3, 7, 2)).unwrap();
    assert_eq!(client.submit(request(4, 8, 3)), Err(SubmitError::Full));
    assert_eq!(client.take().unwrap().id, 2);
    assert_eq!(client.take(), None);
    assert_eq!(control.service(4).unwrap().result, Ok(()));
    assert_eq!(client.take().unwrap().revision, 3);
}

#[test]
fn an_id_in_a_slot_is_a_duplicate_until_its_reply_is_taken() {
    let mut count = Parameter::new(0_u32);
    let mut exchange = Exchange::<2>::new();
    let (writer, count) = count.split();
    let (mut client, mut control) = exchange.split([writer]);

    // Zero and the largest ID are ordinary IDs.
    client.submit(request(0, 5, 0)).unwrap();
    assert_eq!(client.submit(request(0, 5, 0)), Err(SubmitError::Duplicate));
    client.submit(request(u32::MAX, 6, 1)).unwrap();
    // A full exchange still names the duplicate, so a resend is not taken
    // for a request that never went in.
    assert_eq!(client.submit(request(0, 9, 0)), Err(SubmitError::Duplicate));
    assert_eq!(
        client.submit(request(u32::MAX, 9, 0)),
        Err(SubmitError::Duplicate)
    );
    assert_eq!(client.submit(request(1, 9, 0)), Err(SubmitError::Full));

    control.service(1);
    assert_eq!(client.submit(request(0, 5, 0)), Err(SubmitError::Duplicate));
    assert_eq!(client.take().unwrap().id, 0);
    // The ID is free again. The resent value fails its revision check.
    client.submit(request(0, 5, 0)).unwrap();
    control.service(2);
    let resent = control.service(3).unwrap();
    assert_eq!((resent.id, resent.result), (0, Err(Reject::Stale)));
    assert_eq!(count.state().unwrap().revision, 2);
}

#[test]
fn two_requests_for_one_revision_apply_once() {
    let mut count = Parameter::new(0_u32);
    let mut exchange = Exchange::<2>::new();
    let (writer, count) = count.split();
    let (mut client, mut control) = exchange.split([writer]);
    client.submit(request(1, 5, 0)).unwrap();
    client.submit(request(2, 6, 0)).unwrap();
    assert_eq!(control.service(1).unwrap().result, Ok(()));
    let late = control.service(2).unwrap();
    assert_eq!(
        (late.result, late.bits, late.revision),
        (Err(Reject::Stale), 5, 1)
    );
    assert_eq!(count.get(), 5);
}

#[test]
fn an_unknown_handle_is_rejected_on_the_control_tick() {
    let mut count = Parameter::new(3_u32);
    let mut exchange = Exchange::<2>::new();
    let (writer, count) = count.split();
    let (mut client, mut control) = exchange.split([writer]);
    client.submit(Request::new(1, 1, 9_u32, 0)).unwrap();
    client.submit(Request::new(2, u16::MAX, 9_u32, 0)).unwrap();
    for (id, handle) in [(1, 1), (2, u16::MAX)] {
        let reply = Reply {
            id,
            handle,
            result: Err(Reject::UnknownHandle),
            bits: 0,
            revision: 0,
            tick: 4,
        };
        assert_eq!(control.service(4), Some(reply));
        assert_eq!(client.take(), Some(reply));
        assert_eq!(reply.value::<u32>(), None);
    }
    assert_eq!(count.get(), 3);

    let mut empty = Exchange::<1>::new();
    let (mut client, mut control) = empty.split([]);
    client.submit(request(1, 0, 0)).unwrap();
    assert_eq!(
        control.service(0).unwrap().result,
        Err(Reject::UnknownHandle)
    );
}

#[test]
fn every_rejection_reaches_the_client() {
    let mut gain = Parameter::new(1.0_f32)
        .limits(0.0, 10.0)
        .check(|value| value != 4.0);
    let mut exchange = Exchange::<8>::new();
    let (writer, gain) = gain.split();
    let (mut client, mut control) = exchange.split([writer]);
    let cases = [
        (Request::new(1, 3, 2.0_f32, 0), Reject::UnknownHandle),
        (Request::new(2, 0, f32::NAN, 0), Reject::Invalid),
        (Request::new(3, 0, 11.0_f32, 0), Reject::OutOfRange),
        (Request::new(4, 0, 2.0_f32, 1), Reject::Stale),
        (Request::new(5, 0, 4.0_f32, 0), Reject::Refused),
    ];
    for (request, _) in cases {
        client.submit(request).unwrap();
    }
    for (request, reason) in cases {
        control.service(6);
        let reply = client.take().unwrap();
        assert_eq!((reply.id, reply.result), (request.id, Err(reason)));
    }
    assert_eq!(gain.state().unwrap().revision, 0);
}

#[test]
fn a_zero_capacity_exchange_refuses_every_request() {
    let mut count = Parameter::new(0_u32);
    let mut exchange = Exchange::<0>::new();
    let (writer, count) = count.split();
    let (mut client, mut control) = exchange.split([writer]);
    for id in 0..3 {
        assert_eq!(client.submit(request(id, 1, 0)), Err(SubmitError::Full));
        assert_eq!(control.service(id), None);
        assert_eq!(client.take(), None);
    }
    assert_eq!(count.get(), 0);
}

#[test]
fn splitting_again_cannot_redirect_requests_or_replies_to_a_new_table() {
    let mut count = Parameter::new(0_u32);
    let mut exchange = Exchange::<3>::new();
    {
        let (writer, _) = count.split();
        let (mut client, mut control) = exchange.split([writer]);
        client.submit(request(1, 5, 0)).unwrap();
        client.submit(request(2, 6, 0)).unwrap();
        control.service(1);
    }
    let mut other = Parameter::new(10_u32);
    let (writer, other) = other.split();
    let (mut client, mut control) = exchange.split([writer]);
    assert_eq!(client.take(), None);
    assert_eq!(control.service(2), None);
    assert_eq!(other.get(), 10);
    client.submit(request(2, 7, 0)).unwrap();
    assert_eq!(control.service(3).unwrap().id, 2);
    assert_eq!(other.get(), 7);
}

/// What the exchange should hold, kept as two plain queues.
#[derive(Default)]
struct Model {
    waiting: VecDeque<Request>,
    decided: VecDeque<Reply>,
    value: u32,
    revision: u32,
}

impl Model {
    fn submit(&mut self, capacity: usize, request: Request) -> Result<(), SubmitError> {
        let waiting = self.waiting.iter().map(|r| r.id);
        if waiting
            .chain(self.decided.iter().map(|r| r.id))
            .any(|id| id == request.id)
        {
            return Err(SubmitError::Duplicate);
        }
        if self.waiting.len() + self.decided.len() == capacity {
            return Err(SubmitError::Full);
        }
        self.waiting.push_back(request);
        Ok(())
    }

    fn service(&mut self, tick: u32) -> Option<Reply> {
        let request = self.waiting.pop_front()?;
        let result = if request.expect == self.revision {
            self.value = request.bits;
            self.revision = self.revision.wrapping_add(1);
            Ok(())
        } else {
            Err(Reject::Stale)
        };
        let reply = Reply {
            id: request.id,
            handle: 0,
            result,
            bits: self.value,
            revision: self.revision,
            tick,
        };
        self.decided.push_back(reply);
        Some(reply)
    }
}

#[test]
fn any_capacity_matches_a_queue_model_over_many_laps() {
    fn run<const N: usize>() {
        let mut count = Parameter::new(0_u32);
        let mut exchange = Exchange::<N>::new();
        let (writer, reader) = count.split();
        let (mut client, mut control) = exchange.split([writer]);
        let mut model = Model::default();
        let mut random = 0x2545_f491_u32;
        let mut accepted = 0;
        for step in 0..20_000_u32 {
            random ^= random << 13;
            random ^= random >> 17;
            random ^= random << 5;
            match random % 4 {
                // A small ID range makes duplicates common.
                0 | 1 => {
                    let id = (random >> 8) % (2 * N as u32 + 2);
                    let stale = u32::from((random >> 20).is_multiple_of(5));
                    let next = request(id, step, model.revision.wrapping_sub(stale));
                    let expected = model.submit(N, next);
                    assert_eq!(client.submit(next), expected, "step {step}");
                    accepted += u32::from(expected.is_ok());
                }
                2 => assert_eq!(control.service(step), model.service(step), "step {step}"),
                _ => assert_eq!(client.take(), model.decided.pop_front(), "step {step}"),
            }
            assert_eq!(reader.get(), model.value);
            assert_eq!(reader.state().unwrap().revision, model.revision);
        }
        // Enough traffic to lap every cursor many times.
        assert!(N == 0 || accepted as usize > 100 * N, "{accepted}");
    }
    run::<0>();
    run::<1>();
    run::<2>();
    run::<3>();
    run::<5>();
    run::<8>();
}

#[test]
fn a_client_and_a_control_context_share_an_exchange_across_threads() {
    const REQUESTS: u32 = 50_000;
    let mut count = Parameter::new(0_u32);
    let mut exchange = Exchange::<3>::new();
    let (writer, count) = count.split();
    let (mut client, mut control) = exchange.split([writer]);
    let done = AtomicBool::new(false);
    let coherent = AtomicU32::new(0);

    thread::scope(|scope| {
        let worker = scope.spawn(|| {
            let mut tick = 0;
            let mut replies = std::vec::Vec::new();
            while !done.load(Relaxed) {
                tick += 1;
                if let Some(reply) = control.service(tick) {
                    replies.push((tick, reply));
                }
            }
            replies
        });
        // Request `i` writes `i + 1` over revision `i`, so a coherent state
        // always shows a value equal to its revision.
        scope.spawn(|| {
            while !done.load(Relaxed) {
                if let Some(state) = count.state() {
                    assert_eq!(state.value, state.revision);
                    coherent.fetch_add(1, Relaxed);
                }
            }
        });
        let (mut sent, mut received) = (0, 0);
        while received < REQUESTS {
            if sent < REQUESTS && client.submit(request(sent, sent + 1, sent)).is_ok() {
                sent += 1;
            }
            assert!(sent - received <= 3);
            if let Some(reply) = client.take() {
                assert_eq!(
                    (reply.id, reply.result, reply.bits, reply.revision),
                    (received, Ok(()), received + 1, received + 1)
                );
                received += 1;
            }
        }
        while coherent.load(Relaxed) == 0 {
            thread::yield_now();
        }
        done.store(true, Relaxed);
        let replies = worker.join().unwrap();
        assert_eq!(replies.len(), REQUESTS as usize);
        for (id, (tick, reply)) in (0..).zip(replies) {
            assert_eq!((reply.id, reply.result, reply.tick), (id, Ok(()), tick));
        }
    });
    assert_eq!(count.state().unwrap().value, REQUESTS);
}

#[test]
fn handles_can_move_to_another_context() {
    fn sendable<T: Send>() {}
    sendable::<Client<'static, 4>>();
    sendable::<Control<'static, 2, 4>>();
}
