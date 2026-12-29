use super::*;
use crate::{GapReason, Watch};
use verlet_firmware::swd::wire;

const IMAGE: Identity = Identity {
    address: RAM + 64,
    build_id: [17; 20],
};

#[derive(Clone, Copy, Default)]
enum Return {
    #[default]
    Same,
    Restart,
    Different,
    Missing,
    Frozen,
}

#[derive(Default)]
struct Board {
    returns: Return,
    pulse: u32,
    reads: usize,
    fail_read: usize,
    attempts: usize,
    stores: usize,
    unknown_boot: bool,
}

impl MemoryDevice for Board {
    fn open(&mut self) -> Result<Box<dyn Memory + '_>, SourceError> {
        Ok(Box::new(self))
    }
    fn can_reopen(&self) -> bool {
        true
    }
    fn reopen(&mut self) -> Result<(), Error> {
        self.attempts += 1;
        if matches!(self.returns, Return::Missing) {
            return Err(failed("absent"));
        }
        Ok(())
    }
}

impl Memory for &mut Board {
    fn read(&mut self, address: u64, words: &mut [u32]) -> Result<(), SourceError> {
        if address == IMAGE.address {
            let returned = self.attempts > 0;
            if !returned || !matches!(self.returns, Return::Frozen) {
                self.pulse += 1;
            }
            words[0] = wire::IDENTITY_MAGIC;
            words[1] = self.pulse;
            words[2] = u32::from(!self.unknown_boot)
                + u32::from(returned && matches!(self.returns, Return::Restart));
            words[4..].fill(u32::from_le_bytes([17; 4]));
            if returned && matches!(self.returns, Return::Different) {
                words[4] ^= 1;
            }
        } else {
            assert_eq!(address, RAM);
            self.reads += 1;
            if self.reads == self.fail_read {
                return Err(SourceError::Disconnected);
            }
            words[0] = 1f32.to_bits();
        }
        Ok(())
    }

    fn write(&mut self, _: u64, _: &Value) -> Result<(), SourceError> {
        self.stores += 1;
        Err(SourceError::Disconnected)
    }
}

fn connected(board: &mut Board) -> (SessionOwner, Session) {
    let entry = MemorySignal::from(signal(RAM))
        .into_debug_parameter()
        .with_identity(Some(IMAGE));
    let owner = ProbeMemory::new(CHIP)
        .unwrap()
        .layout_entries("board".parse().unwrap(), vec![entry])
        .unwrap()
        .into_owner();
    let session = owner.enable_queue(false).unwrap();
    session
        .probe
        .as_ref()
        .unwrap()
        .monitor
        .as_ref()
        .unwrap()
        .attach(board, &|| false)
        .unwrap();
    (owner, session)
}

struct Stop(Session);
impl Drop for Stop {
    fn drop(&mut self) {
        self.0.shared.disconnect();
    }
}

fn event(watch: &mut Watch) -> WatchEvent {
    let Receive::Event(event) = watch.recv_timeout(WAIT).unwrap() else {
        panic!("missing event")
    };
    event
}

#[test]
fn same_boot_keeps_both_cursors_and_counts_every_missed_deadline() {
    let mut board = Board {
        fail_read: 3,
        ..Board::default()
    };
    let (owner, session) = connected(&mut board);
    let id = signal(RAM).id;
    let mut a = session.watch(&id, 100).unwrap();
    let mut b = session.watch(&id, 100).unwrap();
    thread::scope(|scope| {
        scope.spawn(|| owner.run_probe(&mut board));
        let _stop = Stop(session.clone());
        let next = |watch: &mut Watch| {
            let mut last = None;
            loop {
                match event(watch) {
                    WatchEvent::Sample(s) => last = Some(s.sequence),
                    WatchEvent::Gap {
                        sequence,
                        time_us,
                        count,
                        reason: GapReason::Source(reason),
                        ..
                    } => {
                        assert_eq!(reason, "probe link lost");
                        assert_eq!(sequence, last.unwrap() + 1);
                        assert!(count >= 3);
                        // A busy host can miss the next deadline too.
                        let next = match event(watch) {
                            WatchEvent::Sample(s) => s.sequence,
                            WatchEvent::Gap {
                                sequence,
                                reason: GapReason::LatePoll,
                                ..
                            } => sequence,
                            other => panic!("{other:?}"),
                        };
                        assert_eq!(next, sequence + count);
                        return (time_us, count);
                    }
                    WatchEvent::Gap {
                        sequence, count, ..
                    } => last = Some(sequence + count - 1),
                }
            }
        };
        assert_eq!(next(&mut a), next(&mut b));
        assert_eq!(session.firmware_identity().unwrap().generation, 1);
    });
    assert_eq!(board.attempts, 1);
}

#[test]
fn lost_store_is_unknown_and_old_ram_snapshot_is_cancelled_after_recovery() {
    let mut board = Board::default();
    let (owner, session) = connected(&mut board);
    let id = signal(RAM).id;
    thread::scope(|scope| {
        scope.spawn(|| owner.run_probe(&mut board));
        let _stop = Stop(session.clone());
        let old = session.read_parameter(&id).unwrap();
        let edit = || session.write_parameter_if(&old, Value::F32(2.), || true);
        assert_eq!(edit().unwrap_err().code(), "outcome_unknown");
        assert_eq!(
            session.firmware_status().unwrap().health,
            Health::Unavailable
        );
        assert!(matches!(edit(), Err(Error::WriteCancelled(_))));
        wait_for(|| session.firmware_identity().is_some());
        assert!(matches!(edit(), Err(Error::WriteCancelled(_))));
    });
    assert_eq!(board.stores, 1);
}

#[test]
fn another_boot_or_build_and_unavailable_links_retire_the_owner() {
    for (returns, expected) in [
        (Return::Restart, Health::Restarted),
        (Return::Different, Health::WrongFirmware),
        (Return::Missing, Health::Disconnected),
        (Return::Frozen, Health::Disconnected),
    ] {
        let mut board = Board {
            returns,
            fail_read: 1,
            ..Board::default()
        };
        let (owner, session) = connected(&mut board);
        let mut watch = session.watch(&signal(RAM).id, 1).unwrap();
        owner.run_probe(&mut board);
        assert_eq!(watch.poll(), Err(Error::Source(SourceError::Disconnected)));
        assert_eq!(watch.poll(), Ok(None));
        assert_eq!(session.firmware_status().unwrap().health, expected);
        assert_eq!(board.reads, 1);
        if matches!(returns, Return::Missing) {
            assert!((2..=8).contains(&board.attempts));
        }
    }
}

#[test]
fn unknown_boot_never_reopens() {
    let mut board = Board {
        unknown_boot: true,
        fail_read: 1,
        ..Board::default()
    };
    let (owner, session) = connected(&mut board);
    let mut watch = session.watch(&signal(RAM).id, 1).unwrap();
    owner.run_probe(&mut board);
    assert_eq!(watch.poll(), Err(Error::Source(SourceError::Disconnected)));
    assert_eq!(board.attempts, 0);
}

#[test]
fn disconnect_and_board_turn_cancel_backoff() {
    for control in [false, true] {
        let mut board = Board {
            returns: Return::Missing,
            fail_read: 1,
            ..Board::default()
        };
        let (owner, session) = connected(&mut board);
        thread::scope(|scope| {
            scope.spawn(|| owner.run_probe(&mut board));
            let _stop = Stop(session.clone());
            assert!(session.read(&signal(RAM).id).is_err());
            if control {
                assert!(
                    session
                        .shared
                        .queue_board(true, Box::new(|_| panic!("never dispatch")))
                        .is_err()
                );
            } else {
                session.shared.disconnect();
            }
        });
        assert_eq!(board.attempts, 0);
    }
}

#[test]
fn only_serial_mem_ap_reopens_and_the_lease_never_moves() {
    for (name, mode, allowed) in [
        ("", AttachMode::MemAp, false),
        ("debug-reopen", AttachMode::Debug, false),
        ("serial-reopen", AttachMode::MemAp, true),
    ] {
        let target = Registry::from_builtin_families()
            .get_target_by_name(CHIP)
            .unwrap();
        let expected = selector(name);
        let mut link = Link::attach(
            link::Lease::reserve(&expected).unwrap(),
            FakeProbe::with_mocked_core().into_probe(),
            target,
            0,
            mode,
        )
        .unwrap();
        link.allow_reopen(1000, move |selected| {
            assert_eq!(*selected, expected);
            assert!(matches!(
                link::Lease::reserve(selected),
                Err(Error::ProbeBusy)
            ));
            Ok(FakeProbe::with_mocked_core().into_probe())
        });
        assert_eq!(link.can_reopen(), allowed);
        if allowed {
            link.reopen().unwrap();
            assert_eq!(link.open().unwrap().read_word(0xe000_edf0).unwrap() & 1, 0);
        }
    }
}

#[test]
fn loss_inside_authorization_cancels_the_reserved_store() {
    let mut board = Board {
        fail_read: 2,
        ..Board::default()
    };
    let (owner, session) = connected(&mut board);
    let id = signal(RAM).id;
    thread::scope(|scope| {
        scope.spawn(|| owner.run_probe(&mut board));
        let _stop = Stop(session.clone());
        let edit = session.write_checked_if(&id, &Value::F32(1.), Value::F32(2.), || {
            assert!(session.read(&id).is_err());
            wait_for(|| session.firmware_identity().is_some());
            true
        });
        assert_eq!(edit, Err(Error::WriteCancelled(id)));
    });
    assert_eq!(board.attempts, 1);
    assert_eq!(board.stores, 0);
}
