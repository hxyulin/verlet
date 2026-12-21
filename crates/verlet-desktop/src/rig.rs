//! A small example arm posed from recorded or live scalar histories.
//! The chart board supplies observations and a source timestamp. This module
//! never reads a clock, extrapolates a sample or writes to a target.
#[cfg(any(feature = "mock", test))]
pub mod demo;
pub mod scene;

use crate::history::{Event, Sample};
use std::f64::consts::PI;
use verlet_core::{ClockSource, Descriptor, ScalarType, Type, Unit, WatchEvent};

pub const JOINTS: usize = 3;

/// The shortest age that counts as stale, whatever the requested rate.
const MIN_STALE_US: u64 = 100_000;
/// Sample periods a joint can miss before its angle is stale.
const STALE_PERIODS: u64 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AngleUnit {
    Radians,
    Degrees,
}

impl AngleUnit {
    pub fn declared(unit: &Unit) -> Option<Self> {
        match unit.to_string().as_str() {
            "rad" => Some(Self::Radians),
            "deg" | "°" => Some(Self::Degrees),
            _ => None,
        }
    }
}

/// An undeclared unit is accepted but stays unknown until the user picks one.
pub fn accepts(descriptor: &Descriptor) -> bool {
    matches!(&descriptor.ty, Type::Scalar(ty) if *ty != ScalarType::Bool)
        && descriptor
            .unit
            .as_ref()
            .is_none_or(|u| AngleUnit::declared(u).is_some())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Measured,
    Commanded,
}

impl Role {
    pub const ALL: [Self; 2] = [Self::Measured, Self::Commanded];

    pub fn name(self) -> &'static str {
        match self {
            Self::Measured => "Measured",
            Self::Commanded => "Commanded",
        }
    }
}

/// One signal and the calibration that maps it to a joint angle.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Channel {
    pub signal: Option<usize>,
    pub unit: Option<AngleUnit>,
    pub reversed: bool,
    /// Degrees as typed. Empty means zero.
    pub offset: String,
}

impl Channel {
    /// Returns radians. The sign applies to the signal, then the offset is added.
    pub fn joint_angle(&self, raw: f64) -> Result<f64, &'static str> {
        let scale = match self.unit.ok_or("Choose rad or deg")? {
            AngleUnit::Radians => 1.,
            AngleUnit::Degrees => PI / 180.,
        };
        let offset = match self.offset.trim() {
            "" => 0.,
            text => text.parse::<f64>().map_err(|_| "Invalid offset")?,
        };
        let sign = if self.reversed { -1. } else { 1. };
        let angle = sign * raw * scale + offset.to_radians();
        angle.is_finite().then_some(angle).ok_or("Invalid angle")
    }

    /// Reads the joint at `at` on `clock`. Newer events are never used.
    pub fn read(&self, input: Option<&Input>, clock: ClockSource, at: Option<u64>) -> Reading {
        let unknown = |evidence| Reading {
            angle: None,
            sample: None,
            evidence,
        };
        if self.signal.is_none() {
            return unknown(Evidence::Unbound);
        }
        let Some(input) = input else {
            return unknown(Evidence::NotWatched);
        };
        if input.clock != clock {
            return unknown(Evidence::OtherClock);
        }
        let Some((event, age_us)) = input.event.as_ref().zip(at).and_then(|(event, at)| {
            let event = Event::from(event);
            Some((event, at.checked_sub(event.time())?))
        }) else {
            return unknown(Evidence::NoSample);
        };
        let sample = match event {
            Event::Sample(sample) => sample,
            Event::Gap { count, reason, .. } => {
                return unknown(Evidence::Gap {
                    count,
                    reason: reason.to_string(),
                });
            }
            Event::WarmingUp { .. } => return unknown(Evidence::NoSample),
            Event::Invalid { reason, .. } => return unknown(Evidence::Invalid(reason)),
        };
        let angle = sample
            .value
            .number(0)
            .ok_or("Non-finite sample")
            .and_then(|raw| self.joint_angle(raw));
        let (angle, evidence) = match angle {
            Err(reason) => (None, Evidence::Invalid(reason)),
            Ok(angle) if input.ended => (Some(angle), Evidence::Ended),
            Ok(angle) if age_us > stale_after(input.rate_hz) => {
                (Some(angle), Evidence::Stale { age_us })
            }
            Ok(angle) => (Some(angle), Evidence::Fresh),
        };
        Reading {
            angle,
            sample: Some(sample),
            evidence,
        }
    }
}

fn stale_after(rate_hz: u32) -> u64 {
    (STALE_PERIODS * 1_000_000 / u64::from(rate_hz.max(1))).max(MIN_STALE_US)
}

/// The latest observation at or before the requested source timestamp.
pub struct Input {
    pub clock: ClockSource,
    pub rate_hz: u32,
    pub event: Option<WatchEvent>,
    /// The reader stopped or failed and `event` is its last observation.
    pub ended: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Evidence {
    Fresh,
    Stale { age_us: u64 },
    Ended,
    Gap { count: u64, reason: String },
    Invalid(&'static str),
    NoSample,
    NotWatched,
    OtherClock,
    Unbound,
}

/// How far the drawing can rely on an angle, from best to worst.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Trust {
    Known,
    /// The last sample is still shown, but newer data is overdue or ended.
    Held,
    Unknown,
}

impl Evidence {
    pub fn trust(&self) -> Trust {
        match self {
            Self::Fresh => Trust::Known,
            Self::Stale { .. } | Self::Ended => Trust::Held,
            _ => Trust::Unknown,
        }
    }

    /// Nothing for a fresh angle. The value alone is enough.
    pub fn note(&self) -> Option<String> {
        Some(match self {
            Self::Fresh => return None,
            Self::Stale { age_us } => format!("Stale {} ms", age_us / 1000),
            Self::Ended => "Ended".into(),
            Self::Gap { count, .. } => format!("Gap ×{count}"),
            Self::Invalid(reason) => (*reason).into(),
            Self::NoSample => "No sample".into(),
            Self::NotWatched => "Not watched".into(),
            Self::OtherClock => "Different clock".into(),
            Self::Unbound => "No signal".into(),
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    /// Radians. Absent whenever the evidence is unknown.
    pub angle: Option<f64>,
    pub sample: Option<Sample>,
    pub evidence: Evidence,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Link {
    pub angle: f64,
    pub trust: Trust,
}

/// A link is only as reliable as every joint between it and the base.
/// Unknown joints take their zero angle so the outline still has a shape.
pub fn chain(readings: [&Reading; JOINTS]) -> [Link; JOINTS] {
    let mut trust = Trust::Known;
    readings.map(|r| {
        trust = trust.max(r.evidence.trust());
        Link {
            angle: r.angle.unwrap_or_default(),
            trust,
        }
    })
}

/// Model view state for one tab or recording. It is not saved.
#[derive(Default)]
pub struct Rig {
    pub joint: usize,
    pub channels: [[Channel; 2]; JOINTS],
    pub query: [String; 2],
    pub camera: scene::Camera,
    /// Camera at the start of an orbit drag.
    pub drag: Option<scene::Camera>,
    pub error: Option<String>,
}

impl Rig {
    pub fn channel(&mut self, joint: usize, role: Role) -> &mut Channel {
        &mut self.channels[joint][role as usize]
    }

    /// One pose has one clock. The first bound signal that still exists sets it.
    pub fn clock(&self, clock_of: impl Fn(usize) -> Option<ClockSource>) -> Option<ClockSource> {
        self.channels
            .iter()
            .flatten()
            .filter_map(|c| c.signal)
            .find_map(clock_of)
    }

    /// Replaces a channel and its calibration.
    pub fn bind(
        &mut self,
        joint: usize,
        role: Role,
        signal: usize,
        unit: Option<&Unit>,
        clock_of: impl Fn(usize) -> Option<ClockSource>,
    ) -> Result<(), String> {
        let previous = std::mem::take(self.channel(joint, role));
        if let (Some(own), Some(other)) = (clock_of(signal), self.clock(&clock_of))
            && own != other
        {
            *self.channel(joint, role) = previous;
            return Err(format!(
                "This signal uses the {own} clock. The model uses the {other} clock."
            ));
        }
        *self.channel(joint, role) = Channel {
            signal: Some(signal),
            unit: unit.and_then(AngleUnit::declared),
            ..Channel::default()
        };
        Ok(())
    }
}

#[cfg(test)]
mod tests;
