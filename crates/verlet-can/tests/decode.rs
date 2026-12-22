use verlet_can::{
    CanId, DecodeStats, Decoded, Decoder, Description, DescriptionError, Frame, MAX_DESCRIPTIONS,
    Value,
    description::{Endian, FieldType, Layout, RawType},
};

fn decoder(source: &str) -> Decoder {
    Decoder::new(&[Description::parse(source).unwrap()]).unwrap()
}

fn standard(id: u16, data: &[u8]) -> Frame {
    Frame::classic(CanId::Standard(id), data).unwrap()
}

fn record(signal: usize, values: &[Value]) -> Option<Decoded> {
    Some(Decoded::Record {
        signal,
        values: values.to_vec(),
    })
}

/// The example of docs/can.md. Its identifier, names and scales are placeholders.
const FEEDBACK: &str = r#"
[[message]]
capability = "bus.motor_a.feedback"
id = 0x123
extended = false
length = 8
period_ms = 1
fields = [
  { name = "angle",       byte = 0, type = "u16", endian = "big", scale = 0.000767, unit = "rad" },
  { name = "speed",       byte = 2, type = "i16", endian = "big", unit = "rpm" },
  { name = "current",     byte = 4, type = "i16", endian = "big", scale = 0.001, unit = "A" },
  { name = "temperature", byte = 6, type = "u8",  unit = "°C" },
]
"#;

#[test]
fn big_endian_signed_and_scaled_fields() {
    let description = Description::parse(FEEDBACK).unwrap();
    let message = &description.messages()[0];
    assert_eq!(message.id, CanId::Standard(0x123));
    assert_eq!((message.length, message.period_ms), (8, Some(1)));
    let mut decoder = Decoder::new(std::slice::from_ref(&description)).unwrap();
    let signal = &decoder.signals()[0];
    assert_eq!(signal.capability, "bus.motor_a.feedback");
    let types: Vec<_> = signal.fields.iter().map(|f| f.ty()).collect();
    assert_eq!(
        types,
        [
            FieldType::F32,
            FieldType::Integer(RawType::I16),
            FieldType::F32,
            FieldType::Integer(RawType::U8)
        ]
    );
    assert_eq!(signal.fields[3].unit.as_deref(), Some("°C"));

    // The frame of the JSON Lines example: angle 8000, speed 288, current -10, 42 °C.
    let frame = standard(0x123, &[0x1f, 0x40, 0x01, 0x20, 0xff, 0xf6, 0x2a, 0x00]);
    assert_eq!(
        decoder.decode(&frame),
        record(
            0,
            &[
                Value::F32((8000. * 0.000767) as f32),
                Value::I16(288),
                Value::F32((-10. * 0.001) as f32),
                Value::U8(42),
            ]
        )
    );
    // Extremes of the signed range.
    let frame = standard(0x123, &[0xff, 0xff, 0x80, 0x00, 0x7f, 0xff, 0xff, 0x00]);
    assert_eq!(
        decoder.decode(&frame),
        record(
            0,
            &[
                Value::F32((65535. * 0.000767) as f32),
                Value::I16(i16::MIN),
                Value::F32((32767. * 0.001) as f32),
                Value::U8(255),
            ]
        )
    );
    // The same number as an extended identifier is another frame.
    let extended = Frame::classic(CanId::Extended(0x123), &[0; 8]).unwrap();
    assert_eq!(decoder.decode(&extended), None);
    assert_eq!(decoder.decode(&standard(0x124, &[0; 8])), None);
    assert_eq!(
        decoder.decode(&Frame::remote(CanId::Standard(0x123), 8).unwrap()),
        None
    );
    assert_eq!(decoder.stats().records, 2);
}

#[test]
fn both_byte_orders_at_every_width() {
    let mut decoder = decoder(
        r#"
        [[message]]
        capability = "bus.big"
        id = 0x10
        length = 8
        fields = [
          { name = "a", byte = 0, type = "u16", endian = "big" },
          { name = "b", byte = 2, type = "i16", endian = "big" },
          { name = "c", byte = 4, type = "u32", endian = "big" },
        ]

        [[message]]
        capability = "bus.little"
        id = 0x11
        length = 8
        fields = [
          { name = "a", byte = 0, type = "u16", endian = "little" },
          { name = "b", byte = 2, type = "i16", endian = "little" },
          { name = "c", byte = 4, type = "u32", endian = "little" },
        ]

        [[message]]
        capability = "bus.wide"
        id = 0x12
        extended = true
        length = 16
        fields = [
          { name = "big", byte = 0, type = "u64", endian = "big" },
          { name = "little", byte = 8, type = "u64", endian = "little" },
          { name = "signed", byte = 4, type = "i32", endian = "big" },
          { name = "low", byte = 15, type = "i8" },
        ]
        "#,
    );
    let data = [0x12, 0x34, 0xfe, 0xdc, 0x89, 0xab, 0xcd, 0xef];
    assert_eq!(
        decoder.decode(&standard(0x10, &data)),
        record(
            0,
            &[
                Value::U16(0x1234),
                Value::I16(0xfedc_u16 as i16),
                Value::U32(0x89ab_cdef)
            ]
        )
    );
    assert_eq!(
        decoder.decode(&standard(0x11, &data)),
        record(
            1,
            &[
                Value::U16(0x3412),
                Value::I16(0xdcfe_u16 as i16),
                Value::U32(0xefcd_ab89)
            ]
        )
    );
    let mut wide = [0u8; 16];
    wide[..8].copy_from_slice(&0x0102_0304_8506_0708_u64.to_be_bytes());
    wide[8..].copy_from_slice(&0xf1e2_d3c4_b5a6_9788_u64.to_le_bytes());
    let frame = Frame::fd(CanId::Extended(0x12), &wide, true, false).unwrap();
    assert_eq!(
        decoder.decode(&frame),
        record(
            2,
            &[
                Value::U64(0x0102_0304_8506_0708),
                Value::U64(0xf1e2_d3c4_b5a6_9788),
                Value::I32(0x8506_0708_u32 as i32),
                Value::I8(0xf1_u8 as i8),
            ]
        )
    );
}

#[test]
fn packed_fields_take_bits_of_the_loaded_integer() {
    let description = Description::parse(
        r#"
        [[message]]
        capability = "bus.packed"
        id = 0x20
        length = 4
        fields = [
          { name = "low12",  byte = 0, type = "u16", endian = "big", bit = 0, bits = 12 },
          { name = "high4",  byte = 0, type = "u16", endian = "big", bit = 12, bits = 4 },
          { name = "little", byte = 0, type = "u16", endian = "little", bit = 4, bits = 8 },
          { name = "signed", byte = 2, type = "i16", endian = "little", bit = 3, bits = 10 },
          { name = "flag",   byte = 3, type = "u8", bit = 7, bits = 1 },
          { name = "rest",   byte = 2, type = "i8", bit = 4 },
          { name = "scaled", byte = 2, type = "i16", endian = "little", bit = 3, bits = 10, scale = 0.5 },
        ]
        "#,
    )
    .unwrap();
    let Layout::Plain(signal) = &description.messages()[0].layout else {
        panic!("a plain message");
    };
    let place = signal.fields[5].place;
    assert_eq!((place.bit, place.bits, place.endian), (4, 4, Endian::Big));
    assert_eq!(signal.fields[0].ty(), FieldType::Integer(RawType::U16));

    let mut decoder = Decoder::new(&[description]).unwrap();
    // Big-endian bytes 0..2 load as 0xABCD, little-endian as 0xCDAB.
    // Little-endian bytes 2..4 load as 0x9A5C = 0b1001_1010_0101_1100.
    // Bits 3..13 of that are 0b11_0100_1011, a negative 10-bit number.
    let signed = 0b11_0100_1011 - 1024;
    assert_eq!(
        decoder.decode(&standard(0x20, &[0xAB, 0xCD, 0x5C, 0x9A])),
        record(
            0,
            &[
                Value::U16(0xBCD),
                Value::U16(0xA),
                Value::U16(0xDA),
                Value::I16(signed),
                Value::U8(1),
                Value::I8(5),
                Value::F32(f32::from(signed) * 0.5),
            ]
        )
    );
    // The same field with its sign bit clear, and a negative 4-bit rest.
    assert_eq!(
        decoder.decode(&standard(0x20, &[0, 0, 0xF8, 0x0F])),
        record(
            0,
            &[
                Value::U16(0),
                Value::U16(0),
                Value::U16(0),
                Value::I16(0b01_1111_1111),
                Value::U8(0),
                Value::I8(-1),
                Value::F32(255.5),
            ]
        )
    );
}

#[test]
fn a_scaled_32_bit_count_can_keep_its_raw_integer_beside_it() {
    let mut decoder = decoder(
        r#"
        [[message]]
        capability = "bus.encoder"
        id = 0x30
        length = 4
        fields = [
          { name = "turns", byte = 0, type = "u32", endian = "little", scale = 0.25 },
          { name = "count", byte = 0, type = "u32", endian = "little" },
        ]
        "#,
    );
    let count = 16_777_217u32;
    assert_eq!(
        decoder.decode(&standard(0x30, &count.to_le_bytes())),
        record(0, &[Value::F32(4_194_304.), Value::U32(count)])
    );
}

#[test]
fn a_wrong_length_never_decodes_partially() {
    let mut decoder = decoder(FEEDBACK);
    for len in [0, 7] {
        assert_eq!(
            decoder.decode(&standard(0x123, &[0x1f; 8][..len])),
            Some(Decoded::LengthMismatch {
                signals: 0..1,
                actual: len
            })
        );
    }
    let longer = Frame::fd(CanId::Standard(0x123), &[0; 12], false, false).unwrap();
    assert_eq!(
        decoder.decode(&longer),
        Some(Decoded::LengthMismatch {
            signals: 0..1,
            actual: 12
        })
    );
    // An FD frame of the right length decodes like a Classic one.
    let fd = Frame::fd(CanId::Standard(0x123), &[0; 8], false, false).unwrap();
    assert!(matches!(decoder.decode(&fd), Some(Decoded::Record { .. })));
    assert_eq!(
        decoder.stats(),
        DecodeStats {
            records: 1,
            length_mismatches: 3,
            unknown_selectors: 0
        }
    );
}

const MULTIPLEXED: &str = r#"
[[message]]
id = 0x40
length = 4
selector = { byte = 0, type = "u8", bit = 4, bits = 4 }

[[message.case]]
value = 1
capability = "bus.pack.voltage"
fields = [{ name = "millivolts", byte = 2, type = "u16", endian = "big" }]

[[message.case]]
value = 2
capability = "bus.pack.current"
fields = [
  { name = "amps", byte = 2, type = "i16", endian = "big", scale = 0.01, unit = "A" },
  { name = "cell", byte = 0, type = "u8", bit = 0, bits = 4 },
]

[[message]]
capability = "bus.after"
id = 0x41
length = 1
fields = [{ name = "value", byte = 0, type = "u8" }]
"#;

#[test]
fn a_selector_picks_the_signal_of_a_multiplexed_message() {
    let mut decoder = decoder(MULTIPLEXED);
    let names: Vec<_> = decoder
        .signals()
        .iter()
        .map(|s| s.capability.as_str())
        .collect();
    assert_eq!(names, ["bus.pack.voltage", "bus.pack.current", "bus.after"]);
    assert_eq!(
        decoder.decode(&standard(0x40, &[0x10, 0, 0x0E, 0x74])),
        record(0, &[Value::U16(3700)])
    );
    assert_eq!(
        decoder.decode(&standard(0x40, &[0x2B, 0, 0xFF, 0x38])),
        record(1, &[Value::F32(-2.), Value::U8(11)])
    );
    assert_eq!(
        decoder.decode(&standard(0x41, &[7])),
        record(2, &[Value::U8(7)])
    );
    // A selector value without a case is counted. It is no gap of a known case.
    assert_eq!(decoder.decode(&standard(0x40, &[0x30, 0, 0, 0])), None);
    // A wrong length cannot be attributed to one case.
    assert_eq!(
        decoder.decode(&standard(0x40, &[0x10, 0, 0])),
        Some(Decoded::LengthMismatch {
            signals: 0..2,
            actual: 3
        })
    );
    assert_eq!(
        decoder.stats(),
        DecodeStats {
            records: 3,
            length_mismatches: 1,
            unknown_selectors: 1
        }
    );
}

#[test]
fn a_description_keeps_its_source_and_hash() {
    let description = Description::parse(FEEDBACK).unwrap();
    assert_eq!(description.source(), FEEDBACK);
    let hex: String = description
        .sha256()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(hex.len(), 64);
    assert_ne!(
        description.sha256(),
        Description::parse(&format!("{FEEDBACK}\n"))
            .unwrap()
            .sha256()
    );
    // SHA-256 of the empty file, which describes nothing.
    let empty = Description::parse("").unwrap();
    assert!(empty.messages().is_empty());
    assert_eq!(
        empty
            .sha256()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>(),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}

#[test]
fn invalid_descriptions_are_rejected() {
    let field = r#"{ name = "a", byte = 0, type = "u8" }"#;
    let message = |body: &str| format!("[[message]]\n{body}\n");
    let plain = |head: &str, fields: &str| {
        message(&format!(
            "capability = \"bus.x\"\n{head}\nfields = [{fields}]"
        ))
    };
    let invalid = [
        // Identifiers and lengths.
        plain("id = 0x800\nlength = 1", field),
        plain("id = 0x20000000\nextended = true\nlength = 1", field),
        plain("id = -1\nlength = 1", field),
        plain("id = 1\nlength = 9", field),
        plain("id = 1\nlength = 65", field),
        plain("id = 1\nlength = 1\nperiod_ms = 0", field),
        // Fields outside the message or their type.
        plain(
            "id = 1\nlength = 1",
            r#"{ name = "a", byte = 1, type = "u8" }"#,
        ),
        plain(
            "id = 1\nlength = 2",
            r#"{ name = "a", byte = 1, type = "u16", endian = "big" }"#,
        ),
        plain(
            "id = 1\nlength = 2",
            r#"{ name = "a", byte = 0, type = "u16" }"#,
        ),
        plain(
            "id = 1\nlength = 1",
            r#"{ name = "a", byte = 0, type = "u8", bit = 8 }"#,
        ),
        plain(
            "id = 1\nlength = 1",
            r#"{ name = "a", byte = 0, type = "u8", bit = 4, bits = 5 }"#,
        ),
        plain(
            "id = 1\nlength = 1",
            r#"{ name = "a", byte = 0, type = "u8", bits = 0 }"#,
        ),
        // Types, names, scales and units.
        plain(
            "id = 1\nlength = 8",
            r#"{ name = "a", byte = 0, type = "i64", endian = "big" }"#,
        ),
        plain(
            "id = 1\nlength = 4",
            r#"{ name = "a", byte = 0, type = "f32", endian = "big" }"#,
        ),
        plain(
            "id = 1\nlength = 2",
            r#"{ name = "a", byte = 0, type = "u16", endian = "middle" }"#,
        ),
        plain(
            "id = 1\nlength = 1",
            r#"{ name = "", byte = 0, type = "u8" }"#,
        ),
        plain(
            "id = 1\nlength = 1",
            r#"{ name = "a.b", byte = 0, type = "u8" }"#,
        ),
        plain("id = 1\nlength = 1", &format!("{field}, {field}")),
        plain("id = 1\nlength = 1", ""),
        plain(
            "id = 1\nlength = 1",
            r#"{ name = "a", byte = 0, type = "u8", scale = 0.0 }"#,
        ),
        plain(
            "id = 1\nlength = 1",
            r#"{ name = "a", byte = 0, type = "u8", scale = inf }"#,
        ),
        plain(
            "id = 1\nlength = 1",
            r#"{ name = "a", byte = 0, type = "u8", unit = "" }"#,
        ),
        plain(
            "id = 1\nlength = 1",
            r#"{ name = "a", byte = 0, type = "u8", offset = 1 }"#,
        ),
        // Capability IDs.
        message(&format!(
            "capability = \"bus..x\"\nid = 1\nlength = 1\nfields = [{field}]"
        )),
        message(&format!(
            "capability = \"bus x\"\nid = 1\nlength = 1\nfields = [{field}]"
        )),
        message(&format!(
            "capability = \"\"\nid = 1\nlength = 1\nfields = [{field}]"
        )),
        // Duplicates within one file.
        plain("id = 1\nlength = 1", field) + &plain("id = 1\nlength = 1", field),
        plain("id = 1\nlength = 1", field) + &plain("id = 2\nlength = 1", field),
        // A message is either plain or multiplexed.
        message("id = 1\nlength = 1"),
        message("id = 1\nlength = 1\ncapability = \"bus.x\""),
        message(&format!(
            "id = 1\nlength = 1\ncapability = \"bus.x\"\nfields = [{field}]\nselector = {{ byte = 0, type = \"u8\" }}"
        )),
        message("id = 1\nlength = 1\nselector = { byte = 0, type = \"u8\" }"),
        message("id = 1\nlength = 1\nselector = { byte = 0, type = \"i8\" }")
            + &format!("[[message.case]]\nvalue = 1\ncapability = \"bus.x\"\nfields = [{field}]\n"),
        message("id = 1\nlength = 1\nselector = { byte = 0, type = \"u8\", bits = 2 }")
            + &format!("[[message.case]]\nvalue = 4\ncapability = \"bus.x\"\nfields = [{field}]\n"),
        message("id = 1\nlength = 1\nselector = { byte = 0, type = \"u8\" }")
            + &format!("[[message.case]]\nvalue = 1\ncapability = \"bus.x\"\nfields = [{field}]\n")
            + &format!("[[message.case]]\nvalue = 1\ncapability = \"bus.y\"\nfields = [{field}]\n"),
        // Unknown keys and syntax.
        plain("id = 1\nlength = 1\nlenght = 1", field),
        "[[mesage]]\n".into(),
        "[[message]\n".into(),
    ];
    for source in &invalid {
        assert!(Description::parse(source).is_err(), "accepted:\n{source}");
    }
    // The valid neighbor of those cases.
    Description::parse(&plain("id = 1\nlength = 1", field)).unwrap();

    assert_eq!(
        Description::parse(&" ".repeat(256 * 1024 + 1)),
        Err(DescriptionError::TooLarge)
    );
}

#[test]
fn descriptions_combine_unless_they_overlap() {
    let first = Description::parse(FEEDBACK).unwrap();
    let second = Description::parse(MULTIPLEXED).unwrap();
    let both = Decoder::new(&[first.clone(), second.clone()]).unwrap();
    assert_eq!(both.signals().len(), 4);
    assert_eq!(Decoder::new(&[]).unwrap().signals().len(), 0);

    let same_id = Description::parse(
        "[[message]]\ncapability = \"bus.other\"\nid = 0x123\nlength = 1\nfields = [{ name = \"a\", byte = 0, type = \"u8\" }]\n",
    )
    .unwrap();
    assert!(Decoder::new(&[first.clone(), same_id]).is_err());
    let same_capability = Description::parse(
        "[[message]]\ncapability = \"bus.after\"\nid = 0x500\nlength = 1\nfields = [{ name = \"a\", byte = 0, type = \"u8\" }]\n",
    )
    .unwrap();
    assert!(Decoder::new(&[second, same_capability]).is_err());
    assert!(Decoder::new(&vec![first; MAX_DESCRIPTIONS + 1]).is_err());
}
