//! Typed expressions over bounded source histories. Compiling and evaluating a
//! program never opens a watch. Each evaluation starts with fresh state.
//!
//! ```
//! use verlet_core::{Descriptor, ScalarType, Sample, Value, WatchEvent};
//! use verlet_ui::derived::{Number, Program};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let speed = Descriptor::scalar(ScalarType::F32).with_unit("rad/s".parse()?);
//! let program = Program::compile(&[("speed", &speed)], &[
//!     ("smooth", "moving_mean(speed, 100ms)"),
//!     ("ripple", "speed - smooth"),
//! ])?;
//! let history: Vec<_> = [0., 2., 4.].into_iter().enumerate().map(|(i, n)| {
//!     WatchEvent::Sample(Sample {
//!         sequence: i as u64, time_us: i as u64 * 50_000, value: Value::F32(n),
//!     })
//! }).collect();
//! let result = program.evaluate("speed", &history, 2..3, &["ripple"])?;
//! assert_eq!(result["ripple"][0].value, Ok(Number::Float(1.)));
//! # Ok(()) }
//! ```
//!
//! # Aligned formulas
//!
//! Choose a raw driver for each expression that combines timelines.
//! An open secondary must advance past a driver time before a match is final.
//!
//! ```
//! use verlet_core::{ClockSource, Descriptor, Sample, ScalarType, Unit, Value, WatchEvent};
//! use verlet_ui::derived::{Alignment, Domain, End, Formula, Number, Program, Run, Snapshot};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let domain = Domain { run: Run::Recording(1), clock: ClockSource::Target };
//! let speed = Descriptor::scalar(ScalarType::F32).with_unit(Unit::RadiansPerSecond);
//! let policies = [("command", Alignment::Previous { max_age_us: 15_000 })];
//! let program = Program::compile_aligned(
//!     &[("command", &speed, domain), ("measured", &speed, domain)],
//!     &[Formula::new("error", "command - measured").on("measured", &policies)],
//! )?;
//! let sample = |time_us, value| WatchEvent::Sample(Sample {
//!     sequence: 0, time_us, value: Value::F32(value),
//! });
//! let command = [sample(30_000, 100.)];
//! let measured = [sample(37_000, 94.)];
//! let result = program.evaluate_batch(&[
//!     ("command", Snapshot::new(domain, &command, End::Next(40_000))),
//!     ("measured", Snapshot::new(domain, &measured, End::Drained)),
//! ], &["error"])?;
//! assert_eq!(result["error"].observations[0].value, Ok(Number::Float(6.)));
//! # Ok(()) }
//! ```

mod alignment;
mod compile;
mod evaluate;
mod number;
mod parser;
pub use parser::{duration_us, references};

use alignment::Join;
pub use alignment::{
    AlignedSeries, Alignment, Domain, End, Formula, Match, Matches, Miss, Run, Snapshot,
};
use indexmap::IndexMap;
use std::{fmt, sync::Arc};
use verlet_core::{GapReason, ScalarType, Unit};

/// Host values keep counter arithmetic separate from floating calculations.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Number {
    /// A checked integer result.
    Integer(i128),
    /// A finite floating-point result.
    Float(f64),
}

/// Representation inferred before evaluating any samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Signed 128-bit integer.
    Integer,
    /// Double-precision floating point.
    Float,
}

/// Inferred metadata for a named calculation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    /// Raw workspace key that supplies the timestamps, sequence and clock.
    pub driver: String,
    /// Direct signal references in expression order, without duplicates.
    pub references: Vec<String>,
    /// All raw dependencies, in first reference order.
    pub inputs: Vec<String>,
    /// Representation of successful samples.
    pub kind: Kind,
    /// Engineering unit, if known.
    pub unit: Option<Unit>,
    /// Maximum sum of trailing windows and hold budgets along any input path, in microseconds.
    pub lookback_us: u64,
}

/// Reason for an unavailable result at a source position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Break {
    /// The original gap, counted once regardless of the number of dependencies.
    Gap {
        /// Number of missing observations.
        count: u64,
        /// Diagnostic from the source.
        reason: Arc<GapReason>,
    },
    /// The secondary timeline could not supply a usable operand.
    Alignment {
        /// Raw workspace key of the secondary timeline.
        input: Arc<str>,
        /// Why the match failed. Secondary losses are distinct from driver gaps.
        reason: Arc<Miss>,
    },
    /// A difference or window needs more contiguous history.
    WarmingUp,
    /// Successive source timestamps did not advance.
    NonPositiveInterval,
    /// The source or a calculation produced a non-finite number.
    NonFinite,
    /// Checked integer arithmetic exceeded the host representation.
    Overflow,
}

/// One calculated observation, including gaps and warm-up positions.
#[derive(Clone, Debug, PartialEq)]
pub struct Observation {
    /// Original watch sequence.
    pub sequence: u64,
    /// Original source time in microseconds.
    pub time_us: u64,
    /// Calculated value or the reason it is unavailable.
    pub value: Result<Number, Break>,
}

/// Formula or snapshot validation failed before a result could be produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// A definition or input key is invalid.
    Definition {
        /// Key being checked.
        key: String,
        /// Diagnostic for the expression editor.
        message: String,
    },
    /// The requested outputs, driver or observed scalar type do not agree.
    Input(String),
    /// The requested range is invalid or exceeds the history budget.
    Range,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Definition { key, message } => write!(f, "{key}: {message}"),
            Self::Input(message) => f.write_str(message),
            Self::Range => f.write_str("invalid or oversized observation range"),
        }
    }
}

impl std::error::Error for Error {}

/// A validated, immutable graph. Compile a new program before replacing an active one.
#[derive(Debug)]
pub struct Program {
    nodes: Vec<Node>,
    domains: IndexMap<String, Domain>,
    joins: Vec<Join>,
    inputs: IndexMap<String, usize>,
    outputs: IndexMap<String, (usize, Output)>,
}

impl Program {
    /// Look up the inferred metadata for a derived key.
    pub fn output(&self, key: &str) -> Option<&Output> {
        self.outputs.get(key).map(|(_, output)| output)
    }
}

const MAX_DEPTH: usize = 32;
const MAX_NODES: usize = 256;

#[derive(Debug)]
struct Node {
    op: Op,
    // None denotes a folded, dimensionless constant.
    driver: Option<usize>,
    unit: Option<Unit>,
    numeric: Numeric,
    depth: usize,
    lookback_us: u64,
}

#[derive(Debug, Clone, Copy)]
enum Numeric {
    // A conservative absolute bound. Values above 2^53 need explicit float().
    Integer(u128),
    Float,
}

#[derive(Debug, Clone, Copy)]
enum Op {
    Input(ScalarType),
    Constant(Number),
    Unary(Unary, usize),
    Binary(Binary, usize, usize),
    Align { arg: usize, join: usize },
    Difference(usize, Difference),
    Window(usize, u64, Window),
}

#[derive(Debug, Clone, Copy)]
enum Difference {
    Delta,
    Derivative,
}

#[derive(Debug, Clone, Copy)]
enum Window {
    Mean,
    Rms,
}

/// Unit of a derivative with respect to source seconds.
pub fn derivative_unit(unit: &Unit) -> Unit {
    let symbol = match unit {
        Unit::RadiansPerSecond => "rad/s²".to_owned(),
        _ => format!("{unit}/s"),
    };
    symbol
        .parse()
        .expect("appending a suffix preserves a valid unit")
}

#[derive(Debug, Clone, Copy)]
enum Unary {
    Negate,
    Absolute,
    Float,
    Convert(f64),
}

#[derive(Debug, Clone, Copy)]
enum Binary {
    Add,
    Subtract,
    Multiply,
    Divide,
    Offset,
}
