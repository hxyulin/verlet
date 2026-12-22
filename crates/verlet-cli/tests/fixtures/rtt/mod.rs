pub fn words() -> Vec<(u64, u32)> {
    // Up 0 contains a defmt frame, up 1 a UTF-8 line. Both cursors start at zero.
    let base = 0x2000_0000;
    let words = [
        u32::from_le_bytes(*b"SEGG"),
        u32::from_le_bytes(*b"ER R"),
        u32::from_le_bytes(*b"TT\0\0"),
        0,
        2,
        0,
        0,
        base + 80,
        8,
        4,
        0,
        0,
        0,
        base + 88,
        8,
        3,
        0,
        0,
        0,
        0,
        u32::from_le_bytes([0, 42, 0x7b, 0]),
        0,
        u32::from_le_bytes(*b"ok\n\0"),
        0,
    ];
    words
        .into_iter()
        .enumerate()
        .map(|(i, w)| (u64::from(base) + i as u64 * 4, w))
        .collect()
}
