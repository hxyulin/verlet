use super::*;
use crate::probe::{MemoryDevice, MemorySignal, ProbeEntry, ProbeMemory};
use crate::{MemoryRead, MemoryType};

const EXPECTED: Identity = Identity {
    address: 0x2400_0000,
    build_id: [51; 20],
};
const BOOT: u64 = 0x1_2345_6789;
const CHIP: &str = "STM32H723VG";

fn entry(identity: Identity) -> ProbeEntry {
    ProbeEntry::from(MemorySignal {
        id: "sample".parse().unwrap(),
        read: MemoryRead::at(0x2400_0040, MemoryType::U32),
        unit: None,
        max_rate_hz: Some(10),
    })
    .with_identity(Some(identity))
}

struct Board(Block);

impl Memory for &mut Board {
    fn read(&mut self, address: u64, words: &mut [u32]) -> Result<(), SourceError> {
        assert_eq!(address, EXPECTED.address);
        words[0] = wire::IDENTITY_MAGIC;
        words[1] = self.0.pulse;
        words[2] = self.0.boot as u32;
        words[3] = (self.0.boot >> 32) as u32;
        for (word, bytes) in words[4..]
            .iter_mut()
            .zip(self.0.build_id.as_chunks::<4>().0)
        {
            *word = u32::from_le_bytes(*bytes);
        }
        self.0.pulse = self.0.pulse.wrapping_add(1);
        Ok(())
    }
}

impl MemoryDevice for Board {
    fn open(&mut self) -> Result<Box<dyn Memory + '_>, SourceError> {
        Ok(Box::new(self))
    }
}

fn block(pulse: u32) -> Block {
    Block {
        build_id: EXPECTED.build_id,
        boot: BOOT,
        pulse,
    }
}

#[test]
fn only_repeated_matching_samples_suggest_a_stalled_loop() {
    let monitor = Monitor::new(EXPECTED);
    let same = Some(block(4));
    let other = Some(Block {
        build_id: [0x12; 20],
        ..block(4)
    });
    assert_eq!(
        monitor.timeout(same, Ok(same), true),
        Error::HeartbeatStalled
    );
    assert_eq!(
        Error::HeartbeatStalled.code(),
        Error::IdentityUnavailable.code()
    );
    for (a, b) in [(None, same), (same, None), (other, other), (other, same)] {
        assert_eq!(monitor.timeout(a, Ok(b), true), Error::IdentityUnavailable);
    }
}

#[test]
fn missing_publication_is_distinct_from_a_failed_ram_read() {
    let monitor = Monitor::new(EXPECTED);
    let missing = monitor.timeout(None, Ok(None), false);
    assert_eq!(missing, Error::IdentityNotPublished);
    assert_eq!(
        monitor.timeout(None, Ok(None), true),
        Error::IdentityUnavailable
    );
    let cause = SourceError::Failed("SWD transfer timed out".into());
    let failure = monitor.timeout(None, Err(cause.clone()), false);
    assert_eq!(failure.code(), missing.code());
    assert!(failure.to_string().contains("0x24000000"));
    assert!(failure.to_string().contains("SWD transfer timed out"));
    assert_eq!(
        failure,
        Error::IdentityRead {
            address: EXPECTED.address,
            cause
        }
    );
}

#[test]
fn attach_requires_a_live_pair_and_accepts_rollover() {
    let monitor = Monitor::new(EXPECTED);
    let mut board = Board(block(u32::MAX));
    monitor.attach(&mut board, &|| false).unwrap();
    let status = monitor.state.lock().unwrap().status;
    assert_eq!(status.observed.unwrap().boot_id, BOOT);
    assert_eq!(status.health, Health::Matched);

    let monitor = Monitor::new(EXPECTED);
    let wrong = Block {
        build_id: [0x12; 20],
        ..block(7)
    };
    let update = |b| monitor.update(b, Instant::now());
    assert_eq!(update(Some(wrong)), Health::Unavailable);
    assert_eq!(update(Some(wrong)), Health::Unavailable);
    assert_eq!(update(None), Health::Unavailable);
    assert_eq!(update(Some(block(8))), Health::Unavailable);
    assert_eq!(
        update(Some(Block {
            boot: BOOT + 1,
            ..block(9)
        })),
        Health::Unavailable
    );
    assert_eq!(
        monitor.attach(&mut Board(wrong), &|| false),
        Err(Error::ArtifactMismatch)
    );
}

#[test]
fn recovery_invalidates_the_edit_generation_and_preserves_the_last_check() {
    let monitor = Monitor::new(EXPECTED);
    let now = Instant::now();
    let check = |b| monitor.update(b, now);
    check(Some(block(1)));
    assert_eq!(check(Some(block(2))), Health::Matched);
    assert_eq!(check(Some(block(2))), Health::Unavailable);
    assert_eq!(check(None), Health::Unavailable);
    assert_eq!(
        monitor.state.lock().unwrap().status.last_confirmed,
        Some(now)
    );
    assert_eq!(check(Some(block(4))), Health::Unavailable);
    assert_eq!(check(Some(block(5))), Health::Matched);
    assert_eq!(
        monitor
            .state
            .lock()
            .unwrap()
            .status
            .observed
            .unwrap()
            .generation,
        1
    );
    assert_eq!(
        check(Some(Block {
            build_id: [0; 20],
            ..block(6)
        })),
        Health::WrongFirmware
    );
}

#[test]
fn even_an_idle_owner_checks_health_and_retires_all_clients_on_restart() {
    let owner = ProbeMemory::new(CHIP)
        .unwrap()
        .idle_layout("board".parse().unwrap(), Some(EXPECTED))
        .unwrap()
        .into_owner();
    let session = owner.enable_queue(false).unwrap();
    let other = session.clone();
    let monitor = session.probe.as_ref().unwrap().monitor.as_ref().unwrap();
    let mut board = Board(block(1));
    monitor.attach(&mut board, &|| false).unwrap();
    assert_eq!(session.firmware_identity(), other.firmware_identity());
    board.0.boot += 1;
    monitor.state.lock().unwrap().next = Instant::now() + Duration::from_millis(5);
    std::thread::scope(|scope| {
        let (send, receive) = std::sync::mpsc::channel();
        scope.spawn(move || {
            owner.run_probe(&mut board);
            send.send(()).unwrap();
        });
        let result = receive.recv_timeout(Duration::from_secs(3));
        session.shared.disconnect();
        result.unwrap();
    });
    assert!(other.firmware_identity().is_none());
    assert!(other.shared.check_open().is_err());
    let status = other.firmware_status().unwrap();
    assert_eq!(status.health, Health::Restarted);
    assert_eq!(status.observed.unwrap().boot_id, BOOT);
}

#[test]
fn appended_entries_cannot_replace_an_owners_image_or_escape_ram() {
    let layout = |identity| {
        ProbeMemory::new(CHIP)
            .unwrap()
            .layout_entries("board".parse().unwrap(), vec![entry(identity)])
    };
    for address in [1, u64::MAX - 3, 0x0800_0000] {
        assert!(
            layout(Identity {
                address,
                ..EXPECTED
            })
            .is_err()
        );
    }
    let mut owner = layout(EXPECTED).unwrap().into_owner();
    let other = Identity {
        build_id: [77; 20],
        ..EXPECTED
    };
    assert_eq!(
        owner.session.append_memory(vec![entry(other)], true),
        Err(Error::ArtifactMismatch)
    );
    assert_eq!(owner.session.discovery().count(), 1);
    assert_eq!(owner.session.firmware_status().unwrap().expected, EXPECTED);
}
