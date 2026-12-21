use super::*;
use crate::elf::ElfIndex;
use crate::probe::{MemoryDevice, ProbeMemory};
use crate::{CheckedWrite, Error, Session, WriteEvent};
use std::sync::atomic::Ordering::SeqCst;
use verlet_firmware::{
    Parameter,
    swd::{Control, Mailbox, Slot},
};

const IMAGE: &[u8] = include_bytes!("../../../../verlet-firmware/tests/fixtures/swd.elf");
const ID: &str = "motor.gain";

struct Board<'a> {
    port: Port,
    mailbox: &'a Mailbox,
    slot: &'a Slot,
    control: Control<'a, 1>,
    stores: Vec<usize>,
    installed: Vec<f32>,
    fault: Option<Fault>,
}

#[derive(PartialEq)]
enum Fault {
    Paused,
    Interrupted,
    LostReply,
    StaleRevision,
    CorruptReply,
}

impl<'a> Board<'a> {
    fn new(mailbox: &'a Mailbox, slot: &'a Slot) -> Self {
        let image = ElfIndex::from_bytes(IMAGE).unwrap();
        let cap = &image.firmware().unwrap()[0];
        let port = cap.probe_entry().unwrap().port.unwrap();
        Self {
            port,
            mailbox,
            slot,
            stores: vec![],
            installed: vec![],
            fault: None,
            control: Control::new(
                mailbox,
                [(
                    slot,
                    Parameter::new(1.).limits(0., 2.).check(|v| v != 1.625),
                )],
            ),
        }
    }

    fn tick(&mut self) {
        self.control.service(42, |index, value| {
            assert_eq!(index, 0);
            self.installed.push(value);
        });
    }

    fn submit(&mut self, expected: f32, value: f32) -> Result<(), CallError> {
        self.port
            .apply(&mut &mut *self, expected, value, None)
            .map_err(|error| match error {
                ApplyError::Unsent(error) => failure(error),
                ApplyError::Submitted(error) => error,
                ApplyError::StaleBoot => panic!("v1 cannot reject a boot"),
            })
    }
}

impl MemoryDevice for Board<'_> {
    fn open(&mut self) -> Result<Box<dyn Memory + '_>, SourceError> {
        Ok(Box::new(&mut *self))
    }
}

impl Memory for &mut Board<'_> {
    fn read(&mut self, address: u64, words: &mut [u32]) -> Result<(), SourceError> {
        if address == self.port.slot {
            words.copy_from_slice(&self.slot.simulated_words()[..words.len()]);
        } else {
            let offset = ((address - self.port.mailbox) / 4) as usize;
            for (index, word) in words.iter_mut().enumerate() {
                *word = self.mailbox.simulated_words()[offset + index].load(SeqCst);
            }
        }
        Ok(())
    }

    fn write(&mut self, address: u64, value: &Value) -> Result<(), SourceError> {
        let Value::U32(bits) = value else {
            panic!("expected native word")
        };
        let index = ((address - self.port.mailbox) / 4) as usize;
        assert_eq!(self.port.address(index), address);
        self.stores.push(index);
        let words = self.mailbox.simulated_words();
        if index == VALUE && self.fault == Some(Fault::Interrupted) {
            return Err(SourceError::Disconnected);
        }
        words[index].store(*bits, SeqCst);
        if index == SUBMIT && self.fault != Some(Fault::Paused) {
            if self.fault == Some(Fault::StaleRevision) {
                words[REVISION].fetch_add(1, SeqCst);
            }
            self.tick();
            if self.fault == Some(Fault::LostReply) {
                return Err(SourceError::Disconnected);
            }
            if self.fault == Some(Fault::CorruptReply) {
                words[VALUE].store(0, SeqCst);
            }
        }
        Ok(())
    }
}

struct Disconnect(Session);
impl Drop for Disconnect {
    fn drop(&mut self) {
        self.0.shared.disconnect();
    }
}

#[test]
fn worker_routes_checked_edits_to_the_firmware_and_journals_its_reply() {
    let mailbox = Mailbox::empty();
    let slot = Slot::new(ID);
    let mut board = Board::new(&mailbox, &slot);
    let image = ElfIndex::from_bytes(IMAGE).unwrap();
    let entry = image.firmware().unwrap()[0].probe_entry().unwrap();
    let owner = ProbeMemory::new("STM32H723VG")
        .unwrap()
        .layout_entries("board".parse().unwrap(), vec![entry])
        .unwrap()
        .into_owner();
    let session = owner.enable_queue(false).unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| owner.run_probe(&mut board));
        let _stop = Disconnect(session.clone());
        let id = ID.parse().unwrap();
        let mut journal = session.write_journal();
        let apply =
            |before, after| session.write_checked(&id, &Value::F32(before), Value::F32(after));
        assert!(session.write(&id, Value::F32(1.5)).is_err());
        assert!(matches!(apply(0., 1.5), Ok(CheckedWrite::Conflict(_))));
        assert!(matches!(apply(1., 1.), Ok(CheckedWrite::Unchanged)));
        assert!(matches!(apply(1., 3.), Err(Error::TypeMismatch(_))));
        assert!(journal.poll().is_none());
        // A private firmware check can still reject an in-range request.
        assert!(matches!(
            apply(1., 1.625),
            Err(Error::Call {
                cause: CallError::Rejected(_),
                ..
            })
        ));
        assert!(matches!(
            apply(1., 1.5),
            Ok(CheckedWrite::Applied {
                readback: Ok(Value::F32(1.5))
            })
        ));
        for accepted in [false, true] {
            let Some(WriteEvent::Write { observation, .. }) = journal.poll() else {
                panic!()
            };
            assert_eq!(observation.binding.as_str(), "swd-parameter");
            assert_eq!(observation.reply.is_ok(), accepted);
            assert_eq!(
                observation.checked.as_ref().unwrap().readback.is_some(),
                accepted
            );
        }
    });
    assert_eq!(board.installed, [1.5]);
    assert_eq!(
        board.stores,
        [KEY, EXPECT, REVISION, VALUE, SUBMIT].repeat(2)
    );
    assert_eq!(slot.simulated_words(), [1.5f32.to_bits(), 1, key(ID)]);
}

#[test]
fn a_pending_request_is_never_overwritten_or_retried() {
    let mailbox = Mailbox::empty();
    let slot = Slot::new(ID);
    let mut board = Board::new(&mailbox, &slot);
    board.fault = Some(Fault::Paused);
    assert!(matches!(board.submit(1., 1.25), Err(CallError::Failed(_))));
    assert!(matches!(board.submit(1., 1.5), Err(CallError::Rejected(_))));
    assert_eq!(board.stores.len(), 5);
    board.tick();
    board.tick();
    assert_eq!(board.installed, [1.25]);
    board.fault = Some(Fault::LostReply);
    assert_eq!(board.submit(1.25, 1.5), Err(CallError::Disconnected));
    board.fault = Some(Fault::CorruptReply);
    assert!(matches!(board.submit(1.5, 1.75), Err(CallError::Failed(_))));
    assert_eq!(board.installed, [1.25, 1.5, 1.75]);
    assert_eq!(board.stores.len(), 15);
}

#[test]
fn verify_identity_baseline_and_revision_before_installation() {
    let mailbox = Mailbox::empty();
    let slot = Slot::new(ID);
    let mut board = Board::new(&mailbox, &slot);
    board.port.key ^= 1;
    assert!(matches!(board.submit(1., 1.5), Err(CallError::Rejected(_))));
    board.port.key ^= 1;
    assert!(matches!(board.submit(0., 1.5), Err(CallError::Rejected(_))));
    assert!(board.stores.is_empty());
    assert!(matches!(
        board.submit(1., f32::NAN),
        Err(CallError::Rejected(_))
    ));
    board.fault = Some(Fault::StaleRevision);
    assert!(matches!(board.submit(1., 1.5), Err(CallError::Rejected(_))));
    assert!(board.installed.is_empty());
    assert_eq!(slot.get(), 1.);
}

#[test]
fn staging_without_submit_cannot_apply_even_after_a_later_tick() {
    let mailbox = Mailbox::empty();
    let slot = Slot::new(ID);
    let mut board = Board::new(&mailbox, &slot);
    board.fault = Some(Fault::Interrupted);
    assert_eq!(board.submit(1., 1.25), Err(CallError::Disconnected));
    board.tick();
    assert_eq!(board.stores, [KEY, EXPECT, REVISION, VALUE]);
    assert!(board.installed.is_empty());
    board.fault = None;
    board.submit(1., 1.5).unwrap();
    assert_eq!(board.installed, [1.5]);
}

#[test]
fn raw_edits_cannot_alias_the_slot_or_mailbox_in_either_registration_order() {
    use crate::{MemoryRead, MemoryType, probe::MemorySignal};
    let image = ElfIndex::from_bytes(IMAGE).unwrap();
    let entry = image.firmware().unwrap()[0].probe_entry().unwrap();
    let port = entry.port.unwrap();
    for address in [
        port.slot,
        port.slot + 11,
        port.mailbox,
        port.address(TICK) + 3,
    ] {
        let raw = MemorySignal {
            id: "alias".parse().unwrap(),
            read: MemoryRead::at(address, MemoryType::U8),
            unit: None,
            max_rate_hz: None,
        }
        .into_debug_parameter();
        for entries in [vec![entry.clone(), raw.clone()], vec![raw, entry.clone()]] {
            assert!(matches!(
                ProbeMemory::new("STM32H723VG")
                    .unwrap()
                    .layout_entries("board".parse().unwrap(), entries),
                Err(Error::InvalidMetadata("overlapping RAM edits"))
            ));
        }
    }
}

mod checked;
