//! Linker contract of the bare-metal motor image.
use object::{Object, ObjectSection, ObjectSegment, ObjectSymbol, SectionFlags, elf::SHF_ALLOC};
use verlet_firmware::swd::{BootMailbox, Identity, wire::*};

#[test]
fn the_linker_maps_the_gnu_note_into_flash_and_keeps_metadata_off_device() {
    let image = object::File::parse(&include_bytes!("fixtures/identity.elf")[..]).unwrap();
    let note = image.section_by_name(".note.gnu.build-id").unwrap();
    assert_eq!(note.address() % 4, 0);
    assert!((0x0800_0000..0x0810_0000).contains(&note.address()));
    assert_eq!(note.size(), 36);
    assert_eq!(
        image
            .symbol_by_name("__verlet_build_id_note")
            .unwrap()
            .address(),
        note.address()
    );
    let bytes = note.data().unwrap();
    assert_eq!(&bytes[..16], b"\x04\0\0\0\x14\0\0\0\x03\0\0\0GNU\0");
    assert_eq!(image.build_id().unwrap(), Some(&bytes[16..]));
    assert!(image.segments().any(|segment| {
        segment.data_range(note.address(), note.size()).unwrap() == Some(bytes)
    }));

    let declarations = image.section_by_name(".verlet").unwrap();
    let SectionFlags::Elf { sh_flags, .. } = declarations.flags() else {
        unreachable!()
    };
    assert!(!sh_flags.contains(SHF_ALLOC));
    let rows = std::str::from_utf8(declarations.data().unwrap()).unwrap();
    assert_eq!(rows.lines().count(), 2);
    for row in rows.lines() {
        let row: serde_json::Value = serde_json::from_str(row).unwrap();
        assert_eq!(row["v"], 3);
        assert_eq!(row["swd"], SYMBOL_V2);
    }

    for (name, size) in [
        (IDENTITY_SYMBOL, size_of::<Identity>()),
        (SYMBOL_V2, size_of::<BootMailbox>()),
    ] {
        let symbol = image.symbol_by_name(name).unwrap();
        assert_eq!(symbol.size(), size as u64);
        assert_eq!(symbol.address() % 4, 0);
        assert!((0x2000_0000..0x2002_0000).contains(&symbol.address()));
    }
    assert!(image.symbol_by_name(SYMBOL).is_none());
}
