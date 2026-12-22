//! A single-producer SWD mailbox for checked f32 replacements.
//!
//! Declare the mailbox and its parameters with
//! [`swd_parameters!`](crate::swd_parameters). One probe owns the request
//! words. Only the control tick consumes them. Put both the mailbox and the
//! slots in probe-visible, non-cacheable RAM. A request passes the same
//! checks as one sent through an [`Exchange`](crate::exchange::Exchange).
use crate::Mirror;
#[cfg(target_has_atomic = "32")]
use crate::Reject;
use core::sync::atomic::AtomicU32;
#[cfg(target_has_atomic = "32")]
use core::sync::atomic::Ordering::{Acquire, Relaxed, Release};

/// Word offsets shared by the probe client and the target.
#[doc(hidden)]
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
    pub const SYMBOL_V2: &str = "verlet.swd-v2";
    pub const MAGIC_V2: u32 = u32::from_le_bytes(*b"VSW2");
    pub const BOOT_LO: usize = 9;
    pub const BOOT_HI: usize = 10;
    pub const WORDS_V2: usize = 11;
    /// A transport rejection. Check before decoding a parameter [`outcome`].
    pub const STALE_BOOT: u32 = 7;

    pub const IDENTITY_SYMBOL: &str = "verlet.identity-v1";
    pub const IDENTITY_MAGIC: u32 = u32::from_le_bytes(*b"VID1");
    pub const IDENTITY_WORDS: usize = 9;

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

/// One parameter's active value, as [`swd_parameters!`](crate::swd_parameters)
/// declares it. The probe reads its three words and never writes them.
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
    #[doc(hidden)]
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

/// One aligned request and its reply. The probe publishes its submit number
/// last and reuses the request words only after firmware acknowledges it.
#[repr(transparent)]
pub struct Mailbox([AtomicU32; wire::WORDS]);

impl Mailbox {
    /// Access the wire words for host tests without a physical probe.
    #[doc(hidden)]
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
        prepare(&port.0, &mut entries);
        port.0[wire::READY].store(wire::MAGIC, Release);
        Self { port, entries }
    }

    /// Call before the control step. The callback installs the accepted value
    /// in the field corresponding to the entry index before acknowledging it.
    pub fn service(&mut self, tick: u32, install: impl FnOnce(usize, f32)) {
        service(&self.port.0, &mut self.entries, None, tick, install);
    }
}

/// A v2 mailbox. The probe must stage both words of the expected boot ID.
#[repr(transparent)]
pub struct BootMailbox([AtomicU32; wire::WORDS_V2]);

impl BootMailbox {
    /// Expose the request and reply to a simulated host probe.
    #[doc(hidden)]
    #[cfg(not(target_os = "none"))]
    pub fn simulated_words(&self) -> &[AtomicU32; wire::WORDS_V2] {
        &self.0
    }

    #[doc(hidden)]
    pub const fn empty() -> Self {
        Self([const { AtomicU32::new(0) }; wire::WORDS_V2])
    }
}

/// Probe-visible build and boot ID, with a heartbeat advanced by the control tick.
#[repr(transparent)]
pub struct Identity([AtomicU32; wire::IDENTITY_WORDS]);

impl Identity {
    #[doc(hidden)]
    pub const fn empty() -> Self {
        Self([const { AtomicU32::new(0) }; wire::IDENTITY_WORDS])
    }

    /// Read the published identity as a simulated probe.
    #[doc(hidden)]
    #[cfg(not(target_os = "none"))]
    pub fn simulated_words(&self) -> [u32; wire::IDENTITY_WORDS] {
        core::array::from_fn(|i| self.0[i].load(core::sync::atomic::Ordering::Acquire))
    }

    /// The boot ID and build ID words, once a control task has published them.
    pub(crate) fn published(&self) -> Option<(u64, [u32; 5])> {
        use core::sync::atomic::Ordering::{Acquire, Relaxed};
        if self.0[0].load(Acquire) != wire::IDENTITY_MAGIC {
            return None;
        }
        let word = |i: usize| self.0[i].load(Relaxed);
        let boot = u64::from(word(2)) | u64::from(word(3)) << 32;
        Some((boot, core::array::from_fn(|i| word(4 + i))))
    }

    #[cfg(target_has_atomic = "32")]
    fn matches(&self, request: &[AtomicU32]) -> bool {
        let lo = self.0[2].load(Relaxed);
        let hi = self.0[3].load(Relaxed);
        lo | hi != 0
            && lo == request[wire::BOOT_LO].load(Relaxed)
            && hi == request[wire::BOOT_HI].load(Relaxed)
    }
}

#[cfg(all(target_has_atomic = "32", target_os = "none"))]
fn linked_build_id() -> [u32; 5] {
    unsafe extern "C" {
        static __verlet_build_id_note: [u32; 9];
    }
    // SAFETY: verlet-identity.x defines this aligned, immutable 36-byte
    // object at the start of the flash note and checks its size at link time.
    let note = unsafe { __verlet_build_id_note };
    assert!(
        note[..4] == [4, 20, 3, u32::from_le_bytes(*b"GNU\0")],
        "bad build ID note"
    );
    [note[4], note[5], note[6], note[7], note[8]]
}

/// Sole consumer of a boot-checked SWD mailbox.
#[cfg(target_has_atomic = "32")]
pub struct BootControl<'a, const N: usize> {
    port: &'a BootMailbox,
    identity: &'a Identity,
    entries: [(&'a Slot, crate::Parameter<f32>); N],
}

#[cfg(target_has_atomic = "32")]
impl<'a, const N: usize> BootControl<'a, N> {
    /// Publish the linked image's ID. Pass zero when the board cannot provide
    /// a fresh boot ID. Firmware will publish values but reject all writes.
    /// Host tests use a zero build ID in place of a firmware linker note.
    ///
    /// # Panics
    /// A second consumer, duplicate selector, bad note or invalid default is a firmware bug.
    pub fn new(
        port: &'a BootMailbox,
        identity: &'a Identity,
        boot_id: u64,
        mut entries: [(&'a Slot, crate::Parameter<f32>); N],
    ) -> Self {
        #[cfg(target_os = "none")]
        let build = linked_build_id();
        #[cfg(not(target_os = "none"))]
        let build = [0; 5];
        assert!(
            identity.0[0]
                .compare_exchange(0, 1, Acquire, Relaxed)
                .is_ok(),
            "identity already in use"
        );
        prepare(&port.0, &mut entries);
        identity.0[2].store(boot_id as u32, Relaxed);
        identity.0[3].store((boot_id >> 32) as u32, Relaxed);
        for (word, value) in identity.0[4..].iter().zip(build) {
            word.store(value, Relaxed);
        }
        port.0[wire::READY].store(wire::MAGIC_V2, Release);
        identity.0[0].store(wire::IDENTITY_MAGIC, Release);
        Self {
            port,
            identity,
            entries,
        }
    }

    /// Advance the heartbeat every tick, even when idle. Install accepted
    /// changes before acknowledging, as in [`Control::service`].
    pub fn service(&mut self, tick: u32, install: impl FnOnce(usize, f32)) {
        let heartbeat = &self.identity.0[1];
        heartbeat.store(heartbeat.load(Relaxed).wrapping_add(1), Release);
        service(
            &self.port.0,
            &mut self.entries,
            Some(self.identity),
            tick,
            install,
        );
    }
}

#[cfg(target_has_atomic = "32")]
fn prepare<const N: usize>(words: &[AtomicU32], entries: &mut [(&Slot, crate::Parameter<f32>); N]) {
    assert!(
        words[wire::READY]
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
}

#[cfg(target_has_atomic = "32")]
fn service(
    words: &[AtomicU32],
    entries: &mut [(&Slot, crate::Parameter<f32>)],
    identity: Option<&Identity>,
    tick: u32,
    install: impl FnOnce(usize, f32),
) {
    use wire::*;
    let id = words[SUBMIT].load(Acquire);
    if id == words[ACK].load(Relaxed) {
        return;
    }
    let status = if identity.is_some_and(|identity| !identity.matches(words)) {
        STALE_BOOT
    } else {
        let key = words[KEY].load(Relaxed);
        let mut result = Err(Reject::UnknownHandle);
        if let Some((index, (slot, parameter))) = entries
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
        crate::exchange::code(result)
    };
    words[STATUS].store(status, Relaxed);
    words[TICK].store(tick, Relaxed);
    words[ACK].store(id, Release);
}

/// The rule of one `swd_parameters!` row, as the macro passes it around.
#[doc(hidden)]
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

/// Declare one SWD mailbox and its `f32` parameters. Each parameter binds
/// read, subscribe and a checked write.
///
/// A row follows [`signals!`](crate::signals): slot name, ID, type, initial
/// value, then one rule and an optional unit. `range` includes both ends.
/// `either` allows exactly two values, for a sign that never passes through
/// zero. Rules are constant expressions. The macro writes them into the ELF
/// and checks each request against them on the tick.
///
/// ```
/// verlet_firmware::swd_parameters! {
///     static PORT;
///     fn start(gain: f32);
///     KP: "motor.kp": f32 = gain, range = 0.0..=2.0, unit = "A/(rad/s)";
///     SIGN: "motor.sign": f32 = 1.0, either = [-1.0, 1.0];
/// }
/// let mut gain = 1.0;
/// let mut control = start(gain);
/// // At the start of each control tick, before using the gain:
/// control.service(1, |_, value| gain = value);
/// assert_eq!(gain, KP.get());
/// ```
///
/// The macro generates the named function. Call it once, after startup has
/// initialized `.data` and `.bss`. Its arguments supply initial values from
/// the running controller. It returns the handle whose `service` the control
/// tick calls. The callback receives the row's index and the accepted value.
/// Install that value in the controller field before returning. The macro
/// needs a target with 32-bit compare-and-swap.
///
/// To reject requests from before a reset, name an identity static after
/// the mailbox and take the boot ID as the first argument. Pass a fresh
/// nonzero ID for each boot, or zero to publish values and reject every
/// write. On bare metal link with
/// `-Tverlet.x -Tverlet-identity.x --build-id=sha1`. The main script must
/// define `FLASH` and `.rodata`.
///
/// ```
/// verlet_firmware::swd_parameters! {
///     static PORT, IDENTITY;
///     fn start(boot_id: u64);
///     KP: "motor.kp": f32 = 1.0, range = 0.0..=2.0;
/// }
/// let mut control = start(0); // Observation only.
/// control.service(1, |_, _| unreachable!());
/// ```
///
/// A row states one rule.
///
/// ```compile_fail
/// verlet_firmware::swd_parameters! {
///     static PORT;
///     fn start();
///     KP: "motor.kp": f32 = 1.0;
/// }
/// ```
///
/// For a rule that only exists at run time, omit the function, the value
/// and the rule. Then pass each slot with a [`Parameter`](crate::Parameter)
/// to [`Control::new`]. The ELF carries no limits for such a row, and the
/// tick still enforces the parameter's own.
///
/// ```
/// use verlet_firmware::{Parameter, swd::Control};
///
/// verlet_firmware::swd_parameters! {
///     static PORT;
///     STEP: "motor.step": f32, unit = "rad";
/// }
/// let whole = Parameter::new(1.0).check(|step| step % 1.0 == 0.0);
/// let mut control = Control::new(&PORT, [(&STEP, whole)]);
/// control.service(1, |_, _| unreachable!());
/// assert_eq!(STEP.get(), 1.0);
/// ```
#[macro_export]
macro_rules! swd_parameters {
    ($vis:vis static $mailbox:ident, $identity:ident;
        $init_vis:vis fn $init:ident($boot:ident: u64 $(, $arg:ident: $ty:ty)* $(,)?);
        $($slot:ident: $id:literal: f32 = $value:expr
            $(, range = $range:expr)? $(, either = [$a:expr, $b:expr])?
            $(, unit = $unit:literal)?;)+
    ) => {
        #[cfg_attr(target_os = "none", unsafe(export_name = "verlet.identity-v1"))]
        $vis static $identity: $crate::swd::Identity = $crate::swd::Identity::empty();
        $crate::swd_parameters!(@declare 3, "verlet.swd-v2", BootMailbox; $vis static $mailbox;
            $($slot: $id [$($unit)?] $crate::swd_parameters!(@rule $($range)?; $($a, $b)?);)+);
        $init_vis fn $init($boot: u64, $($arg: $ty),*) -> $crate::swd::BootControl<
            'static, { [$(stringify!($slot)),+].len() }
        > {
            $crate::swd::BootControl::new(&$mailbox, &$identity, $boot, [$($crate::swd_parameters!(
                @entry $slot, $value, $crate::swd_parameters!(@rule $($range)?; $($a, $b)?)
            )),+])
        }
    };
    ($vis:vis static $mailbox:ident;
        $init_vis:vis fn $init:ident($($arg:ident: $ty:ty),* $(,)?);
        $($slot:ident: $id:literal: f32 = $value:expr
            $(, range = $range:expr)? $(, either = [$a:expr, $b:expr])?
            $(, unit = $unit:literal)?;)+
    ) => {
        $crate::swd_parameters!(@declare 2, "verlet.swd-v1", Mailbox; $vis static $mailbox;
            $($slot: $id [$($unit)?] $crate::swd_parameters!(@rule $($range)?; $($a, $b)?);)+);
        $init_vis fn $init($($arg: $ty),*) -> $crate::swd::Control<
            'static, { [$(stringify!($slot)),+].len() }
        > {
            $crate::swd::Control::new(&$mailbox, [$($crate::swd_parameters!(
                @entry $slot, $value, $crate::swd_parameters!(@rule $($range)?; $($a, $b)?)
            )),+])
        }
    };
    ($vis:vis static $mailbox:ident;
        $($slot:ident: $id:literal: f32 $(, unit = $unit:literal)?;)+
    ) => {
        $crate::swd_parameters!(@declare 2, "verlet.swd-v1", Mailbox; $vis static $mailbox;
            $($slot: $id [$($unit)?];)+);
    };
    (@rule $($range:expr)?; $($a:expr, $b:expr)?) => {
        $crate::__private::bounds(&[
            $($crate::__private::range($range),)?
            $($crate::swd::Bounds::Either($a, $b),)?
        ])
    };
    (@entry $slot:ident, $value:expr, $bounds:expr) => {{
        const RULE: $crate::swd::Bounds = $bounds;
        let parameter = $crate::Parameter::new($value);
        let checked = match RULE {
            $crate::swd::Bounds::Range(a,b) => parameter.limits(a,b),
            $crate::swd::Bounds::Either(..) => parameter.check(|v| {
                matches!(RULE, $crate::swd::Bounds::Either(a,b) if v == a || v == b)
            }),
        };
        (&$slot, checked)
    }};
    (@declare $version:literal, $symbol:literal, $kind:ident; $vis:vis static $mailbox:ident;
        $($slot:ident: $id:literal [$($unit:literal)?] $($bounds:expr)?;)+) => {
        #[cfg_attr(target_os = "none", unsafe(export_name = $symbol))]
        $vis static $mailbox: $crate::swd::$kind = $crate::swd::$kind::empty();
        const _: () = $crate::__private::check_ids(&[$($id),+]);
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
                    "{\"v\":", stringify!($version), ",\"id\":\"", $id, "\",\"type\":\"f32\"",
                    $(",\"unit\":\"", $unit, "\"",)?
                    ",\"roles\":[\"parameter\",\"signal\"],\"operations\":[\"read\",\"subscribe\",\"write\"]",
                    ",\"mirror\":{\"symbol\":\"verlet.", $id, "\",\"operations\":[\"read\",\"subscribe\"]}",
                    ",\"swd\":\"", $symbol, "\""
                );
                #[cfg(target_os = "none")]
                #[used]
                #[unsafe(link_section = ".verlet")]
                #[unsafe(export_name = concat!("verlet-declaration.", $id))]
                static DECLARATION: [u8; $crate::__private::swd_len(TEXT, BOUNDS)] =
                    $crate::__private::swd_bytes(TEXT, BOUNDS);
                // The cable runtime serves the active value. Writes stay with the probe.
                $crate::__runtime_row! {
                    [$id] [$($unit)?]
                    [$crate::__private::role::parameter | $crate::__private::role::signal]
                    [$crate::__private::bound::read | $crate::__private::bound::subscribe]
                    [$crate::__private::Slot::Parameter(&$slot)]
                    [BOUNDS]
                }
            };
        )+
    };
}

#[cfg(test)]
mod tests {
    use super::{wire::*, *};

    #[test]
    fn the_heartbeat_advances_while_idle_and_wraps_independently_of_the_tick() {
        crate::swd_parameters! {
            static PORT, IDENTITY;
            fn start(boot_id: u64, gain: f32);
            GAIN: "motor.gain": f32 = gain, range = 0.0..=2.0;
        }
        assert_eq!(IDENTITY.simulated_words(), [0; IDENTITY_WORDS]);
        let mut control = start(0x1234_5678_1122_3344, 1.5);
        let initial = IDENTITY.simulated_words();
        assert_eq!(
            &initial[..4],
            &[IDENTITY_MAGIC, 0, 0x1122_3344, 0x1234_5678]
        );
        assert_eq!(PORT.simulated_words()[READY].load(Acquire), MAGIC_V2);
        assert_eq!(GAIN.get(), 1.5);
        IDENTITY.0[1].store(u32::MAX, Relaxed);
        control.service(42, |_, _| unreachable!());
        assert_eq!(IDENTITY.simulated_words(), initial);
        control.service(42, |_, _| unreachable!());
        assert_eq!(IDENTITY.simulated_words()[1], 1);
    }

    fn request(words: &[AtomicU32], id: &str, before: f32, after: f32) {
        let next = words[ACK].load(Acquire) + 1;
        words[KEY].store(key(id), Relaxed);
        words[EXPECT].store(before.to_bits(), Relaxed);
        words[REVISION].store(0, Relaxed);
        words[VALUE].store(after.to_bits(), Relaxed);
        words[SUBMIT].store(next, Release);
    }

    #[test]
    fn short_rows_enforce_their_rule_and_install_through_the_callback() {
        crate::swd_parameters! {
            static PORT;
            fn start(gain: f32);
            GAIN: "short.gain": f32 = gain, range = 0.0..=2.0, unit = "A/(rad/s)";
            SIGN: "short.sign": f32 = 1.0, either = [-1.0, 1.0];
        }
        let mut control = start(0.5);
        assert_eq!((GAIN.get(), SIGN.get()), (0.5, 1.0));
        let words = PORT.simulated_words();
        assert_eq!(words[READY].load(Acquire), MAGIC);
        let mut installed = [None; 2];
        for (tick, id, before, after, expected) in [
            (1, "short.gain", 0.5, 2.0, Ok(())),
            (2, "short.gain", 2.0, 2.5, Err(Reject::OutOfRange)),
            (3, "short.gain", 0.5, 1.0, Err(Reject::Stale)),
            (4, "short.sign", 1.0, 0.0, Err(Reject::Refused)),
            (5, "short.sign", 1.0, -1.0, Ok(())),
            (6, "short.missing", 1.0, 1.0, Err(Reject::UnknownHandle)),
        ] {
            request(words, id, before, after);
            control.service(tick, |index, value| installed[index] = Some(value));
            assert_eq!(words[ACK].load(Acquire), tick);
            assert_eq!(outcome(words[STATUS].load(Relaxed)), Some(expected), "{id}");
        }
        assert_eq!(installed, [Some(2.0), Some(-1.0)]);
        assert_eq!((GAIN.get(), SIGN.get()), (2.0, -1.0));
        // An idle tick changes nothing and calls nothing.
        control.service(7, |_, _| unreachable!());
        assert_eq!(words[TICK].load(Relaxed), 6);
    }

    #[test]
    fn rules_are_constant_expressions_shared_with_a_boot_checked_port() {
        use core::ops::RangeInclusive;
        struct Tuning {
            kp: f32,
            sign: f32,
        }
        const DEFAULT: Tuning = Tuning { kp: 1.5, sign: 1.0 };
        const fn gain(value: f32) -> RangeInclusive<f32> {
            0.0..=2.0 * value
        }
        crate::swd_parameters! {
            pub(crate) static PORT, IDENTITY;
            pub(crate) fn start(boot_id: u64, tuning: &Tuning);
            KP: "boot.kp": f32 = tuning.kp, range = gain(DEFAULT.kp), unit = "N·m/rad";
            SIGN: "boot.sign": f32 = tuning.sign, either = [-DEFAULT.sign, DEFAULT.sign];
        }
        const BOOT: u64 = 0x1122_3344_5566_7788;
        let mut tuning = Tuning { kp: 1.0, sign: 1.0 };
        let mut control = start(BOOT, &tuning);
        let words = PORT.simulated_words();
        words[BOOT_LO].store(BOOT as u32, Relaxed);
        words[BOOT_HI].store((BOOT >> 32) as u32, Relaxed);
        for (tick, id, before, after, expected) in [
            (1, "boot.kp", 1.0, 3.0, Ok(())),
            (2, "boot.kp", 3.0, 3.5, Err(Reject::OutOfRange)),
            (3, "boot.sign", 1.0, -1.0, Ok(())),
        ] {
            request(words, id, before, after);
            control.service(tick, |index, value| match index {
                0 => tuning.kp = value,
                _ => tuning.sign = value,
            });
            assert_eq!(outcome(words[STATUS].load(Relaxed)), Some(expected), "{id}");
        }
        assert_eq!((tuning.kp, tuning.sign), (3.0, -1.0));
        assert_eq!(IDENTITY.simulated_words()[1], 3);
    }

    #[test]
    fn a_row_without_a_rule_takes_its_checks_from_the_parameter() {
        crate::swd_parameters! {
            static PORT;
            STEP: "manual.step": f32, unit = "rad";
            PLAIN: "manual.plain": f32;
        }
        let whole = crate::Parameter::new(1.0).check(|step| step % 1.0 == 0.0);
        let mut control = Control::new(
            &PORT,
            [(&STEP, whole), (&PLAIN, crate::Parameter::new(0.0))],
        );
        let words = PORT.simulated_words();
        for (tick, after, expected) in [(1, 2.5, Err(Reject::Refused)), (2, 2.0, Ok(()))] {
            request(words, "manual.step", 1.0, after);
            control.service(tick, |index, _| assert_eq!(index, 0));
            assert_eq!(outcome(words[STATUS].load(Relaxed)), Some(expected));
        }
        assert_eq!((STEP.get(), PLAIN.get()), (2.0, 0.0));
    }

    #[test]
    fn both_boot_words_must_match_and_zero_never_enables_writes() {
        const BOOT: u64 = 0x1234_5678_1122_3344;
        for (boot, request) in [
            (0, 0),
            (0, BOOT),
            (BOOT, 0),
            (BOOT, BOOT ^ 1),
            (BOOT, BOOT ^ (1 << 32)),
            (BOOT, BOOT),
            (1 << 32, 1 << 32),
        ] {
            let port = BootMailbox::empty();
            let identity = Identity::empty();
            let slot = Slot::new("gain");
            let mut control = BootControl::new(
                &port,
                &identity,
                boot,
                [(&slot, crate::Parameter::new(1.0))],
            );
            let words = port.simulated_words();
            words[KEY].store(key("gain"), Relaxed);
            words[EXPECT].store(1.0f32.to_bits(), Relaxed);
            words[VALUE].store(2.0f32.to_bits(), Relaxed);
            words[BOOT_LO].store(request as u32, Relaxed);
            words[BOOT_HI].store((request >> 32) as u32, Relaxed);
            words[SUBMIT].store(1, Release);
            let mut installed = None;
            control.service(42, |index, value| installed = Some((index, value)));
            assert_eq!(words[ACK].load(Acquire), 1);
            assert_eq!(words[TICK].load(Relaxed), 42);
            let status = words[STATUS].load(Relaxed);
            if boot != 0 && request == boot {
                assert_eq!(installed, Some((0, 2.0)));
                assert_eq!(outcome(status), Some(Ok(())));
                assert_eq!(slot.simulated_words(), [2.0f32.to_bits(), 1, key("gain")]);
            } else {
                assert_eq!(installed, None);
                assert_eq!(status, STALE_BOOT);
                assert_eq!(slot.simulated_words(), [1.0f32.to_bits(), 0, key("gain")]);
            }
        }
    }
}
