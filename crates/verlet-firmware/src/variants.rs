//! Build-only labels for integer signals.
use crate::{
    Scalar,
    declaration::{check_id, equal},
};

/// Named integer tags for a fieldless enum. Enable the `derive` feature to
/// generate this implementation. Use `#[verlet(open)]` or `#[verlet(closed)]`
/// to override the default inferred from `#[non_exhaustive]`. A renamed
/// dependency can set `#[verlet(crate = my_sdk)]`.
///
/// The host always observes an integer. No tag is converted into a Rust enum.
pub trait Variants {
    /// The exact integer stored by the signal.
    type Repr: Scalar;
    /// Whether a tag outside the table is expected.
    const OPEN: bool;
    /// Tags in declaration order. The first name of an alias is displayed.
    const TAGS: &'static [(i64, &'static str)];
}

/// Attach a label table to an existing read-only integer signal in the ELF.
/// Repeated tags give aliases. Each label must be unique.
///
/// ```
/// verlet_firmware::variants! {
///     "drive.mode": u8, open { 0 => "Idle", 1 => "Tracking" }
/// }
/// ```
///
/// With the `derive` feature, the enum supplies the table.
/// ```
/// # #[cfg(feature = "derive")] mod example {
/// #[derive(verlet_firmware::Variants)]
/// #[repr(i8)]
/// enum Mode { Fault = -1, Idle, Tracking = 4 }
/// verlet_firmware::variants! { "drive.mode": Mode }
/// # }
/// ```
///
/// ```compile_fail
/// verlet_firmware::variants! { "mode": i8, closed { 128 => "Too big" } }
/// ```
/// ```compile_fail
/// verlet_firmware::variants! { "mode": u8, open { 1 => "Idle", 2 => "Idle" } }
/// ```
#[macro_export]
macro_rules! variants {
    ($id:literal: $ty:ident, $policy:ident { $($tag:expr => $label:literal),+ $(,)? } $(;)?) => {
        $crate::variants!(@emit $id, $crate::__private::Record {
            id: $id,
            ty: <$ty as $crate::Scalar>::NAME,
            policy: stringify!($policy),
            tags: &[$(({ let value: $ty = $tag; value as i64 }, $label)),+],
        });
    };
    ($id:literal: $ty:ty $(;)?) => {
        $crate::variants!(@emit $id, $crate::__private::Record {
            id: $id,
            ty: <<$ty as $crate::Variants>::Repr as $crate::Scalar>::NAME,
            policy: if <$ty as $crate::Variants>::OPEN { "open" } else { "closed" },
            tags: <$ty as $crate::Variants>::TAGS,
        });
    };
    (@emit $id:literal, $record:expr) => {
        const _: () = {
            const RECORD: $crate::__private::Record = $record;
            const SIZE: usize = RECORD.size();
            let _ = SIZE;
            #[cfg(target_os = "none")]
            #[used]
            #[unsafe(link_section = ".verlet.ext.variants")]
            #[unsafe(export_name = concat!("verlet-variants.", $id))]
            static TABLE: [u8; SIZE] = RECORD.bytes();
        };
    };
}

pub struct Record {
    pub id: &'static str,
    pub ty: &'static str,
    pub policy: &'static str,
    pub tags: &'static [(i64, &'static str)],
}

impl Record {
    pub const fn size(&self) -> usize {
        check_id(self.id.as_bytes());
        assert!(
            equal(self.policy, "open") || equal(self.policy, "closed"),
            "expected open or closed"
        );
        let (min, max) = match self.ty.as_bytes() {
            b"i8" => (i8::MIN as i64, i8::MAX as i64),
            b"i16" => (i16::MIN as i64, i16::MAX as i64),
            b"i32" => (i32::MIN as i64, i32::MAX as i64),
            b"u8" => (0, u8::MAX as i64),
            b"u16" => (0, u16::MAX as i64),
            b"u32" => (0, u32::MAX as i64),
            _ => panic!("variants require an 8-, 16- or 32-bit integer"),
        };
        assert!(
            !self.tags.is_empty() && self.tags.len() <= 256,
            "expected 1 to 256 variant names"
        );
        let mut i = 0;
        while i < self.tags.len() {
            let (tag, label) = self.tags[i];
            assert!(tag >= min && tag <= max, "variant tag outside storage type");
            assert!(
                !label.trim_ascii().is_empty() && label.len() <= 128,
                "expected 1 to 128 bytes in a variant name"
            );
            let mut j = 0;
            while j < i {
                assert!(!equal(label, self.tags[j].1), "duplicate variant name");
                j += 1;
            }
            i += 1;
        }
        self.emit(&mut [])
    }

    pub const fn bytes<const N: usize>(&self) -> [u8; N] {
        let mut out = [0; N];
        assert!(self.emit(&mut out) == N, "variant record size mismatch");
        out
    }

    // A counting pass lets the linker retain exactly the encoded bytes.
    const fn emit(&self, out: &mut [u8]) -> usize {
        let mut w = Writer { out, pos: 0 };
        w.text(b"{\"domain\":\"variants\",\"v\":1,\"id\":\"");
        w.text(self.id.as_bytes());
        w.text(b"\",\"type\":\"");
        w.text(self.ty.as_bytes());
        w.text(b"\",\"policy\":\"");
        w.text(self.policy.as_bytes());
        w.text(b"\",\"tags\":[");
        let mut i = 0;
        while i < self.tags.len() {
            let (tag, label) = self.tags[i];
            if i != 0 {
                w.byte(b',');
            }
            w.byte(b'[');
            if tag < 0 {
                w.byte(b'-');
            }
            w.number(tag.unsigned_abs());
            w.text(b",\"");
            let mut j = 0;
            while j < label.len() {
                let b = label.as_bytes()[j];
                assert!(b >= 32 && b != 127, "control character in variant name");
                if b == b'"' || b == b'\\' {
                    w.byte(b'\\');
                }
                w.byte(b);
                j += 1;
            }
            w.text(b"\"]");
            i += 1;
        }
        w.text(b"]}\n");
        w.pos
    }
}

struct Writer<'a> {
    out: &'a mut [u8],
    pos: usize,
}

impl Writer<'_> {
    const fn byte(&mut self, b: u8) {
        if !self.out.is_empty() {
            self.out[self.pos] = b;
        }
        self.pos += 1;
    }
    const fn text(&mut self, text: &[u8]) {
        let mut i = 0;
        while i < text.len() {
            self.byte(text[i]);
            i += 1;
        }
    }
    const fn number(&mut self, value: u64) {
        if value >= 10 {
            self.number(value / 10);
        }
        self.byte(b'0' + (value % 10) as u8);
    }
}
