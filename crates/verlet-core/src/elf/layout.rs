use super::{
    ElfIndex, Error, Language, MAX_DEPTH, Problem, Symbol, SymbolId, SymbolQuery,
    dwarf::{DebugInfo, Key, Node},
    escaped,
    tags::{Alternative, Guard, TAG, Tag, unguarded},
};
use crate::{MemoryGuard, MemoryRead, MemoryType, Selector};
use gimli as g;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Float,
    Signed,
    Unsigned,
    Bool,
    /// Named integer tags without payloads.
    Enum {
        signed: bool,
    },
    Pointer,
    Record,
    Union,
    /// A record whose stored tag selects one of several payloads.
    Variants,
    Array,
    Other,
}

#[derive(Debug, Clone)]
pub struct TypeInfo {
    pub name: String,
    pub encoding: Encoding,
    pub size: Option<u64>,
    pub count: Option<u64>,
    pub stride: Option<u64>,
}

impl TypeInfo {
    /// The native scalar representation, when a single transfer suffices.
    pub fn memory_type(&self) -> Option<MemoryType> {
        Some(match (self.encoding, self.size?) {
            (Encoding::Float, 4) => MemoryType::F32,
            (Encoding::Signed | Encoding::Enum { signed: true }, 1) => MemoryType::I8,
            (Encoding::Signed | Encoding::Enum { signed: true }, 2) => MemoryType::I16,
            (Encoding::Signed | Encoding::Enum { signed: true }, 4) => MemoryType::I32,
            (Encoding::Unsigned | Encoding::Enum { signed: false }, 1) => MemoryType::U8,
            (Encoding::Unsigned | Encoding::Enum { signed: false }, 2) => MemoryType::U16,
            (Encoding::Unsigned | Encoding::Enum { signed: false }, 4) => MemoryType::U32,
            (Encoding::Bool, 1) => MemoryType::Bool,
            _ => return None,
        })
    }
}

impl super::Artifact {
    fn check_image(&self) -> Result<(), Problem> {
        if self.machine != super::Machine::Arm
            || self.address_bits != 32
            || !self.little_endian
            || !self.executable
        {
            return Err(Problem::UnsupportedImage);
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct FieldInfo {
    pub name: String,
    pub offset: Option<u64>,
    pub ty: Option<TypeInfo>,
}

#[derive(Debug)]
pub struct Inspection {
    /// Browser path with recognized storage layers elided. Never a lookup key.
    pub display_path: String,
    pub address: Option<u64>,
    pub ty: Option<TypeInfo>,
    pub fields: Vec<FieldInfo>,
    /// Zero-based selector positions that explicitly chose a union member.
    pub union_steps: Vec<usize>,
    /// Tags of the selected enum, or of the variants chosen by a selected [`TAG`].
    /// A summary omits the variants of a data-carrying enum.
    pub alternatives: Vec<Alternative>,
    /// Conditions for the selected bytes to hold a live payload, outermost first.
    pub guards: Vec<Guard>,
    /// The reason an ARM memory read is unavailable, before chip RAM checks.
    pub problem: Option<Problem>,
}

impl Inspection {
    /// Build a read with all the conditions that select this scalar.
    ///
    /// # Errors
    /// Returns the inspection problem for an unsupported selection.
    pub fn memory_read(&self) -> Result<MemoryRead, Problem> {
        if let Some(problem) = self.problem {
            return Err(problem);
        }
        let ty = self
            .ty
            .as_ref()
            .and_then(TypeInfo::memory_type)
            .ok_or(Problem::UnsupportedType)?;
        let mut read = MemoryRead::at(self.address.ok_or(Problem::DynamicLocation)?, ty);
        for guard in &self.guards {
            read = read
                .guarded_by(MemoryGuard {
                    address: guard.address.ok_or(Problem::DynamicLocation)?,
                    ty: guard.ty.memory_type().ok_or(Problem::GuardedPayload)?,
                    tag: guard.variant.tag.clone(),
                })
                .map_err(|_| Problem::GuardedPayload)?;
        }
        Ok(read)
    }
}

/// A scalar derived from a checked sequence of offsets in this snapshot.
#[derive(Debug)]
pub struct ResolvedLeaf<'a> {
    artifact: &'a super::Artifact,
    id: SymbolId,
    address: u64,
    ty: TypeInfo,
    binding_problem: Option<Problem>,
    union_steps: Vec<usize>,
}

impl ResolvedLeaf<'_> {
    pub fn artifact(&self) -> &super::Artifact {
        self.artifact
    }
    pub fn id(&self) -> SymbolId {
        self.id
    }
    pub fn address(&self) -> u64 {
        self.address
    }
    pub fn ty(&self) -> &TypeInfo {
        &self.ty
    }
    /// These selectors reinterpret shared storage. The active member is unknown.
    pub fn union_steps(&self) -> &[usize] {
        &self.union_steps
    }
    /// Plan a direct read using the selected DWARF representation.
    pub fn memory_read(&self) -> Result<MemoryRead, Error> {
        if let Some(p) = self.binding_problem {
            return Err(p.into());
        }
        Ok(MemoryRead::at(
            self.address,
            self.ty.memory_type().ok_or(Problem::UnsupportedType)?,
        ))
    }

    pub fn f32_address(&self) -> Result<u64, Error> {
        let read = self.memory_read()?;
        if read.ty != MemoryType::F32 {
            return Err(Problem::UnsupportedType.into());
        }
        Ok(read.address)
    }
}

struct Selection {
    display_member: String,
    offset: u64,
    key: Key,
    ty: TypeInfo,
    union_steps: Vec<usize>,
    interprets_union: bool,
    alternatives: Result<Vec<Alternative>, Problem>,
    /// Tag offsets are relative to the root and become addresses later.
    guards: Vec<(u64, Guard)>,
}

/// One checked field step, before its extent is known.
struct Step<'a> {
    field: &'a Node,
    variant: Option<(Alternative, u64, TypeInfo)>,
    alternatives: Option<Vec<Alternative>>,
}

fn append_step(text: &mut String, step: &Selector) {
    match step {
        Selector::Field(name) => {
            text.push('.');
            text.push_str(&escaped(name.as_bytes()));
        }
        Selector::Index(_) => text.push_str(&step.to_string()),
    }
}

impl Symbol {
    /// Qualified display spelling with every physical field and index retained.
    pub fn full_path(&self, path: &[Selector]) -> String {
        let mut name = self.names.display();
        for step in path {
            append_step(&mut name, step);
        }
        name
    }
}

impl DebugInfo {
    pub(super) fn underlying(&self, mut key: Key) -> Result<&Node, Problem> {
        for _ in 0..MAX_DEPTH {
            let node = self.nodes.get(&key).ok_or(Problem::Untyped)?;
            if node.unsupported {
                return Err(Problem::UnsupportedType);
            }
            match node.tag {
                g::DW_TAG_typedef
                | g::DW_TAG_volatile_type
                | g::DW_TAG_const_type
                | g::DW_TAG_restrict_type => {
                    key = node.ty.ok_or(Problem::Untyped)?;
                }
                _ => return Ok(node),
            }
        }
        Err(Problem::Conflict)
    }

    pub fn layout(&self, key: Key) -> Result<TypeInfo, Problem> {
        self.describe(key, 0)
    }

    pub(super) fn describe(&self, key: Key, depth: usize) -> Result<TypeInfo, Problem> {
        if depth >= MAX_DEPTH {
            return Err(Problem::Conflict);
        }
        let node = self.underlying(key)?;
        let mut size = node.size;
        let mut count = None;
        let mut stride = None;
        let mut name = node.name.as_deref().map(escaped);
        let encoding = match node.tag {
            g::DW_TAG_base_type => match node.encoding {
                Some(g::DW_ATE_float) => Encoding::Float,
                Some(g::DW_ATE_signed | g::DW_ATE_signed_char) => Encoding::Signed,
                Some(g::DW_ATE_unsigned | g::DW_ATE_unsigned_char) => Encoding::Unsigned,
                Some(g::DW_ATE_boolean) => Encoding::Bool,
                _ => Encoding::Other,
            },
            g::DW_TAG_enumeration_type => {
                let tag = self.describe(node.ty.ok_or(Problem::Untyped)?, depth + 1)?;
                if size.is_some() && size != tag.size {
                    return Err(Problem::Conflict);
                }
                size = tag.size;
                name.get_or_insert_with(|| "enum".into());
                match tag.encoding {
                    Encoding::Signed => Encoding::Enum { signed: true },
                    Encoding::Unsigned | Encoding::Bool => Encoding::Enum { signed: false },
                    _ => Encoding::Other,
                }
            }
            g::DW_TAG_structure_type | g::DW_TAG_class_type if node.variant_part.is_some() => {
                Encoding::Variants
            }
            g::DW_TAG_structure_type | g::DW_TAG_class_type => Encoding::Record,
            g::DW_TAG_union_type => Encoding::Union,
            g::DW_TAG_pointer_type => Encoding::Pointer,
            g::DW_TAG_array_type => {
                let [bound] = node.children.as_slice() else {
                    return Err(Problem::UnsupportedType);
                };
                let bound = &self.nodes[bound];
                if bound.unsupported {
                    return Err(Problem::UnsupportedType);
                }
                let len = bound.count.ok_or(Problem::UnsupportedType)?;
                let element = self.describe(node.ty.ok_or(Problem::Untyped)?, depth + 1)?;
                let width = element.size.ok_or(Problem::UnsupportedType)?;
                let step = node.stride.or(bound.stride).unwrap_or(width);
                if step < width
                    || width == 0
                    || (node.stride.is_some()
                        && bound.stride.is_some()
                        && node.stride != bound.stride)
                {
                    return Err(Problem::Conflict);
                }
                let bytes = step.checked_mul(len).ok_or(Problem::Overflow)?;
                if size.is_some_and(|s| s != bytes) {
                    return Err(Problem::Conflict);
                }
                size = Some(bytes);
                count = Some(len);
                stride = Some(step);
                name = Some(format!("[{}; {len}]", element.name));
                Encoding::Array
            }
            _ => Encoding::Other,
        };
        Ok(TypeInfo {
            name: name.unwrap_or_else(|| format!("{encoding:?}")),
            encoding,
            size,
            count,
            stride,
        })
    }

    // Recognize storage wrappers only after checking the actual member extent.
    // Never skip a step during resolution, including a MaybeUninit union arm.
    fn storage_layer(
        &self,
        node: &Node,
        ty: &TypeInfo,
        field: &str,
        offset: u64,
        child: &TypeInfo,
    ) -> bool {
        if node.language != Some(Language::Rust) || child.size == Some(0) {
            return false;
        }
        let kind = ty.name.split('<').next().unwrap_or_default();
        let sibling = |name: &[u8]| {
            node.children
                .iter()
                .map(|k| &self.nodes[k])
                .find(|f| f.name.as_deref() == Some(name) && !f.unsupported)
                .and_then(|f| f.ty)
                .and_then(|k| self.underlying(k).ok())
        };
        if field == "val"
            && ty.encoding == Encoding::Record
            && node.children.len() == 2
            && child.name.starts_with("UnsafeCell<")
        {
            let flag = match kind {
                "ConstStaticCell" => sibling(b"taken"),
                "StaticCell" => sibling(b"used"),
                _ => None,
            };
            return flag.is_some_and(|f| {
                f.size == Some(1)
                    && matches!(f.name.as_deref(), Some(b"AtomicBool" | b"Atomic<bool>"))
            });
        }
        if offset != 0 || ty.size != child.size {
            return false;
        }
        if ty.encoding == Encoding::Union {
            return kind == "MaybeUninit"
                && field == "value"
                && node.children.len() == 2
                && child.name.starts_with("ManuallyDrop<")
                && sibling(b"uninit").is_some_and(|t| t.size == Some(0));
        }
        if ty.encoding != Encoding::Record {
            return false;
        }
        match field {
            // Rust newtypes may also carry a zero-sized unit marker.
            "__0" if !ty.name.starts_with('(') => {
                node.children.len() == 1
                    || (node.children.len() == 2
                        && sibling(b"__1").is_some_and(|t| {
                            t.size == Some(0)
                                && t.name
                                    .as_deref()
                                    .is_some_and(|n| n.starts_with(b"PhantomData<"))
                        }))
            }
            "value" => {
                node.children.len() == 1 && matches!(kind, "UnsafeCell" | "ManuallyDrop" | "Cell")
            }
            "v" => {
                node.children.len() == 1
                    && child.name.starts_with("UnsafeCell<")
                    && matches!(
                        kind,
                        "Atomic"
                            | "AtomicBool"
                            | "AtomicU8"
                            | "AtomicU16"
                            | "AtomicU32"
                            | "AtomicUsize"
                            | "AtomicI8"
                            | "AtomicI16"
                            | "AtomicI32"
                            | "AtomicIsize"
                    )
            }
            _ => false,
        }
    }

    fn field(&self, node: &Node, name: &str) -> Result<Step<'_>, Problem> {
        let variants = node
            .variant_part
            .map(|_| self.variants(node, 0))
            .transpose()?;
        let mut found = node
            .children
            .iter()
            .map(|key| &self.nodes[key])
            .filter(|field| field.name.as_deref() == Some(name.as_bytes()))
            .map(|field| Step {
                field,
                variant: None,
                alternatives: None,
            })
            .collect::<Vec<_>>();
        if let Some(variants) = variants {
            if name == TAG
                && let Some((field, _)) = variants.tag
            {
                found.push(Step {
                    field,
                    variant: None,
                    alternatives: Some(variants.alternatives()),
                });
            }
            for arm in &variants.arms {
                if arm.member.name.as_deref() != Some(name.as_bytes()) {
                    continue;
                }
                let variant = match &variants.tag {
                    // A sole variant is always active.
                    Some((tag, ty)) if arm.alternative.tag != Tag::Except(Vec::new()) => Some((
                        arm.alternative.clone(),
                        tag.offset.ok_or(Problem::UnsupportedType)?,
                        ty.clone(),
                    )),
                    _ => None,
                };
                found.push(Step {
                    field: arm.member,
                    variant,
                    alternatives: None,
                });
            }
        }
        if found.len() > 1 {
            return Err(Problem::Conflict);
        }
        let step = found.pop().ok_or(Problem::InvalidMember)?;
        if step.field.unsupported {
            return Err(Problem::UnsupportedType);
        }
        Ok(step)
    }

    // Expand logical fields without enumerating an array or trusting display labels.
    // The regular physical walk still verifies every offset, type and extent.
    pub(super) fn direct_path(
        &self,
        mut key: Key,
        logical: &[Selector],
    ) -> Result<Vec<Selector>, Problem> {
        let mut path = Vec::new();
        let mut steps = logical.iter();
        // Only StaticCell.val -> UnsafeCell.value -> MaybeUninit.value may cross a union.
        let mut cell_union = None;
        loop {
            let node = self.underlying(key)?;
            let ty = self.layout(key)?;
            if ty.memory_type().is_some() && !matches!(ty.encoding, Encoding::Enum { .. }) {
                return if steps.next().is_none() {
                    Ok(path)
                } else {
                    Err(Problem::InvalidMember)
                };
            }
            if path.len() == MAX_DEPTH {
                return Err(Problem::InvalidMember);
            }
            if matches!(ty.encoding, Encoding::Record | Encoding::Union) && node.children.len() <= 2
            {
                let mut layer = None;
                for child in &node.children {
                    let field = &self.nodes[child];
                    let (Some(name), Some(k), Some(offset)) = (&field.name, field.ty, field.offset)
                    else {
                        continue;
                    };
                    let Ok(name) = std::str::from_utf8(name) else {
                        continue;
                    };
                    if field.unsupported || !matches!(name, "val" | "value" | "v" | "__0") {
                        continue;
                    }
                    if let Ok(inner) = self.layout(k)
                        && self.storage_layer(node, &ty, name, offset, &inner)
                        && layer.replace((name, k)).is_some()
                    {
                        return Err(Problem::Conflict);
                    }
                }
                if let Some((name, child)) = layer {
                    if ty.encoding == Encoding::Union && cell_union != Some(path.len()) {
                        return Err(Problem::UnsupportedType);
                    }
                    if name == "val" && ty.name.starts_with("StaticCell<") {
                        cell_union = Some(path.len() + 2);
                    }
                    path.push(Selector::Field(name.into()));
                    key = child;
                    continue;
                }
            }
            let step = steps.next().ok_or(Problem::MemberRequired)?;
            key = match (ty.encoding, step) {
                (Encoding::Record, Selector::Field(name)) => self.field(node, name)?.field.ty,
                (Encoding::Array, Selector::Index(_)) => node.ty,
                _ => return Err(Problem::InvalidMember),
            }
            .ok_or(Problem::Untyped)?;
            path.push(step.clone());
        }
    }

    fn walk(&self, mut key: Key, path: &[Selector]) -> Result<Selection, Problem> {
        if path.len() > MAX_DEPTH {
            return Err(Problem::InvalidMember);
        }
        let mut offset = 0u64;
        let mut ty = self.layout(key)?;
        let mut union_steps = Vec::new();
        let mut interprets_union = false;
        let mut display_member = String::new();
        let mut guards = Vec::new();
        let mut tags = None;
        for (position, step) in path.iter().enumerate() {
            let node = self.underlying(key)?;
            tags = None;
            let (next, relative) = match step {
                Selector::Field(name)
                    if matches!(
                        ty.encoding,
                        Encoding::Record | Encoding::Union | Encoding::Variants
                    ) =>
                {
                    if ty.encoding == Encoding::Union {
                        union_steps.push(position);
                    }
                    let found = self.field(node, name)?;
                    tags = found.alternatives;
                    if let Some((variant, tag_offset, ty)) = found.variant {
                        guards.push((
                            offset.checked_add(tag_offset).ok_or(Problem::Overflow)?,
                            Guard {
                                step: position,
                                variant,
                                address: None,
                                ty,
                            },
                        ));
                    }
                    (
                        found.field.ty,
                        found.field.offset.ok_or(Problem::UnsupportedType)?,
                    )
                }
                Selector::Index(i) if ty.encoding == Encoding::Array => {
                    let index = *i as u64;
                    if index >= ty.count.ok_or(Problem::UnsupportedType)? {
                        return Err(Problem::InvalidMember);
                    }
                    (
                        node.ty,
                        ty.stride
                            .ok_or(Problem::UnsupportedType)?
                            .checked_mul(index)
                            .ok_or(Problem::Overflow)?,
                    )
                }
                _ => return Err(Problem::InvalidMember),
            };
            key = next.ok_or(Problem::Untyped)?;
            let child = self.layout(key)?;
            let end = relative
                .checked_add(child.size.ok_or(Problem::UnsupportedType)?)
                .ok_or(Problem::Overflow)?;
            if end > ty.size.ok_or(Problem::UnsupportedType)? {
                return Err(Problem::Conflict);
            }
            offset = offset.checked_add(relative).ok_or(Problem::Overflow)?;
            if !matches!(step, Selector::Field(name) if self.storage_layer(node, &ty, name, relative, &child))
            {
                interprets_union |= ty.encoding == Encoding::Union;
                append_step(&mut display_member, step);
            }
            ty = child;
        }
        let alternatives = match tags {
            Some(tags) => Ok(tags),
            None => self.alternatives(key, &ty),
        };
        Ok(Selection {
            display_member,
            offset,
            key,
            ty,
            union_steps,
            interprets_union,
            alternatives,
            guards,
        })
    }
}

impl ElfIndex {
    /// Describe a root without expanding record members.
    pub fn summary(&self, id: SymbolId) -> Result<Inspection, Error> {
        self.describe(id, &[], false)
    }

    /// Summarize a physical path without expanding its children.
    ///
    /// # Errors
    /// Returns the same path and identity errors as [`Self::inspect`].
    pub fn member_summary(&self, id: SymbolId, path: &[Selector]) -> Result<Inspection, Error> {
        self.describe(id, path, false)
    }

    /// Inspect a physical path and its immediate children, even for non-readable types.
    pub fn inspect(&self, id: SymbolId, path: &[Selector]) -> Result<Inspection, Error> {
        self.describe(id, path, true)
    }

    fn describe(&self, id: SymbolId, path: &[Selector], expand: bool) -> Result<Inspection, Error> {
        let root = self.resolve(SymbolQuery::Id(id))?;
        let layout = root
            .ty
            .ok_or(Problem::Untyped)
            .and_then(|k| self.debug.walk(k, path));
        let Selection {
            display_member,
            offset,
            key,
            ty,
            union_steps,
            alternatives,
            guards,
            ..
        } = match layout {
            Ok(walk) => walk,
            Err(p) if path.is_empty() => {
                return Ok(Inspection {
                    display_path: root.names.display_root(),
                    address: root.address,
                    ty: None,
                    fields: vec![],
                    union_steps: Vec::new(),
                    alternatives: Vec::new(),
                    guards: Vec::new(),
                    problem: Some(root.problem.unwrap_or(p)),
                });
            }
            Err(p) => return Err(p.into()),
        };
        let address = root
            .address
            .map(|a| a.checked_add(offset).ok_or(Problem::Overflow))
            .transpose()?;
        let (alternatives, tag_problem) = match alternatives {
            // A summary leaves variants to inspection, along with their tag type.
            Ok(_) if !expand && ty.encoding == Encoding::Variants => (Vec::new(), None),
            Ok(alternatives) => (alternatives, None),
            // Missing names do not invalidate a known integer representation.
            Err(_) if matches!(ty.encoding, Encoding::Enum { .. }) => (Vec::new(), None),
            Err(p) => (Vec::new(), Some(p)),
        };
        let guards = guards
            .into_iter()
            .map(|(offset, guard)| {
                let address = root
                    .address
                    .map(|a| a.checked_add(offset).ok_or(Problem::Overflow))
                    .transpose()?;
                Ok(Guard { address, ..guard })
            })
            .collect::<Result<Vec<_>, Problem>>()?;
        let mut fields = Vec::new();
        if expand
            && matches!(
                ty.encoding,
                Encoding::Record | Encoding::Union | Encoding::Variants
            )
        {
            let node = self.debug.underlying(key)?;
            if node.children.len() > 4096 {
                return Err(Error::Limit);
            }
            let mut members: Vec<_> = node.children.iter().map(|k| &self.debug.nodes[k]).collect();
            if ty.encoding == Encoding::Variants
                && let Ok(variants) = self.debug.variants(node, 0)
            {
                if let Some((tag, ty)) = variants.tag {
                    fields.push(FieldInfo {
                        name: TAG.into(),
                        offset: tag.offset,
                        ty: Some(ty),
                    });
                }
                members.extend(variants.arms.iter().map(|arm| arm.member));
            }
            for field in members {
                fields.push(FieldInfo {
                    name: field.name.as_deref().map(escaped).unwrap_or_default(),
                    offset: field.offset,
                    ty: field
                        .ty
                        .filter(|_| !field.unsupported)
                        .and_then(|k| self.debug.layout(k).ok()),
                });
            }
        }
        let problem = root.problem.or(tag_problem).or_else(|| {
            if matches!(
                ty.encoding,
                Encoding::Record | Encoding::Union | Encoding::Variants | Encoding::Array
            ) {
                Some(Problem::MemberRequired)
            } else if guards.len() > crate::memory::MAX_GUARDS
                || guards.iter().any(|g| {
                    let Some(width) = g.ty.memory_type().map(MemoryType::width) else {
                        return true;
                    };
                    g.address
                        .is_none_or(|a| a > u64::from(u32::MAX) || !a.is_multiple_of(width))
                })
            {
                Some(Problem::GuardedPayload)
            } else {
                let Some(ty) = ty.memory_type() else {
                    return Some(Problem::UnsupportedType);
                };
                if let Err(p) = self.artifact.check_image() {
                    Some(p)
                } else if address.is_none_or(|a| a > (1u64 << 32) - ty.width()) {
                    Some(Problem::Overflow)
                } else if !address?.is_multiple_of(ty.width()) {
                    Some(Problem::Unaligned)
                } else {
                    None
                }
            }
        });
        Ok(Inspection {
            display_path: root.names.display_root() + &display_member,
            address,
            ty: Some(ty),
            fields,
            union_steps,
            alternatives,
            guards,
            problem,
        })
    }

    /// Resolve one declaration for a mixed memory layout. An explicit type
    /// interprets the selected storage, including untyped linker objects.
    /// Apply any user offsets and pointer steps before chip validation.
    ///
    /// # Errors
    /// Rejects mismatched builds, invalid storage and invalid member paths.
    /// Without an explicit type the selected leaf must be directly readable.
    /// An explicit type cannot select a variant payload guarded by a tag.
    pub fn resolve_read(
        &self,
        id: SymbolId,
        path: &[Selector],
        running_build_id: Option<&[u8]>,
        as_type: Option<MemoryType>,
    ) -> Result<MemoryRead, Error> {
        self.artifact.check_build_id(running_build_id)?;
        let Some(ty) = as_type else {
            return Ok(self.describe(id, path, false)?.memory_read()?);
        };
        self.artifact.check_image()?;
        let info = self.describe(id, path, false)?;
        unguarded(&info.guards)?;
        match info.problem {
            None
            | Some(
                Problem::MemberRequired
                | Problem::UnsupportedType
                | Problem::Unaligned
                | Problem::Untyped,
            ) => {}
            Some(p) => return Err(p.into()),
        }
        let root = self.resolve(SymbolQuery::Id(id))?;
        if root.section.is_none() {
            return Err(Problem::OutsideStorage.into());
        }
        Ok(MemoryRead::at(
            info.address.ok_or(Problem::DynamicLocation)?,
            ty,
        ))
    }

    /// Infer a direct debugger edit from an explicit scalar selection.
    /// This checks the ELF, not whether the running program accepts edits.
    ///
    /// # Errors
    /// Rejects mirrors, overlapping union interpretations, enum tags, guarded fields and unsupported storage.
    pub fn resolve_edit(&self, id: SymbolId, path: &[Selector]) -> Result<MemoryRead, Error> {
        let leaf = self.resolve_leaf(id, path)?;
        let root = self.resolve(SymbolQuery::Id(id))?;
        if root
            .names
            .linkage
            .iter()
            .chain(&root.names.debug_linkage)
            .any(|n| n.starts_with(b"verlet."))
            || (!leaf.union_steps().is_empty()
                && self
                    .debug
                    .walk(root.ty.ok_or(Problem::Untyped)?, path)?
                    .interprets_union)
            || matches!(leaf.ty().encoding, Encoding::Enum { .. })
            || path
                .iter()
                .any(|s| matches!(s, Selector::Field(name) if name == TAG))
        {
            return Err(Error::Malformed(
                "select a direct scalar outside SDK mirrors, tags and unions",
            ));
        }
        leaf.memory_read()
    }

    pub fn resolve_leaf(&self, id: SymbolId, path: &[Selector]) -> Result<ResolvedLeaf<'_>, Error> {
        let info = self.describe(id, path, false)?;
        unguarded(&info.guards)?;
        if let Some(p) = info.problem
            && !matches!(
                p,
                Problem::UnsupportedType | Problem::UnsupportedImage | Problem::Unaligned
            )
        {
            return Err(p.into());
        }
        let ty = info.ty.ok_or(Problem::UnsupportedType)?;
        if !matches!(
            ty.encoding,
            Encoding::Float
                | Encoding::Signed
                | Encoding::Unsigned
                | Encoding::Bool
                | Encoding::Enum { .. }
        ) || ty.size.is_none_or(|s| s == 0)
        {
            return Err(Problem::UnsupportedType.into());
        }
        Ok(ResolvedLeaf {
            artifact: &self.artifact,
            id,
            address: info.address.ok_or(Problem::DynamicLocation)?,
            ty,
            binding_problem: info.problem,
            union_steps: info.union_steps,
        })
    }
}
