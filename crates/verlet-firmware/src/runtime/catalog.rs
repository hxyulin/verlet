//! What a host on a cable may use: one descriptor per bound declaration and
//! the [`expose!`](crate::expose) list that selects among them.

use super::wire::{self, Writer, flags, ops};
use crate::{Mirror, Scalar, swd};

/// Bytes of a `DESCRIBE` reply before its first entry.
pub(crate) const DESCRIBE_PREFIX: usize = wire::REPLY_HEADER + 3;

/// The storage of one exposed scalar.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub enum Slot {
    Bool(&'static Mirror<bool>),
    U8(&'static Mirror<u8>),
    I8(&'static Mirror<i8>),
    U16(&'static Mirror<u16>),
    I16(&'static Mirror<i16>),
    U32(&'static Mirror<u32>),
    I32(&'static Mirror<i32>),
    F32(&'static Mirror<f32>),
    /// The active value of a `swd_parameters!` row.
    Parameter(&'static swd::Slot),
}

fn bits<T: Scalar>(mirror: &Mirror<T>) -> u32 {
    mirror.last().encode()
}

impl Slot {
    /// The type code of a catalog entry.
    const fn code(self) -> u8 {
        match self {
            Self::Bool(_) => 1,
            Self::U8(_) => 2,
            Self::I8(_) => 3,
            Self::U16(_) => 4,
            Self::I16(_) => 5,
            Self::U32(_) => 6,
            Self::I32(_) => 7,
            Self::F32(_) | Self::Parameter(_) => 8,
        }
    }

    /// One relaxed atomic load, with the value in the low bits.
    #[inline]
    fn load(self) -> u32 {
        match self {
            Self::Bool(slot) => bits(slot),
            Self::U8(slot) => bits(slot),
            Self::I8(slot) => bits(slot),
            Self::U16(slot) => bits(slot),
            Self::I16(slot) => bits(slot),
            Self::U32(slot) => bits(slot),
            Self::I32(slot) => bits(slot),
            Self::F32(slot) => bits(slot),
            Self::Parameter(slot) => slot.get().to_bits(),
        }
    }
}

/// One bound declaration, as the runtime serves it.
///
/// [`capabilities!`](crate::capabilities) with a mirror,
/// [`watch!`](crate::watch) and [`swd_parameters!`](crate::swd_parameters)
/// each emit one under the linker symbol `verlet.rt.<id>`. Nothing refers to
/// it until [`expose!`](crate::expose) names the ID, so the linker drops the
/// descriptor of an unexposed declaration with its strings.
pub struct Descriptor {
    id: &'static str,
    /// Empty for none.
    unit: &'static str,
    slot: Slot,
    /// Two `f32` bit patterns. Meaningful with a limits flag.
    limits: [u32; 2],
    /// Operations the declaration binds.
    ops: u8,
    flags: u8,
}

impl Descriptor {
    #[doc(hidden)]
    pub const fn new(id: &'static str, unit: &'static str, roles: u8, ops: u8, slot: Slot) -> Self {
        let row = Self {
            id,
            unit,
            slot,
            limits: [0; 2],
            ops,
            flags: roles,
        };
        assert!(
            id.len() <= 255 && unit.len() <= 255,
            "a runtime ID or unit is longer than 255 bytes"
        );
        // Checked with limits, so a later `limited` cannot overflow.
        assert!(
            row.encoded_len() + 8 + DESCRIBE_PREFIX <= wire::MAX_MESSAGE,
            "a runtime catalog entry does not fit one message"
        );
        row
    }

    #[doc(hidden)]
    pub const fn limited(mut self, bounds: Option<swd::Bounds>) -> Self {
        match bounds {
            Some(swd::Bounds::Range(a, b)) => {
                self.flags |= flags::RANGE;
                self.limits = [a.to_bits(), b.to_bits()];
            }
            Some(swd::Bounds::Either(a, b)) => {
                self.flags |= flags::EITHER;
                self.limits = [a.to_bits(), b.to_bits()];
            }
            None => {}
        }
        self
    }

    const fn has_limits(&self) -> bool {
        self.flags & (flags::RANGE | flags::EITHER) != 0
    }

    const fn encoded_len(&self) -> usize {
        5 + self.id.len() + self.unit.len() + if self.has_limits() { 8 } else { 0 }
    }
}

/// One row of [`expose!`](crate::expose).
#[doc(hidden)]
pub struct Exposed {
    row: &'static Descriptor,
    ops: u8,
}

impl Exposed {
    #[doc(hidden)]
    pub const fn new(row: &'static Descriptor, ops: u8) -> Self {
        Self { row, ops }
    }
}

/// The ordered rows one image exposes. Build it with
/// [`expose!`](crate::expose). A handle is an index in this order.
pub struct Catalog {
    rows: &'static [Exposed],
}

impl Catalog {
    #[doc(hidden)]
    pub const fn new(rows: &'static [Exposed]) -> Self {
        assert!(rows.len() <= u16::MAX as usize, "a handle is 16 bits wide");
        Self { rows }
    }

    /// Number of rows.
    pub const fn len(&self) -> usize {
        self.rows.len()
    }

    /// Whether [`expose!`](crate::expose) listed no row.
    pub const fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub(crate) fn row(&self, handle: u16) -> Option<Row<'_>> {
        self.rows.get(usize::from(handle)).map(Row)
    }

    pub(crate) fn rows(&self) -> impl Iterator<Item = Row<'_>> {
        self.rows.iter().map(Row)
    }

    /// FNV-1a over the entries as a link with `mask` reports them.
    pub(crate) fn hash(&self, mask: u8) -> u32 {
        let mut entry = [0; wire::MAX_MESSAGE];
        self.rows().fold(wire::FNV_OFFSET, |hash, row| {
            let mut out = Writer::new(&mut entry);
            row.encode(mask, &mut out);
            let len = out.len();
            wire::fnv1a(hash, &entry[..len])
        })
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Row<'a>(&'a Exposed);

impl Row<'_> {
    /// What the declaration binds, the list exposes and the link allows.
    pub fn ops(self, mask: u8) -> u8 {
        self.0.row.ops & self.0.ops & mask & (ops::READ | ops::SUBSCRIBE)
    }

    /// Bytes of one value.
    pub fn width(self) -> usize {
        match self.0.row.slot.code() {
            1..=3 => 1,
            4 | 5 => 2,
            _ => 4,
        }
    }

    #[inline]
    pub fn load(self) -> u32 {
        self.0.row.slot.load()
    }

    pub fn encoded_len(self) -> usize {
        self.0.row.encoded_len()
    }

    pub fn encode(self, mask: u8, out: &mut Writer<'_>) {
        let row = self.0.row;
        out.u8(row.slot.code()).u8(self.ops(mask)).u8(row.flags);
        // The constructor bounds both lengths.
        out.u8(row.id.len() as u8).bytes(row.id.as_bytes());
        out.u8(row.unit.len() as u8).bytes(row.unit.as_bytes());
        if row.has_limits() {
            out.u32(row.limits[0]).u32(row.limits[1]);
        }
    }
}

/// Lists the declarations a host on a cable may use, and what it may do
/// with each.
///
/// Each row names the ID of a [`watch!`](crate::watch), a
/// [`capabilities!`](crate::capabilities) mirror or a
/// [`swd_parameters!`](crate::swd_parameters) row anywhere in the image, then
/// `read`, `subscribe` or both. Linking the runtime exposes nothing else.
/// The row order sets the handles a host sees.
///
/// ```
/// verlet_firmware::capabilities! {
///     "loop.ticks": u32 { roles: [signal], operations: [read, subscribe],
///         mirror: static TICKS [read, subscribe], }
/// }
/// verlet_firmware::swd_parameters! {
///     static PORT;
///     fn start();
///     KP: "motor.kp": f32 = 0.5, range = 0.0..=2.0, unit = "A/(rad/s)";
/// }
///
/// verlet_firmware::expose! {
///     static CATALOG;
///     "loop.ticks": [read, subscribe];
///     "motor.kp": [read];
/// }
/// assert_eq!(CATALOG.len(), 2);
/// ```
///
/// - An ID that no declaration binds fails the link with an undefined
///   symbol `verlet.rt.<id>`. A `signals!` row and a catalog-only
///   declaration have no storage to serve, so they cannot be exposed.
/// - A row never grants more than its declaration binds. Listing
///   `subscribe` on a read-only mirror exposes `read` alone.
/// - The first runtime stage serves no writes, so a row cannot list `write`.
/// - A build has one `expose!` list. The same ID twice is a build error.
///
/// ```compile_fail
/// verlet_firmware::expose! {
///     static CATALOG;
///     "loop.ticks": [read];
///     "loop.ticks": [subscribe];
/// }
/// ```
///
/// The expansion declares linker symbols, so it needs a module without
/// `forbid(unsafe_code)`.
#[macro_export]
macro_rules! expose {
    ($(#[$attr:meta])* $vis:vis static $name:ident;
        $($id:literal: [$op:ident $(, $more:ident)* $(,)?];)*) => {
        const _: () = $crate::__private::check_ids(&[$($id),*]);
        $(#[$attr])*
        $vis static $name: $crate::runtime::Catalog = $crate::runtime::Catalog::new({
            static ROWS: &[$crate::__private::Exposed] = &[$({
                // Both sides are this crate's Rust type, never C.
                #[allow(improper_ctypes)]
                unsafe extern "C" {
                    #[link_name = concat!("verlet.rt.", $id)]
                    safe static ROW: $crate::runtime::Descriptor;
                }
                $crate::__private::Exposed::new(
                    &ROW,
                    $crate::__private::exposed::$op $(| $crate::__private::exposed::$more)*,
                )
            }),*];
            ROWS
        });
    };
}

/// Emits the runtime descriptor of one bound declaration.
#[doc(hidden)]
#[macro_export]
macro_rules! __runtime_row {
    ([$id:literal] [$($unit:literal)?] [$roles:expr] [$ops:expr] [$slot:expr] [$bounds:expr]) => {
        const _: () = {
            #[unsafe(export_name = concat!("verlet.rt.", $id))]
            #[cfg_attr(
                target_os = "none",
                unsafe(link_section = concat!(".rodata.verlet.rt.", $id))
            )]
            static ROW: $crate::runtime::Descriptor = $crate::runtime::Descriptor::new(
                $id,
                concat!($($unit)?),
                $roles,
                $ops,
                $slot,
            )
            .limited($bounds);
        };
    };
}

/// The runtime descriptor of a `capabilities!` entry, if it has a mirror.
#[doc(hidden)]
#[macro_export]
macro_rules! __runtime_mirror {
    ([$id:literal] [$ty:ident] [$($unit:literal)?] [$($role:ident)*]) => {};
    ([$id:literal] [$ty:ident] [$($unit:literal)?] [$($role:ident)*]
        [$name:ident] [$($exposed:ident)+]) => {
        $crate::__runtime_row! {
            [$id] [$($unit)?]
            [0 $(| $crate::__private::role::$role)*]
            [0 $(| $crate::__private::bound::$exposed)+]
            [$crate::__runtime_slot!($ty, &$name)]
            [::core::option::Option::None]
        }
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __runtime_slot {
    (bool, $slot:expr) => {
        $crate::__private::Slot::Bool($slot)
    };
    (u8, $slot:expr) => {
        $crate::__private::Slot::U8($slot)
    };
    (i8, $slot:expr) => {
        $crate::__private::Slot::I8($slot)
    };
    (u16, $slot:expr) => {
        $crate::__private::Slot::U16($slot)
    };
    (i16, $slot:expr) => {
        $crate::__private::Slot::I16($slot)
    };
    (u32, $slot:expr) => {
        $crate::__private::Slot::U32($slot)
    };
    (i32, $slot:expr) => {
        $crate::__private::Slot::I32($slot)
    };
    (f32, $slot:expr) => {
        $crate::__private::Slot::F32($slot)
    };
}

/// Bit values the macros name by the identifier a declaration writes.
#[doc(hidden)]
#[allow(non_upper_case_globals)]
pub mod names {
    /// Operations an `expose!` row can list.
    pub mod exposed {
        pub const read: u8 = super::super::ops::READ;
        pub const subscribe: u8 = super::super::ops::SUBSCRIBE;
    }
    /// Operations a declaration can bind to storage.
    pub mod bound {
        pub const read: u8 = super::super::ops::READ;
        pub const subscribe: u8 = super::super::ops::SUBSCRIBE;
    }
    pub mod role {
        pub const signal: u8 = super::super::flags::SIGNAL;
        pub const parameter: u8 = super::super::flags::PARAMETER;
    }
}
