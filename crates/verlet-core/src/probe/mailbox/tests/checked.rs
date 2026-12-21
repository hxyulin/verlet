//! Run a real SDK control loop behind the managed SWD worker.
use super::*;
use crate::probe::Health;
use verlet_firmware::swd::{BootControl, BootMailbox, Identity as Publication};

const IMAGE_V2: &[u8] =
    include_bytes!("../../../../../verlet-firmware/tests/fixtures/identity.elf");
const BOOT: u64 = 0x2345_6789_1234_5678;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Effect {
    Normal,
    Pending,
    WrongMarker,
    ResetDuringRead,
    ResetWhileStaging,
    ResetAtSubmit,
    ResetAfterInstall,
    BadAck,
    FailedReadback,
    WrongRevision,
}

struct CheckedBoard<'a> {
    port: Port,
    mailbox: &'a BootMailbox,
    identity: &'a Publication,
    slot: &'a Slot,
    control: BootControl<'a, 1>,
    effect: Effect,
    slot_read: bool,
    stores: Vec<usize>,
}

impl MemoryDevice for CheckedBoard<'_> {
    fn open(&mut self) -> Result<Box<dyn Memory + '_>, SourceError> {
        Ok(Box::new(&mut *self))
    }
}

impl Memory for &mut CheckedBoard<'_> {
    fn read(&mut self, address: u64, words: &mut [u32]) -> Result<(), SourceError> {
        let id = self.port.identity.unwrap();
        if address == id.address {
            self.control.service(0, |_, _| panic!("unexpected request"));
            words.copy_from_slice(&self.identity.simulated_words());
            // The host build of the SDK has no linker note.
            for (word, bytes) in words[4..].iter_mut().zip(id.build_id.as_chunks::<4>().0) {
                *word = u32::from_le_bytes(*bytes);
            }
            if (self.effect == Effect::ResetDuringRead && self.slot_read)
                || (self.effect == Effect::ResetWhileStaging && self.stores.contains(&BOOT_HI))
                || (self.effect == Effect::ResetAfterInstall && self.stores.contains(&SUBMIT))
            {
                words[2] ^= 1;
            }
        } else if address == self.port.slot {
            self.slot_read = true;
            words.copy_from_slice(&self.slot.simulated_words()[..words.len()]);
            if self.stores.contains(&SUBMIT) {
                match self.effect {
                    Effect::FailedReadback => return Err(SourceError::Failed("lost slot".into())),
                    Effect::WrongRevision => words[1] += 1,
                    _ => {}
                }
            }
        } else {
            let offset = ((address - self.port.mailbox) / 4) as usize;
            for (word, source) in words
                .iter_mut()
                .zip(&self.mailbox.simulated_words()[offset..])
            {
                *word = source.load(SeqCst);
            }
            if address == self.port.mailbox {
                match self.effect {
                    Effect::Pending => words[SUBMIT] += 1,
                    Effect::WrongMarker => words[READY] = MAGIC,
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn write(&mut self, address: u64, value: &Value) -> Result<(), SourceError> {
        let Value::U32(bits) = value else { panic!() };
        let index = ((address - self.port.mailbox) / 4) as usize;
        self.stores.push(index);
        let words = self.mailbox.simulated_words();
        words[index].store(*bits, SeqCst);
        if index == SUBMIT {
            if self.effect == Effect::ResetAtSubmit {
                // Emulate consumption on a fresh boot that rejects the old ID.
                words[STATUS].store(STALE_BOOT, SeqCst);
                words[ACK].store(*bits, SeqCst);
            } else {
                self.control.service(42, |_, _| {});
            }
            if self.effect == Effect::BadAck {
                words[BOOT_HI].fetch_xor(1, SeqCst);
            }
        }
        Ok(())
    }
}

fn run(boot: u64, effect: Effect, test: impl FnOnce(&Session)) -> (Vec<usize>, f32) {
    let image = ElfIndex::from_bytes(IMAGE_V2).unwrap();
    let entry = image.firmware().unwrap()[0].probe_entry().unwrap();
    let port = entry.port.unwrap();
    let owner = ProbeMemory::new("STM32H723VG")
        .unwrap()
        .layout_entries("board".parse().unwrap(), vec![entry])
        .unwrap()
        .into_owner();
    let session = owner.enable_queue(false).unwrap();
    let mailbox = BootMailbox::empty();
    let identity = Publication::empty();
    let slot = Slot::new(ID);
    let mut board = CheckedBoard {
        port,
        mailbox: &mailbox,
        identity: &identity,
        slot: &slot,
        control: BootControl::new(&mailbox, &identity, boot, [(&slot, Parameter::new(1.))]),
        effect,
        slot_read: false,
        stores: Vec::new(),
    };
    let monitor = session.probe.as_ref().unwrap().monitor.as_ref().unwrap();
    monitor.attach(&mut board, &|| false).unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| owner.run_probe(&mut board));
        let _stop = Disconnect(session.clone());
        test(&session);
    });
    (board.stores, slot.get())
}

#[test]
fn refuse_a_baseline_when_a_request_is_pending_or_identity_is_unstable() {
    for effect in [
        Effect::Pending,
        Effect::WrongMarker,
        Effect::ResetDuringRead,
    ] {
        let (stores, _) = run(BOOT, effect, |session| {
            let error = session.read_parameter(&ID.parse().unwrap()).unwrap_err();
            if effect == Effect::ResetDuringRead {
                assert_eq!(error, Error::Source(SourceError::Disconnected));
                assert_eq!(session.firmware_status().unwrap().health, Health::Restarted);
            } else {
                assert!(matches!(error, Error::Source(SourceError::Gap(_))));
            }
        });
        assert!(stores.is_empty());
    }
}

#[test]
fn review_detects_a_change_away_and_back_before_skipping_or_writing() {
    let (stores, value) = run(BOOT, Effect::Normal, |session| {
        let id = ID.parse().unwrap();
        let original = session.read_parameter(&id).unwrap();
        assert_eq!(original.revision(), Some(0));
        assert_eq!(original.firmware_identity().unwrap().boot_id, BOOT);
        let replace = |v| session.write_parameter_if(&original, Value::F32(v), || true);
        assert_eq!(replace(1.), Ok(CheckedWrite::Unchanged));
        assert_eq!(
            replace(1.5),
            Ok(CheckedWrite::Applied {
                readback: Ok(Value::F32(1.5))
            })
        );
        assert_eq!(
            session.write_checked(&id, &Value::F32(1.5), Value::F32(1.)),
            Ok(CheckedWrite::Applied {
                readback: Ok(Value::F32(1.))
            })
        );
        assert_eq!(session.read_parameter(&id).unwrap().revision(), Some(2));
        assert_eq!(replace(1.), Ok(CheckedWrite::Conflict(Value::F32(1.))));
        assert_eq!(replace(1.5), Ok(CheckedWrite::Conflict(Value::F32(1.))));
    });
    assert_eq!(
        stores,
        [KEY, EXPECT, REVISION, VALUE, BOOT_LO, BOOT_HI, SUBMIT].repeat(2)
    );
    assert_eq!(value, 1.);
}

#[test]
fn zero_boot_allows_read_only_and_reset_while_staging_never_submits() {
    for (boot, effect) in [(0, Effect::Normal), (BOOT, Effect::ResetWhileStaging)] {
        let (stores, value) = run(boot, effect, |session| {
            let mut journal = session.write_journal();
            let original = session.read_parameter(&ID.parse().unwrap()).unwrap();
            let result = session.write_parameter_if(&original, Value::F32(1.5), || true);
            if boot == 0 {
                assert!(matches!(result, Err(Error::WriteCancelled(_))));
            } else {
                assert_eq!(result, Err(Error::Source(SourceError::Disconnected)));
                assert_eq!(session.firmware_status().unwrap().health, Health::Restarted);
                assert!(session.shared.check_open().is_err());
            }
            assert!(journal.poll().is_none());
        });
        assert!(!stores.contains(&SUBMIT));
        assert_eq!(value, 1.);
    }
}

#[test]
fn a_stale_boot_rejection_is_definite_but_an_ambiguous_ack_is_unknown() {
    for effect in [
        Effect::ResetAtSubmit,
        Effect::ResetAfterInstall,
        Effect::BadAck,
    ] {
        let (stores, value) = run(BOOT, effect, |session| {
            let mut journal = session.write_journal();
            let result =
                session.write_checked(&ID.parse().unwrap(), &Value::F32(1.), Value::F32(1.5));
            let Err(Error::Call { cause, .. }) = result else {
                panic!("{result:?}")
            };
            assert_eq!(
                matches!(cause, CallError::Rejected(_)),
                effect == Effect::ResetAtSubmit
            );
            if effect != Effect::BadAck {
                assert_eq!(session.firmware_status().unwrap().health, Health::Restarted);
                assert!(session.shared.check_open().is_err());
            }
            let Some(WriteEvent::Write { observation, .. }) = journal.poll() else {
                panic!()
            };
            assert_eq!(observation.reply, Err(cause));
            assert!(observation.checked.as_ref().unwrap().readback.is_none());
        });
        assert_eq!(stores.iter().filter(|&&word| word == SUBMIT).count(), 1);
        assert_eq!(
            value,
            if effect == Effect::ResetAtSubmit {
                1.
            } else {
                1.5
            }
        );
    }
}

#[test]
fn preserve_a_confirmed_ack_even_when_slot_verification_fails() {
    for effect in [Effect::FailedReadback, Effect::WrongRevision] {
        let (stores, value) = run(BOOT, effect, |session| {
            let mut journal = session.write_journal();
            let result =
                session.write_checked(&ID.parse().unwrap(), &Value::F32(1.), Value::F32(1.5));
            assert!(matches!(
                result,
                Ok(CheckedWrite::Applied { readback: Err(_) })
            ));
            let Some(WriteEvent::Write { observation, .. }) = journal.poll() else {
                panic!()
            };
            assert_eq!(observation.reply, Ok(()));
            assert!(matches!(
                observation.checked.as_ref().unwrap().readback,
                Some(Err(_))
            ));
        });
        assert_eq!(stores.iter().filter(|&&word| word == SUBMIT).count(), 1);
        assert_eq!(value, 1.5);
    }
}
