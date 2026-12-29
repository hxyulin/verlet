//! Threshold detection on one stream, in source order. The detector keeps no
//! clock, buffer or view state, so any caller that replays the same events
//! gets the same crossing.
use std::{cmp::Ordering, fmt};
use verlet_core::{Selector, Value};
use web_time::Duration;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Scalar {
    Integer(i128),
    Float(f64),
    Single(f32),
    Bool(bool),
}

impl Scalar {
    /// Display an integer tag from live or replay history without a float conversion.
    pub fn variant(self, descriptor: &verlet_core::Descriptor) -> Option<String> {
        let Self::Integer(n) = self else { return None };
        Some(
            descriptor
                .variants
                .as_ref()?
                .display(i64::try_from(n).ok()?),
        )
    }

    pub fn integer(self) -> Option<i128> {
        match self {
            Self::Integer(n) => Some(n),
            Self::Bool(b) => Some(i128::from(b)),
            _ => None,
        }
    }
    pub fn origin(self) -> i128 {
        match self {
            Self::Integer(n) if n.unsigned_abs() >= 1 << 53 => n,
            _ => 0,
        }
    }
    pub fn number(self, base: i128) -> Option<f64> {
        let n = match self {
            Self::Integer(n) => {
                return Some(if n >= base {
                    n.abs_diff(base) as f64
                } else {
                    -(base.abs_diff(n) as f64)
                });
            }
            Self::Float(n) => n,
            Self::Single(n) => f64::from(n),
            Self::Bool(b) => f64::from(b),
        };
        n.is_finite().then_some(n - base as f64)
    }
}

impl fmt::Display for Scalar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Integer(n) => n.fmt(f),
            Self::Float(n) => n.fmt(f),
            Self::Single(n) => n.fmt(f),
            Self::Bool(b) => b.fmt(f),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub time_us: u64,
    pub sequence: u64,
    pub value: Scalar,
}

impl Scalar {
    pub fn from_value(value: &Value) -> Option<Self> {
        Some(match *value {
            Value::F32(n) => Self::Single(n),
            Value::Bool(b) => Self::Bool(b),
            Value::I8(n) => Self::Integer(n.into()),
            Value::I16(n) => Self::Integer(n.into()),
            Value::I32(n) => Self::Integer(n.into()),
            Value::U8(n) => Self::Integer(n.into()),
            Value::U16(n) => Self::Integer(n.into()),
            Value::U32(n) => Self::Integer(n.into()),
            Value::U64(n) => Self::Integer(n.into()),
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slope {
    Rising,
    Falling,
}

/// A threshold in the form it was entered. An integer never passes through f64.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Bound {
    Integer(i128),
    Float(f64),
}

impl Bound {
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if let Ok(n) = text.parse() {
            return Some(Self::Integer(n));
        }
        text.parse()
            .ok()
            .filter(|n: &f64| n.is_finite())
            .map(Self::Float)
    }

    fn float(self) -> f64 {
        match self {
            Self::Integer(n) => n as f64,
            Self::Float(n) => n,
        }
    }

    /// Move away from the level by the hysteresis. Two integers stay exact.
    fn shifted(self, by: Self, up: bool) -> Option<Self> {
        if let (Self::Integer(a), Self::Integer(b)) = (self, by) {
            return if up {
                a.checked_add(b)
            } else {
                a.checked_sub(b)
            }
            .map(Self::Integer);
        }
        let (a, b) = (self.float(), by.float());
        Some(Self::Float(if up { a + b } else { a - b })).filter(|b| b.float().is_finite())
    }
}

/// Compare an integer with a finite float without rounding the integer.
pub fn whole_cmp(n: i128, x: f64) -> Ordering {
    const LIMIT: f64 = (1_u128 << 127) as f64;
    let floor = x.floor();
    if floor >= LIMIT {
        return Ordering::Less;
    }
    if floor < -LIMIT {
        return Ordering::Greater;
    }
    n.cmp(&(floor as i128)).then(if x > floor {
        Ordering::Less
    } else {
        Ordering::Equal
    })
}

/// Where a sample lies relative to a threshold. A non-finite sample has no order.
fn order(value: Scalar, bound: Bound) -> Option<Ordering> {
    let float = match value {
        Scalar::Integer(_) | Scalar::Bool(_) => {
            let n = value.integer()?;
            return Some(match bound {
                Bound::Integer(b) => n.cmp(&b),
                Bound::Float(b) => whole_cmp(n, b),
            });
        }
        Scalar::Float(n) => n,
        Scalar::Single(n) => f64::from(n),
    };
    if !float.is_finite() {
        return None;
    }
    match bound {
        Bound::Integer(b) => Some(whole_cmp(b, float).reverse()),
        Bound::Float(b) => float.partial_cmp(&b),
    }
}

/// One-sided hysteresis. A rising edge needs a sample at or below
/// `level - hysteresis`, then fires on the first later sample at or above
/// the level. A falling edge mirrors both limits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Edge<'a> {
    pub(crate) text: Option<(&'a str, &'a str)>,
    pub slope: Slope,
    pub level: Bound,
    pub(crate) hysteresis: Option<Bound>,
    clear: Bound,
}

impl<'a> Edge<'a> {
    /// Parse thresholds without losing the spelling that belongs in the file.
    pub fn parse(slope: Slope, level: &'a str, hysteresis: &'a str) -> Result<Self, &'static str> {
        let mut edge = Self::new(
            slope,
            Bound::parse(level).ok_or("invalid trigger level")?,
            Bound::parse(hysteresis).ok_or("invalid trigger hysteresis")?,
        )?;
        edge.text = Some((level, hysteresis));
        Ok(edge)
    }

    pub fn new(slope: Slope, level: Bound, hysteresis: Bound) -> Result<Self, &'static str> {
        let negative = match hysteresis {
            Bound::Integer(n) => n < 0,
            Bound::Float(n) => n < 0.,
        };
        if negative {
            return Err("Hysteresis must be nonnegative.");
        }
        let clear = level
            .shifted(hysteresis, slope == Slope::Falling)
            .ok_or("Level and hysteresis are out of range.")?;
        Ok(Self {
            text: None,
            slope,
            level,
            hysteresis: Some(hysteresis),
            clear,
        })
    }

    /// The level for a bool. False is below it and true is above.
    pub fn digital(slope: Slope) -> Self {
        Self {
            text: None,
            slope,
            level: Bound::Float(0.5),
            hysteresis: None,
            clear: Bound::Float(0.5),
        }
    }

    fn reached(&self, value: Scalar) -> Option<bool> {
        let side = order(value, self.level)?;
        Some(match self.slope {
            Slope::Rising => side != Ordering::Less,
            Slope::Falling => side != Ordering::Greater,
        })
    }

    /// Never true for a sample that already reached the level, so a signal
    /// resting on the level cannot arm and fire with zero hysteresis.
    fn cleared(&self, value: Scalar) -> bool {
        self.reached(value) == Some(false)
            && order(value, self.clear).is_some_and(|side| match self.slope {
                Slope::Rising => side != Ordering::Greater,
                Slope::Falling => side != Ordering::Less,
            })
    }
}

/// The first sample at or past the level, and its predecessor. The signal
/// crossed somewhere after `previous` and no later than `sample`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub sample: Sample,
    pub previous: Sample,
    pub after_gap: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum GapRule {
    Reset,
    KeepClear,
}

pub struct Detector<'a> {
    rule: GapRule,
    gap: bool,
    edge: Edge<'a>,
    cleared: bool,
    previous: Option<Sample>,
}

impl<'a> Detector<'a> {
    pub fn new(edge: Edge<'a>, rule: GapRule) -> Self {
        Self {
            edge,
            rule,
            gap: false,
            cleared: false,
            previous: None,
        }
    }

    /// Forget the approach. The next crossing needs a new sample beyond the
    /// hysteresis limit.
    pub fn reset(&mut self) {
        self.gap = false;
        self.cleared = false;
        self.previous = None;
    }

    /// True after an initial sample inside or beyond the hysteresis band.
    pub fn waiting_to_clear(&self) -> bool {
        !self.cleared && self.previous.is_some()
    }

    /// A missed interval always breaks chart detection. A recorder remembers a clear signal.
    pub fn gap(&mut self) {
        if self.rule == GapRule::Reset {
            self.reset()
        } else {
            self.gap = true;
        }
    }

    pub fn feed(&mut self, sample: Sample) -> Option<Hit> {
        if self
            .previous
            .is_some_and(|p| p.sequence.checked_add(1) != Some(sample.sequence))
        {
            self.gap();
        }
        let after_gap = std::mem::take(&mut self.gap);
        let Some(reached) = self.edge.reached(sample.value) else {
            self.reset();
            return None;
        };
        if reached
            && self.cleared
            && let Some(previous) = self.previous
        {
            self.reset();
            return Some(Hit {
                sample,
                previous,
                after_gap,
            });
        }
        self.cleared |= self.edge.cleared(sample.value);
        self.previous = Some(sample);
        None
    }
}

/// A single edge on a field relative to the recorded stream.
#[derive(Debug, Clone)]
pub struct Trigger<'a> {
    pub stream: usize,
    pub selection: Vec<Selector>,
    pub edge: Edge<'a>,
    pub before: Duration,
    pub after: Duration,
}

/// Progress reported on the watch reader thread.
#[derive(Clone, Copy, Debug)]
pub struct Progress {
    pub stats: crate::Stats,
    pub fired: bool,
    pub waiting_to_clear: bool,
    pub history: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Continue,
    Stop,
}

impl fmt::Display for Bound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Integer(n) => n.fmt(f),
            Self::Float(n) => write!(f, "{n:?}"),
        }
    }
}
