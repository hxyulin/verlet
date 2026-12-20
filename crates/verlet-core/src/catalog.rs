//! Offline declarations and the runtime subset derived from them.

use crate::{Capability, CapabilityId, Descriptor, Error, Operation, Schema};

/// The type contract of one operation. A write returns an acknowledgement.
/// A subscription describes one sample, independent of delivery rate.
#[derive(Debug, Clone, PartialEq)]
pub enum Signature {
    /// One result.
    Read(Descriptor),
    /// One stream of typed observations.
    Subscribe(Descriptor),
    /// A complete proposed value.
    Write(Descriptor),
    /// Procedure arguments and result, which can be an invocation ID.
    Invoke {
        /// Argument value.
        input: Descriptor,
        /// Return value.
        output: Descriptor,
    },
}

impl Signature {
    /// Which operation the descriptor belongs to.
    pub fn operation(&self) -> Operation {
        match self {
            Self::Read(_) => Operation::Read,
            Self::Subscribe(_) => Operation::Subscribe,
            Self::Write(_) => Operation::Write,
            Self::Invoke { .. } => Operation::Invoke,
        }
    }

    /// Typed request payload, if any.
    pub fn input(&self) -> Option<&Descriptor> {
        match self {
            Self::Write(d) | Self::Invoke { input: d, .. } => Some(d),
            _ => None,
        }
    }

    /// A result or the sample carried by a subscription.
    pub fn output(&self) -> Option<&Descriptor> {
        match self {
            Self::Read(d) | Self::Subscribe(d) | Self::Invoke { output: d, .. } => Some(d),
            Self::Write(_) => None,
        }
    }
}

impl Capability {
    /// Creates a declaration with its ID as the initial display path.
    pub fn new(id: CapabilityId, roles: Vec<crate::Role>, operations: Vec<Signature>) -> Self {
        Self {
            path: id.to_string(),
            id,
            roles,
            operations,
        }
    }

    /// Finds a declared signature independently of connection state.
    pub fn signature(&self, operation: Operation) -> Option<&Signature> {
        self.operations.iter().find(|s| s.operation() == operation)
    }

    pub(crate) fn validate(&self) -> Result<(), Error> {
        if !crate::id::valid_path(&self.path) {
            return Err(Error::InvalidMetadata("capability path"));
        }
        if self.operations.is_empty() {
            return Err(Error::InvalidMetadata("empty operation set"));
        }
        for (i, signature) in self.operations.iter().enumerate() {
            if self.operations[..i]
                .iter()
                .any(|s| s.operation() == signature.operation())
            {
                return Err(Error::InvalidMetadata("duplicate operation"));
            }
            for descriptor in signature.input().into_iter().chain(signature.output()) {
                descriptor.validate(0)?;
            }
        }
        Ok(())
    }

    pub(crate) fn subset(&self, operations: &[Operation]) -> Result<Self, Error> {
        for op in operations {
            if self.signature(*op).is_none() {
                return Err(Error::UnsupportedOperation(self.id.clone(), *op));
            }
        }
        let mut selected = self.clone();
        selected
            .operations
            .retain(|s| operations.contains(&s.operation()));
        Ok(selected)
    }
}

/// A validated collection of declarations with no connection or callbacks.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Catalog(Vec<Capability>);

impl Catalog {
    /// Adds one declaration without changing existing entries on error.
    ///
    /// # Errors
    /// Rejects duplicate IDs, invalid paths, operations and types.
    pub fn declare(&mut self, capability: Capability) -> Result<(), Error> {
        if self.get(&capability.id).is_some() {
            return Err(Error::DuplicateCapability(capability.id));
        }
        capability.validate()?;
        self.0.push(capability);
        Ok(())
    }

    /// All declarations in registration order.
    pub fn capabilities(&self) -> impl Iterator<Item = &Capability> {
        self.0.iter()
    }

    /// Looks up a stable ID, independently of the display path.
    pub fn get(&self, id: &CapabilityId) -> Option<&Capability> {
        self.0.iter().find(|c| c.id == *id)
    }

    /// Selects exactly the requested operations. Unlisted capabilities disappear.
    ///
    /// # Errors
    /// An unknown ID or undeclared operation invalidates the entire selection.
    pub fn runtime(&self, exposure: &[(CapabilityId, Operation)]) -> Result<Self, Error> {
        for (id, _) in exposure {
            if self.get(id).is_none() {
                return Err(Error::UnknownCapability(id.clone()));
            }
        }
        let mut selected = Vec::new();
        for capability in &self.0 {
            let operations: Vec<_> = exposure
                .iter()
                .filter(|(id, _)| *id == capability.id)
                .map(|(_, op)| *op)
                .collect();
            if !operations.is_empty() {
                selected.push(capability.subset(&operations)?);
            }
        }
        Ok(Self(selected))
    }

    /// Collects the exact type closure of the catalog, including procedure inputs.
    pub fn schema(&self) -> Schema<'_> {
        let mut schema = Schema::default();
        for operation in self.0.iter().flat_map(|c| &c.operations) {
            for descriptor in operation.input().into_iter().chain(operation.output()) {
                schema.include(&descriptor.ty);
            }
        }
        schema
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Field, Limits, Role, ScalarType, Type, Unit};

    #[test]
    fn runtime_closes_over_selected_signatures_only() {
        let mut catalog = Catalog::default();
        let config: CapabilityId = "motor.config".parse().unwrap();
        let home: CapabilityId = "motor.home".parse().unwrap();
        let float = Descriptor::scalar(ScalarType::F32);
        let gains = Descriptor::record(
            "Gains",
            vec![
                Field::new("kp", float.clone().with_limits(Limits::F32(0.0, 100.0))),
                Field::new("ki", float.clone().with_limits(Limits::F32(0.0, 10.0))),
            ],
        );
        catalog
            .declare(Capability::new(
                home.clone(),
                vec![Role::Procedure],
                vec![Signature::Invoke {
                    input: Descriptor::record("HomeRequest", vec![Field::new("offset", float)]),
                    output: Descriptor::scalar(ScalarType::U64),
                }],
            ))
            .unwrap();
        catalog
            .declare(Capability::new(
                config.clone(),
                vec![Role::Parameter],
                vec![
                    Signature::Read(gains.clone()),
                    Signature::Write(gains.clone()),
                ],
            ))
            .unwrap();

        let selected = catalog
            .runtime(&[(config.clone(), Operation::Read)])
            .unwrap();
        assert!(selected.get(&home).is_none());
        assert!(
            selected
                .get(&config)
                .unwrap()
                .signature(Operation::Write)
                .is_none()
        );
        assert_eq!(
            selected.schema().types(),
            &[&Type::Scalar(ScalarType::F32), &gains.ty]
        );
        assert_eq!(selected.schema().id(&gains.ty).unwrap().index(), 1);
        assert_eq!(catalog.schema().types().len(), 4);
        assert_eq!(catalog.runtime(&[]).unwrap().capabilities().count(), 0);
        assert!(matches!(
            catalog.runtime(&[(config, Operation::Subscribe)]),
            Err(Error::UnsupportedOperation(..))
        ));
        assert!(matches!(
            catalog.runtime(&[("not.present".parse().unwrap(), Operation::Read)]),
            Err(Error::UnknownCapability(_))
        ));
    }

    #[test]
    fn malformed_declarations_fail_before_publication() {
        let scalar = Descriptor::scalar(ScalarType::F32);
        let mut catalog = Catalog::default();
        for bad in [
            scalar.clone().with_limits(Limits::U64(1, 2)),
            scalar.clone().with_limits(Limits::F32(10.0, 1.0)),
            scalar.clone().with_limits(Limits::F32(0.0, f32::NAN)),
            Descriptor::record(
                "Pair",
                vec![
                    Field::new("a", scalar.clone()),
                    Field::new("a", scalar.clone()),
                ],
            ),
            Descriptor::record("Bad", vec![]).with_unit(Unit::Count),
        ] {
            let cap = Capability::new(
                "test.signal".parse().unwrap(),
                vec![],
                vec![Signature::Read(bad)],
            );
            assert!(matches!(
                catalog.declare(cap),
                Err(Error::InvalidMetadata(_))
            ));
        }
        assert_eq!(catalog.capabilities().count(), 0);
    }
}
