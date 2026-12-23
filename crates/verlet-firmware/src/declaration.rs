/// The parts of a declaration that need a check before they reach the ELF.
pub struct Declaration<'a> {
    pub id: &'a str,
    /// The type as written, and the name of the type it resolved to.
    pub ty: [&'a str; 2],
    pub unit: Option<&'a str>,
    pub roles: &'a [&'a str],
    pub operations: &'a [&'a str],
    /// Operations a mirror offers. Empty without a mirror.
    pub exposed: &'a [&'a str],
}

impl Declaration<'_> {
    /// Fails the build on metadata the host would reject or misread.
    pub const fn check(&self) {
        check_id(self.id.as_bytes());
        assert!(
            equal(self.ty[0], self.ty[1]),
            "write the scalar type by its built-in name, not an alias"
        );
        if let Some(unit) = self.unit {
            check_unit(unit.as_bytes());
        }
        check_names(
            self.roles,
            &["signal", "parameter"],
            "a scalar role is `signal` or `parameter`, listed once",
        );
        check_names(
            self.operations,
            &["read", "subscribe", "write"],
            "a scalar operation is `read`, `subscribe` or `write`, listed once",
        );
        check_names(
            self.exposed,
            &["read", "subscribe"],
            "a mirror can expose `read` and `subscribe` only, listed once",
        );
        check_names(
            self.exposed,
            self.operations,
            "a mirror can only expose declared operations",
        );
    }
}

/// Copies a description into the array that a linker section needs.
pub const fn bytes<const N: usize>(text: &str) -> [u8; N] {
    match text.as_bytes().first_chunk() {
        Some(bytes) => *bytes,
        None => panic!("description is shorter than its section entry"),
    }
}

// Const evaluation cannot format floats. Store the original bits as JSON
// integers, with enough room for any u32 and no leading zeroes.
const WORD_DIGITS: usize = 10;
const END: &[u8] = b"}\n";

const fn prefix(bounds: crate::swd::Bounds) -> &'static [u8] {
    match bounds {
        crate::swd::Bounds::Range(..) => b",\"limits\":{\"range_bits\":[",
        crate::swd::Bounds::Either(..) => b",\"limits\":{\"either_bits\":[",
    }
}

pub const fn swd_len(text: &str, bounds: Option<crate::swd::Bounds>) -> usize {
    let extra = match bounds {
        Some(rule) => prefix(rule).len() + 2 * WORD_DIGITS + b",]}".len(),
        None => 0,
    };
    text.len() + extra + END.len()
}

const fn word(out: &mut [u8], mut bits: u32) {
    let mut end = out.len();
    loop {
        end -= 1;
        out[end] = b'0' + (bits % 10) as u8;
        bits /= 10;
        if bits == 0 {
            break;
        }
    }
}

pub const fn swd_bytes<const N: usize>(text: &str, bounds: Option<crate::swd::Bounds>) -> [u8; N] {
    let mut row = [b' '; N];
    let (head, tail) = row.split_at_mut(text.len());
    head.copy_from_slice(text.as_bytes());
    let (limits, end) = tail.split_at_mut(tail.len() - END.len());
    end.copy_from_slice(END);
    if let Some(rule) = bounds {
        let (a, b) = match rule {
            crate::swd::Bounds::Range(a, b) | crate::swd::Bounds::Either(a, b) => (a, b),
        };
        let (kind, values) = limits.split_at_mut(prefix(rule).len());
        kind.copy_from_slice(prefix(rule));
        let (first, rest) = values.split_at_mut(WORD_DIGITS);
        word(first, a.to_bits());
        rest[0] = b',';
        let (_, rest) = rest.split_at_mut(1);
        let (second, close) = rest.split_at_mut(WORD_DIGITS);
        word(second, b.to_bits());
        close.copy_from_slice(b"]}");
    }
    row
}

pub(crate) const fn equal(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut i = 0;
    while i < a.len() && i < b.len() && a[i] == b[i] {
        i += 1;
    }
    i == a.len() && i == b.len()
}

const fn contains(names: &[&str], end: usize, name: &str) -> bool {
    let mut i = 0;
    while i < end {
        if equal(names[i], name) {
            return true;
        }
        i += 1;
    }
    false
}

const fn check_names(names: &[&str], allowed: &[&str], message: &str) {
    let mut i = 0;
    while i < names.len() {
        if !contains(allowed, allowed.len(), names[i]) || contains(names, i, names[i]) {
            panic!("{}", message);
        }
        i += 1;
    }
}

/// The ID becomes part of a symbol and a section name. Keep it to bytes
/// that every linker script, shell and host path accepts unquoted.
pub(crate) const fn check_id(id: &[u8]) {
    let mut start = true;
    let mut i = 0;
    while i < id.len() {
        assert!(
            id[i].is_ascii_alphanumeric() || matches!(id[i], b'_' | b'-' | b'.'),
            "a capability ID uses ASCII letters, digits, `_`, `-` and `.` only"
        );
        assert!(
            !(start && id[i] == b'.'),
            "a capability ID has an empty segment"
        );
        start = id[i] == b'.';
        i += 1;
    }
    assert!(!start, "a capability ID has an empty segment");
}

/// A peripheral instance, as one word of a reference manual.
#[cfg(any(feature = "can", feature = "stm32"))]
pub(crate) const fn check_instance(name: &str) {
    let name = name.as_bytes();
    assert!(name.len() <= 32, "an instance name has at most 32 bytes");
    let mut i = 0;
    while i < name.len() {
        assert!(
            name[i].is_ascii_uppercase()
                || (i > 0 && (name[i].is_ascii_digit() || name[i] == b'_')),
            "write the instance as the reference manual does, such as `USART1`"
        );
        i += 1;
    }
}

/// Checks the IDs of one macro call against each other. The host repeats
/// this for the whole image, where separate calls meet.
pub const fn check_ids(ids: &[&str]) {
    let mut i = 0;
    while i < ids.len() {
        let mut j = 0;
        while j < ids.len() {
            let (a, b) = (ids[i].as_bytes(), ids[j].as_bytes());
            if i != j && a.len() <= b.len() {
                let mut n = 0;
                while n < a.len() && a[n] == b[n] {
                    n += 1;
                }
                assert!(
                    n < a.len() || a.len() != b.len(),
                    "a capability ID is declared twice"
                );
                assert!(
                    n < a.len() || b[n] != b'.',
                    "a capability ID extends another with a dot: declare `motor.kp` or `motor`, not both"
                );
            }
            j += 1;
        }
        i += 1;
    }
}

/// The inclusive range of an `swd_parameters!` row.
pub const fn range(range: core::ops::RangeInclusive<f32>) -> crate::swd::Bounds {
    crate::swd::Bounds::Range(*range.start(), *range.end())
}

/// A row states its bounds once.
pub const fn bounds(rules: &[crate::swd::Bounds]) -> crate::swd::Bounds {
    assert!(
        rules.len() == 1,
        "write one of `range = min..=max` or `either = [a, b]`"
    );
    rules[0]
}

const fn check_unit(unit: &[u8]) {
    assert!(
        !unit.is_empty() && unit[0] != b' ' && unit[unit.len() - 1] != b' ',
        "a unit is not empty and has no surrounding spaces"
    );
    // Unit::from_str uses Unicode trim. The const validator receives UTF-8.
    let mut i = 0;
    while i < unit.len() {
        let (_, tail) = unit.split_at(i);
        let space = match tail {
            [0xc2, 0xa0, ..] => 2,
            [0xe1, 0x9a, 0x80, ..]
            | [0xe2, 0x80, 0x80..=0x8a | 0xa8 | 0xa9 | 0xaf, ..]
            | [0xe2, 0x81, 0x9f, ..]
            | [0xe3, 0x80, 0x80, ..] => 3,
            _ => 0,
        };
        assert!(
            space == 0 || (i > 0 && i + space < unit.len()),
            "a unit has no surrounding spaces"
        );
        assert!(
            !matches!(tail, [0xc2, 0x80..=0x9f, ..]),
            "a unit has no control characters"
        );
        assert!(
            !unit[i].is_ascii_control() && unit[i] != b'"' && unit[i] != b'\\',
            "a unit has no control characters, quotes or backslashes"
        );
        i += 1;
    }
}

/// Declares scalar capabilities, each with an optional RAM mirror.
///
/// Prefer [`signals!`](crate::signals), [`watch!`](crate::watch) and
/// [`swd_parameters!`](crate::swd_parameters), which bind every operation
/// they declare. Use this form to publish one slot from several places, or
/// to expose fewer operations than `read` and `subscribe`.
///
/// ```
/// verlet_firmware::capabilities! {
///     "motor.kp": f32 {
///         roles: [parameter],
///         operations: [read, write],
///         mirror: pub(crate) static KP [read],
///     }
/// }
/// ```
///
/// - The ID identifies the capability across builds. Linking fails if one
///   image declares it twice.
/// - The type is a built-in [`Scalar`](crate::Scalar) name.
/// - `roles` takes `signal`, `parameter` or both, and can be empty.
/// - `unit` is optional.
/// - `operations` lists what the capability means to support: `read`,
///   `subscribe` and `write`. This is catalog metadata. Declaring an
///   operation binds nothing, so the host lists it and cannot use it.
/// - `mirror` names a [`Mirror`](crate::Mirror) static and the operations it
///   binds. A mirror never binds `write`. The slot stays in the image even
///   if no code publishes to it.
///
/// `motor.kp` above is readable. Its `write` stays catalog-only, and
/// `verlet capabilities --check` reports it as unbound.
///
/// The build rejects a mirror that exposes an undeclared operation.
///
/// ```compile_fail
/// verlet_firmware::capabilities! {
///     "motor.kp": f32 {
///         roles: [parameter],
///         operations: [read],
///         mirror: static KP [read, subscribe],
///     }
/// }
/// ```
///
/// Doc comments go on the `mirror` line. The expansion uses unsafe linker
/// attributes, so it needs a module without `forbid(unsafe_code)`.
#[macro_export]
macro_rules! capabilities {
    ($(
        $id:literal: $ty:ident {
            roles: [$($role:ident),* $(,)?],
            $(unit: $unit:literal,)?
            operations: [$op:ident $(, $more_ops:ident)* $(,)?]
            $(, mirror: $(#[$attr:meta])* $vis:vis static $name:ident
                [$exposed:ident $(, $more_exposed:ident)* $(,)?])?
            $(,)?
        }
    )*) => {
        const _: () = $crate::__private::check_ids(&[$($id),*]);
    $(
        const _: () = {
            $crate::__private::Declaration {
                id: $id,
                ty: [stringify!($ty), <$ty as $crate::Scalar>::NAME],
                unit: [$(::core::option::Option::Some($unit),)? ::core::option::Option::None][0],
                roles: &[$(stringify!($role)),*],
                operations: &[stringify!($op) $(, stringify!($more_ops))*],
                exposed: &[$(stringify!($exposed) $(, stringify!($more_exposed))*)?],
            }
            .check();

            // One JSON object per line. `v` is the format version.
            #[cfg(target_os = "none")]
            const TEXT: &str = concat!(
                "{\"v\":1,\"id\":\"", $id, "\",\"type\":\"", stringify!($ty), "\"",
                $(",\"unit\":\"", $unit, "\"",)?
                ",\"roles\":[", $crate::__names!($($role)*), "]",
                ",\"operations\":[", $crate::__names!($op $($more_ops)*), "]",
                $(
                    ",\"mirror\":{\"symbol\":\"verlet.", $id, "\",\"operations\":[",
                    $crate::__names!($exposed $($more_exposed)*), "]}",
                )?
                "}\n"
            );
            #[cfg(target_os = "none")]
            #[used]
            #[unsafe(link_section = ".verlet")]
            #[unsafe(export_name = concat!("verlet-declaration.", $id))]
            static DECLARATION: [u8; TEXT.len()] = $crate::__private::bytes(TEXT);
        };

        $(
            $(#[$attr])*
            #[cfg_attr(target_os = "none", used)]
            #[cfg_attr(target_os = "none", unsafe(link_section = concat!(".bss.verlet.", $id)))]
            #[cfg_attr(target_os = "none", unsafe(export_name = concat!("verlet.", $id)))]
            $vis static $name: $crate::Mirror<$ty> = $crate::Mirror::new();
        )?
        $crate::__runtime_mirror! {
            [$id] [$ty] [$($unit)?] [$($role)*]
            $([$name] [$exposed $($more_exposed)*])?
        }
    )*
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __names {
    () => { "" };
    ($first:ident $($name:ident)*) => {
        concat!("\"", stringify!($first), "\"" $(, ",\"", stringify!($name), "\"")*)
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAIN: Declaration = Declaration {
        id: "motor.kp",
        ty: ["f32", "f32"],
        unit: Some("°C"),
        roles: &["parameter", "signal"],
        operations: &["read", "write"],
        exposed: &["read"],
    };

    #[test]
    fn swd_metadata_preserves_float_bits_and_omits_runtime_only_rules() {
        use crate::swd::Bounds;
        const TEXT: &str = r#"{"v":2"#;
        const RULE: Option<Bounds> = Some(Bounds::Range(-f32::MAX, f32::from_bits(1)));
        const ROW: [u8; swd_len(TEXT, RULE)] = swd_bytes(TEXT, RULE);
        let json: serde_json::Value = serde_json::from_slice(&ROW).unwrap();
        assert_eq!(
            json["limits"]["range_bits"],
            serde_json::json!([(-f32::MAX).to_bits(), 1])
        );
        const OLD: [u8; swd_len(TEXT, None)] = swd_bytes(TEXT, None);
        assert_eq!(&OLD, b"{\"v\":2}\n");
    }

    #[test]
    fn accepts_a_partly_exposed_parameter() {
        GAIN.check();
        Declaration {
            unit: None,
            roles: &[],
            exposed: &[],
            ..GAIN
        }
        .check();
    }

    #[test]
    fn ids_keep_every_safe_symbol_byte_and_unrelated_neighbours() {
        Declaration {
            id: "Motor-1.kp_2",
            ..GAIN
        }
        .check();
        check_ids(&["motor.kp", "motor.kd", "motor.kp2", "motor-kp", "motors"]);
        check_ids(&[]);
    }

    #[test]
    #[should_panic(expected = "extends another with a dot")]
    fn a_leaf_cannot_also_be_a_group() {
        check_ids(&["motor.kp.max", "motor.kd", "motor.kp"]);
    }

    #[test]
    #[should_panic(expected = "declared twice")]
    fn one_call_cannot_repeat_an_id() {
        check_ids(&["motor.kp", "motor.kp"]);
    }

    #[test]
    #[should_panic(expected = "write one of")]
    fn a_row_needs_exactly_one_rule() {
        bounds(&[]);
    }

    macro_rules! rejects {
        ($($name:ident: $message:literal, $($field:ident: $value:expr),+;)*) => {$(
            #[test]
            #[should_panic(expected = $message)]
            fn $name() {
                Declaration { $($field: $value,)+ ..GAIN }.check();
            }
        )*};
    }

    rejects! {
        empty_id: "empty segment", id: "";
        empty_segment: "empty segment", id: "motor..kp";
        trailing_dot: "empty segment", id: "motor.";
        spaced_id: "letters, digits", id: "motor kp";
        quoted_id: "letters, digits", id: "motor\"kp";
        slashed_id: "letters, digits", id: "motor/kp";
        globbed_id: "letters, digits", id: "motor.*";
        unicode_id: "letters, digits", id: "motor.kp°";
        aliased_type: "not an alias", ty: ["Gain", "f32"];
        padded_unit: "surrounding spaces", unit: Some(" A");
        nbsp_unit: "surrounding spaces", unit: Some("\u{a0}A");
        ideographic_space: "surrounding spaces", unit: Some("m\u{3000}");
        control_unit: "no control characters", unit: Some("m\u{85}s");
        quoted_unit: "no control characters", unit: Some("\"");
        unknown_role: "a scalar role is", roles: &["procedure"];
        repeated_operation: "listed once", operations: &["read", "read"];
        invoked_scalar: "a scalar operation is", operations: &["read", "invoke"];
        exposed_write: "expose `read` and `subscribe` only", exposed: &["write"];
        undeclared_exposure: "only expose declared operations", exposed: &["subscribe"];
    }
}
