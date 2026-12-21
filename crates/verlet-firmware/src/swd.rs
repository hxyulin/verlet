//! A single-producer SWD mailbox for checked f32 replacements.
//!
//! One probe owns the request words. Only the control tick consumes them.
//! Put both the mailbox and the slots in probe-visible, non-cacheable RAM.
//! The transport uses the same parameter decision as [`crate::Exchange`].
use crate::Mirror;
#[cfg(target_has_atomic = "32")]
use crate::Reject;
use core::sync::atomic::AtomicU32;
#[cfg(target_has_atomic = "32")]
use core::sync::atomic::Ordering::{Acquire, Relaxed, Release};

/// Word offsets shared by the probe client and the target.
pub mod wire {
    pub const SYMBOL: &str = "verlet.swd-v1";
    pub const MAGIC: u32 = u32::from_le_bytes(*b"VSW1");
    pub const READY: usize = 0;
    pub const SUBMIT: usize = 1;
    pub const ACK: usize = 2;
    pub const KEY: usize = 3;
    pub const EXPECT: usize = 4;
    pub const REVISION: usize = 5;
    pub const VALUE: usize = 6;
    pub const STATUS: usize = 7;
    pub const TICK: usize = 8;
    pub const WORDS: usize = 9;

    /// Stable selector across link order changes. The catalog rejects collisions.
    pub const fn key(id: &str) -> u32 {
        let mut n = 0x811c9dc5_u32;
        let mut i = 0;
        while i < id.len() {
            n = (n ^ id.as_bytes()[i] as u32).wrapping_mul(0x01000193);
            i += 1;
        }
        // A reset partway through staging clears KEY. Never route zero.
        if n == 0 { 1 } else { n }
    }

    pub const fn outcome(status: u32) -> Option<Result<(), crate::Reject>> {
        crate::exchange::outcome(status)
    }
}

/// The probe reads these three words in order. It never writes a slot.
#[repr(C)]
pub struct Slot {
    active: Mirror<f32>,
    revision: AtomicU32,
    key: u32,
}

impl Slot {
    #[doc(hidden)]
    pub const fn new(id: &str) -> Self {
        Self {
            active: Mirror::new(),
            revision: AtomicU32::new(0),
            key: wire::key(id),
        }
    }

    /// Read the slot as a simulated probe on the host.
    #[cfg(not(target_os = "none"))]
    pub fn simulated_words(&self) -> [u32; 3] {
        [
            self.get().to_bits(),
            self.revision.load(core::sync::atomic::Ordering::Acquire),
            self.key,
        ]
    }

    /// The last active value published by the control tick.
    pub fn get(&self) -> f32 {
        self.active.last()
    }
}

/// One aligned request and its reply. The probe publishes SUBMIT last and
/// may reuse the request words only once ACK has caught up.
#[repr(transparent)]
pub struct Mailbox([AtomicU32; wire::WORDS]);

impl Mailbox {
    /// Access the wire words for host tests without a physical probe.
    #[cfg(not(target_os = "none"))]
    pub fn simulated_words(&self) -> &[AtomicU32; wire::WORDS] {
        &self.0
    }

    #[doc(hidden)]
    pub const fn empty() -> Self {
        Self([const { AtomicU32::new(0) }; wire::WORDS])
    }
}

/// Firmware's only consumer. Keep this in the control task for its lifetime.
#[cfg(target_has_atomic = "32")]
pub struct Control<'a, const N: usize> {
    port: &'a Mailbox,
    entries: [(&'a Slot, crate::Parameter<f32>); N],
}

#[cfg(target_has_atomic = "32")]
impl<'a, const N: usize> Control<'a, N> {
    /// Publish initial values, then accept requests. Call once after zeroing RAM.
    ///
    /// # Panics
    /// A second consumer, duplicate selector or invalid default is a firmware bug.
    pub fn new(port: &'a Mailbox, mut entries: [(&'a Slot, crate::Parameter<f32>); N]) -> Self {
        assert!(
            port.0[wire::READY]
                .compare_exchange(0, 1, Acquire, Relaxed)
                .is_ok(),
            "SWD mailbox already in use"
        );
        for i in 0..N {
            let key = entries[i].0.key;
            assert!(
                !entries[..i].iter().any(|(slot, _)| slot.key == key),
                "duplicate SWD selector"
            );
            let (slot, parameter) = &mut entries[i];
            let (_, reader) = parameter.split();
            let state = reader.state().expect("exclusive initial state");
            assert!(state.value.is_finite(), "non-finite initial parameter");
            slot.active.publish(state.value);
            slot.revision.store(state.revision, Relaxed);
        }
        port.0[wire::READY].store(wire::MAGIC, Release);
        Self { port, entries }
    }

    /// Call before the control step. The callback installs the accepted value
    /// in the field corresponding to the entry index before acknowledging it.
    pub fn service(&mut self, tick: u32, install: impl FnOnce(usize, f32)) {
        use wire::*;
        let words = &self.port.0;
        let id = words[SUBMIT].load(Acquire);
        if id == words[ACK].load(Relaxed) {
            return;
        }
        let key = words[KEY].load(Relaxed);
        let mut result = Err(Reject::UnknownHandle);
        if let Some((index, (slot, parameter))) = self
            .entries
            .iter_mut()
            .enumerate()
            .find(|(_, (s, _))| s.key == key)
        {
            let (mut writer, reader) = parameter.split();
            result = Err(Reject::Stale);
            if reader.get().to_bits() == words[EXPECT].load(Relaxed) {
                let decision = writer.apply(
                    words[VALUE].load(Relaxed),
                    words[REVISION].load(Relaxed),
                    tick,
                );
                result = decision.result;
                if result.is_ok() {
                    let value = f32::from_bits(decision.bits);
                    install(index, value);
                    slot.active.publish(value);
                    slot.revision.store(decision.revision, Release);
                }
            }
            words[VALUE].store(slot.active.last().to_bits(), Relaxed);
            words[REVISION].store(slot.revision.load(Relaxed), Relaxed);
        }
        words[STATUS].store(crate::exchange::code(result), Relaxed);
        words[TICK].store(tick, Relaxed);
        words[ACK].store(id, Release);
    }
}

/// A static input constraint published in the ELF and enforced on the tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Bounds {
    /// Both endpoints are inclusive.
    Range(f32, f32),
    /// Only the two named values are valid.
    Either(f32, f32),
}

impl Bounds {
    #[doc(hidden)]
    pub const fn check(self) {
        match self {
            Self::Range(a, b) => assert!(
                a.is_finite() && b.is_finite() && a <= b,
                "invalid SWD range"
            ),
            Self::Either(a, b) => assert!(
                a.is_finite() && b.is_finite() && a != b,
                "invalid SWD choices"
            ),
        }
    }
}

/// Declare one SWD mailbox and its read, subscribe and checked-write f32 slots.
/// On a target with 32-bit CAS, use a generated initializer to share constant
/// bounds between the ELF and firmware. Initial values may come from its arguments.
/// For runtime-only rules, omit the initializer and bind the slots manually.
/// Initialize .data and .bss before enabling the probe client.
///
/// ```
/// use verlet_firmware::{swd::Bounds, swd_parameters};
/// swd_parameters! {
///     static PORT;
///     fn start(gain: f32);
///     KP: "motor.kp" => gain, Bounds::Range(0.0, 2.0);
/// }
/// let mut gain = 1.0;
/// let mut control = start(gain);
/// control.service(1, |_, value| gain = value);
/// assert_eq!(gain, KP.get());
/// ```
#[macro_export]
macro_rules! swd_parameters {
    ($vis:vis static $mailbox:ident;
        $init_vis:vis fn $init:ident($($arg:ident: $ty:ty),* $(,)?);
        $($slot:ident: $id:literal $(, $unit:literal)? => $value:expr, $bounds:expr;)+
    ) => {
        $crate::swd_parameters!(@declare $vis static $mailbox; $($slot: $id $(, $unit)? => $bounds;)+);
        $init_vis fn $init($($arg: $ty),*) -> $crate::swd::Control<
            'static, { [$(stringify!($slot)),+].len() }
        > {
            $crate::swd::Control::new(&$mailbox, [$({
                const RULE: $crate::swd::Bounds = $bounds;
                let parameter = $crate::Parameter::new($value);
                let checked = match RULE {
                    $crate::swd::Bounds::Range(a,b) => parameter.limits(a,b),
                    $crate::swd::Bounds::Either(..) => parameter.check(|v| {
                        matches!(RULE, $crate::swd::Bounds::Either(a,b) if v == a || v == b)
                    }),
                };
                (&$slot, checked)
            }),+])
        }
    };
    ($vis:vis static $mailbox:ident; $($slot:ident: $id:literal $(, $unit:literal)?;)+) => {
        $crate::swd_parameters!(@declare $vis static $mailbox; $($slot: $id $(, $unit)?;)+);
    };
    (@declare $vis:vis static $mailbox:ident; $($slot:ident: $id:literal $(, $unit:literal)? $(=> $bounds:expr)?;)+) => {
        #[cfg_attr(target_os = "none", unsafe(export_name = "verlet.swd-v1"))]
        $vis static $mailbox: $crate::swd::Mailbox = $crate::swd::Mailbox::empty();
        $(
            #[cfg_attr(target_os = "none", unsafe(export_name = concat!("verlet.", $id)))]
            $vis static $slot: $crate::swd::Slot = $crate::swd::Slot::new($id);
            const _: () = {
                const BOUNDS: ::core::option::Option<$crate::swd::Bounds> =
                    [$(::core::option::Option::Some($bounds),)? ::core::option::Option::None][0];
                if let ::core::option::Option::Some(rule) = BOUNDS {
                    rule.check();
                }
                $crate::__private::Declaration {
                    id: $id, ty: ["f32","f32"],
                    unit: [$(::core::option::Option::Some($unit),)? ::core::option::Option::None][0],
                    roles: &["parameter","signal"],
                    operations: &["read","subscribe","write"],
                    exposed: &["read","subscribe"],
                }.check();
                #[cfg(target_os = "none")]
                const TEXT: &str = concat!(
                    "{\"v\":2,\"id\":\"", $id, "\",\"type\":\"f32\"",
                    $(",\"unit\":\"", $unit, "\"",)?
                    ",\"roles\":[\"parameter\",\"signal\"],\"operations\":[\"read\",\"subscribe\",\"write\"]",
                    ",\"mirror\":{\"symbol\":\"verlet.", $id, "\",\"operations\":[\"read\",\"subscribe\"]}",
                    ",\"swd\":\"verlet.swd-v1\""
                );
                #[cfg(target_os = "none")]
                #[used]
                #[unsafe(link_section = ".verlet")]
                #[unsafe(export_name = concat!("verlet-declaration.", $id))]
                static DECLARATION: [u8; $crate::__private::swd_len(TEXT, BOUNDS)] =
                    $crate::__private::swd_bytes(TEXT, BOUNDS);
            };
        )+
    };
}
