//! Source-time matching. A snapshot supplies boundary evidence independently
//! of its payloads, so a crop is never mistaken for a drained stream.
use super::{
    Break, Observation,
    evaluate::{Column, Timeline},
};
use std::{ops::Range, sync::Arc};
use verlet_core::{ClockSource, SessionId, WatchEvent};

/// Identity within the host process. Assign a distinct token to each recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Run {
    /// One managed attachment.
    Live(SessionId),
    /// Daemon instance and attachment number.
    Service([u8; 16], u64),
    /// Caller-assigned identity of one capture, independent of its start time.
    Recording(u64),
}

/// Timestamps are comparable only within one run and clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Domain {
    /// Session or capture identity.
    pub run: Run,
    /// Source of the microsecond timestamps.
    pub clock: ClockSource,
}

/// How a secondary timeline supplies an operand at the driver's time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Alignment {
    /// Require one sample with an equal timestamp.
    #[default]
    Exact,
    /// Use the most recent unique sample at or before the driver.
    Previous {
        /// Inclusive age limit. Compilation checks the combined history budget.
        max_age_us: u64,
    },
}

/// A named expression with optional cross-timeline alignment.
#[derive(Clone, Copy, Debug)]
pub struct Formula<'a> {
    /// Output key in the shared namespace.
    pub key: &'a str,
    /// Formula source.
    pub expression: &'a str,
    /// Required only where the expression combines distinct operand timelines.
    pub driver: Option<&'a str>,
    /// Per-secondary policy overrides. Omitted entries use exact matching.
    pub align: &'a [(&'a str, Alignment)],
}

impl<'a> Formula<'a> {
    /// Define an expression with an inferred timeline.
    pub fn new(key: &'a str, expression: &'a str) -> Self {
        Self {
            key,
            expression,
            driver: None,
            align: &[],
        }
    }

    /// Select the output timeline and override any secondary policies.
    pub fn on(mut self, driver: &'a str, align: &'a [(&'a str, Alignment)]) -> Self {
        self.driver = Some(driver);
        self.align = align;
        self
    }
}

/// Evidence about the right edge of a retained input history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    /// Further events may arrive, including duplicates of the last timestamp.
    Live,
    /// A live snapshot that cannot resolve its pending tail.
    Frozen,
    /// First omitted source timestamp immediately after a replay slice.
    Next(u64),
    /// The last timestamp is sealed. Never extrapolate beyond it.
    Drained,
    /// The reader was intentionally stopped.
    Stopped,
    /// Terminal source error after draining the retained observations.
    Failed(Arc<str>),
}

/// Bounded observations from one uninterrupted binding, in acquisition order.
#[derive(Clone, Debug)]
pub struct Snapshot<'a> {
    /// Must agree with the domain declared at compilation.
    pub domain: Domain,
    /// Include warm-up and any available neighbors, up to the history limit.
    pub events: &'a [WatchEvent],
    /// Output positions when this input drives a result. Matching uses all events.
    pub visible: Range<usize>,
    /// Time of the immediately preceding omitted event, if any.
    pub before_us: Option<u64>,
    /// Evidence for deciding the final timestamp group.
    pub end: End,
}

impl<'a> Snapshot<'a> {
    /// Use the entire supplied history from the start of the binding.
    pub fn new(domain: Domain, events: &'a [WatchEvent], end: End) -> Self {
        Self {
            domain,
            events,
            visible: 0..events.len(),
            before_us: None,
            end,
        }
    }
}

/// A secondary operand was unavailable at a decided driver position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Miss {
    /// No eligible sample existed.
    NoMatch,
    /// The latest sample exceeded the configured age.
    Stale {
        /// Age in source microseconds.
        age_us: u64,
    },
    /// Multiple observations shared the candidate time.
    Ambiguous,
    /// A history boundary prevents deciding the match.
    Incomplete,
    /// The driver has passed the last timestamp of this input.
    Ended(End),
    /// The selected source or native transform reported a break.
    Invalid {
        /// Original source sequence. Several driver positions can refer to one loss.
        sequence: u64,
        /// Original break, including the count and reason for a gap.
        cause: Break,
    },
}

/// Source position selected before evaluating an aligned operand.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Match {
    /// Index into the secondary snapshot, including its warm-up prefix.
    Sample {
        /// Position in the original event slice.
        index: usize,
        /// Elapsed source microseconds. Zero denotes an exact match.
        age_us: u64,
    },
    /// The time or source data ruled out a match.
    Missing(Arc<Miss>),
    /// Future delivery could still change the decision.
    Pending,
}

/// One shared position map per driver, secondary key and policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Matches {
    /// Secondary raw key.
    pub input: Arc<str>,
    /// Matching policy used by this dependency.
    pub policy: Alignment,
    /// One decision per visible driver event, including the pending suffix.
    pub positions: Arc<[Match]>,
}

/// Decided output prefix and alignment evidence for a requested expression.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AlignedSeries {
    /// Driver positions with final decisions. Includes gaps and calculation errors.
    pub observations: Arc<[Observation]>,
    /// Discontinuities before decided points, including intervening secondary losses.
    pub break_before: Arc<[bool]>,
    /// Number of visible driver positions still waiting on an open stream.
    pub pending: usize,
    /// Matching evidence inherited through all named dependencies.
    pub matches: Vec<Matches>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Join {
    pub driver: usize,
    pub secondary: usize,
    pub policy: Alignment,
}

struct Candidate {
    time: u64,
    position: Match,
}

impl Candidate {
    fn select(&self, time: u64, policy: Alignment) -> Match {
        let age_us = time - self.time;
        if let Match::Missing(reason) = &self.position
            && matches!(
                **reason,
                Miss::Invalid {
                    cause: Break::Gap { .. },
                    ..
                } | Miss::Incomplete
            )
        {
            return self.position.clone();
        }
        match policy {
            Alignment::Exact if age_us != 0 => Match::Missing(Arc::new(Miss::NoMatch)),
            Alignment::Previous { max_age_us } if age_us > max_age_us => {
                Match::Missing(Arc::new(Miss::Stale { age_us }))
            }
            _ => match &self.position {
                Match::Sample { index, .. } => Match::Sample {
                    index: *index,
                    age_us,
                },
                other => other.clone(),
            },
        }
    }
}

impl Timeline {
    // Consume a whole timestamp group once, even if many driver samples
    // select it. Source loss takes precedence over duplicate samples.
    fn advance(&self, cursor: &mut usize) -> Candidate {
        let start = *cursor;
        let time = self.positions[start].time_us;
        let mut gap = None;
        while *cursor < self.positions.len() && self.positions[*cursor].time_us == time {
            if matches!(self.raw.values[*cursor], Err(Break::Gap { .. })) {
                gap.get_or_insert(*cursor);
            }
            *cursor += 1;
        }
        let position = if start == 0 && self.before_us == Some(time) {
            Match::Missing(Arc::new(Miss::Incomplete))
        } else if gap.is_none() && *cursor - start > 1 {
            Match::Missing(Arc::new(Miss::Ambiguous))
        } else {
            let index = gap.unwrap_or(start);
            match &self.raw.values[index] {
                Ok(_) => Match::Sample { index, age_us: 0 },
                Err(cause) => Match::Missing(Arc::new(Miss::Invalid {
                    sequence: self.positions[index].sequence,
                    cause: cause.clone(),
                })),
            }
        };
        Candidate { time, position }
    }

    fn decide(&self, time: u64, candidate: Option<&Candidate>, policy: Alignment) -> Match {
        // Equality does not seal a timestamp: another equal event can arrive.
        let last = self.positions.last().map(|p| p.time_us);
        match &self.end {
            End::Next(next) if *next <= time => return Match::Missing(Arc::new(Miss::Incomplete)),
            End::Next(_) => {}
            End::Live | End::Frozen if last.is_none_or(|t| t <= time) => {
                return if self.end == End::Live {
                    Match::Pending
                } else {
                    Match::Missing(Arc::new(Miss::Incomplete))
                };
            }
            End::Drained | End::Stopped | End::Failed(_) if last.is_none_or(|t| t < time) => {
                return Match::Missing(Arc::new(Miss::Ended(self.end.clone())));
            }
            _ => {}
        }
        match candidate {
            Some(group) => group.select(time, policy),
            None if self.before_us.is_some() => Match::Missing(Arc::new(Miss::Incomplete)),
            None => Match::Missing(Arc::new(Miss::NoMatch)),
        }
    }
}

impl Matches {
    pub(super) fn build(
        input: &str,
        policy: Alignment,
        driver: &Timeline,
        secondary: &Timeline,
    ) -> Self {
        let mut candidate = None;
        let mut cursor = 0;
        let positions = driver
            .positions
            .iter()
            .map(|p| {
                while cursor < secondary.positions.len()
                    && secondary.positions[cursor].time_us <= p.time_us
                {
                    candidate = Some(secondary.advance(&mut cursor));
                }
                secondary.decide(p.time_us, candidate.as_ref(), policy)
            })
            .collect();
        Self {
            input: input.into(),
            policy,
            positions,
        }
    }

    // A native transform may be unavailable even when its raw position
    // matched. Never search further back for an older valid result.
    pub(super) fn project(
        &self,
        driver: &Timeline,
        secondary: &Timeline,
        source: &Column,
    ) -> Column {
        let mut values = Vec::new();
        let mut cuts = Vec::new();
        let mut next = 0;
        let missing = |reason| Break::Alignment {
            input: self.input.clone(),
            reason,
        };
        for (i, position) in self.positions.iter().enumerate() {
            let mut cut = driver.raw.cuts[i];
            let value = match position {
                Match::Pending => break,
                Match::Missing(reason) => Err(missing(reason.clone())),
                Match::Sample { index, .. } => {
                    // A loss can lie entirely between two valid matches.
                    while next <= *index {
                        cut |= source.cuts[next] || source.values[next].is_err();
                        next += 1;
                    }
                    source.values[*index].clone().map_err(|cause| {
                        missing(Arc::new(Miss::Invalid {
                            sequence: secondary.positions[*index].sequence,
                            cause,
                        }))
                    })
                }
            };
            values.push(match &driver.raw.values[i] {
                Err(reason @ Break::Gap { .. }) => Err(reason.clone()),
                _ => value,
            });
            cuts.push(cut);
        }
        Column {
            values: values.into(),
            cuts: cuts.into(),
        }
    }
}
