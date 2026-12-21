use std::{borrow::Cow, collections::HashMap};

use gimli::{self as g, AttributeValue as A, Operation};
use object::{Object, ObjectSection};

use super::{
    Error, Language, MAX_DEPTH, MAX_ENTRIES, MAX_FILE, MAX_NAME, Names, Problem, Symbol, SymbolId,
};

type Reader<'a> = g::EndianSlice<'a, g::RunTimeEndian>;
pub(super) type Key = usize;

/// An integer constant before its declared type settles sign and width.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Constant {
    Signed(i64),
    Unsigned(u64),
    /// Fixed-size form and its width in bytes.
    Fixed(u64, u32),
}

#[derive(Debug)]
pub(super) struct Node {
    pub tag: g::DwTag,
    pub name: Option<Vec<u8>>,
    pub ty: Option<Key>,
    pub children: Vec<Key>,
    pub size: Option<u64>,
    pub encoding: Option<g::DwAte>,
    pub offset: Option<u64>,
    pub stride: Option<u64>,
    pub count: Option<u64>,
    /// Enumerator value or variant tag.
    pub constant: Option<Constant>,
    pub variant_part: Option<Key>,
    pub discriminant: Option<Key>,
    pub unsupported: bool,
    parent: Option<Key>,
    pub(super) language: Option<Language>,
    linkage: Option<Vec<u8>>,
    file: Option<String>,
    line: Option<u64>,
    declaration: bool,
    references: [Option<Key>; 2],
    location: Option<Result<u64, Problem>>,
}

#[derive(Default)]
pub(super) struct DebugInfo {
    pub nodes: HashMap<Key, Node>,
    variables: Vec<Key>,
    unit_starts: Vec<Key>,
    remaining: usize,
}

fn key(unit: &g::Unit<Reader>, offset: g::UnitOffset) -> Result<Key, Error> {
    if offset.0 >= unit.header.length_including_self() {
        return Err(Error::Malformed("reference outside compilation unit"));
    }
    Ok(offset
        .to_debug_info_offset(&unit.header)
        .ok_or(Error::Malformed("invalid unit offset"))?
        .0)
}

fn reference(unit: &g::Unit<Reader>, value: A<Reader>) -> Option<Key> {
    match value {
        A::UnitRef(offset) => key(unit, offset).ok(),
        A::DebugInfoRef(offset) => Some(offset.0),
        _ => None,
    }
}

fn operation<'a>(
    unit: &g::Unit<Reader<'a>>,
    value: A<Reader<'a>>,
) -> Option<Operation<Reader<'a>>> {
    // Return only operand values. Never execute a target expression.
    let mut ops = value.exprloc_value()?.operations(unit.encoding());
    let op = ops.next().ok()??;
    if ops.next().ok()?.is_some() {
        return None;
    }
    Some(op)
}

impl Node {
    fn read<'a>(
        dwarf: &g::Dwarf<Reader<'a>>,
        unit: &g::Unit<Reader<'a>>,
        entry: &g::DebuggingInformationEntry<Reader<'a>>,
        parent: Option<Key>,
        language: Option<Language>,
        remaining: &mut usize,
    ) -> Result<Self, Error> {
        let tag = entry.tag();
        let attr = |name| entry.attr_value(name);
        let mut string = |value| -> Result<Vec<u8>, Error> {
            let bytes = dwarf.attr_string(unit, value)?.slice();
            if bytes.len() > MAX_NAME {
                return Err(Error::Limit);
            }
            charge(remaining, bytes.len())?;
            Ok(bytes.to_vec())
        };
        let number = |name| attr(name).and_then(|v| v.udata_value());
        let ty = attr(g::DW_AT_type);
        let mut node = Node {
            tag,
            parent,
            language,
            name: attr(g::DW_AT_name).map(&mut string).transpose()?,
            ty: ty.and_then(|v| reference(unit, v)),
            size: number(g::DW_AT_byte_size),
            encoding: match attr(g::DW_AT_encoding) {
                Some(A::Encoding(e)) => Some(e),
                _ => None,
            },
            stride: number(g::DW_AT_byte_stride),
            declaration: matches!(attr(g::DW_AT_declaration), Some(A::Flag(true))),
            unsupported: [
                g::DW_AT_bit_size,
                g::DW_AT_bit_offset,
                g::DW_AT_data_bit_offset,
                g::DW_AT_bit_stride,
                g::DW_AT_endianity,
                g::DW_AT_data_location,
                g::DW_AT_ordering,
            ]
            .iter()
            .any(|&name| attr(name).is_some())
                || [g::DW_AT_byte_size, g::DW_AT_byte_stride]
                    .iter()
                    .any(|&name| attr(name).is_some() && number(name).is_none()),
            children: Vec::new(),
            offset: None,
            count: None,
            constant: None,
            variant_part: None,
            discriminant: None,
            linkage: None,
            file: None,
            line: None,
            references: [None; 2],
            location: None,
        };
        if ty.is_some() && node.ty.is_none() {
            node.unsupported = true;
        }
        if matches!(tag, g::DW_TAG_member | g::DW_TAG_variable) {
            node.linkage = attr(g::DW_AT_linkage_name)
                .or_else(|| attr(g::DW_AT_MIPS_linkage_name))
                .map(&mut string)
                .transpose()?;
            node.line = number(g::DW_AT_decl_line);
            if let Some(A::FileIndex(index)) = attr(g::DW_AT_decl_file)
                && let Some(file) = unit
                    .line_program
                    .as_ref()
                    .and_then(|p| p.header().file(index))
            {
                node.file = Some(super::escaped(&string(file.path_name())?));
            }
        }
        if matches!(
            tag,
            g::DW_TAG_member
                | g::DW_TAG_variable
                | g::DW_TAG_subprogram
                | g::DW_TAG_inlined_subroutine
        ) {
            for (slot, name) in node
                .references
                .iter_mut()
                .zip([g::DW_AT_specification, g::DW_AT_abstract_origin])
            {
                if let Some(value) = attr(name) {
                    *slot = reference(unit, value);
                    node.unsupported |= slot.is_none();
                }
            }
        }
        match tag {
            g::DW_TAG_variable => {
                node.location = attr(g::DW_AT_location).map(|val| match operation(unit, val) {
                    Some(Operation::Address { address }) => Ok(address),
                    Some(Operation::AddressIndex { index }) => dwarf
                        .address(unit, index)
                        .map_err(|_| Problem::DynamicLocation),
                    _ => Err(Problem::DynamicLocation),
                });
            }
            g::DW_TAG_member => {
                node.offset = number(g::DW_AT_data_member_location).or_else(|| {
                    match operation(unit, attr(g::DW_AT_data_member_location)?)? {
                        Operation::PlusConstant { value } => Some(value),
                        _ => None,
                    }
                });
            }
            g::DW_TAG_subrange_type => {
                if attr(g::DW_AT_lower_bound).is_none() || number(g::DW_AT_lower_bound) == Some(0) {
                    node.count = if attr(g::DW_AT_count).is_some() {
                        number(g::DW_AT_count)
                    } else {
                        number(g::DW_AT_upper_bound).and_then(|v| v.checked_add(1))
                    };
                }
            }
            g::DW_TAG_enumerator | g::DW_TAG_variant => {
                let name = if tag == g::DW_TAG_variant {
                    // Tag ranges have no single value to report.
                    node.unsupported |= attr(g::DW_AT_discr_list).is_some();
                    g::DW_AT_discr_value
                } else {
                    g::DW_AT_const_value
                };
                if let Some(value) = attr(name) {
                    node.constant = match value {
                        A::Data1(v) => Some(Constant::Fixed(v.into(), 1)),
                        A::Data2(v) => Some(Constant::Fixed(v.into(), 2)),
                        A::Data4(v) => Some(Constant::Fixed(v.into(), 4)),
                        A::Data8(v) => Some(Constant::Fixed(v, 8)),
                        A::Udata(v) => Some(Constant::Unsigned(v)),
                        A::Sdata(v) => Some(Constant::Signed(v)),
                        _ => None,
                    };
                    node.unsupported |= node.constant.is_none();
                }
            }
            g::DW_TAG_variant_part => {
                if let Some(value) = attr(g::DW_AT_discr) {
                    node.discriminant = reference(unit, value);
                    node.unsupported |= node.discriminant.is_none();
                }
            }
            g::DW_TAG_pointer_type => {
                node.size.get_or_insert(unit.encoding().address_size.into());
            }
            _ => {}
        }
        Ok(node)
    }
}

impl DebugInfo {
    pub fn load(file: &object::File) -> Result<Self, Error> {
        let mut remaining = MAX_FILE;
        let sections = g::DwarfSections::load(|id| -> Result<_, Error> {
            let Some(section) = file.section_by_name(id.name()) else {
                return Ok(Cow::Borrowed(&[][..]));
            };
            let data = section.compressed_data()?;
            remaining = remaining
                .checked_sub(data.uncompressed_size)
                .ok_or(Error::Limit)?;
            Ok(data.decompress()?)
        })?;
        let endian = if file.is_little_endian() {
            g::RunTimeEndian::Little
        } else {
            g::RunTimeEndian::Big
        };
        let dwarf = sections.borrow(|bytes| Reader::new(bytes, endian));
        let mut info = Self {
            remaining: MAX_FILE as usize,
            ..Default::default()
        };
        let mut units = dwarf.units();
        let mut entries = 0;
        while let Some(header) = units.next()? {
            let unit = dwarf.unit(header)?;
            let mut ancestors = Vec::new();
            let mut language = None;
            let mut cursor = unit.entries();
            while let Some(entry) = cursor.next_dfs()? {
                entries += 1;
                let depth = entry.depth() as usize;
                if depth > MAX_DEPTH || entries > MAX_ENTRIES {
                    return Err(Error::Limit);
                }
                if depth > ancestors.len() {
                    return Err(Error::Malformed("invalid DIE depth"));
                }
                ancestors.truncate(depth);
                let parent = ancestors.last().copied();
                let id = key(&unit, entry.offset())?;
                ancestors.push(id);
                if depth == 0 {
                    info.unit_starts.push(id);
                }
                let attr = |name| entry.attr_value(name);
                if depth == 0
                    && let Some(A::Language(lang)) = attr(g::DW_AT_language)
                {
                    language = Some(lang.into());
                }
                let tag = entry.tag();
                if !matches!(
                    tag,
                    g::DW_TAG_variable
                        | g::DW_TAG_namespace
                        | g::DW_TAG_module
                        | g::DW_TAG_subprogram
                        | g::DW_TAG_inlined_subroutine
                        | g::DW_TAG_lexical_block
                        | g::DW_TAG_structure_type
                        | g::DW_TAG_class_type
                        | g::DW_TAG_union_type
                        | g::DW_TAG_member
                        | g::DW_TAG_base_type
                        | g::DW_TAG_enumeration_type
                        | g::DW_TAG_const_type
                        | g::DW_TAG_volatile_type
                        | g::DW_TAG_restrict_type
                        | g::DW_TAG_typedef
                        | g::DW_TAG_pointer_type
                        | g::DW_TAG_array_type
                        | g::DW_TAG_subrange_type
                        | g::DW_TAG_variant_part
                        | g::DW_TAG_variant
                        | g::DW_TAG_enumerator
                ) {
                    continue;
                }
                let mut node =
                    Node::read(&dwarf, &unit, entry, parent, language, &mut info.remaining)?;
                if tag == g::DW_TAG_variable && !node.declaration {
                    info.variables.push(id);
                }
                if let Some(parent) = parent.and_then(|id| info.nodes.get_mut(&id)) {
                    // DWARF permits an omitted member location for a union. Never
                    // treat a present but dynamic location as an implicit zero.
                    if parent.tag == g::DW_TAG_union_type
                        && tag == g::DW_TAG_member
                        && attr(g::DW_AT_data_member_location).is_none()
                    {
                        node.offset = Some(0);
                    }
                    match tag {
                        // The stored tag is not one of the variants beside it.
                        g::DW_TAG_member if parent.tag == g::DW_TAG_variant_part => {}
                        g::DW_TAG_member if !node.declaration => parent.children.push(id),
                        g::DW_TAG_subrange_type => parent.children.push(id),
                        g::DW_TAG_enumerator | g::DW_TAG_variant => parent.children.push(id),
                        g::DW_TAG_variant_part => {
                            parent.unsupported |= parent.variant_part.replace(id).is_some();
                        }
                        _ => {}
                    }
                }
                info.nodes.insert(id, node);
            }
        }
        Ok(info)
    }

    pub fn unit(&self, key: Key) -> usize {
        self.unit_starts.partition_point(|&start| start <= key)
    }

    // Out-of-line methods and inlined functions can inherit both the
    // function name and its enclosing class or namespace from another DIE.
    fn collect_scopes(
        &self,
        mut parent: Option<Key>,
        names: &mut Names,
        budget: &mut usize,
    ) -> Result<bool, Error> {
        let mut local = false;
        let mut seen = Vec::new();
        while let Some(key) = parent {
            let Some(scope) = self.nodes.get(&key) else {
                break;
            };
            if seen.len() >= MAX_DEPTH || seen.contains(&key) {
                return Err(Error::Malformed("cyclic scope reference"));
            }
            seen.push(key);
            let function = matches!(
                scope.tag,
                g::DW_TAG_subprogram | g::DW_TAG_inlined_subroutine
            );
            local |= function || scope.tag == g::DW_TAG_lexical_block;
            if function
                && scope.name.is_none()
                && let Some(&origin) = scope.references.iter().flatten().next()
            {
                parent = Some(origin);
                continue;
            }
            let name = match scope.name.as_deref() {
                Some(name) => Some(name),
                None if scope.tag == g::DW_TAG_namespace => {
                    Some(b"(anonymous namespace)".as_slice())
                }
                None if function => Some(b"<unknown function>".as_slice()),
                _ => None,
            };
            if let Some(name) = name {
                charge(budget, name.len())?;
                names.scopes.push(name.to_vec());
            }
            parent = scope.parent;
        }
        if local && names.scopes.is_empty() {
            names.scopes.push(b"<unknown function>".to_vec());
        }
        names.local = local;
        Ok(local)
    }

    /// Collect attributes after all units have been read, including forward references.
    pub fn roots(&self, fingerprint: [u8; 32]) -> Result<Vec<Symbol>, Error> {
        let mut roots = Vec::new();
        let mut budget = self.remaining;
        for &id in &self.variables {
            let mut pending = vec![id];
            let mut seen = Vec::new();
            let mut names = Names::default();
            let (mut file, mut line, mut ty, mut location, mut problem) =
                (None, None, None, None, None);
            let mut local = false;
            while let Some(key) = pending.pop() {
                if seen.len() >= MAX_DEPTH || seen.contains(&key) {
                    problem = Some(Problem::Conflict);
                    break;
                }
                seen.push(key);
                let Some(node) = self
                    .nodes
                    .get(&key)
                    .filter(|n| matches!(n.tag, g::DW_TAG_variable | g::DW_TAG_member))
                else {
                    problem = Some(Problem::Conflict);
                    break;
                };
                if node.unsupported
                    || (node.language.is_some()
                        && names.language.is_some()
                        && node.language != names.language)
                {
                    problem = Some(Problem::Conflict);
                }
                names.language = names.language.or(node.language);
                if names.source.is_none() && node.name.is_some() {
                    charge(&mut budget, node.name.as_ref().map_or(0, Vec::len))?;
                    names.source.clone_from(&node.name);
                    local = self.collect_scopes(node.parent, &mut names, &mut budget)?;
                    names.scopes.reverse();
                }
                if names.linkage.is_none()
                    && let Some(linkage) = &node.linkage
                {
                    charge(&mut budget, linkage.len())?;
                    names.linkage = Some(linkage.clone());
                }
                if file.is_none()
                    && let Some(path) = &node.file
                {
                    charge(&mut budget, path.len())?;
                    file = Some(path.clone());
                }
                line = line.or(node.line);
                ty = ty.or(node.ty);
                if !node.declaration {
                    location = location.or(node.location);
                }
                pending.extend(node.references.iter().rev().flatten());
            }
            if (local && !matches!(location, Some(Ok(_))))
                || (names.source.is_none() && names.linkage.is_none())
            {
                continue;
            }
            let address = match location {
                Some(Ok(address)) => Some(address),
                _ => {
                    problem.get_or_insert(Problem::DynamicLocation);
                    None
                }
            };
            roots.push(Symbol {
                id: SymbolId::debug(fingerprint, id),
                names,
                file,
                line,
                ty,
                address,
                problem,
                section: None,
                size: None,
            });
        }
        Ok(roots)
    }
}

fn charge(budget: &mut usize, amount: usize) -> Result<(), Error> {
    *budget = budget.checked_sub(amount).ok_or(Error::Limit)?;
    Ok(())
}

impl DebugInfo {
    /// Coalesced storage can have one description per compilation unit.
    /// Compare the type graph, including every field and bound, without
    /// expanding arrays or following pointers in target memory.
    pub fn equivalent(&self, left: Option<Key>, right: Option<Key>) -> bool {
        let (Some(left), Some(right)) = (left, right) else {
            return false;
        };
        let mut stack = vec![(left, right)];
        let mut seen = std::collections::HashSet::new();
        while let Some((a, b)) = stack.pop() {
            if !seen.insert((a, b)) {
                continue;
            }
            let (Some(a), Some(b)) = (self.nodes.get(&a), self.nodes.get(&b)) else {
                return false;
            };
            if a.unsupported
                || b.unsupported
                || a.tag != b.tag
                || a.name != b.name
                || a.size != b.size
                || a.encoding != b.encoding
                || a.offset != b.offset
                || a.stride != b.stride
                || a.count != b.count
                || a.constant != b.constant
                || a.children.len() != b.children.len()
                || seen.len() + stack.len() + a.children.len() > 4096
            {
                return false;
            }
            for pair in [
                (a.ty, b.ty),
                (a.variant_part, b.variant_part),
                (a.discriminant, b.discriminant),
            ] {
                match pair {
                    (Some(x), Some(y)) => stack.push((x, y)),
                    (None, None) => {}
                    _ => return false,
                }
            }
            stack.extend(a.children.iter().copied().zip(b.children.iter().copied()));
        }
        true
    }
}
