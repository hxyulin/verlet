use verlet_core::{
    Availability, Binding, Capability, Connection, Operation, Reading, Signature, SubscriptionSpec,
    Target,
};

use crate::{BAD, Error, clock, describe, descriptor, encode, select};

/// Protocol name exchanged in Hello and Welcome.
pub const PROTOCOL: &str = "verlet.session.v1";
/// Largest request a client may send. A layout of 4,096 signals fits.
pub const MAX_REQUEST: usize = 1024 * 1024;
/// Largest message the daemon may send, as for one recorded frame.
pub const MAX_MESSAGE: usize = 4 * 1024 * 1024;

/// Generated `verlet.session.v1` messages.
#[allow(missing_docs, clippy::large_enum_variant)]
pub mod pb {
    pub use crate::pb::{
        ObservedCanBatch as CanBatch, ObservedCanEvent as CanEvent, ObservedCanFrame as CanFrame,
        ObservedCanLost as CanLost, ObservedCanStats as CanStats, observed_can_event as can_event,
    };
    /// The original name of an RTT up-channel reply.
    pub use ConsoleChunk as RttChunk;
    include!(concat!(env!("OUT_DIR"), "/verlet.session.v1.rs"));
}

/// Encode a target with its connection.
pub fn target(t: &Target) -> pb::Target {
    pb::Target {
        id: t.id.to_string(),
        device: t.connection.device.to_string(),
        interface: t.connection.interface.to_string(),
        transport: t.connection.transport.to_string(),
    }
}

/// Decode a target.
///
/// # Errors
/// Rejects a missing target, an invalid ID and unknown connection names.
pub fn parse_target(t: Option<pb::Target>) -> Result<Target, Error> {
    let t = t.ok_or(BAD)?;
    Ok(Target {
        id: t.id.parse().map_err(|_| BAD)?,
        connection: Connection {
            device: t.device.parse().map_err(|_| BAD)?,
            interface: t.interface.parse().map_err(|_| BAD)?,
            transport: t.transport.parse().map_err(|_| BAD)?,
        },
    })
}

/// Encode one catalog row: a capability and its bindings.
pub fn capability(cap: &Capability, bindings: &[Binding]) -> pb::Capability {
    pb::Capability {
        id: cap.id.to_string(),
        path: cap.path.clone(),
        roles: cap.roles.iter().map(ToString::to_string).collect(),
        operations: cap
            .operations
            .iter()
            .map(|s| pb::Signature {
                operation: s.operation().to_string(),
                input: s.input().map(describe),
                output: s.output().map(describe),
            })
            .collect(),
        bindings: bindings
            .iter()
            .map(|b| pb::Binding {
                id: b.id.to_string(),
                source: b.source.to_string(),
                operation: b.operation.to_string(),
                status: b.status.to_string(),
                reason: b.status.reason().unwrap_or_default().to_owned(),
                subscription: b.subscription.map(|s| pb::Subscription {
                    acquisition: s.acquisition.to_string(),
                    clock: s.clock.to_string(),
                    max_rate_hz: s.max_rate_hz,
                }),
            })
            .collect(),
    }
}

/// Decode one catalog row.
///
/// # Errors
/// Rejects invalid IDs, unknown names and a signature whose descriptors do
/// not fit its operation.
pub fn parse_capability(c: pb::Capability) -> Result<(Capability, Vec<Binding>), Error> {
    let operations = c
        .operations
        .into_iter()
        .map(|s| {
            let input = s.input.map(descriptor).transpose()?;
            let output = s.output.map(descriptor).transpose()?;
            Ok(
                match (s.operation.parse().map_err(|_| BAD)?, input, output) {
                    (Operation::Read, None, Some(d)) => Signature::Read(d),
                    (Operation::Subscribe, None, Some(d)) => Signature::Subscribe(d),
                    (Operation::Write, Some(d), None) => Signature::Write(d),
                    (Operation::Invoke, Some(input), Some(output)) => {
                        Signature::Invoke { input, output }
                    }
                    _ => return Err(BAD),
                },
            )
        })
        .collect::<Result<_, Error>>()?;
    let bindings = c
        .bindings
        .into_iter()
        .map(|b| {
            Ok(Binding {
                id: b.id.parse().map_err(|_| BAD)?,
                source: b.source.parse().map_err(|_| BAD)?,
                operation: b.operation.parse().map_err(|_| BAD)?,
                status: match b.status.as_str() {
                    "unknown" => Availability::Unknown,
                    "unsupported" => Availability::Unsupported(b.reason),
                    "blocked" => Availability::Blocked(b.reason),
                    "available" => Availability::Available,
                    _ => return Err(BAD),
                },
                subscription: b
                    .subscription
                    .map(|s| {
                        Ok::<_, Error>(SubscriptionSpec {
                            acquisition: s.acquisition.parse().map_err(|_| BAD)?,
                            clock: clock(&s.clock)?,
                            max_rate_hz: s.max_rate_hz,
                        })
                    })
                    .transpose()?,
            })
        })
        .collect::<Result<_, Error>>()?;
    let capability = Capability {
        id: c.id.parse().map_err(|_| BAD)?,
        path: c.path,
        roles: c
            .roles
            .iter()
            .map(|r| r.parse().map_err(|_| BAD))
            .collect::<Result<_, Error>>()?,
        operations,
    };
    Ok((capability, bindings))
}

/// Encode one reading with the descriptor that decodes its value.
pub fn reading(r: &Reading<'_>) -> pb::Reading {
    pb::Reading {
        capability: r.capability.id.to_string(),
        binding: r.binding.id.to_string(),
        source: r.source.to_string(),
        clock: r.clock.to_string(),
        time_us: r.time_us,
        selection: select(&r.selection),
        output: Some(describe(r.descriptor)),
        value: Some(encode(&r.value, r.descriptor)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use verlet_core::{
        Acquisition, ClockSource, Descriptor, Device, Interface, Role, ScalarType, Source,
        Transport,
    };

    #[test]
    fn a_catalog_row_survives_the_session_schema() {
        let level = Descriptor::scalar(ScalarType::F32);
        let cap = Capability::new(
            "level".parse().unwrap(),
            vec![Role::Signal, Role::Parameter],
            vec![
                Signature::Read(level.clone()),
                Signature::Subscribe(level.clone()),
                Signature::Write(level),
            ],
        );
        let bindings = vec![
            Binding {
                id: "poll".parse().unwrap(),
                source: Source::Memory,
                operation: Operation::Subscribe,
                status: Availability::Available,
                subscription: Some(SubscriptionSpec {
                    acquisition: Acquisition::Poll,
                    clock: ClockSource::Host,
                    max_rate_hz: 1000,
                }),
            },
            Binding {
                id: "write".parse().unwrap(),
                source: Source::Memory,
                operation: Operation::Write,
                status: Availability::Blocked("target halted".into()),
                subscription: None,
            },
        ];
        let row = capability(&cap, &bindings);
        assert_eq!(parse_capability(row.clone()).unwrap(), (cap, bindings));

        // A read takes no input.
        let mut read_with_input = row.clone();
        read_with_input.operations[0].input = row.operations[0].output.clone();
        assert!(parse_capability(read_with_input).is_err());
        let mut unknown_status = row;
        unknown_status.bindings[0].status = "ready".into();
        assert!(parse_capability(unknown_status).is_err());
    }

    #[test]
    fn a_target_survives_the_session_schema() {
        let probe = Target {
            id: "bench".parse().unwrap(),
            connection: Connection {
                device: Device::Probe,
                interface: Interface::Debug,
                transport: Transport::Swd,
            },
        };
        assert_eq!(parse_target(Some(target(&probe))).unwrap(), probe);
        let serial = Target {
            id: "bench".parse().unwrap(),
            connection: Connection {
                device: Device::Serial,
                interface: Interface::Runtime,
                transport: Transport::Usart,
            },
        };
        let wire = target(&serial);
        assert_eq!(
            (&*wire.device, &*wire.interface, &*wire.transport),
            ("serial", "runtime", "usart")
        );
        assert_eq!(parse_target(Some(wire.clone())).unwrap(), serial);
        // A name this build does not know is no target at all.
        let unknown = pb::Target {
            transport: "usb-bulk".into(),
            ..wire
        };
        assert!(parse_target(Some(unknown)).is_err());
        assert!(parse_target(None).is_err());
    }
}
