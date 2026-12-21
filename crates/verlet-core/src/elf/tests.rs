use super::*;
use crate::Selector::{Field, Index};
use object::{ObjectSection, ObjectSymbol};

const IMAGE: &[u8] = include_bytes!("../../tests/fixtures/elf/app.elf");

fn index() -> ElfIndex {
    ElfIndex::from_bytes(IMAGE).unwrap()
}

fn id(index: &ElfIndex, name: &str) -> SymbolId {
    index.resolve(SymbolQuery::Qualified(name)).unwrap().id
}

fn field(s: &str) -> crate::Selector {
    Field(s.into())
}

fn replace(bytes: &mut [u8], old: &[u8], new: &[u8]) {
    assert_eq!(old.len(), new.len());
    let pos = bytes.windows(old.len()).position(|b| b == old).unwrap();
    bytes[pos..pos + old.len()].copy_from_slice(new);
}

fn hide_symtab(image: &mut [u8]) {
    // Mark the ELF32 symbol table inactive while preserving the DWARF.
    let file = object::File::parse(&*image).unwrap();
    let symtab = file.section_by_name(".symtab").unwrap().index().0;
    let headers = u32::from_le_bytes(image[32..36].try_into().unwrap()) as usize;
    let kind = headers + 40 * symtab + 4;
    image[kind..kind + 4].copy_from_slice(&1u32.to_le_bytes());
}

fn section(name: &str) -> usize {
    object::File::parse(IMAGE)
        .unwrap()
        .section_by_name(name)
        .unwrap()
        .file_range()
        .unwrap()
        .0 as usize
}

#[test]
fn static_definitions_keep_linker_and_source_identities() {
    let i = index();
    let cpp = i
        .resolve(SymbolQuery::Qualified("drive::Loop<float, 4>::state"))
        .unwrap();
    assert_eq!(cpp.names.language, Some(Language::Cpp));
    assert_eq!(cpp.file.as_deref(), Some("control.cpp"));
    assert_eq!(cpp.line, Some(3));
    assert_eq!(
        i.resolve_leaf(cpp.id, &[]).unwrap().f32_address().unwrap(),
        0x24000018
    );
    assert_eq!(i.search("LoopIfLi4").next().unwrap().id, cpp.id);
    assert_eq!(i.search("::state").count(), 1);
    assert!(i.resolve(SymbolQuery::Qualified("state")).is_err());
    assert!(i.search("sample").next().is_none());
    for name in ["app::LEGACY", "app::control::GIMBAL"] {
        let root = i.resolve(SymbolQuery::Qualified(name)).unwrap();
        assert_eq!(root.names.display(), name);
        let full = root.names.demangled.as_deref().unwrap();
        assert_ne!(full, name);
        assert_eq!(i.resolve(SymbolQuery::Qualified(full)).unwrap().id, root.id);
        assert_eq!(
            i.resolve(SymbolQuery::Linkage(root.names.linkage.as_deref().unwrap()))
                .unwrap()
                .id,
            root.id
        );
    }
    let exported = i.resolve(SymbolQuery::Linkage(b"C_COUNTER")).unwrap();
    assert_eq!(exported.names.display(), "app::control::C_COUNTER");
    assert_eq!(exported.section.as_deref(), Some(".bss"));
    assert_eq!(
        i.resolve_leaf(exported.id, &[]).unwrap().ty().encoding,
        Encoding::Unsigned
    );
    assert_eq!(
        i.resolve_leaf(id(&i, "count"), &[]).unwrap().ty().encoding,
        Encoding::Signed
    );
    let alias = id(&i, "alias");
    assert_eq!(
        i.resolve_leaf(alias, &[]).unwrap_err().code(),
        "missing_debug_info"
    );
    assert_eq!(
        i.summary(alias).unwrap().address,
        i.summary(id(&i, "reading")).unwrap().address
    );
}

#[test]
fn physical_steps_check_each_extent_and_do_not_follow_pointers() {
    let i = index();
    let root = id(&i, "app::control::GIMBAL");
    let info = i.inspect(root, &[]).unwrap();
    assert_eq!(info.address, Some(0x24000000));
    assert_eq!(info.fields[0].ty.as_ref().unwrap().count, Some(2));
    assert_eq!(
        info.fields[1].ty.as_ref().unwrap().encoding,
        Encoding::Pointer
    );
    let motor = field("motors");
    let word = i
        .resolve_leaf(root, &[motor.clone(), Index(1), field("current")])
        .unwrap();
    assert_eq!(word.f32_address().unwrap(), 0x2400000c);
    for path in [
        vec![motor.clone(), Index(2)],
        vec![motor, Index(usize::MAX)],
        vec![field("ptr")],
        vec![field("ptr"), field("current")],
        vec![field("current")],
    ] {
        assert!(i.resolve_leaf(root, &path).is_err());
    }
    let rust = id(&i, "app::STATE");
    assert_eq!(
        i.resolve_leaf(rust, &[field("gain")]).unwrap().address(),
        i.summary(rust).unwrap().address.unwrap()
    );

    assert!(i.resolve_leaf(id(&i, "flags"), &[field("flag")]).is_err());
    assert!(
        i.resolve_leaf(id(&i, "flags"), &[field("current")])
            .unwrap()
            .f32_address()
            .is_ok()
    );
    assert_eq!(
        i.resolve_leaf(id(&i, "packed"), &[field("gain")])
            .unwrap()
            .f32_address()
            .unwrap_err()
            .code(),
        "unaligned"
    );
    assert!(
        i.resolve_leaf(id(&i, "history"), &[Index(2)])
            .unwrap()
            .f32_address()
            .is_ok()
    );
}

#[test]
fn ambiguous_locals_require_an_exact_identity_and_ids_expire_with_the_file() {
    let i = index();
    let Error::Ambiguous(candidates) = i.resolve(SymbolQuery::Qualified("duplicate")).unwrap_err()
    else {
        panic!()
    };
    assert_eq!(candidates.len(), 2);
    assert_ne!(candidates[0].location, candidates[1].location);
    let chosen = candidates[0].id;
    assert_eq!(
        i.resolve(SymbolQuery::Id(chosen.to_string().parse().unwrap()))
            .unwrap()
            .id,
        chosen
    );
    let mut changed = IMAGE.to_vec();
    changed.push(0);
    let next = ElfIndex::from_bytes(&changed).unwrap();
    assert_eq!(
        next.resolve_leaf(chosen, &[]).unwrap_err().code(),
        "stale_symbol"
    );
    assert_eq!(
        i.artifact().check_build_id(None).unwrap(),
        Match::Unverified
    );
    assert_eq!(
        i.artifact()
            .check_build_id(i.artifact().build_id.as_deref())
            .unwrap(),
        Match::Verified
    );
    assert_eq!(
        i.artifact()
            .check_build_id(Some(b"wrong"))
            .unwrap_err()
            .code(),
        "artifact_mismatch"
    );
}

#[test]
fn stripped_debug_ambiguous_manglings_and_invalid_bytes_stay_browsable() {
    let mut stripped = IMAGE.to_vec();
    replace(&mut stripped, b".debug_info\0", b".other_info\0");
    let strings = section(".strtab");
    replace(&mut stripped[strings..], b"alias\0", b"a\xff\nxz\0");
    let i = ElfIndex::from_bytes(&stripped).unwrap();
    let bad = i.resolve(SymbolQuery::Linkage(b"a\xff\nxz")).unwrap();
    assert_eq!(bad.names.display(), r"a\xff\nxz");
    assert!(
        i.resolve(SymbolQuery::Qualified(&bad.names.display()))
            .is_err()
    );
    assert_eq!(i.summary(bad.id).unwrap().problem, Some(Problem::Untyped));
    let legacy = i
        .resolve(SymbolQuery::Linkage(b"_ZN3app6LEGACY17h0123456789abcdefE"))
        .unwrap();
    assert_eq!(legacy.names.concise.as_deref(), Some("app::LEGACY"));
    assert_eq!(
        legacy.names.alternative.as_deref(),
        Some("app::LEGACY::h0123456789abcdef")
    );
    assert_eq!(
        i.resolve(SymbolQuery::Qualified("app::LEGACY"))
            .unwrap_err()
            .code(),
        "ambiguous_symbol"
    );
    assert_eq!(
        i.resolve_leaf(id(&i, "reading"), &[]).unwrap_err().code(),
        "missing_debug_info"
    );

    let mut dwarf_only = IMAGE.to_vec();
    hide_symtab(&mut dwarf_only);
    let i = ElfIndex::from_bytes(&dwarf_only).unwrap();
    assert!(i.search("alias").next().is_none());
    assert_eq!(
        i.resolve_leaf(id(&i, "reading"), &[])
            .unwrap()
            .f32_address()
            .unwrap(),
        0x24000014
    );
}

#[test]
fn corrupt_or_inconsistent_evidence_cannot_create_a_word() {
    for bad in [&[][..], &IMAGE[..48], &IMAGE[..IMAGE.len() - 1]] {
        assert!(ElfIndex::from_bytes(bad).is_err());
    }
    let mut dynamic = IMAGE.to_vec();
    // Replace the Rust DW_OP_addr with a register operation plus trailing bytes.
    replace(
        &mut dynamic[section(".debug_info")..],
        &[5, 3, 0, 0, 0, 0x24],
        &[5, 0x50, 0, 0, 0, 0x24],
    );
    let i = ElfIndex::from_bytes(&dynamic).unwrap();
    assert_eq!(
        i.resolve(SymbolQuery::Qualified("app::control::GIMBAL"))
            .unwrap_err()
            .code(),
        "ambiguous_symbol"
    );
    for candidate in i.search("GIMBAL") {
        assert!(
            i.resolve_leaf(candidate.id, &[field("motors"), Index(1), field("current")])
                .is_err()
        );
    }
    let root = i.search("GIMBAL").find(|r| r.file.is_some()).unwrap();
    assert_eq!(
        i.summary(root.id).unwrap().problem,
        Some(Problem::DynamicLocation)
    );
    let file = object::File::parse(IMAGE).unwrap();
    let symbol = file.symbol_by_name("reading").unwrap();
    let entry = section(".symtab") + 16 * symbol.index().0;
    for (offset, value) in [(4, 0x24000010u32), (8, 8u32)] {
        let mut changed = IMAGE.to_vec();
        changed[entry + offset..entry + offset + 4].copy_from_slice(&value.to_le_bytes());
        let i = ElfIndex::from_bytes(&changed).unwrap();
        let root = i.search("reading").find(|r| r.file.is_some()).unwrap();
        assert_eq!(
            i.resolve_leaf(root.id, &[]).unwrap_err().code(),
            "conflicting_evidence"
        );
    }
    let mut wrong_machine = IMAGE.to_vec();
    wrong_machine[18..20].copy_from_slice(&3u16.to_le_bytes());
    let i = ElfIndex::from_bytes(&wrong_machine).unwrap();
    assert_eq!(
        i.resolve_leaf(id(&i, "reading"), &[])
            .unwrap()
            .f32_address()
            .unwrap_err()
            .code(),
        "unsupported_image"
    );
    assert_eq!(extent(u64::MAX, 4).unwrap_err().code(), "address_overflow");
}

#[test]
fn malformed_type_graphs_stop_at_cycles_and_overflows() {
    let mut i = index();
    let root = i
        .resolve(SymbolQuery::Qualified("app::control::GIMBAL"))
        .unwrap()
        .ty
        .unwrap();
    let motors = i.debug.nodes[&root].children[0];
    let array = i.debug.nodes[&motors].ty.unwrap();
    let bound = i.debug.nodes[&array].children[0];
    i.debug.nodes.get_mut(&bound).unwrap().count = Some(u64::MAX);
    assert_eq!(i.debug.layout(array).unwrap_err(), Problem::Overflow);
    i.debug.nodes.get_mut(&array).unwrap().ty = Some(array);
    assert_eq!(i.debug.layout(array).unwrap_err(), Problem::Conflict);
}

const LINKED: &[u8] = include_bytes!("../../tests/fixtures/elf/linked/linked.elf");

#[test]
fn explicit_union_steps_preserve_the_interpretation_and_physical_extent() {
    let i = index();
    let choice = id(&i, "choice");
    let union = i.inspect(choice, &[]).unwrap();
    assert_eq!(union.ty.unwrap().encoding, Encoding::Union);
    assert_eq!(union.problem, Some(Problem::MemberRequired));
    assert_eq!(union.fields.len(), 2);
    assert!(union.fields.iter().all(|f| f.offset == Some(0)));
    assert_eq!(
        i.resolve_leaf(choice, &[]).unwrap_err().code(),
        "member_required"
    );
    assert!(i.resolve_leaf(choice, &[field("absent")]).is_err());
    let gain = i.resolve_leaf(choice, &[field("gain")]).unwrap();
    let bits = i.resolve_leaf(choice, &[field("bits")]).unwrap();
    assert_eq!(gain.f32_address().unwrap(), bits.address());
    assert_eq!(gain.union_steps(), [0]);
    assert_eq!(bits.ty().encoding, Encoding::Unsigned);
    assert!(bits.f32_address().is_err());
    let cell = id(&i, "app::CELL");
    let path = [field("value"), field("value")];
    let leaf = i.resolve_leaf(cell, &path).unwrap();
    assert_eq!(leaf.union_steps(), [0]);
    assert_eq!(
        Some(leaf.f32_address().unwrap()),
        i.summary(cell).unwrap().address
    );
    assert_eq!(i.inspect(cell, &path).unwrap().union_steps, [0]);
    assert!(i.resolve_leaf(cell, &[field("uninit")]).is_err());
}

#[test]
fn discarded_static_cannot_borrow_vectors_even_when_the_chip_has_ram_at_zero() {
    let i = ElfIndex::from_bytes(LINKED).unwrap();
    assert_eq!(
        i.resolve_leaf(id(&i, "vectors"), &[Index(0)])
            .unwrap()
            .address(),
        0
    );
    let discarded = id(&i, "discarded");
    assert_eq!(i.summary(discarded).unwrap().address, Some(0));
    assert_eq!(
        i.resolve_leaf(discarded, &[]).unwrap_err().code(),
        "outside_storage"
    );

    // Hide the symbol table. Even a complete debug type at a tombstone
    // address cannot establish whether its storage survived linking.
    let mut stripped = LINKED.to_vec();
    hide_symtab(&mut stripped);
    let i = ElfIndex::from_bytes(&stripped).unwrap();
    assert!(i.resolve_leaf(id(&i, "discarded"), &[]).is_err());
    assert!(i.resolve_leaf(id(&i, "vectors"), &[Index(0)]).is_err());
}

#[test]
fn linked_cpp_statics_and_objects_in_executable_data_have_one_definition() {
    let i = ElfIndex::from_bytes(LINKED).unwrap();
    for name in [
        "scale",
        "(anonymous namespace)::bias",
        "drive::trim",
        "drive::Loop<float>::state",
        "drive::gain",
    ] {
        let symbol = i.resolve(SymbolQuery::Qualified(name)).unwrap();
        assert_eq!(symbol.section.as_deref(), Some(".data"));
        assert_eq!(
            i.resolve(SymbolQuery::Linkage(
                symbol.names.linkage.as_deref().unwrap()
            ))
            .unwrap()
            .id,
            symbol.id
        );
        i.resolve_leaf(symbol.id, &[])
            .unwrap()
            .f32_address()
            .unwrap();
    }
    assert_eq!(i.search("filter").count(), 1);
    assert_eq!(i.search("drive::settings").count(), 1);
    i.resolve_leaf(id(&i, "drive::settings"), &[field("kp")])
        .unwrap()
        .f32_address()
        .unwrap();
    assert!(i.resolve(SymbolQuery::Qualified("entry")).is_err());
}

#[test]
fn local_statics_keep_function_scope_even_when_a_global_shares_the_name() {
    for (image, global, local) in [
        (IMAGE, "history_sum", "integrate::history_sum"),
        (LINKED, "state", "filter::state"),
    ] {
        let i = ElfIndex::from_bytes(image).unwrap();
        let a = i.resolve_leaf(id(&i, global), &[]).unwrap();
        let b = i.resolve_leaf(id(&i, local), &[]).unwrap();
        assert_ne!(a.f32_address().unwrap(), b.f32_address().unwrap());
    }
    let i = index();
    assert!(i.resolve(SymbolQuery::Qualified("last")).is_err());
    i.resolve_leaf(id(&i, "Motor::step(float)::last"), &[])
        .unwrap()
        .f32_address()
        .unwrap();
}

#[test]
fn coalescing_refuses_a_different_member_type_even_at_equal_size() {
    let file = object::File::parse(LINKED).unwrap();
    let artifact = ElfIndex::from_bytes(LINKED).unwrap().artifact;
    let mut debug = DebugInfo::load(&file).unwrap();
    let mut roots = debug.roots(artifact.fingerprint).unwrap();
    let defs: Vec<_> = roots
        .iter()
        .filter(|r| r.names.source.as_deref() == Some(b"settings"))
        .collect();
    assert_eq!(defs.len(), 2);
    let mut key = defs[1].ty.unwrap();
    while debug.nodes[&key].children.is_empty() {
        key = debug.nodes[&key].ty.unwrap();
    }
    let members = &debug.nodes[&key].children;
    let first = members[0];
    let other_type = debug.nodes[&members[1]].ty;
    debug.nodes.get_mut(&first).unwrap().ty = other_type;
    storage::reconcile(&file, &artifact, &debug, &mut roots).unwrap();
    let settings: Vec<_> = roots
        .iter()
        .filter(|r| r.names.source.as_deref() == Some(b"settings"))
        .collect();
    assert_eq!(settings.len(), 2);
    assert!(
        settings
            .iter()
            .all(|r| r.problem == Some(Problem::Conflict))
    );
}

#[test]
fn compiler_suffixes_keep_both_exact_spellings_and_never_merge_arbitrary_aliases() {
    let i = index();
    let cell = i.resolve(SymbolQuery::Qualified("app::CELL")).unwrap();
    let raw = cell.names.linkage.as_deref().unwrap();
    let sym = object::File::parse(IMAGE)
        .unwrap()
        .symbol_by_name_bytes(raw)
        .unwrap()
        .index()
        .0;
    // Redirect only the symbol table name into a longer slot in the ELF32
    // string table. DWARF retains its pre-link spelling.
    let slot = i
        .resolve(SymbolQuery::Qualified("app::control::GIMBAL"))
        .unwrap()
        .names
        .linkage
        .as_deref()
        .unwrap();
    let donor = object::File::parse(IMAGE)
        .unwrap()
        .symbol_by_name_bytes(slot)
        .unwrap()
        .index()
        .0;
    let strings = section(".strtab");
    let offset = IMAGE[strings..]
        .windows(slot.len())
        .position(|s| s == slot)
        .unwrap();
    for suffix in [".llvm.42", ".lto_priv.7", ".llvm.x"] {
        let mut image = IMAGE.to_vec();
        // The donor no longer has a name. Do not create a second ELF
        // object with the synthetic name at a different address.
        image[section(".symtab") + 16 * donor + 12] &= 0xf0;
        let linked = [raw, suffix.as_bytes()].concat();
        assert!(linked.len() <= slot.len());
        let name = &mut image[strings + offset..][..=linked.len()];
        name[..linked.len()].copy_from_slice(&linked);
        name[linked.len()] = 0;
        let entry = section(".symtab") + 16 * sym;
        image[entry..entry + 4].copy_from_slice(&(offset as u32).to_le_bytes());
        let i = ElfIndex::from_bytes(&image).unwrap();
        let debug = i.resolve(SymbolQuery::Linkage(raw)).unwrap();
        let actual = i.resolve(SymbolQuery::Linkage(&linked)).unwrap();
        if suffix == ".llvm.x" {
            assert_ne!(debug.id, actual.id);
            assert!(
                i.resolve_leaf(debug.id, &[field("value"), field("value")])
                    .is_err()
            );
        } else {
            assert_eq!(debug.id, actual.id);
            assert_eq!(id(&i, "app::CELL"), actual.id);
            assert_eq!(actual.names.debug_linkage.as_deref(), Some(raw));
            assert_eq!(actual.names.linkage.as_deref(), Some(linked.as_slice()));
        }
    }
}

#[test]
fn exact_types_and_explicit_views_have_distinct_resolution_rules() {
    use crate::MemoryType;
    let i = index();
    for (name, ty) in [
        ("count", MemoryType::I32),
        ("app::control::C_COUNTER", MemoryType::U32),
        ("ready", MemoryType::Bool),
        ("ticks", MemoryType::U16),
        ("delta", MemoryType::I16),
        ("direction", MemoryType::I8),
        ("reading", MemoryType::F32),
    ] {
        let root = id(&i, name);
        assert_eq!(i.summary(root).unwrap().problem, None);
        assert_eq!(i.resolve_read(root, &[], None, None).unwrap().ty, ty);
    }
    let root = id(&i, "app::control::GIMBAL");
    let flags = i
        .resolve_read(
            root,
            &[field("motors"), Index(1), field("flags")],
            None,
            None,
        )
        .unwrap();
    assert_eq!(flags.ty, MemoryType::U8);
    let as_float = Some(MemoryType::F32);
    let alias = id(&i, "alias");
    assert_eq!(
        i.resolve_read(alias, &[], None, as_float).unwrap(),
        i.resolve_read(id(&i, "reading"), &[], None, None).unwrap()
    );
    assert_eq!(
        i.resolve_read(alias, &[], Some(b"wrong"), as_float)
            .unwrap_err()
            .code(),
        "artifact_mismatch"
    );
    assert!(
        i.resolve_read(root, &[field("missing")], None, as_float)
            .is_err()
    );
    let linked = ElfIndex::from_bytes(LINKED).unwrap();
    assert_eq!(
        linked
            .resolve_read(id(&linked, "discarded"), &[], None, as_float)
            .unwrap_err()
            .code(),
        "outside_storage"
    );
}

#[test]
fn browser_collapses_rust_storage_without_changing_physical_steps() {
    let index = index();
    let mount = id(&index, "app::wrappers::MOUNT");
    let rows = index.search_members(Some(mount), "angle").unwrap();
    assert_eq!(Member::labels(&rows), ["yaw.angle", "pitch.angle"]);
    let yaw = &rows[0];
    assert_eq!(yaw.info.display_path, "MOUNT.yaw.angle");
    assert_eq!(
        yaw.root.full_path(&yaw.path),
        "app::wrappers::MOUNT.val.value.yaw.angle.__0"
    );
    let exact = index.resolve_leaf(mount, &yaw.path).unwrap();
    assert_eq!(Some(exact.f32_address().unwrap()), yaw.info.address);
    assert!(
        index
            .resolve_leaf(mount, &[field("yaw"), field("angle")])
            .is_err()
    );
    for term in ["MOUNT.yaw.angle", "MOUNT.val.value.yaw.angle.__0"] {
        let hits = index.search_members(None, term).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, yaw.path);
    }
    let rows = index.search_members(Some(mount), "").unwrap();
    let displays: Vec<_> = rows.iter().map(|r| r.info.display_path.as_str()).collect();
    for name in [
        "MOUNT.taken",
        "MOUNT.yaw.value",
        "MOUNT.pitch.pair.__0",
        "MOUNT.pitch.pair.__1",
    ] {
        assert!(displays.contains(&name), "{name} missing in {displays:?}");
    }
    let steering = id(&index, "app::wrappers::STEERING");
    let rows = index.search_members(Some(steering), "angle").unwrap();
    assert_eq!(rows[0].info.display_path, "STEERING.angle");
    assert_eq!(rows[0].info.union_steps, [2]);
    assert!(index.resolve_edit(steering, &rows[0].path).is_ok());
    assert!(
        index
            .resolve_edit(id(&index, "choice"), &[field("gain")])
            .is_err()
    );
    assert_eq!(
        index
            .resolve_leaf(steering, &rows[0].path)
            .unwrap()
            .union_steps(),
        [2]
    );
    assert!(index.resolve_leaf(steering, &[field("angle")]).is_err());
}

#[test]
fn browsing_keeps_indices_and_disambiguates_definitions_without_binding_by_label() {
    let index = index();
    let motors = index
        .search_members(Some(id(&index, "app::control::GIMBAL")), "current")
        .unwrap();
    assert_eq!(
        Member::labels(&motors),
        ["motors[0].current", "motors[1].current"]
    );
    assert_eq!(motors[1].info.display_path, "GIMBAL.motors[1].current");
    let duplicate = index.search_members(None, "duplicate").unwrap();
    assert_eq!(duplicate.len(), 2);
    let labels = Member::labels(&duplicate);
    assert_ne!(labels[0], labels[1]);
    assert!(matches!(
        index.resolve(SymbolQuery::Qualified("duplicate")),
        Err(Error::Ambiguous(_))
    ));
    let choice = index
        .search_members(Some(id(&index, "choice")), "")
        .unwrap();
    assert_eq!(choice.len(), 2);
    assert!(choice.iter().all(|r| r.info.union_steps == [0]));
}

const ENUMS: &[u8] = include_bytes!("../../tests/fixtures/elf/enums/enums.elf");

fn path(text: &str) -> Vec<crate::Selector> {
    text.split('.').map(field).collect()
}

fn names(info: &Inspection, stored: i128) -> Vec<&str> {
    info.matching(stored).map(|a| a.name.as_str()).collect()
}

#[test]
fn missing_enumerator_constant_preserves_the_integer_read() {
    let mut i = ElfIndex::from_bytes(ENUMS).unwrap();
    let root = id(&i, "mode");
    let mut key = i.resolve(SymbolQuery::Id(root)).unwrap().ty.unwrap();
    while i.debug.nodes[&key].children.is_empty() {
        key = i.debug.nodes[&key].ty.unwrap();
    }
    let first = i.debug.nodes[&key].children[0];
    let entry = i.debug.nodes.get_mut(&first).unwrap();
    assert!(entry.constant.take().is_some());
    assert!(i.inspect(root, &[]).unwrap().alternatives.is_empty());
    assert_eq!(
        i.resolve_read(root, &[], None, None).unwrap().ty,
        crate::MemoryType::U8
    );
}

#[test]
fn fieldless_enums_read_as_their_exact_tag_type() {
    use crate::MemoryType;
    let i = ElfIndex::from_bytes(ENUMS).unwrap();
    for (name, ty, stored, expected) in [
        ("mode", MemoryType::U8, 200, &["MODE_FAULT"][..]),
        ("mode", MemoryType::U8, 1, &["MODE_RUN", "MODE_ACTIVE"]),
        ("fault", MemoryType::I8, -2, &["FAULT_BUS"]),
        ("wide", MemoryType::I32, -1, &["WIDE_LOW"]),
        ("drive::state", MemoryType::I16, -300, &["Stop"]),
        ("drive::limit", MemoryType::U8, 1, &["Hit"]),
        ("commands::MODE", MemoryType::U8, 7, &["Fault"]),
        ("commands::DIRECTION", MemoryType::I8, -1, &["Reverse"]),
        // Unknown tags keep their value and gain no name.
        ("commands::MODE", MemoryType::U8, 4, &[]),
        ("mode", MemoryType::U8, 255, &[]),
    ] {
        let root = id(&i, name);
        assert_eq!(i.resolve_read(root, &[], None, None).unwrap().ty, ty);
        assert_eq!(names(&i.inspect(root, &[]).unwrap(), stored), expected);
    }
    // 64-bit tags are listed exactly but exceed a single scalar read.
    let serial = i.inspect(id(&i, "drive::serial"), &[]).unwrap();
    assert_eq!(names(&serial, u64::MAX.into()), ["Last"]);
    assert_eq!(serial.problem, Some(Problem::UnsupportedType));
    assert!(
        i.resolve_leaf(id(&i, "packed_mode"), &[field("mode")])
            .is_err()
    );
}

#[test]
fn variant_tags_bind_and_payloads_stay_behind_every_guard() {
    use crate::MemoryType;
    let i = ElfIndex::from_bytes(ENUMS).unwrap();
    let setpoint = id(&i, "commands::SETPOINT");
    assert!(i.resolve_edit(setpoint, &path(TAG)).is_err());
    assert_eq!(
        i.resolve_edit(setpoint, &path("Some.__0"))
            .unwrap_err()
            .code(),
        "guarded_payload"
    );
    let tag = i.inspect(setpoint, &path(TAG)).unwrap();
    assert_eq!(names(&tag, 0), ["None"]);
    assert_eq!(names(&tag, 1), ["Some"]);
    assert!(names(&tag, 2).is_empty());
    let read = i.resolve_read(setpoint, &path(TAG), None, None).unwrap();
    assert_eq!(
        (Some(read.address), read.ty),
        (tag.address, MemoryType::U32)
    );
    let some = path("Some.__0");
    let payload = i.inspect(setpoint, &some).unwrap();
    assert_eq!(payload.problem, None);
    assert_eq!(payload.address, tag.address.map(|a| a + 4));
    assert_eq!(payload.guards[0].address, tag.address);
    assert_eq!(payload.guards[0].step, 0);
    assert_eq!(payload.guards[0].variant.tag, Tag::Is(1));
    let read = i.resolve_read(setpoint, &some, None, None).unwrap();
    assert_eq!(read.guard_mode(), Some(crate::GuardMode::BestEffort));
    assert_eq!(read.guards()[0].tag, Tag::Is(1));
    assert!(read.offset(4).is_err());
    assert!(i.resolve_leaf(setpoint, &some).is_err());
    let error = i
        .resolve_read(setpoint, &some, None, Some(MemoryType::F32))
        .unwrap_err();
    assert_eq!(error.code(), "guarded_payload");
    // The enum itself remains available as an explicit view of raw memory.
    assert!(
        i.resolve_read(setpoint, &[], None, Some(MemoryType::U32))
            .is_ok()
    );

    let axis = id(&i, "commands::AXIS");
    let torque = i
        .inspect(axis, &path("command.Torque.__0.Some.__0"))
        .unwrap();
    let steps: Vec<_> = torque.guards.iter().map(|g| g.step).collect();
    assert_eq!(steps, [1, 3]);
    let inner = i.inspect(axis, &path("command.Torque.__0.@tag")).unwrap();
    assert_eq!(inner.guards.len(), 1);
    assert_eq!(torque.guards[1].address, inner.address);
    assert_eq!(inner.problem, None);
    assert_eq!(torque.memory_read().unwrap().guards().len(), 2);
    let nested = i
        .resolve_read(
            id(&i, "commands::NESTED"),
            &path("Some.__0.Some.__0"),
            None,
            None,
        )
        .unwrap();
    assert_eq!(nested.guard_mode(), Some(crate::GuardMode::SingleWord));
    assert_eq!(nested.guards().len(), 2);
    let target = [field("targets"), Index(1), field(TAG)];
    assert_eq!(names(&i.inspect(axis, &target).unwrap(), 0), ["None"]);
    i.resolve_leaf(axis, &target).unwrap();
}

#[test]
fn niche_and_signed_tags_follow_the_debug_description() {
    let i = ElfIndex::from_bytes(ENUMS).unwrap();
    for (name, none) in [
        ("commands::TICKET", 0),
        ("commands::SOURCE", 0),
        ("commands::PENDING", 255),
    ] {
        let root = id(&i, name);
        let info = i.inspect(root, &path(TAG)).unwrap();
        assert_eq!(names(&info, none), ["None"]);
        // The payload owns every other bit pattern.
        assert_eq!(names(&info, 3), ["Some"]);
        i.resolve_leaf(root, &path(TAG)).unwrap();
        assert!(i.resolve_leaf(root, &path("Some.__0")).is_err());
    }
    // A niche payload is the tag's own storage, with its own names.
    let pending = i
        .inspect(id(&i, "commands::PENDING"), &path("Some.__0"))
        .unwrap();
    assert_eq!(pending.address, pending.guards[0].address);
    assert_eq!(names(&pending, 7), ["Fault"]);
    let offset = i.inspect(id(&i, "commands::OFFSET"), &path(TAG)).unwrap();
    assert_eq!(names(&offset, -2), ["Below"]);
    assert_eq!(names(&offset, 300), ["Above"]);
    // Two levels can use separate values of one stored tag.
    let tried = i
        .inspect(id(&i, "commands::TRIED"), &path("Some.__0.@tag"))
        .unwrap();
    assert_eq!(tried.address, tried.guards[0].address);
    // A sole variant needs no tag.
    let only = id(&i, "commands::ONLY");
    i.resolve_leaf(only, &path("One.__0")).unwrap();
    assert!(i.inspect(only, &path(TAG)).is_err());
    // Without a stored tag, two described variants leave the active one unproven.
    let unset = id(&i, "commands::UNSET");
    assert_eq!(
        i.inspect(unset, &[]).unwrap().problem,
        Some(Problem::UnsupportedType)
    );
    assert!(i.resolve_leaf(unset, &path("Ok.__0")).is_err());
}

#[test]
fn wide_or_unaligned_tags_leave_the_payload_inspectable_only() {
    for (size, offset) in [(8, 0), (4, 1)] {
        let mut i = ElfIndex::from_bytes(ENUMS).unwrap();
        let root = id(&i, "commands::SETPOINT");
        let ty = i.resolve(SymbolQuery::Id(root)).unwrap().ty.unwrap();
        let part = i.debug.nodes[&ty].variant_part.unwrap();
        let tag = i.debug.nodes[&part].discriminant.unwrap();
        let integer = i.debug.nodes[&tag].ty.unwrap();
        i.debug.nodes.get_mut(&tag).unwrap().offset = Some(offset);
        i.debug.nodes.get_mut(&integer).unwrap().size = Some(size);
        let field = path("Some.__0");
        let info = i.inspect(root, &field).unwrap();
        assert_eq!(info.guards[0].ty.size, Some(size));
        assert_eq!(info.problem, Some(Problem::GuardedPayload));
        assert!(i.resolve_read(root, &field, None, None).is_err());
    }
}

#[test]
fn inconsistent_variant_evidence_is_refused() {
    let check = |change: &dyn Fn(&mut DebugInfo, Key), expected| {
        let mut i = ElfIndex::from_bytes(ENUMS).unwrap();
        let root = id(&i, "commands::SETPOINT");
        let ty = i.resolve(SymbolQuery::Id(root)).unwrap().ty.unwrap();
        let part = i.debug.nodes[&ty].variant_part.unwrap();
        change(&mut i.debug, part);
        assert_eq!(i.inspect(root, &[]).unwrap().problem, Some(expected));
        assert!(i.resolve_leaf(root, &path(TAG)).is_err());
        assert!(i.search_members(Some(root), "").unwrap().is_empty());
    };
    let first = |debug: &DebugInfo, part: Key| debug.nodes[&part].children[0];
    // Two variants claim one tag.
    check(
        &|debug, part| {
            let arm = first(debug, part);
            debug.nodes.get_mut(&arm).unwrap().constant = Some(dwarf::Constant::Unsigned(1));
        },
        Problem::Conflict,
    );
    // The tag lies outside the enum.
    check(
        &|debug, part| {
            let tag = debug.nodes[&part].discriminant.unwrap();
            debug.nodes.get_mut(&tag).unwrap().offset = Some(8);
        },
        Problem::Conflict,
    );
    // An unread range of tags also makes the default variant unreliable.
    check(
        &|debug, part| {
            let arm = first(debug, part);
            debug.nodes.get_mut(&arm).unwrap().unsupported = true;
        },
        Problem::UnsupportedType,
    );
    check(
        &|debug, part| debug.nodes.get_mut(&part).unwrap().discriminant = None,
        Problem::UnsupportedType,
    );
}

#[test]
fn member_search_finds_tags_by_alternative_name() {
    let i = ElfIndex::from_bytes(ENUMS).unwrap();
    let rows = i.search_members(None, "Velocity").unwrap();
    let displays: Vec<_> = rows.iter().map(|r| r.info.display_path.as_str()).collect();
    assert_eq!(
        displays,
        [
            "AXIS.command.@tag",
            "AXIS.command.Velocity.target",
            "AXIS.command.Velocity.limit"
        ]
    );
    assert_eq!(rows[0].info.problem, None);
    assert_eq!(Member::labels(&rows)[0], "command.@tag");
    let rows = i.search_members(None, "FAULT_BUS").unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].info.display_path, "fault");
}
