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

const fn equal(a: &str, b: &str) -> bool {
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

const fn check_id(id: &[u8]) {
    let mut start = true;
    let mut i = 0;
    while i < id.len() {
        assert!(
            id[i].is_ascii_graphic() && id[i] != b'"' && id[i] != b'\\',
            "a capability ID uses printable ASCII without spaces, quotes or backslashes"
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
///   `subscribe` and `write`.
/// - `mirror` names a [`Mirror`](crate::Mirror) static and the operations it
///   exposes. Declaring an operation exposes nothing by itself. A mirror
///   never exposes `write`. The slot stays in the image even if no code
///   publishes to it.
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
    )*) => {$(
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
    )*};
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
        spaced_id: "printable ASCII", id: "motor kp";
        quoted_id: "printable ASCII", id: "motor\"kp";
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
