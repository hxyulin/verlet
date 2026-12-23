//! Logical values, field selectors and schema-local type references.

use std::fmt;

use crate::{Error, ScalarType, Unit, Value};

/// Scalar input constraints, represented at their original precision.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Limits {
    /// Finite floating point bounds.
    F32(f32, f32),
    /// Exactly one of two distinct finite values, such as a direction sign.
    F32Either(f32, f32),
    /// Unsigned bounds.
    U64(u64, u64),
}

/// Number of elements in an array.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Length {
    /// Exactly this many elements.
    Fixed(usize),
    /// Between zero and this many elements.
    AtMost(usize),
}

impl Length {
    /// Largest valid length.
    pub fn maximum(self) -> usize {
        match self {
            Self::Fixed(n) | Self::AtMost(n) => n,
        }
    }
}

/// A named record member.
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    /// Stable selector within the record.
    pub name: String,
    /// Type, unit and constraints of this member.
    pub value: Descriptor,
}

impl Field {
    /// Describes a field by its schema name.
    pub fn new(name: impl Into<String>, value: Descriptor) -> Self {
        Self {
            name: name.into(),
            value,
        }
    }
}

/// An owned logical type. References are resolved before constructing this tree.
#[derive(Debug, Clone, PartialEq)]
pub enum Type {
    /// One primitive value.
    Scalar(ScalarType),
    /// Opaque acknowledgement of a queued procedure. Encoded as an unsigned 64-bit ID.
    InvocationId,
    /// A record in declaration order.
    Record {
        /// Logical type name.
        name: String,
        /// Members with unique names.
        fields: Vec<Field>,
    },
    /// Homogeneous array.
    Array {
        /// Element descriptor.
        element: Box<Descriptor>,
        /// Declared element count or bound.
        length: Length,
    },
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Scalar(ty) => ty.fmt(f),
            Self::InvocationId => f.write_str("InvocationId"),
            Self::Record { name, .. } => f.write_str(name),
            Self::Array {
                element,
                length: Length::Fixed(n),
            } => write!(f, "[{}; {n}]", element.ty),
            Self::Array {
                element,
                length: Length::AtMost(n),
            } => write!(f, "[{}; <= {n}]", element.ty),
        }
    }
}

/// Type and semantics of one operation input, output or field.
#[derive(Debug, Clone, PartialEq)]
pub struct Descriptor {
    /// Logical type independent of physical storage.
    pub ty: Type,
    /// Optional measurement unit.
    pub unit: Option<Unit>,
    /// Optional scalar input constraints.
    pub limits: Option<Limits>,
    /// Optional names for an integer tag. The scalar remains the sample type.
    pub variants: Option<std::sync::Arc<crate::VariantTable>>,
}

impl Descriptor {
    /// A scalar without a unit or range.
    pub fn scalar(ty: ScalarType) -> Self {
        Self {
            ty: Type::Scalar(ty),
            unit: None,
            limits: None,
            variants: None,
        }
    }

    /// An accepted asynchronous invocation, distinct from its eventual result.
    pub fn invocation_id() -> Self {
        Self {
            ty: Type::InvocationId,
            unit: None,
            limits: None,
            variants: None,
        }
    }

    /// A record whose fields carry their own semantics.
    pub fn record(name: impl Into<String>, fields: Vec<Field>) -> Self {
        Self {
            ty: Type::Record {
                name: name.into(),
                fields,
            },
            unit: None,
            limits: None,
            variants: None,
        }
    }

    /// An array of values described by `element`.
    pub fn array(element: Self, length: Length) -> Self {
        Self {
            ty: Type::Array {
                element: Box::new(element),
                length,
            },
            unit: None,
            limits: None,
            variants: None,
        }
    }

    /// Assigns a unit to a scalar.
    #[must_use]
    pub fn with_unit(mut self, unit: Unit) -> Self {
        self.unit = Some(unit);
        self
    }

    /// Constrains an input value.
    #[must_use]
    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = Some(limits);
        self
    }

    pub(crate) fn validate(&self, depth: usize) -> Result<(), Error> {
        if depth > 64 {
            return Err(Error::InvalidMetadata("schema nesting"));
        }
        if !matches!(self.ty, Type::Scalar(_)) && self.unit.is_some() {
            return Err(Error::InvalidMetadata("unit on a composite value"));
        }
        if let Some(table) = &self.variants
            && self.ty != Type::Scalar(table.ty())
        {
            return Err(Error::InvalidMetadata(
                "variant representation differs from signal",
            ));
        }
        match (&self.ty, self.limits) {
            (_, None) => {}
            (Type::Scalar(ScalarType::F32), Some(Limits::F32(a, b)))
                if a.is_finite() && b.is_finite() && a <= b => {}
            (Type::Scalar(ScalarType::F32), Some(Limits::F32Either(a, b)))
                if a.is_finite() && b.is_finite() && a != b => {}
            (Type::Scalar(ScalarType::U64), Some(Limits::U64(a, b))) if a <= b => {}
            _ => return Err(Error::InvalidMetadata("scalar limits")),
        }
        match &self.ty {
            Type::Record { name, fields } => {
                if name.trim().is_empty() || name.contains(char::is_control) {
                    return Err(Error::InvalidMetadata("record name"));
                }
                let mut names = std::collections::HashSet::new();
                for field in fields {
                    if !valid_field(&field.name) || !names.insert(&field.name) {
                        return Err(Error::InvalidMetadata("record field"));
                    }
                    field.value.validate(depth + 1)?;
                }
            }
            Type::Array { element, .. } => element.validate(depth + 1)?,
            Type::Scalar(_) | Type::InvocationId => {}
        }
        Ok(())
    }

    /// Resolves a selection against this schema without reading the target.
    ///
    /// # Errors
    /// Rejects missing fields, incompatible steps and indices beyond declared bounds.
    pub fn select(&self, path: &[Selector]) -> Result<&Self, Error> {
        let mut current = self;
        for step in path {
            current = match (&current.ty, step) {
                (Type::Record { fields, .. }, Selector::Field(name)) => {
                    &fields
                        .iter()
                        .find(|f| f.name == *name)
                        .ok_or_else(|| Error::InvalidSelection(step.clone()))?
                        .value
                }
                (Type::Array { element, length }, Selector::Index(i)) if *i < length.maximum() => {
                    element
                }
                _ => return Err(Error::InvalidSelection(step.clone())),
            };
        }
        Ok(current)
    }

    /// Whether a value can be round-tripped without conversion. Limits apply
    /// to writes only. Record field order and display names do not affect values.
    pub fn compatible_with(&self, other: &Self) -> bool {
        self.unit == other.unit
            && match (&self.ty, &other.ty) {
                (Type::Record { fields: a, .. }, Type::Record { fields: b, .. }) => {
                    a.len() == b.len()
                        && a.iter().all(|f| {
                            b.iter()
                                .any(|g| f.name == g.name && f.value.compatible_with(&g.value))
                        })
                }
                (
                    Type::Array {
                        element: a,
                        length: al,
                    },
                    Type::Array {
                        element: b,
                        length: bl,
                    },
                ) => al == bl && a.compatible_with(b),
                (a, b) => a == b,
            }
    }

    /// Checks the shape and scalar widths of an observation. Out-of-range readings
    /// remain observable. Input validation also enforces declared limits.
    pub fn accepts(&self, value: &Value) -> bool {
        self.check(value, false)
    }

    /// Checks a proposed input including nested limits.
    pub fn accepts_input(&self, value: &Value) -> bool {
        self.check(value, true)
    }

    fn check(&self, value: &Value, input: bool) -> bool {
        if input && let Some(limits) = self.limits {
            return match (limits, value) {
                (Limits::F32(a, b), Value::F32(v)) => (a..=b).contains(v),
                (Limits::F32Either(a, b), Value::F32(v)) => *v == a || *v == b,
                (Limits::U64(a, b), Value::U64(v)) => (a..=b).contains(v),
                _ => false,
            };
        }
        match (&self.ty, value) {
            (Type::InvocationId, Value::InvocationId(_))
            | (Type::Scalar(ScalarType::U8), Value::U8(_))
            | (Type::Scalar(ScalarType::U16), Value::U16(_))
            | (Type::Scalar(ScalarType::U32), Value::U32(_))
            | (Type::Scalar(ScalarType::I8), Value::I8(_))
            | (Type::Scalar(ScalarType::I16), Value::I16(_))
            | (Type::Scalar(ScalarType::I32), Value::I32(_))
            | (Type::Scalar(ScalarType::Bool), Value::Bool(_))
            | (Type::Scalar(ScalarType::F32), Value::F32(_))
            | (Type::Scalar(ScalarType::U64), Value::U64(_)) => true,
            (Type::Record { fields, .. }, Value::Record(values)) => {
                fields.len() == values.len()
                    && fields
                        .iter()
                        .all(|f| values.get(&f.name).is_some_and(|v| f.value.check(v, input)))
            }
            (Type::Array { element, length }, Value::Array(values)) => {
                let valid = match length {
                    Length::Fixed(n) => values.len() == *n,
                    Length::AtMost(n) => values.len() <= *n,
                };
                valid && values.iter().all(|v| element.check(v, input))
            }
            _ => false,
        }
    }
}

fn valid_field(name: &str) -> bool {
    !name.is_empty()
        && !name.contains(['.', '[', ']'])
        && !name.contains(char::is_control)
        && name.trim() == name
}

/// One step in an operation's result. A capability ID is always supplied separately.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Selector {
    /// Record member by schema name.
    Field(String),
    /// Zero-based array index.
    Index(usize),
}

impl fmt::Display for Selector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Field(name) => f.write_str(name),
            Self::Index(index) => write!(f, "[{index}]"),
        }
    }
}

/// A zero-based index into a single [`Schema`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TypeId(usize);

impl TypeId {
    /// Numeric index for use in a schema or stream descriptor.
    pub fn index(self) -> usize {
        self.0
    }
}

/// A compact table containing only types reachable from the supplied descriptors.
/// Children precede parents. Two uses of a scalar can carry different units.
#[derive(Debug, Default)]
pub struct Schema<'a> {
    types: Vec<&'a Type>,
}

impl<'a> Schema<'a> {
    /// Adds a type and its dependencies once and returns its local index.
    pub fn include(&mut self, ty: &'a Type) -> TypeId {
        if let Some(id) = self.id(ty) {
            return id;
        }
        match ty {
            Type::Record { fields, .. } => {
                for field in fields {
                    self.include(&field.value.ty);
                }
            }
            Type::Array { element, .. } => {
                self.include(&element.ty);
            }
            Type::Scalar(_) | Type::InvocationId => {}
        }
        let id = TypeId(self.types.len());
        self.types.push(ty);
        id
    }

    /// Finds the index of a type already in this table.
    pub fn id(&self, ty: &Type) -> Option<TypeId> {
        self.types.iter().position(|known| *known == ty).map(TypeId)
    }

    /// Definitions in index order.
    pub fn types(&self) -> &[&'a Type] {
        &self.types
    }
}
