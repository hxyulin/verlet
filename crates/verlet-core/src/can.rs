//! CAN receive observers that a firmware image exports for a probe.
//!
//! An observer is one static in target RAM: counters, and optionally a ring
//! of the latest received frames. The ELF names each observer and states its
//! size. [`Observers`] holds what passed every check. A bad record becomes a
//! [`Problem`] and never affects a signal or an STM32 association.
//!
//! Discovery reads no target memory. `Session::read_can_stats` and
//! `Session::read_can` read on request. Verlet never writes to an observer.

use std::collections::HashSet;
use std::fmt;
use std::ops::Range;

use verlet_firmware::can::wire;

use crate::{CapabilityId, Identity};

#[cfg(feature = "can")]
mod frame;
#[cfg(feature = "can")]
pub use frame::{
    Batch, CapturedFrame, CapturedKind, Event, HISTORY_EVENTS, LossCause, MAX_BATCH_EVENTS, Stats,
};

/// Observers accepted from one image.
pub const MAX_OBSERVERS: usize = 32;
const MAX_PROBLEMS: usize = 64;
/// Longest text kept from an image, in characters.
const MAX_TEXT: usize = 256;
const MAX_INSTANCE: usize = 32;

/// One observer with its checked place in target RAM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observer {
    /// Names the observer. It is not a capability in the session catalog.
    pub id: CapabilityId,
    /// The peripheral it reports on, such as `FDCAN1`.
    pub instance: Option<String>,
    /// Frames in the ring. Zero for an observer with counters only.
    pub capacity: u32,
    /// Payload bytes stored per frame: 0, 8 or 64.
    pub payload: u32,
    /// Address of the header.
    pub address: u64,
}

impl Observer {
    /// Whether the firmware stores frames, rather than counters alone.
    pub fn stores_frames(&self) -> bool {
        self.capacity != 0
    }

    /// Bytes of the whole observer. Zero for sizes the format does not have.
    pub(crate) fn size(&self) -> u64 {
        size(self.capacity, self.payload).unwrap_or(0)
    }

    pub(crate) fn range(&self) -> Range<u64> {
        self.address..self.address + self.size()
    }

    fn check(&self) -> Result<(), String> {
        let id = self.id.as_str();
        if id.len() > MAX_TEXT
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        {
            return Err("an observer ID uses ASCII letters, digits, `_`, `-` and `.` only".into());
        }
        if self.instance.as_ref().is_some_and(|name| {
            !(1..=MAX_INSTANCE).contains(&name.len()) || !name.bytes().all(|b| b.is_ascii_graphic())
        }) {
            return Err("not a peripheral name".into());
        }
        let size = size(self.capacity, self.payload).ok_or_else(|| {
            format!(
                "no layout has {} frames of {} payload bytes",
                self.capacity, self.payload
            )
        })?;
        if !self.address.is_multiple_of(4) || self.address > (1 << 32) - size {
            return Err("the address is not an aligned 32-bit address".into());
        }
        Ok(())
    }
}

/// The exact size in bytes, or `None` for a capacity or payload that the
/// format does not have.
pub(crate) fn size(capacity: u32, payload: u32) -> Option<u64> {
    let ring = capacity.is_power_of_two() && capacity as usize <= wire::MAX_CAPACITY;
    let fits = match capacity {
        0 => payload == 0,
        _ => ring && matches!(payload, 0 | 8 | 64),
    };
    fits.then(|| {
        let slot = wire::SLOT_WORDS as u64 + u64::from(payload / 4);
        (wire::HEADER_WORDS as u64 + u64::from(capacity) * slot) * 4
    })
}

/// Why an observer was set aside.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ProblemKind {
    /// A record this host cannot read.
    Malformed,
    /// A record of a version this host does not know.
    UnsupportedVersion,
    /// Two observers have this ID.
    DuplicateObserver,
    /// The image does not define the observer's symbol.
    MissingSymbol,
    /// The symbol is not one writable static of the declared size.
    InvalidSymbol,
    /// The storage is shared with another observer or an SDK block.
    Overlap,
    /// The storage is outside the RAM of the selected chip.
    OutsideRam,
    /// The signals of the session belong to another image.
    IdentityMismatch,
}

wire_names!(ProblemKind,
    Malformed => "malformed_observer",
    UnsupportedVersion => "unsupported_version",
    DuplicateObserver => "duplicate_observer",
    MissingSymbol => "missing_symbol",
    InvalidSymbol => "invalid_symbol",
    Overlap => "overlap",
    OutsideRam => "outside_ram",
    IdentityMismatch => "identity_mismatch",
);

/// One rejected piece of metadata.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Problem {
    /// What failed.
    pub kind: ProblemKind,
    /// The observer ID, or the record if it has none.
    pub resource: String,
    /// An explanation for a person.
    pub message: String,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.resource, self.message)
    }
}

/// The observers of one image that passed every check made so far, in ID
/// order, and the problems of those that did not.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Observers {
    identity: Option<Identity>,
    observers: Vec<Observer>,
    problems: Vec<Problem>,
}

impl Observers {
    /// Checks a set of declarations from one image. `identity` is the
    /// publication that a live probe must match before it uses an address.
    /// Observers that contradict each other are all set aside.
    pub fn new(
        identity: Option<Identity>,
        observers: Vec<Observer>,
        problems: Vec<Problem>,
    ) -> Self {
        let mut this = Self {
            identity,
            ..Self::default()
        };
        for p in problems {
            this.problem(p.kind, &p.resource, &p.message);
        }
        if observers.len() > MAX_OBSERVERS {
            this.problem(
                ProblemKind::Malformed,
                "observers",
                &format!("more than {MAX_OBSERVERS} observers"),
            );
            return this;
        }
        this.observers = observers;
        this.reject(|observer| Some((ProblemKind::Malformed, observer.check().err()?)));

        let mut seen = HashSet::new();
        let twice: HashSet<_> = this
            .observers
            .iter()
            .filter(|o| !seen.insert(o.id.clone()))
            .map(|o| o.id.clone())
            .collect();
        this.reject(|observer| {
            twice
                .contains(&observer.id)
                .then(|| (ProblemKind::DuplicateObserver, "declared twice".into()))
        });

        let ranges: Vec<_> = this.observers.iter().map(Observer::range).collect();
        this.reject(|observer| {
            let own = observer.range();
            // Every range meets itself once.
            (ranges.iter().filter(|r| meets(r, &own)).count() > 1).then(|| {
                (
                    ProblemKind::Overlap,
                    "shares storage with another observer".into(),
                )
            })
        });
        this.observers
            .sort_unstable_by(|a, b| a.id.as_str().cmp(b.id.as_str()));
        this
    }

    /// The build identity that all addresses here depend on.
    pub fn identity(&self) -> Option<Identity> {
        self.identity
    }

    /// The usable observers, in ID order.
    pub fn observers(&self) -> &[Observer] {
        &self.observers
    }

    /// One usable observer.
    pub fn get(&self, id: &CapabilityId) -> Option<&Observer> {
        self.observers.iter().find(|o| o.id == *id)
    }

    /// Everything that was set aside, with the reason.
    pub fn problems(&self) -> &[Problem] {
        &self.problems
    }

    /// Whether the image says nothing about CAN, valid or not.
    pub fn is_empty(&self) -> bool {
        self.observers.is_empty() && self.problems.is_empty()
    }

    /// Sets aside each observer for which `check` returns a reason.
    pub(crate) fn reject(
        &mut self,
        mut check: impl FnMut(&Observer) -> Option<(ProblemKind, String)>,
    ) {
        let mut observers = std::mem::take(&mut self.observers);
        observers.retain(|observer| {
            let Some((kind, message)) = check(observer) else {
                return true;
            };
            self.problem(kind, observer.id.as_str(), &message);
            false
        });
        self.observers = observers;
    }

    /// Sets aside observers that share a byte with storage of another owner.
    #[cfg(any(feature = "probe-rs", feature = "elf"))]
    pub(crate) fn reject_overlaps(&mut self, owned: &[Range<u64>]) {
        self.reject(|observer| {
            let own = observer.range();
            owned.iter().any(|r| meets(r, &own)).then(|| {
                (
                    ProblemKind::Overlap,
                    "shares storage with an SDK block or an editable signal".into(),
                )
            })
        });
    }

    fn problem(&mut self, kind: ProblemKind, resource: &str, message: &str) {
        let problem = Problem {
            kind,
            resource: text(resource),
            message: text(message),
        };
        // A check can run again on its own result.
        if self.problems.len() < MAX_PROBLEMS && !self.problems.contains(&problem) {
            self.problems.push(problem);
        }
    }
}

pub(crate) fn meets(a: &Range<u64>, b: &Range<u64>) -> bool {
    a.start < b.end && b.start < a.end
}

/// Names from an image reach terminals and other clients.
fn text(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control())
        .take(MAX_TEXT)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observer(id: &str, address: u64) -> Observer {
        Observer {
            id: id.parse().unwrap(),
            instance: Some("FDCAN1".into()),
            capacity: 4,
            payload: 8,
            address,
        }
    }

    fn kinds(o: &Observers) -> Vec<ProblemKind> {
        o.problems().iter().map(|p| p.kind).collect()
    }

    #[test]
    fn sizes_exist_only_for_layouts_of_the_format() {
        assert_eq!(size(0, 0), Some(64));
        assert_eq!(size(1, 0), Some(64 + 20));
        assert_eq!(size(64, 8), Some(64 + 64 * 28));
        assert_eq!(size(4096, 64), Some(64 + 4096 * 84));
        for (capacity, payload) in [
            (0, 8),
            (3, 8),
            (8192, 8),
            (u32::MAX, 0),
            (4, 4),
            (4, 12),
            (4, 128),
        ] {
            assert_eq!(size(capacity, payload), None, "{capacity} of {payload}");
        }
    }

    #[test]
    fn each_bad_observer_leaves_the_others() {
        let bad = [
            Observer {
                capacity: 5,
                ..observer("capacity", 0x2000_0000)
            },
            Observer {
                instance: Some("a b".into()),
                ..observer("instance", 0x2000_0000)
            },
            observer("unaligned", 0x2000_0002),
            observer("wraps", (1 << 32) - 4),
            observer("beyond", u64::MAX - 3),
            observer("odd/name", 0x2000_0000),
        ];
        let count = bad.len();
        let mut all = bad.to_vec();
        all.push(observer("good", 0x2000_0000));
        let checked = Observers::new(None, all, vec![]);
        assert_eq!(checked.observers(), [observer("good", 0x2000_0000)]);
        assert_eq!(kinds(&checked), vec![ProblemKind::Malformed; count]);
        // Checking a result again, as the daemon does, changes nothing.
        let again = Observers::new(
            None,
            checked.observers().to_vec(),
            checked.problems().to_vec(),
        );
        assert_eq!(again, checked);
    }

    #[test]
    fn contradicting_observers_are_all_set_aside() {
        let checked = Observers::new(
            None,
            vec![
                observer("twice", 0x2000_0000),
                observer("twice", 0x2000_1000),
                observer("a", 0x2000_2000),
                observer("b", 0x2000_2004),
                observer("c", 0x2000_3000),
            ],
            vec![],
        );
        assert_eq!(checked.observers(), [observer("c", 0x2000_3000)]);
        assert_eq!(
            kinds(&checked),
            [
                ProblemKind::DuplicateObserver,
                ProblemKind::Overlap,
                ProblemKind::Overlap
            ]
        );
        let many = (0..33u32)
            .map(|i| observer(&format!("bus{i}"), 0x2000_0000 + u64::from(i) * 0x1000))
            .collect();
        let refused = Observers::new(None, many, vec![]);
        assert!(refused.observers().is_empty() && !refused.is_empty());
    }
}
