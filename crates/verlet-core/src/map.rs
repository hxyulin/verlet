//! One view of an open session: its typed catalog and the session actions
//! beside it. A map is a snapshot of facts the owner already holds.
//! Building one sends nothing to the target, starts no reader and moves
//! no cursor.

use crate::{Availability, Binding, Capability, Session, Target};

/// Up-channel indices the host accepts. The firmware can have fewer.
pub const RTT_CHANNEL_LIMIT: u32 = 32;
/// Capacity in bytes retained per console stream.
pub const CONSOLE_HISTORY_BYTES: usize = 64 * 1024;
/// Maximum number of serial bytes returned in one poll.
pub const SERIAL_CHUNK_BYTES: usize = 4096;
/// Host history that the readers of one active up channel share.
pub const RTT_HISTORY_BYTES: usize = CONSOLE_HISTORY_BYTES;
/// Most target bytes that one read at the tail drains.
pub const RTT_MAX_DRAIN_BYTES: usize = 512;

/// The catalog of one open handle with the actions of its attachment.
///
/// The catalog iterator borrows the handle and keeps catalog order. A
/// firmware capability ID never names an action.
#[derive(Clone, Debug)]
pub struct SessionMap<'a, I>
where
    I: Iterator<Item = (&'a Capability, &'a [Binding])>,
{
    /// The target and route of this handle.
    pub target: &'a Target,
    /// Typed capabilities with their live bindings, as at open.
    pub capabilities: I,
    /// Session actions in declaration order. Unrelated actions are absent.
    pub actions: Vec<SessionAction>,
}

/// An operation on the attachment itself, outside the typed catalog.
///
/// Readiness describes the owner. A client can still lack the grant, the
/// tool or a local decoder, and execution rechecks every prerequisite.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionAction {
    /// Read retained records with an independent cursor per client.
    ReadHistory {
        /// Record schema and available statistics.
        kind: crate::HistoryKind,
        /// Number of sources.
        sources: usize,
        /// Why the session refuses a read.
        blocked: Option<ActionReason>,
    },
    /// Read bytes of an RTT up channel by channel and cursor.
    ReadRttUp(RttAccess),
    /// Read the host history of a receive-only serial port.
    ReadSerial {
        /// Configured line rate in baud.
        baud: u32,
        /// The port has closed.
        closed: bool,
    },
    /// Reserve the single task trace reader and consume its records.
    StartTaskTrace(TraceAccess),
    /// Show the owner's SWD clock and transfer counters.
    InspectProbe,
    /// Show the negotiated limits and counters of the firmware link.
    InspectLink,
    /// Show the expected and observed build identity and its health.
    InspectFirmware,
}

impl SessionAction {
    /// The external spelling, as in CLI and MCP output.
    pub fn name(&self) -> &'static str {
        match self {
            Self::ReadHistory { .. } => "read_history",
            Self::ReadRttUp(_) => "read_rtt_up",
            Self::ReadSerial { .. } => "read_serial",
            Self::StartTaskTrace(_) => "start_task_trace",
            Self::InspectProbe => "inspect_probe",
            Self::InspectLink => "inspect_link",
            Self::InspectFirmware => "inspect_firmware",
        }
    }

    /// The owner's readiness, with an explanation for a person. For RTT
    /// this describes a channel that is not selected yet.
    pub fn availability(&self) -> Availability {
        self.reason()
            .map_or(Availability::Available, ActionReason::availability)
    }

    /// Why the action is not known to be ready. `None` when available.
    pub fn reason(&self) -> Option<ActionReason> {
        match self {
            Self::ReadHistory { blocked, .. } => *blocked,
            Self::ReadRttUp(rtt) => rtt.reason(),
            Self::ReadSerial { closed, .. } => closed.then_some(ActionReason::SessionClosed),
            Self::StartTaskTrace(trace) => trace.reason(),
            Self::InspectProbe | Self::InspectLink | Self::InspectFirmware => None,
        }
    }

    /// How readers share the action. `None` for a passive inspection.
    pub fn sharing(&self) -> Option<Sharing> {
        match self {
            Self::ReadHistory { .. } | Self::ReadRttUp(_) | Self::ReadSerial { .. } => {
                Some(Sharing::Shared)
            }
            Self::StartTaskTrace(_) => Some(Sharing::Exclusive),
            Self::InspectProbe | Self::InspectLink | Self::InspectFirmware => None,
        }
    }

    /// What execution can change on the target.
    pub fn effects(&self) -> &'static [Effect] {
        match self {
            Self::ReadHistory { .. } => &[],
            Self::ReadRttUp(_) => &[Effect::AdvanceTargetReadOffset],
            Self::StartTaskTrace(_) => &[Effect::ConsumeTraceRecords],
            Self::InspectProbe
            | Self::InspectLink
            | Self::InspectFirmware
            | Self::ReadSerial { .. } => &[],
        }
    }
}

/// How several readers use one action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sharing {
    /// Readers keep independent cursors over one stream.
    Shared,
    /// One reader at a time.
    Exclusive,
}

wire_names!(Sharing, Shared => "shared", Exclusive => "exclusive");

/// A change that executing an action can make on the target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// A read at the tail stores the up channel's read offset.
    AdvanceTargetReadOffset,
    /// Records leave the target with the read.
    ConsumeTraceRecords,
}

wire_names!(
    Effect,
    AdvanceTargetReadOffset => "advance_target_read_offset",
    ConsumeTraceRecords => "consume_trace_records",
);

/// Why an action or an RTT channel is not known to be ready. The
/// [`Display`](std::fmt::Display) form is the stable code. Clients render
/// [`Self::explanation`] and compare codes, never prose.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionReason {
    /// No read has checked this RTT channel. An explicit read may.
    ChannelUnchecked,
    /// No trace reply has shown whether the firmware has a profiler.
    ProfilerUnchecked,
    /// The probe was attached without RTT. No refresh enables it.
    RttDisabled,
    /// The monitored firmware identity is not confirmed right now.
    IdentityUnavailable,
    /// The attachment has ended.
    SessionClosed,
    /// A read offset store on this channel may not have reached the target.
    CursorUncertain,
    /// The firmware has no up channel at this index.
    ChannelOutOfRange,
    /// Another reader holds the task trace.
    TraceBusy,
    /// The firmware refused the trace request.
    TraceUnsupported,
}

wire_names!(
    ActionReason,
    ChannelUnchecked => "channel_unchecked",
    ProfilerUnchecked => "profiler_unchecked",
    RttDisabled => "rtt_disabled",
    IdentityUnavailable => "identity_unavailable",
    SessionClosed => "session_closed",
    CursorUncertain => "cursor_uncertain",
    ChannelOutOfRange => "channel_out_of_range",
    TraceBusy => "trace_busy",
    TraceUnsupported => "trace_unsupported",
);

impl ActionReason {
    /// One sentence for a person, with the next step where there is one.
    pub fn explanation(self) -> &'static str {
        match self {
            Self::ChannelUnchecked => "No read has checked this RTT channel yet",
            Self::ProfilerUnchecked => {
                "No trace reply has confirmed the firmware's task profiler yet"
            }
            Self::RttDisabled => {
                "RTT is off for this attachment. Reattach the probe with RTT enabled"
            }
            Self::IdentityUnavailable => {
                "Reads are paused until the board reports the expected build ID and its loop counter advances"
            }
            Self::SessionClosed => "This attachment has ended. Reattach to continue",
            Self::CursorUncertain => {
                "A read offset store may not have reached the target. Reattach the probe before reading this channel"
            }
            Self::ChannelOutOfRange => "The firmware has no RTT up channel at this index",
            Self::TraceBusy => "Another reader holds the task trace of this session",
            Self::TraceUnsupported => "This firmware has no task profiler on the link",
        }
    }

    /// The availability state this reason stands for, with its explanation.
    pub fn availability(self) -> Availability {
        self.state(self.explanation().into())
    }

    fn state(self, explanation: String) -> Availability {
        match self {
            Self::ChannelUnchecked | Self::ProfilerUnchecked => Availability::Unknown,
            Self::RttDisabled
            | Self::IdentityUnavailable
            | Self::SessionClosed
            | Self::CursorUncertain
            | Self::TraceBusy => Availability::Blocked(explanation),
            Self::ChannelOutOfRange | Self::TraceUnsupported => {
                Availability::Unsupported(explanation)
            }
        }
    }
}

/// RTT configuration of an SWD attachment and what explicit reads have
/// observed. Looking at it reads no RAM.
///
/// A successful read of one channel says nothing about another. A block
/// on the whole route overrides every channel.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RttAccess {
    /// Applies to every channel.
    block: Option<ActionReason>,
    up_count: Option<u32>,
    /// One bit per channel index.
    validated: u32,
    blocked: u32,
}

impl RttAccess {
    /// An attachment opened without RTT.
    pub fn disabled() -> Self {
        Self {
            block: Some(ActionReason::RttDisabled),
            ..Self::default()
        }
    }

    /// An RTT-enabled attachment before its first explicit read.
    pub fn unchecked() -> Self {
        Self::default()
    }

    /// An RTT-enabled attachment with the owner's observations. `None` if
    /// the count or an index exceeds [`RTT_CHANNEL_LIMIT`].
    pub fn observed(
        up_count: Option<u32>,
        validated: impl IntoIterator<Item = u32>,
        blocked: impl IntoIterator<Item = u32>,
    ) -> Option<Self> {
        fn mask(indices: impl IntoIterator<Item = u32>) -> Option<u32> {
            indices.into_iter().try_fold(0, |mask, index| {
                (index < RTT_CHANNEL_LIMIT).then(|| mask | 1 << index)
            })
        }
        if up_count.is_some_and(|count| count > RTT_CHANNEL_LIMIT) {
            return None;
        }
        Some(Self {
            block: None,
            up_count,
            validated: mask(validated)?,
            blocked: mask(blocked)?,
        })
    }

    /// Up channels in the control block at the last read that saw a valid
    /// header. `None` until then. This is not the host limit.
    pub fn up_count(&self) -> Option<u32> {
        self.up_count
    }

    /// Channels whose descriptor the last read validated, in ascending order.
    pub fn validated(&self) -> impl Iterator<Item = u32> + use<> {
        indices(self.validated)
    }

    /// Channels that refuse drains until reattachment, in ascending order.
    pub fn blocked(&self) -> impl Iterator<Item = u32> + use<> {
        indices(self.blocked)
    }

    /// Channels with an observation, in ascending order.
    pub fn channels(&self) -> impl Iterator<Item = u32> + use<> {
        indices(self.validated | self.blocked)
    }

    /// Readiness of a channel that is not selected yet. It stays unknown
    /// until every channel the firmware has was validated.
    pub fn availability(&self) -> Availability {
        self.reason()
            .map_or(Availability::Available, ActionReason::availability)
    }

    /// The reason behind [`Self::availability`].
    pub fn reason(&self) -> Option<ActionReason> {
        if self.block.is_some() {
            return self.block;
        }
        let Some(count @ 1..=RTT_CHANNEL_LIMIT) = self.up_count else {
            return Some(ActionReason::ChannelUnchecked);
        };
        let every = u32::MAX >> (RTT_CHANNEL_LIMIT - count);
        (self.validated & !self.blocked & every != every).then_some(ActionReason::ChannelUnchecked)
    }

    /// Readiness of one up channel, with an explanation for a person.
    pub fn channel_availability(&self, channel: u32) -> Availability {
        let Some(reason) = self.channel_reason(channel) else {
            return Availability::Available;
        };
        let explanation = match (reason, self.up_count) {
            (ActionReason::ChannelOutOfRange, _) if channel >= RTT_CHANNEL_LIMIT => {
                format!("RTT channel index must be below {RTT_CHANNEL_LIMIT}")
            }
            (ActionReason::ChannelOutOfRange, Some(count)) => {
                let last = match count {
                    0 => "no RTT up channels".into(),
                    1 => "one RTT up channel, index 0".into(),
                    _ => format!("RTT up channels 0 to {}", count - 1),
                };
                format!("The firmware has {last}")
            }
            _ => reason.explanation().into(),
        };
        reason.state(explanation)
    }

    /// The reason behind [`Self::channel_availability`].
    pub fn channel_reason(&self, channel: u32) -> Option<ActionReason> {
        if self.block.is_some() {
            return self.block;
        }
        if channel >= RTT_CHANNEL_LIMIT {
            return Some(ActionReason::ChannelOutOfRange);
        }
        let bit = 1 << channel;
        if self.blocked & bit != 0 {
            Some(ActionReason::CursorUncertain)
        } else if self.up_count.is_some_and(|count| channel >= count) {
            Some(ActionReason::ChannelOutOfRange)
        } else if self.validated & bit != 0 {
            None
        } else {
            Some(ActionReason::ChannelUnchecked)
        }
    }

    /// The header of the control block was read. `None` if it was unusable.
    #[cfg(feature = "probe-rs")]
    pub(crate) fn see_count(&mut self, up_count: Option<u32>) {
        // A missing or changed header invalidates all the old descriptors.
        // Keep uncertain cursor stores blocked until reattachment.
        if self.up_count != up_count {
            self.validated = 0;
        }
        self.up_count = up_count;
    }

    /// The outcome of one drain attempt that reached the control block.
    #[cfg(feature = "probe-rs")]
    pub(crate) fn see_channel(&mut self, channel: u32, valid: bool, uncertain: bool) {
        let bit = 1 << channel;
        self.validated = self.validated & !bit | if valid && !uncertain { bit } else { 0 };
        self.blocked = self.blocked & !bit | if uncertain { bit } else { 0 };
    }

    fn gated(mut self, block: Option<ActionReason>) -> Self {
        match block {
            // A closed attachment keeps no observation. The next one starts fresh.
            Some(ActionReason::SessionClosed) => {
                self = Self {
                    block,
                    ..Self::default()
                }
            }
            Some(_) if self.block.is_none() => self.block = block,
            _ => {}
        }
        self
    }
}

fn indices(mask: u32) -> impl Iterator<Item = u32> {
    (0..RTT_CHANNEL_LIMIT).filter(move |index| mask & 1 << index != 0)
}

/// Firmware support for task tracing and occupancy of the reader slot.
/// The two are independent. Looking at them reserves nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TraceAccess {
    supported: Option<bool>,
    busy: bool,
    closed: bool,
}

impl TraceAccess {
    /// `supported` is `None` until a trace reply or a firmware refusal on
    /// this attachment. A timeout is no evidence. `busy` is whether a
    /// reader holds the owner's single slot.
    pub fn new(supported: Option<bool>, busy: bool) -> Self {
        Self {
            supported,
            busy,
            closed: false,
        }
    }

    /// Whether the firmware answered a trace request. An empty batch counts.
    pub fn supported(&self) -> Option<bool> {
        self.supported
    }

    /// Whether a reader holds the slot now.
    pub fn busy(&self) -> bool {
        self.busy
    }

    /// Readiness of a new reader, with an explanation for a person.
    pub fn availability(&self) -> Availability {
        self.reason()
            .map_or(Availability::Available, ActionReason::availability)
    }

    /// The reason behind [`Self::availability`]. A held slot hides the
    /// support state until its release.
    pub fn reason(&self) -> Option<ActionReason> {
        if self.closed {
            Some(ActionReason::SessionClosed)
        } else if self.busy {
            Some(ActionReason::TraceBusy)
        } else {
            match self.supported {
                Some(true) => None,
                Some(false) => Some(ActionReason::TraceUnsupported),
                None => Some(ActionReason::ProfilerUnchecked),
            }
        }
    }
}

/// What the owner of one attachment knows beside its catalog. A local
/// session and a daemon client fill this in and share [`Self::actions`],
/// so both report the same actions for the same facts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionFacts {
    /// CAN histories in the handle catalog.
    pub can_sources: usize,
    /// RTT configuration of an SWD attachment. `None` for other routes
    /// and for an owner that cannot report it.
    pub rtt: Option<RttAccess>,
    /// Line rate of a receive-only serial console.
    pub serial_baud: Option<u32>,
    /// Present for an attachment with a task trace reader.
    pub trace: Option<TraceAccess>,
    /// Probe diagnostics are present.
    pub probe: bool,
    /// Runtime link status is present.
    pub link: bool,
    /// Whether the monitored build identity is confirmed now. `None` if
    /// the probe monitors none.
    pub firmware: Option<bool>,
    /// The attachment has ended. Its diagnostics stay inspectable.
    pub closed: bool,
}

impl SessionFacts {
    /// Records a monitored identity. An unconfirmed one suspends target
    /// reads. A restart, a mismatch and a disconnect end the attachment.
    #[cfg(feature = "probe-rs")]
    pub fn monitor(&mut self, health: crate::probe::Health) {
        use crate::probe::Health;
        self.firmware = Some(health == Health::Matched);
        self.closed |= matches!(
            health,
            Health::Restarted | Health::WrongFirmware | Health::Disconnected
        );
    }

    /// The actions of this attachment, in declaration order.
    pub fn actions(&self) -> Vec<SessionAction> {
        let block = if self.closed {
            Some(ActionReason::SessionClosed)
        } else if self.firmware == Some(false) {
            Some(ActionReason::IdentityUnavailable)
        } else {
            None
        };
        let rtt = self.rtt.clone().map(|rtt| rtt.gated(block));
        let trace = self.trace.map(|trace| TraceAccess {
            closed: self.closed,
            ..trace
        });
        let inspect = [
            (self.probe, SessionAction::InspectProbe),
            (self.link, SessionAction::InspectLink),
            (self.firmware.is_some(), SessionAction::InspectFirmware),
        ];
        rtt.map(SessionAction::ReadRttUp)
            .into_iter()
            .chain(self.serial_baud.map(|baud| SessionAction::ReadSerial {
                baud,
                closed: self.closed,
            }))
            .chain(
                (self.can_sources > 0).then_some(SessionAction::ReadHistory {
                    kind: crate::HistoryKind::Can,
                    sources: self.can_sources,
                    blocked: block,
                }),
            )
            .chain(trace.map(SessionAction::StartTaskTrace))
            .chain(
                inspect
                    .into_iter()
                    .filter_map(|(present, action)| present.then_some(action)),
            )
            .collect()
    }
}

impl Session {
    /// The owner's cached facts beside the catalog. Sends nothing to the
    /// target and waits for no transfer.
    pub fn facts(&self) -> SessionFacts {
        #[allow(unused_mut)]
        let mut facts = SessionFacts {
            closed: self.shared.check_open().is_err(),
            ..SessionFacts::default()
        };
        #[cfg(feature = "probe-rs")]
        {
            facts.can_sources = self.can().map_or(0, |o| o.observers().len());
            facts.rtt = self.rtt_access();
            // Presence needs only an open connection. Sampling all active
            // watches here would duplicate the diagnostics snapshot on every poll.
            facts.probe = !facts.closed && self.probe_speed_khz().is_some();
            if let Some(status) = self.firmware_status() {
                facts.monitor(status.health);
            }
        }
        #[cfg(feature = "serial")]
        {
            facts.serial_baud = self.serial_console.as_ref().map(|s| s.baud);
        }
        #[cfg(feature = "link")]
        {
            facts.trace = self.trace_access();
            facts.link = self.link.is_some();
        }
        facts
    }

    /// The catalog of this handle with the actions of its attachment.
    /// This reads cached state. It sends nothing to the target, starts
    /// no reader and moves no cursor.
    pub fn capability_map(
        &self,
    ) -> SessionMap<'_, impl Iterator<Item = (&Capability, &[Binding])>> {
        SessionMap {
            target: self.target(),
            capabilities: self.discovery(),
            actions: self.facts().actions(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reason(access: &RttAccess, channel: u32) -> Option<ActionReason> {
        // The availability and its reason always agree.
        let reason = access.channel_reason(channel);
        let availability = access.channel_availability(channel);
        match reason {
            None => assert_eq!(availability, Availability::Available),
            Some(reason) => {
                assert_eq!(
                    availability.to_string(),
                    reason.availability().to_string(),
                    "{reason}"
                );
                assert_eq!(
                    availability.reason().is_some(),
                    availability != Availability::Unknown
                );
            }
        }
        reason
    }

    #[test]
    fn rtt_channels_stay_independent_until_each_is_checked() {
        use ActionReason::*;

        let fresh = RttAccess::unchecked();
        assert_eq!(fresh.up_count(), None);
        assert_eq!(fresh.availability(), Availability::Unknown);
        assert_eq!(reason(&fresh, 0), Some(ChannelUnchecked));
        assert_eq!(reason(&fresh, 31), Some(ChannelUnchecked));
        assert_eq!(reason(&fresh, 32), Some(ChannelOutOfRange));
        assert_eq!(fresh.channels().count(), 0);

        // Two channels exist. Validating 0 leaves 1 unchecked.
        let one = RttAccess::observed(Some(2), [0], []).unwrap();
        assert_eq!(one.up_count(), Some(2));
        assert_eq!(reason(&one, 0), None);
        assert_eq!(reason(&one, 1), Some(ChannelUnchecked));
        assert_eq!(reason(&one, 2), Some(ChannelOutOfRange));
        assert_eq!(one.reason(), Some(ChannelUnchecked));
        assert_eq!(
            one.channel_availability(2),
            Availability::Unsupported("The firmware has RTT up channels 0 to 1".into())
        );
        assert_eq!(one.channels().collect::<Vec<_>>(), [0]);

        let both = RttAccess::observed(Some(2), [1, 0], []).unwrap();
        assert_eq!(both.availability(), Availability::Available);

        // An uncertain store blocks its channel alone, and so the route
        // still has a channel to check.
        let uncertain = RttAccess::observed(Some(2), [0], [1]).unwrap();
        assert_eq!(reason(&uncertain, 0), None);
        assert_eq!(reason(&uncertain, 1), Some(CursorUncertain));
        assert_eq!(uncertain.reason(), Some(ChannelUnchecked));
        assert_eq!(uncertain.channels().collect::<Vec<_>>(), [0, 1]);

        let full = RttAccess::observed(Some(32), 0..32, []).unwrap();
        assert_eq!(full.availability(), Availability::Available);
        let none = RttAccess::observed(Some(0), [], []).unwrap();
        assert_eq!(none.availability(), Availability::Unknown);
        assert_eq!(reason(&none, 0), Some(ChannelOutOfRange));

        assert!(RttAccess::observed(Some(33), [], []).is_none());
        assert!(RttAccess::observed(None, [32], []).is_none());
        assert!(RttAccess::observed(None, [], [u32::MAX]).is_none());
    }

    #[test]
    fn a_route_block_overrides_every_channel() {
        use ActionReason::*;

        let disabled = RttAccess::disabled();
        assert_eq!(reason(&disabled, 0), Some(RttDisabled));
        assert_eq!(reason(&disabled, 40), Some(RttDisabled));
        assert!(matches!(
            disabled.availability(),
            Availability::Blocked(hint) if hint.contains("Reattach")
        ));

        let seen = RttAccess::observed(Some(1), [0], []).unwrap();
        let facts = |firmware, closed| SessionFacts {
            rtt: Some(seen.clone()),
            firmware,
            closed,
            ..SessionFacts::default()
        };
        let rtt = |facts: SessionFacts| match facts.actions().remove(0) {
            SessionAction::ReadRttUp(rtt) => rtt,
            other => panic!("{other:?}"),
        };
        assert_eq!(rtt(facts(Some(true), false)), seen);
        assert_eq!(rtt(facts(None, false)), seen);

        // The observation returns with the identity.
        let waiting = rtt(facts(Some(false), false));
        assert_eq!(reason(&waiting, 0), Some(IdentityUnavailable));
        assert_eq!(waiting.reason(), Some(IdentityUnavailable));
        assert_eq!(waiting.up_count(), Some(1));
        assert_eq!(waiting.channels().collect::<Vec<_>>(), [0]);

        // A closed attachment keeps none, and stays disabled if it was.
        let closed = rtt(facts(Some(false), true));
        assert_eq!(reason(&closed, 0), Some(SessionClosed));
        assert_eq!(closed.channels().count(), 0);
        let mut off = facts(None, false);
        off.rtt = Some(RttAccess::disabled());
        off.firmware = Some(false);
        assert_eq!(rtt(off).reason(), Some(RttDisabled));
    }

    #[test]
    fn trace_support_and_occupancy_are_independent() {
        use ActionReason::*;

        for (supported, busy, expected) in [
            (None, false, Some(ProfilerUnchecked)),
            (Some(true), false, None),
            (Some(false), false, Some(TraceUnsupported)),
            (None, true, Some(TraceBusy)),
            (Some(true), true, Some(TraceBusy)),
            (Some(false), true, Some(TraceBusy)),
        ] {
            let trace = TraceAccess::new(supported, busy);
            assert_eq!(trace.reason(), expected);
            assert_eq!((trace.supported(), trace.busy()), (supported, busy));
        }
        assert_eq!(
            TraceAccess::new(None, false).availability(),
            Availability::Unknown
        );
        assert!(matches!(
            TraceAccess::new(Some(false), false).availability(),
            Availability::Unsupported(_)
        ));
        assert!(matches!(
            TraceAccess::new(Some(true), true).availability(),
            Availability::Blocked(_)
        ));
    }

    #[test]
    fn actions_keep_declaration_order_and_omit_unrelated_ones() {
        assert!(SessionFacts::default().actions().is_empty());
        let all = SessionFacts {
            can_sources: 0,
            serial_baud: None,
            rtt: Some(RttAccess::unchecked()),
            trace: Some(TraceAccess::default()),
            probe: true,
            link: true,
            firmware: Some(true),
            closed: false,
        };
        let names = |facts: &SessionFacts| {
            facts
                .actions()
                .iter()
                .map(SessionAction::name)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(&all),
            [
                "read_rtt_up",
                "start_task_trace",
                "inspect_probe",
                "inspect_link",
                "inspect_firmware"
            ]
        );
        let serial = SessionFacts {
            trace: Some(TraceAccess::default()),
            link: true,
            ..SessionFacts::default()
        };
        assert_eq!(names(&serial), ["start_task_trace", "inspect_link"]);

        // Closing blocks the live actions. Diagnostics stay inspectable.
        let closed = SessionFacts {
            closed: true,
            ..all
        };
        let actions = closed.actions();
        assert_eq!(names(&closed).len(), 5);
        for action in &actions[..2] {
            assert_eq!(action.reason(), Some(ActionReason::SessionClosed));
            assert!(matches!(action.availability(), Availability::Blocked(_)));
        }
        for action in &actions[2..] {
            assert_eq!(action.availability(), Availability::Available);
            assert_eq!(action.sharing(), None);
            assert!(action.effects().is_empty());
        }
        assert_eq!(actions[0].sharing(), Some(Sharing::Shared));
        assert_eq!(actions[0].effects(), [Effect::AdvanceTargetReadOffset]);
        assert_eq!(actions[1].sharing(), Some(Sharing::Exclusive));
        assert_eq!(actions[1].effects(), [Effect::ConsumeTraceRecords]);
    }

    #[cfg(feature = "probe-rs")]
    #[test]
    fn firmware_health_gates_reads_and_ends_the_attachment() {
        use crate::probe::Health;

        for (health, firmware, closed) in [
            (Health::Matched, true, false),
            (Health::Unavailable, false, false),
            (Health::Restarted, false, true),
            (Health::WrongFirmware, false, true),
            (Health::Disconnected, false, true),
        ] {
            let mut facts = SessionFacts {
                rtt: Some(RttAccess::unchecked()),
                ..SessionFacts::default()
            };
            facts.monitor(health);
            assert_eq!((facts.firmware, facts.closed), (Some(firmware), closed));
            let actions = facts.actions();
            let expected = match (firmware, closed) {
                (true, _) => ActionReason::ChannelUnchecked,
                (false, false) => ActionReason::IdentityUnavailable,
                (false, true) => ActionReason::SessionClosed,
            };
            assert_eq!(actions[0].reason(), Some(expected), "{health:?}");
            // The evidence of a failure stays inspectable.
            assert_eq!(actions[1], SessionAction::InspectFirmware);
            assert_eq!(actions[1].availability(), Availability::Available);
        }
    }

    #[cfg(feature = "mock")]
    #[test]
    fn a_firmware_id_that_resembles_an_action_stays_a_capability() {
        use crate::{MockSignal, MockTarget, Unit};

        let mut board = MockTarget::new("bench".parse().unwrap());
        for id in ["read_rtt_up", "console.rtt", "start_task_trace"] {
            board
                .add_signal(MockSignal::u64(id.parse().unwrap(), Unit::Count, |us| us))
                .unwrap();
        }
        let session = board.open().unwrap();
        let map = session.capability_map();
        assert_eq!(map.target, session.target());
        assert!(map.actions.is_empty());
        assert!(map.capabilities.eq(session.discovery()));
        assert_eq!(session.discovery().count(), 3);
    }
}
