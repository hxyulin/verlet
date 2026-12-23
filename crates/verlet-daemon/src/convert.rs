//! Core types to and from their session messages.

use std::num::NonZeroU32;

use verlet_core::probe::{
    AttachMode, MemorySignal, ProbeDiagnostics, ProbeDriver, ProbeLayout, ProbeMemory,
    ProbeSelector, ReadStats, SampleStats, SwdSpeed,
};
use verlet_core::stm32::{Associations, Problem, ProblemKind};
use verlet_core::{ClockSource, MemoryGuard, MemoryRead, Tag};
// Targets, catalog rows and readings convert without the probe types.
pub use verlet_wire::session::{capability, parse_capability, parse_target, reading, target};

use crate::{Error, SessionId, pb};

mod can;
pub use can::{
    batch as can_batch, observers as can, parse_batch as parse_can_batch,
    parse_observers as parse_can, parse_stats as parse_can_stats, stats as can_stats,
};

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

pub fn clock(name: Option<&str>) -> Result<Option<ClockSource>, Error> {
    name.map(|n| verlet_wire::clock(n).map_err(|_| Error::invalid("expected host or target clock")))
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
        stm32: None,
        can: (!s.can.is_empty()).then(|| can(&s.can)),
    }
}

/// `None` for an image without STM32 metadata.
pub fn stm32(a: &Associations) -> Option<pb::Stm32> {
    (!a.is_empty()).then(|| pb::Stm32 {
        parts: a.part().map(str::to_owned).into_iter().collect(),
        instances: a
            .instances()
            .iter()
            .map(|i| pb::Stm32Instance {
                name: i.name.clone(),
                metrics: i
                    .metrics
                    .iter()
                    .map(|m| pb::Stm32Metric {
                        key: m.key.as_str().into(),
                        capability: m.signal.to_string(),
                    })
                    .collect(),
            })
            .collect(),
        problems: a
            .problems()
            .iter()
            .map(|p| pb::Stm32Problem {
                kind: p.kind.to_string(),
                resource: p.resource.clone(),
                message: p.message.clone(),
            })
            .collect(),
    })
}

/// Bad content becomes a problem in the result. It never fails a session.
pub fn parse_stm32(a: Option<pb::Stm32>) -> Associations {
    let a = a.unwrap_or_default();
    Associations::new(
        a.parts,
        a.instances
            .into_iter()
            .map(|i| {
                let metrics = i.metrics.into_iter().map(|m| (m.key, m.capability));
                (i.name, metrics.collect())
            })
            .collect(),
        a.problems
            .into_iter()
            .map(|p| Problem {
                // A later version can report a kind this one does not know.
                kind: p.kind.parse().unwrap_or(ProblemKind::Malformed),
                resource: p.resource,
                message: p.message,
            })
            .collect(),
    )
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
            identity: s.identity.map(identity),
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
pub fn probe(swd: pb::Swd, rtt: Option<u64>) -> Result<Probe, Error> {
    let can = parse_can(swd.can.unwrap_or_default())?;
    let mut memory = ProbeMemory::new(&swd.chip)?;
    if let Some(address) = rtt {
        memory = memory.with_rtt(address)?;
    }
    let target = swd.target.parse()?;
    let manual = !swd.signals.is_empty() || swd.identified.is_some();
    // An initial attachment may have no reads yet. Keep extensions strict.
    let idle = swd.signals.is_empty()
        && swd.sdk.is_empty()
        && can.is_empty()
        && swd.identified.as_ref().is_none_or(|v| v.signals.is_empty());
    memory = memory.with_can(can);
    let layout = if idle {
        let identity = swd
            .identified
            .map(|v| parse_identity(v.identity.ok_or_else(Error::malformed)?))
            .transpose()?;
        memory
            .idle_layout(target, identity)?
            .with_stm32(parse_stm32(swd.stm32))
    } else if swd.sdk.is_empty() && manual {
        memory.layout_entries(target, entries(swd.signals, swd.identified)?)?
    } else {
        if manual {
            return Err(Error::invalid("cannot combine SDK and manual declarations"));
        }
        memory
            .sdk_layout(
                target,
                swd.sdk
                    .into_iter()
                    .map(parse_sdk)
                    .collect::<Result<_, _>>()?,
            )?
            .with_stm32(parse_stm32(swd.stm32))
    };
    Ok(Probe {
        layout,
        selector: swd.probe.parse()?,
        speed: parse_clock(swd.speed_khz)?,
        mode: parse_mode(&swd.mode)?,
    })
}

fn identity(id: verlet_core::Identity) -> pb::SdkIdentity {
    pb::SdkIdentity {
        address: id.address,
        build_id: id.build_id.to_vec(),
    }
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
        identity: Some(identity(id)),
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

/// Cached owner state. `trace_busy` is the daemon's reader slot, which
/// the core session does not know.
pub fn status(session: &verlet_core::Session, trace_busy: bool) -> pb::SessionStatus {
    let facts = session.facts();
    pb::SessionStatus {
        rtt_address: session.rtt_address(),
        probe: session.probe_diagnostics().map(diagnostics),
        firmware: session.firmware_status().map(firmware_status),
        link: session.link_status().map(link_status),
        observations: Some(Box::new(pb::SessionObservations {
            serial_baud: facts.serial_baud,
            rtt: facts.rtt.map(|rtt| pb::RttObservations {
                up_count: rtt.up_count(),
                validated: rtt.validated().collect(),
                blocked: rtt.blocked().collect(),
            }),
            trace: facts.trace.map(|trace| pb::TraceObservations {
                supported: trace.supported(),
                busy: trace_busy,
            }),
        })),
    }
}

pub fn parse_session_status(s: pb::SessionStatus) -> Result<crate::SessionStatus, Error> {
    Ok(crate::SessionStatus {
        rtt_address: s.rtt_address,
        probe: s.probe.map(parse_diagnostics).transpose()?,
        firmware: s.firmware.map(parse_status).transpose()?,
        link: s.link.map(parse_link_status).transpose()?,
        observations: s
            .observations
            .map(|seen| parse_observations(*seen, s.rtt_address.is_some()))
            .transpose()?,
    })
}

/// `rtt_enabled` is whether the reply carried an RTT address.
fn parse_observations(
    seen: pb::SessionObservations,
    rtt_enabled: bool,
) -> Result<crate::Observations, Error> {
    use verlet_core::{RttAccess, TraceAccess};
    let rtt = seen
        .rtt
        .map(|rtt| {
            if !rtt_enabled {
                return Ok(RttAccess::disabled());
            }
            let access = RttAccess::observed(
                rtt.up_count,
                rtt.validated.iter().copied(),
                rtt.blocked.iter().copied(),
            )
            .ok_or_else(Error::malformed)?;
            // A repeated index would let a list grow past the 32 channels.
            if access.validated().count() == rtt.validated.len()
                && access.blocked().count() == rtt.blocked.len()
            {
                Ok(access)
            } else {
                Err(Error::malformed())
            }
        })
        .transpose()?;
    let trace = seen
        .trace
        .map(|trace| TraceAccess::new(trace.supported, trace.busy));
    let serial_baud = seen.serial_baud;
    if let Some(baud) = serial_baud {
        use verlet_core::link::serial::{MAX_BAUD, MIN_BAUD};
        if !(MIN_BAUD..=MAX_BAUD).contains(&baud) || rtt_enabled || rtt.is_some() || trace.is_some()
        {
            return Err(Error::malformed());
        }
    }
    Ok(crate::Observations {
        rtt,
        trace,
        serial_baud,
    })
}

#[test]
fn observations_survive_the_socket_and_reject_unbounded_lists() {
    use verlet_core::{ActionReason, RttAccess, TraceAccess};

    let rtt = |up_count, validated: &[u32], blocked: &[u32]| pb::SessionObservations {
        serial_baud: None,
        rtt: Some(pb::RttObservations {
            up_count,
            validated: validated.to_vec(),
            blocked: blocked.to_vec(),
        }),
        trace: None,
    };
    let seen = parse_observations(rtt(Some(3), &[0, 2], &[1]), true).unwrap();
    assert_eq!(seen.rtt, RttAccess::observed(Some(3), [0, 2], [1]));
    assert_eq!(seen.trace, None);
    // Without an address the attachment has RTT off, whatever else it says.
    let off = parse_observations(rtt(Some(3), &[0], &[]), false).unwrap();
    assert_eq!(off.rtt.unwrap().reason(), Some(ActionReason::RttDisabled));
    let all: Vec<u32> = (0..32).collect();
    assert!(parse_observations(rtt(Some(32), &all, &all), true).is_ok());
    for broken in [
        rtt(Some(33), &[], &[]),
        rtt(None, &[32], &[]),
        rtt(None, &[], &[32]),
        rtt(None, &[1, 1], &[]),
        rtt(None, &[], &[0, 3, 0]),
        rtt(None, &[all.as_slice(), &[0]].concat(), &[]),
    ] {
        let error = parse_observations(broken, true).unwrap_err();
        assert_eq!(error.code(), "invalid_message");
    }

    let trace = |supported, busy| pb::SessionObservations {
        serial_baud: None,
        rtt: None,
        trace: Some(pb::TraceObservations { supported, busy }),
    };
    for (supported, busy) in [(None, false), (Some(true), true), (Some(false), false)] {
        let seen = parse_observations(trace(supported, busy), false).unwrap();
        assert_eq!(seen.rtt, None);
        assert_eq!(seen.trace, Some(TraceAccess::new(supported, busy)));
    }
}

/// A serial attachment, validated on both sides of the socket. This opens
/// no device.
pub fn serial(serial: &pb::Serial) -> Result<verlet_core::TargetId, Error> {
    let target = serial.target.parse()?;
    verlet_core::link::serial::validate(&serial.path, serial.baud)
        .map_err(|e| Error::new(e.code(), e.to_string()))?;
    Ok(target)
}

fn link_status(s: verlet_core::link::Status) -> pb::LinkStatus {
    let (info, d) = (s.info, s.diagnostics);
    pb::LinkStatus {
        boot_id: info.boot_id,
        build_id: info.build_id.to_vec(),
        catalog_hash: info.catalog_hash,
        entries: info.entries.into(),
        tick_us: info.tick_us,
        max_message: info.max_message.into(),
        sets: info.sets.into(),
        set_handles: info.set_handles.into(),
        queue: info.queue.into(),
        lease_tick: info.tick,
        lease_time_us: info.time_us,
        bad_frames: d.bad_frames,
        stale_messages: d.stale_messages,
        device_time_us: d.device_time_us,
        device_rx_errors: d.device_rx_errors.into(),
        device_dropped: d
            .device_dropped
            .into_iter()
            .map(|(stream, count)| pb::StreamDrops {
                stream: stream.into(),
                count,
            })
            .collect(),
    }
}

pub fn parse_link_status(s: pb::LinkStatus) -> Result<verlet_core::link::Status, Error> {
    fn narrow<T: TryFrom<u32>>(value: u32) -> Result<T, Error> {
        T::try_from(value).map_err(|_| Error::malformed())
    }
    Ok(verlet_core::link::Status {
        info: verlet_core::link::Info {
            max_message: narrow(s.max_message)?,
            sets: narrow(s.sets)?,
            set_handles: narrow(s.set_handles)?,
            queue: narrow(s.queue)?,
            entries: narrow(s.entries)?,
            catalog_hash: s.catalog_hash,
            tick_us: s.tick_us,
            tick: s.lease_tick,
            time_us: s.lease_time_us,
            boot_id: s.boot_id,
            build_id: s.build_id.try_into().map_err(|_| Error::malformed())?,
        },
        diagnostics: verlet_core::link::Diagnostics {
            bad_frames: s.bad_frames,
            stale_messages: s.stale_messages,
            device_time_us: s.device_time_us,
            device_rx_errors: narrow(s.device_rx_errors)?,
            device_dropped: s
                .device_dropped
                .into_iter()
                .map(|d| Ok((narrow(d.stream)?, d.count)))
                .collect::<Result<_, Error>>()?,
        },
    })
}

#[test]
fn link_status_survives_the_socket_and_rejects_values_out_of_range() {
    use verlet_core::link::{Diagnostics, Info, Status};

    let status = Status {
        info: Info {
            max_message: 250,
            sets: 4,
            set_handles: 32,
            queue: 1024,
            entries: 5,
            catalog_hash: 0xdead_beef,
            tick_us: 1_000,
            tick: 250,
            time_us: 250_000,
            boot_id: 0xb007,
            build_id: [7; 20],
        },
        diagnostics: Diagnostics {
            bad_frames: 3,
            stale_messages: 2,
            device_time_us: Some(9_000_000),
            device_rx_errors: 1,
            device_dropped: vec![(4, 12)],
        },
    };
    let wire = link_status(status.clone());
    assert_eq!(parse_link_status(wire.clone()).unwrap(), status);
    for broken in [
        pb::LinkStatus {
            build_id: vec![7; 19],
            ..wire.clone()
        },
        pb::LinkStatus {
            sets: 256,
            ..wire.clone()
        },
        pb::LinkStatus {
            device_rx_errors: 1 << 16,
            ..wire
        },
    ] {
        assert_eq!(
            parse_link_status(broken).unwrap_err().code(),
            "invalid_message"
        );
    }
}

#[test]
fn a_serial_attachment_is_validated_without_opening_a_port() {
    let serial = |target: &str, path: &str, baud| pb::Serial {
        target: target.into(),
        path: path.into(),
        baud,
    };
    assert!(self::serial(&serial("bench", "/dev/ttyUSB0", 921_600)).is_ok());
    for (request, code) in [
        (serial("", "/dev/ttyUSB0", 921_600), "invalid_metadata"),
        (serial("bench", "", 921_600), "invalid_port"),
        (serial("bench", "/dev/tty\0", 921_600), "invalid_port"),
        (serial("bench", "/dev/ttyUSB0", 0), "invalid_baud"),
        (serial("bench", "/dev/ttyUSB0", 13_000_000), "invalid_baud"),
    ] {
        let error = self::serial(&request).unwrap_err();
        assert_eq!(error.code(), code, "{request:?}");
    }
}

fn firmware_status(s: verlet_core::probe::FirmwareStatus) -> pb::FirmwareStatus {
    use verlet_core::probe::Health;
    pb::FirmwareStatus {
        expected: Some(identity(s.expected)),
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

#[test]
fn a_daemon_client_derives_the_actions_of_the_local_session() {
    use verlet_core::{ActionReason, Runtime, SessionAction};

    const BASE: u32 = 0x2000_0000;
    // One up channel with two pending bytes. Its ring follows the descriptor.
    let image = [
        u32::from_le_bytes(*b"SEGG"),
        u32::from_le_bytes(*b"ER R"),
        u32::from_le_bytes(*b"TT\0\0"),
        0,
        1,
        0,
        0,
        BASE + 48,
        8,
        2,
        0,
        0,
        u32::from_le_bytes(*b"ok\0\0"),
    ];
    let words = (0..).map(|i| u64::from(BASE) + i * 4).zip(image).collect();
    let layout = ProbeMemory::new("STM32H723VG")
        .unwrap()
        .with_rtt(BASE.into())
        .unwrap()
        .layout("bench".parse().unwrap(), vec![])
        .unwrap()
        .with_mock_ram(words);
    let runtime = Runtime::new();
    let id = runtime
        .attach_mock_probe(
            layout,
            "1209:4853:map".parse().unwrap(),
            SwdSpeed::Auto,
            AttachMode::MemAp,
        )
        .unwrap();
    let session = runtime.client().open(id).unwrap();
    let remote = || {
        // Through the encoded bytes, as over the socket.
        use prost::Message;
        let bytes = status(&session, false).encode_to_vec();
        let reply = pb::SessionStatus::decode(bytes.as_slice()).unwrap();
        parse_session_status(reply)
            .unwrap()
            .actions(session.target())
    };
    let rtt = |actions: &[SessionAction]| match actions {
        [SessionAction::ReadRttUp(rtt), SessionAction::InspectProbe] => rtt.clone(),
        other => panic!("{other:?}"),
    };

    let before = remote();
    assert_eq!(before, session.capability_map().actions);
    assert_eq!(rtt(&before).reason(), Some(ActionReason::ChannelUnchecked));
    assert_eq!(rtt(&before).up_count(), None);

    assert_eq!(session.read_rtt(0, 0).unwrap().bytes, b"ok");
    assert!(session.read_rtt(1, 0).is_err());
    let after = remote();
    assert_eq!(after, session.capability_map().actions);
    let seen = rtt(&after);
    assert_eq!(seen.up_count(), Some(1));
    assert_eq!(seen.channel_reason(0), None);
    assert_eq!(
        seen.channel_reason(1),
        Some(ActionReason::ChannelOutOfRange)
    );
    runtime.shutdown().unwrap();
}

#[test]
fn a_reply_without_observations_claims_only_what_it_proves() {
    use verlet_core::{
        ActionReason, Connection, Device, Interface, SessionAction, Target, TraceAccess, Transport,
    };

    let target = |device, interface, transport| Target {
        id: "bench".parse().unwrap(),
        connection: Connection {
            device,
            interface,
            transport,
        },
    };
    let probe = target(Device::Probe, Interface::Debug, Transport::Swd);
    let serial = target(Device::Serial, Interface::Runtime, Transport::Usart);
    // What a daemon from before the session map sends.
    let old = |rtt_address| {
        parse_session_status(pb::SessionStatus {
            rtt_address,
            ..Default::default()
        })
        .unwrap()
    };
    assert_eq!(old(None).observations, None);

    // An address is explicit evidence. Its channels are still unchecked.
    let [SessionAction::ReadRttUp(rtt)] = &old(Some(0x2000_0000)).actions(&probe)[..] else {
        panic!("expected the RTT action")
    };
    assert_eq!(rtt.reason(), Some(ActionReason::ChannelUnchecked));
    // No address is not proof that RTT is off, so nothing is claimed.
    assert_eq!(old(None).actions(&probe), []);
    // A serial session has a trace reader. Its profiler is unchecked.
    assert_eq!(
        old(None).actions(&serial),
        [SessionAction::StartTaskTrace(TraceAccess::new(None, false))]
    );
    assert_eq!(old(Some(0x2000_0000)).actions(&serial).len(), 1);

    // A current daemon knows that RTT is off and says so.
    let current = parse_session_status(pb::SessionStatus {
        observations: Some(Box::new(pb::SessionObservations {
            serial_baud: None,
            rtt: Some(pb::RttObservations::default()),
            trace: None,
        })),
        ..Default::default()
    })
    .unwrap();
    let [SessionAction::ReadRttUp(rtt)] = &current.actions(&probe)[..] else {
        panic!("expected the RTT action")
    };
    assert_eq!(rtt.reason(), Some(ActionReason::RttDisabled));
}
