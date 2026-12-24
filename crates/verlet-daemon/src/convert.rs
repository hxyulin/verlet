//! Conversions that need the probe driver or an open session. The others are
//! in [`verlet_client::convert`].

use verlet_core::probe::{
    AttachMode, ProbeEntry, ProbeLayout, ProbeMemory, ProbeSelector, SwdSpeed,
};

pub use verlet_client::convert::*;

use crate::{Error, pb};

/// The parts of an SWD attachment, validated on both sides of the socket.
pub struct Probe {
    pub layout: ProbeLayout,
    pub selector: ProbeSelector,
    pub speed: SwdSpeed,
    pub mode: AttachMode,
}

/// Rebuild the layout from declarations. This opens no device. `edit` makes
/// every signal a parameter that clients write straight to RAM.
pub fn probe(swd: pb::Swd, rtt: Option<u64>, edit: bool) -> Result<Probe, Error> {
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
    let layout = if edit {
        if !swd.sdk.is_empty() {
            return Err(Error::invalid("cannot combine SDK and RAM edits"));
        }
        memory.layout_entries(target, entries(swd.signals, swd.identified, true)?)?
    } else if idle {
        let identity = swd
            .identified
            .map(|v| parse_identity(v.identity.ok_or_else(Error::malformed)?))
            .transpose()?;
        memory
            .idle_layout(target, identity)?
            .with_stm32(parse_stm32(swd.stm32))
    } else if swd.sdk.is_empty() && manual {
        memory.layout_entries(target, entries(swd.signals, swd.identified, false)?)?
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

pub fn entries(
    plain: Vec<pb::MemorySignal>,
    verified: Option<pb::IdentifiedSignals>,
    edit: bool,
) -> Result<Vec<ProbeEntry>, Error> {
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
        .map(|signal| {
            let entry = if edit {
                signal.into_debug_parameter()
            } else {
                ProbeEntry::from(signal)
            };
            entry.with_identity(identity)
        })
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
