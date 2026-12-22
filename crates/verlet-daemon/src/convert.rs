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

pub fn swd(
    target: &verlet_core::TargetId,
    chip: &str,
    probe: &ProbeSelector,
    speed: SwdSpeed,
    mode: AttachMode,
    signals: &[MemorySignal],
) -> pb::Swd {
    pb::Swd {
        target: target.to_string(),
        chip: chip.to_owned(),
        probe: probe.to_string(),
        speed_khz: requested_khz(speed),
        mode: attach_mode(mode).into(),
        signals: signals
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
            .collect(),
    }
}

/// Rebuild the layout from declarations. This opens no device.
pub fn probe(swd: pb::Swd) -> Result<Probe, Error> {
    let signals = swd
        .signals
        .into_iter()
        .map(|s| {
            Ok(MemorySignal {
                id: s.id.parse()?,
                read: decode_read(&s)?,
                unit: s.unit.map(|u| u.parse()).transpose()?,
                max_rate_hz: s.max_rate_hz,
            })
        })
        .collect::<Result<Vec<_>, Error>>()?;
    Ok(Probe {
        layout: ProbeMemory::new(&swd.chip)?.layout(swd.target.parse()?, signals)?,
        selector: swd.probe.parse()?,
        speed: parse_clock(swd.speed_khz)?,
        mode: parse_mode(&swd.mode)?,
    })
}
