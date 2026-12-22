//! Core types to and from their session messages.

use std::num::NonZeroU32;

use verlet_core::probe::{
    AttachMode, MemorySignal, ProbeDiagnostics, ProbeDriver, ProbeLayout, ProbeMemory,
    ProbeSelector, ReadStats, SampleStats, SwdSpeed,
};
use verlet_core::{
    Availability, Binding, Capability, ClockSource, Connection, MemoryGuard, MemoryRead, Operation,
    Reading, Signature, SubscriptionSpec, Tag,
};
use verlet_recording::wire;

use crate::{Error, SessionId, pb};

fn bad() -> Error {
    Error::malformed()
}

pub fn session_ref(id: SessionId) -> pb::SessionRef {
    pb::SessionRef {
        instance: id.instance.to_string(),
        number: id.number,
    }
}

pub fn session_id(r: Option<pb::SessionRef>) -> Result<SessionId, Error> {
    let r = r.ok_or_else(|| Error::invalid("missing session ID"))?;
    Ok(SessionId {
        instance: r
            .instance
            .parse()
            .map_err(|_| Error::invalid("invalid session ID"))?,
        number: r.number,
    })
}

pub fn target(t: &verlet_core::Target) -> pb::Target {
    pb::Target {
        id: t.id.to_string(),
        device: t.connection.device.to_string(),
        interface: t.connection.interface.to_string(),
        transport: t.connection.transport.to_string(),
    }
}

pub fn parse_target(t: Option<pb::Target>) -> Result<verlet_core::Target, Error> {
    let t = t.ok_or_else(bad)?;
    Ok(verlet_core::Target {
        id: t.id.parse().map_err(|_| bad())?,
        connection: Connection {
            device: t.device.parse().map_err(|_| bad())?,
            interface: t.interface.parse().map_err(|_| bad())?,
            transport: t.transport.parse().map_err(|_| bad())?,
        },
    })
}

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
                input: s.input().map(wire::describe),
                output: s.output().map(wire::describe),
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

pub fn parse_capability(c: pb::Capability) -> Result<(Capability, Vec<Binding>), Error> {
    let operations = c
        .operations
        .into_iter()
        .map(|s| {
            let input = s.input.map(wire::descriptor).transpose()?;
            let output = s.output.map(wire::descriptor).transpose()?;
            Ok(
                match (s.operation.parse().map_err(|_| bad())?, input, output) {
                    (Operation::Read, None, Some(d)) => Signature::Read(d),
                    (Operation::Subscribe, None, Some(d)) => Signature::Subscribe(d),
                    (Operation::Write, Some(d), None) => Signature::Write(d),
                    (Operation::Invoke, Some(input), Some(output)) => {
                        Signature::Invoke { input, output }
                    }
                    _ => return Err(bad()),
                },
            )
        })
        .collect::<Result<_, Error>>()?;
    let bindings = c
        .bindings
        .into_iter()
        .map(|b| {
            Ok(Binding {
                id: b.id.parse().map_err(|_| bad())?,
                source: b.source.parse().map_err(|_| bad())?,
                operation: b.operation.parse().map_err(|_| bad())?,
                status: match b.status.as_str() {
                    "unknown" => Availability::Unknown,
                    "unsupported" => Availability::Unsupported(b.reason),
                    "blocked" => Availability::Blocked(b.reason),
                    "available" => Availability::Available,
                    _ => return Err(bad()),
                },
                subscription: b
                    .subscription
                    .map(|s| {
                        Ok::<_, Error>(SubscriptionSpec {
                            acquisition: s.acquisition.parse().map_err(|_| bad())?,
                            clock: wire::clock(&s.clock)?,
                            max_rate_hz: s.max_rate_hz,
                        })
                    })
                    .transpose()?,
            })
        })
        .collect::<Result<_, Error>>()?;
    let capability = Capability {
        id: c.id.parse().map_err(|_| bad())?,
        path: c.path,
        roles: c
            .roles
            .iter()
            .map(|r| r.parse().map_err(|_| bad()))
            .collect::<Result<_, Error>>()?,
        operations,
    };
    Ok((capability, bindings))
}

pub fn reading(r: &Reading<'_>) -> pb::Reading {
    pb::Reading {
        capability: r.capability.id.to_string(),
        binding: r.binding.id.to_string(),
        source: r.source.to_string(),
        clock: r.clock.to_string(),
        time_us: r.time_us,
        selection: wire::select(&r.selection),
        output: Some(wire::describe(r.descriptor)),
        value: Some(wire::encode(&r.value, r.descriptor)),
    }
}

pub fn clock(name: Option<&str>) -> Result<Option<ClockSource>, Error> {
    name.map(|n| wire::clock(n).map_err(|_| Error::invalid("expected host or target clock")))
        .transpose()
}

/// The parts of an SWD attachment, validated on both sides of the socket.
pub struct Probe {
    pub layout: ProbeLayout,
    pub selector: ProbeSelector,
    pub speed: SwdSpeed,
    pub mode: AttachMode,
}

fn encode_guard(g: &MemoryGuard) -> pb::MemoryGuard {
    // MemoryRead admits only codes representable by the stored integer (at most 32 bits).
    let (equal, except) = match &g.tag {
        Tag::Is(n) => (Some(*n as i64), vec![]),
        Tag::Except(ns) => (None, ns.iter().map(|&n| n as i64).collect()),
    };
    pb::MemoryGuard {
        address: g.address,
        r#type: g.ty.to_string(),
        equal,
        except,
    }
}

fn decode_read(s: &pb::MemorySignal) -> Result<MemoryRead, Error> {
    let Some(guarded) = &s.guarded else {
        let mut read = MemoryRead::at(s.address, s.r#type.parse()?);
        read.deref_offsets.clone_from(&s.deref_offsets);
        return Ok(read);
    };
    if !s.r#type.is_empty() || !s.deref_offsets.is_empty() || guarded.guards.is_empty() {
        return Err(Error::invalid("expected one guarded scalar"));
    }
    let mut read = MemoryRead::at(s.address, guarded.r#type.parse()?);
    for g in &guarded.guards {
        let tag = match g.equal {
            Some(n) if g.except.is_empty() => Tag::Is(n.into()),
            Some(_) => return Err(Error::invalid("conflicting variant conditions")),
            None => Tag::Except(g.except.iter().copied().map(i128::from).collect()),
        };
        read = read.guarded_by(MemoryGuard {
            address: g.address,
            ty: g.r#type.parse()?,
            tag,
        })?;
    }
    Ok(read)
}

fn requested_khz(speed: SwdSpeed) -> Option<u32> {
    match speed {
        SwdSpeed::Auto => None,
        SwdSpeed::Khz(n) => Some(n.get()),
    }
}

fn parse_clock(speed: Option<u32>) -> Result<SwdSpeed, Error> {
    Ok(match speed {
        None => SwdSpeed::Auto,
        Some(n) => SwdSpeed::Khz(
            NonZeroU32::new(n).ok_or_else(|| Error::invalid("SWD speed must be positive"))?,
        ),
    })
}

fn attach_mode(mode: AttachMode) -> &'static str {
    match mode {
        AttachMode::MemAp => "mem-ap",
        AttachMode::Debug => "debug",
    }
}

fn parse_mode(mode: &str) -> Result<AttachMode, Error> {
    match mode {
        "mem-ap" => Ok(AttachMode::MemAp),
        "debug" => Ok(AttachMode::Debug),
        _ => Err(Error::invalid("expected mem-ap or debug")),
    }
}

pub fn diagnostics(d: ProbeDiagnostics) -> pb::ProbeDiagnostics {
    pb::ProbeDiagnostics {
        version: d.driver.version,
        patched: d.driver.patched,
        batch_enabled: d.driver.batch_enabled,
        backend: d.backend,
        mode: attach_mode(d.mode).into(),
        requested_khz: requested_khz(d.requested),
        speed_khz: d.speed_khz,
        batch_active: d.batch_active,
        reads: d.reads.map(|r| pb::ReadStats {
            bytes: r.bytes,
            busy_us: r.busy_us,
        }),
        read_errors: d.read_errors,
        sources: d
            .sources
            .into_iter()
            .map(|s| pb::SampleStats {
                capability: s.capability.to_string(),
                requested_hz: s.requested_hz,
                effective_hz: s.effective_hz,
                samples: s.samples,
                missed: s.missed,
            })
            .collect(),
    }
}

pub fn parse_diagnostics(d: pb::ProbeDiagnostics) -> Result<ProbeDiagnostics, Error> {
    Ok(ProbeDiagnostics {
        driver: ProbeDriver {
            version: d.version,
            patched: d.patched,
            batch_enabled: d.batch_enabled,
        },
        backend: d.backend,
        mode: parse_mode(&d.mode)?,
        requested: parse_clock(d.requested_khz)?,
        speed_khz: d.speed_khz,
        batch_active: d.batch_active,
        reads: d.reads.map(|r| ReadStats {
            bytes: r.bytes,
            busy_us: r.busy_us,
        }),
        read_errors: d.read_errors,
        sources: d
            .sources
            .into_iter()
            .map(|s| {
                Ok(SampleStats {
                    capability: s.capability.parse()?,
                    requested_hz: s.requested_hz,
                    effective_hz: s.effective_hz,
                    samples: s.samples,
                    missed: s.missed,
                })
            })
            .collect::<Result<_, Error>>()?,
    })
}

pub fn swd<S>(
    s: &crate::Swd<S>,
    signals: Vec<pb::MemorySignal>,
    sdk: Vec<pb::SdkSignal>,
) -> pb::Swd {
    pb::Swd {
        target: s.target.to_string(),
        chip: s.chip.clone(),
        probe: s.probe.to_string(),
        speed_khz: requested_khz(s.speed),
        mode: attach_mode(s.mode).into(),
        signals,
        sdk,
        identified: None,
    }
}

pub fn sdk_signals(signals: &[verlet_core::probe::SdkSignal]) -> Vec<pb::SdkSignal> {
    signals
        .iter()
        .map(|s| pb::SdkSignal {
            capability: Some(capability(&s.capability, &[])),
            address: s.address,
            r#type: s.ty.to_string(),
            direct: s.direct,
            mailbox: s.mailbox,
            identity: s.identity.map(|id| pb::SdkIdentity {
                address: id.address,
                build_id: id.build_id.to_vec(),
            }),
        })
        .collect()
}

fn parse_sdk(s: pb::SdkSignal) -> Result<verlet_core::probe::SdkSignal, Error> {
    let cap = s
        .capability
        .filter(|c| c.bindings.is_empty())
        .ok_or_else(|| Error::invalid("expected an SDK declaration without bindings"))?;
    let (capability, _) =
        parse_capability(cap).map_err(|_| Error::invalid("invalid SDK capability"))?;
    Ok(verlet_core::probe::SdkSignal {
        capability,
        address: s.address,
        ty: s.r#type.parse()?,
        direct: s.direct,
        mailbox: s.mailbox,
        identity: s.identity.map(parse_identity).transpose()?,
    })
}

pub fn signals(signals: &[MemorySignal]) -> Vec<pb::MemorySignal> {
    signals
        .iter()
        .map(|s| pb::MemorySignal {
            id: s.id.to_string(),
            address: s.read.address,
            r#type: if s.read.guards().is_empty() {
                s.read.ty.to_string()
            } else {
                String::new()
            },
            guarded: (!s.read.guards().is_empty()).then(|| pb::GuardedScalar {
                r#type: s.read.ty.to_string(),
                guards: s.read.guards().iter().map(encode_guard).collect(),
            }),
            deref_offsets: s.read.deref_offsets.clone(),
            unit: s.unit.as_ref().map(ToString::to_string),
            max_rate_hz: s.max_rate_hz,
        })
        .collect()
}

pub fn parse_signals(signals: Vec<pb::MemorySignal>) -> Result<Vec<MemorySignal>, Error> {
    if signals.is_empty() {
        return Err(Error::invalid("expected at least one probe signal"));
    }
    signals
        .into_iter()
        .map(|s| {
            Ok(MemorySignal {
                id: s.id.parse()?,
                read: decode_read(&s)?,
                unit: s.unit.map(|u| u.parse()).transpose()?,
                max_rate_hz: s.max_rate_hz,
            })
        })
        .collect()
}

/// Rebuild the layout from declarations. This opens no device.
pub fn probe(swd: pb::Swd) -> Result<Probe, Error> {
    let memory = ProbeMemory::new(&swd.chip)?;
    let target = swd.target.parse()?;
    let layout = if swd.sdk.is_empty() {
        memory.layout_entries(target, entries(swd.signals, swd.identified)?)?
    } else {
        if !swd.signals.is_empty() || swd.identified.is_some() {
            return Err(Error::invalid("cannot combine SDK and manual declarations"));
        }
        memory.sdk_layout(
            target,
            swd.sdk
                .into_iter()
                .map(parse_sdk)
                .collect::<Result<_, _>>()?,
        )?
    };
    Ok(Probe {
        layout,
        selector: swd.probe.parse()?,
        speed: parse_clock(swd.speed_khz)?,
        mode: parse_mode(&swd.mode)?,
    })
}

fn parse_identity(id: pb::SdkIdentity) -> Result<verlet_core::Identity, Error> {
    Ok(verlet_core::Identity {
        address: id.address,
        build_id: id
            .build_id
            .try_into()
            .map_err(|_| Error::invalid("expected a 20-byte SDK build ID"))?,
    })
}

pub fn identified(reads: &[MemorySignal], id: verlet_core::Identity) -> pb::IdentifiedSignals {
    pb::IdentifiedSignals {
        identity: Some(pb::SdkIdentity {
            address: id.address,
            build_id: id.build_id.to_vec(),
        }),
        signals: signals(reads),
    }
}

pub fn entries(
    plain: Vec<pb::MemorySignal>,
    verified: Option<pb::IdentifiedSignals>,
) -> Result<Vec<verlet_core::probe::ProbeEntry>, Error> {
    use verlet_core::probe::ProbeEntry;
    let (reads, identity) = match verified {
        Some(v) if plain.is_empty() => (
            v.signals,
            Some(parse_identity(v.identity.ok_or_else(Error::malformed)?)?),
        ),
        Some(_) => return Err(Error::invalid("conflicting memory layouts")),
        None => (plain, None),
    };
    Ok(parse_signals(reads)?
        .into_iter()
        .map(|signal| ProbeEntry::from(signal).with_identity(identity))
        .collect())
}

pub fn status(session: &verlet_core::Session) -> pb::SessionStatus {
    pb::SessionStatus {
        probe: session.probe_diagnostics().map(diagnostics),
        firmware: session.firmware_status().map(firmware_status),
    }
}

fn firmware_status(s: verlet_core::probe::FirmwareStatus) -> pb::FirmwareStatus {
    use verlet_core::probe::Health;
    pb::FirmwareStatus {
        expected: Some(pb::SdkIdentity {
            address: s.expected.address,
            build_id: s.expected.build_id.to_vec(),
        }),
        observed: s.observed.map(|id| pb::FirmwareEvidence {
            build_id: id.build_id.to_vec(),
            boot_id: id.boot_id,
            generation: id.generation,
            revision: 0,
        }),
        health: match s.health {
            Health::Matched => "matched",
            Health::Unavailable => "unavailable",
            Health::Restarted => "restarted",
            Health::WrongFirmware => "wrong_firmware",
            Health::Disconnected => "disconnected",
        }
        .into(),
        age_us: s.last_confirmed.map(|t| t.elapsed().as_micros() as u64),
    }
}

pub fn parse_status(s: pb::FirmwareStatus) -> Result<verlet_core::probe::FirmwareStatus, Error> {
    use verlet_core::probe::{FirmwareIdentity, FirmwareStatus, Health};
    Ok(FirmwareStatus {
        expected: parse_identity(s.expected.ok_or_else(Error::malformed)?)?,
        observed: s
            .observed
            .map(|id| {
                Ok::<_, Error>(FirmwareIdentity {
                    build_id: id.build_id.try_into().map_err(|_| Error::malformed())?,
                    boot_id: id.boot_id,
                    generation: id.generation,
                })
            })
            .transpose()?,
        health: match s.health.as_str() {
            "matched" => Health::Matched,
            "unavailable" => Health::Unavailable,
            "restarted" => Health::Restarted,
            "wrong_firmware" => Health::WrongFirmware,
            "disconnected" => Health::Disconnected,
            _ => return Err(Error::malformed()),
        },
        last_confirmed: s.age_us.and_then(|us| {
            std::time::Instant::now().checked_sub(std::time::Duration::from_micros(us))
        }),
    })
}

#[test]
fn status_preserves_heartbeat_and_boot_evidence() {
    use verlet_core::probe::{FirmwareIdentity, FirmwareStatus, Health};
    let expected = verlet_core::Identity {
        address: 0x2400_0080,
        build_id: [7; 20],
    };
    let observed = Some(FirmwareIdentity {
        build_id: [9; 20],
        boot_id: u64::MAX,
        generation: 3,
    });
    for health in [
        Health::Matched,
        Health::Unavailable,
        Health::WrongFirmware,
        Health::Disconnected,
        Health::Restarted,
    ] {
        let status = FirmwareStatus {
            expected,
            observed,
            health,
            last_confirmed: Some(std::time::Instant::now() - std::time::Duration::from_secs(1)),
        };
        let decoded = parse_status(firmware_status(status)).unwrap();
        assert_eq!(decoded.expected, expected);
        assert_eq!(decoded.observed, observed);
        assert_eq!(decoded.health, health);
        assert!(decoded.last_confirmed.unwrap().elapsed() >= std::time::Duration::from_millis(999));
    }
}
