//! Typed generators. Each value depends only on the profile and target time,
//! so the number of watches and their rates cannot change it.

use serde::Deserialize;
use serde::de::{self, Visitor};
use std::fmt;

use crate::{ScalarType, Value};

/// About 31 years. Keeps the exact integer arithmetic within an `i128`.
const MAX_PERIOD_MS: u64 = 1_000_000_000_000;

/// A TOML value before its type is known.
#[derive(Debug, Clone)]
pub(super) enum Literal {
    Bool(bool),
    Integer(i128),
    Float(f64),
    Text(String),
    List(Vec<Literal>),
}

impl<'de> Deserialize<'de> for Literal {
    fn deserialize<D: de::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Scalar;

        impl<'de> Visitor<'de> for Scalar {
            type Value = Literal;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a number, a bool or an array of them")
            }

            fn visit_bool<E>(self, v: bool) -> Result<Literal, E> {
                Ok(Literal::Bool(v))
            }

            fn visit_i64<E>(self, v: i64) -> Result<Literal, E> {
                Ok(Literal::Integer(v.into()))
            }

            fn visit_u64<E>(self, v: u64) -> Result<Literal, E> {
                Ok(Literal::Integer(v.into()))
            }

            fn visit_f64<E>(self, v: f64) -> Result<Literal, E> {
                Ok(Literal::Float(v))
            }

            fn visit_str<E>(self, v: &str) -> Result<Literal, E> {
                Ok(Literal::Text(v.into()))
            }

            fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Literal, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = seq.next_element()? {
                    items.push(item);
                }
                Ok(Literal::List(items))
            }
        }

        deserializer.deserialize_any(Scalar)
    }
}

impl Literal {
    /// The exact value at the declared width. An integer can be a string,
    /// for TOML writers that stop at 64 signed bits.
    pub fn value(&self, ty: ScalarType) -> Result<Value, String> {
        let out_of_range = |text: &str| format!("{text} does not fit {ty}");
        match (ty, self) {
            (_, Self::List(_)) => Err(format!("expected one {ty}, not an array")),
            (ScalarType::Bool, Self::Bool(v)) => Ok(Value::Bool(*v)),
            (ScalarType::F32, Self::Float(v)) => {
                finite(*v).ok_or_else(|| out_of_range(&v.to_string()))
            }
            (ScalarType::F32, Self::Integer(v)) => {
                let float = *v as f32;
                if float as i128 == *v {
                    Ok(Value::F32(float))
                } else {
                    Err(format!("{v} is not exact in f32"))
                }
            }
            (ScalarType::Bool | ScalarType::F32, _) | (_, Self::Bool(_) | Self::Float(_)) => {
                Err(format!("expected a value of type {ty}"))
            }
            (_, Self::Integer(v)) => {
                let text = v.to_string();
                ty.parse_input(&text).ok_or_else(|| out_of_range(&text))
            }
            (_, Self::Text(text)) => ty
                .parse_input(text)
                .ok_or_else(|| format!("expected a value of type {ty}")),
        }
    }
}

fn finite(v: f64) -> Option<Value> {
    let v = v as f32;
    v.is_finite().then_some(Value::F32(v))
}

/// A generator as a profile spells it.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Spec {
    Constant(Literal),
    Counter {
        period_ms: u64,
        start: Option<Literal>,
        step: Option<i64>,
    },
    Sine {
        frequency: f64,
        amplitude: f64,
        #[serde(default)]
        offset: f64,
        #[serde(default)]
        phase: f64,
    },
    Ramp {
        from: Literal,
        to: Literal,
        period_ms: u64,
    },
    Noise {
        seed: u64,
        min: Literal,
        max: Literal,
        period_ms: Option<u64>,
    },
}

/// Two ends of one type. Integers stay exact.
#[derive(Debug, Clone, Copy)]
enum Span {
    Integer(i128, i128),
    Float(f64, f64),
}

impl Span {
    fn new(ty: ScalarType, a: &Literal, b: &Literal) -> Result<Self, String> {
        let (a, b) = (a.value(ty)?, b.value(ty)?);
        Ok(match (integer(&a), integer(&b), &a, &b) {
            (Some(a), Some(b), ..) => Self::Integer(a, b),
            (_, _, Value::F32(a), Value::F32(b)) => Self::Float((*a).into(), (*b).into()),
            _ => return Err(format!("{ty} has no range")),
        })
    }
}

#[derive(Debug)]
enum Kind {
    Constant(Value),
    Counter {
        start: i128,
        step: i128,
        period_us: u64,
    },
    Sine {
        frequency: f64,
        amplitude: f64,
        offset: f64,
        phase: f64,
    },
    Ramp {
        span: Span,
        period_us: u64,
    },
    Noise {
        seed: u64,
        span: Span,
        period_us: u64,
    },
}

/// A generator checked against the type of its signal.
#[derive(Debug)]
pub(super) struct Generator {
    ty: ScalarType,
    kind: Kind,
}

impl Generator {
    pub fn constant(ty: ScalarType, literal: &Literal) -> Result<Self, String> {
        let kind = Kind::Constant(literal.value(ty)?);
        Ok(Self { ty, kind })
    }

    pub fn new(ty: ScalarType, spec: &Spec) -> Result<Self, String> {
        let kind = match spec {
            Spec::Constant(literal) => return Self::constant(ty, literal),
            Spec::Counter {
                period_ms,
                start,
                step,
            } => {
                if ty == ScalarType::F32 {
                    return Err("a counter needs an integer or bool. Use ramp for f32".into());
                }
                let start = match start {
                    Some(literal) => integer(&literal.value(ty)?).expect("not a float"),
                    None => 0,
                };
                Kind::Counter {
                    start,
                    step: step.unwrap_or(1).into(),
                    period_us: micros(*period_ms)?,
                }
            }
            &Spec::Sine {
                frequency,
                amplitude,
                offset,
                phase,
            } => {
                if !(frequency.is_finite() && frequency > 0. && phase.is_finite()) {
                    return Err("sine needs a positive frequency and a finite phase".into());
                }
                let reach = amplitude.abs();
                if !(fits(ty, offset - reach) && fits(ty, offset + reach)) {
                    return Err(format!("sine leaves the range of {ty}"));
                }
                Kind::Sine {
                    // Target time is integral microseconds. Whole turns per
                    // microsecond cancel and could overflow the phase product.
                    frequency: frequency % 1e6,
                    amplitude,
                    offset,
                    phase,
                }
            }
            Spec::Ramp {
                from,
                to,
                period_ms,
            } => {
                if ty == ScalarType::Bool {
                    return Err("ramp needs a number. Use counter for bool".into());
                }
                Kind::Ramp {
                    span: Span::new(ty, from, to)?,
                    period_us: micros(*period_ms)?,
                }
            }
            Spec::Noise {
                seed,
                min,
                max,
                period_ms,
            } => {
                let span = Span::new(ty, min, max)?;
                if match span {
                    Span::Integer(a, b) => a > b,
                    Span::Float(a, b) => a > b,
                } {
                    return Err("noise min is above max".into());
                }
                Kind::Noise {
                    seed: *seed,
                    span,
                    period_us: micros(period_ms.unwrap_or(1))?,
                }
            }
        };
        Ok(Self { ty, kind })
    }

    /// `stream` separates the noise of array elements that share a seed.
    pub fn sample(&self, time_us: u64, stream: u64) -> Value {
        match &self.kind {
            Kind::Constant(value) => value.clone(),
            Kind::Counter {
                start,
                step,
                period_us,
            } => {
                // Wrapping at 128 bits keeps the low bits, which are the value.
                let n = i128::from(time_us / period_us);
                self.integer(start.wrapping_add(step.wrapping_mul(n)))
            }
            Kind::Sine {
                frequency,
                amplitude,
                offset,
                phase,
            } => {
                let turns = (time_us as f64 / 1e6 * frequency).fract();
                let angle = std::f64::consts::TAU * turns + phase;
                self.float(offset + amplitude * angle.sin())
            }
            Kind::Ramp { span, period_us } => {
                let done = time_us % period_us;
                match *span {
                    Span::Integer(a, b) => {
                        self.integer(a + (b - a) * i128::from(done) / i128::from(*period_us))
                    }
                    Span::Float(a, b) => {
                        self.float(a + (b - a) * (done as f64 / *period_us as f64))
                    }
                }
            }
            Kind::Noise {
                seed,
                span,
                period_us,
            } => {
                let bits = hash(hash(hash(*seed) ^ stream) ^ (time_us / period_us));
                match *span {
                    Span::Integer(a, b) => {
                        // At most 2^64 values, so the product fits 128 bits.
                        let count = (b - a) as u128 + 1;
                        self.integer(a + ((u128::from(bits) * count) >> 64) as i128)
                    }
                    Span::Float(a, b) => {
                        let unit = (bits >> 11) as f64 / (1_u64 << 53) as f64;
                        self.float(a + (b - a) * unit)
                    }
                }
            }
        }
    }

    /// Keeps the low bits at the declared width, like a firmware counter.
    fn integer(&self, v: i128) -> Value {
        match self.ty {
            ScalarType::U8 => Value::U8(v as u8),
            ScalarType::U16 => Value::U16(v as u16),
            ScalarType::U32 => Value::U32(v as u32),
            ScalarType::U64 => Value::U64(v as u64),
            ScalarType::I8 => Value::I8(v as i8),
            ScalarType::I16 => Value::I16(v as i16),
            ScalarType::I32 => Value::I32(v as i32),
            ScalarType::Bool => Value::Bool(v & 1 == 1),
            ScalarType::F32 => Value::F32(v as f32),
        }
    }

    fn float(&self, v: f64) -> Value {
        if self.ty == ScalarType::F32 {
            Value::F32(v as f32)
        } else {
            self.integer(v.round() as i128)
        }
    }
}

fn integer(value: &Value) -> Option<i128> {
    Some(match *value {
        Value::U8(v) => v.into(),
        Value::U16(v) => v.into(),
        Value::U32(v) => v.into(),
        Value::U64(v) => v.into(),
        Value::I8(v) => v.into(),
        Value::I16(v) => v.into(),
        Value::I32(v) => v.into(),
        Value::Bool(v) => v.into(),
        _ => return None,
    })
}

fn fits(ty: ScalarType, v: f64) -> bool {
    match ty {
        ScalarType::F32 => finite(v).is_some(),
        ScalarType::Bool => false,
        // An f64 beyond i128 saturates, which no integer type accepts.
        _ => v.is_finite() && ty.parse_input(&(v.round() as i128).to_string()).is_some(),
    }
}

/// Milliseconds as a nonzero number of microseconds.
fn micros(ms: u64) -> Result<u64, String> {
    if (1..=MAX_PERIOD_MS).contains(&ms) {
        Ok(ms * 1000)
    } else {
        Err(format!("period_ms must be from 1 to {MAX_PERIOD_MS}"))
    }
}

/// SplitMix64. Neighbouring inputs give unrelated outputs on every platform.
pub(super) fn hash(v: u64) -> u64 {
    let v = v.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let v = (v ^ (v >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let v = (v ^ (v >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    v ^ (v >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn generator(ty: ScalarType, source: &str) -> Result<Generator, String> {
        #[derive(Deserialize)]
        struct One {
            source: Spec,
        }
        let one: One = toml::from_str(&format!("source = {{ {source} }}"))
            .map_err(|e| e.message().to_owned())?;
        Generator::new(ty, &one.source)
    }

    fn at(ty: ScalarType, source: &str, times: &[u64]) -> Vec<Value> {
        let g = generator(ty, source).unwrap();
        times.iter().map(|&us| g.sample(us, 0)).collect()
    }

    #[test]
    fn large_integers_stay_exact() {
        for text in ["18446744073709551615", "\"18446744073709551615\""] {
            assert_eq!(
                at(ScalarType::U64, &format!("constant = {text}"), &[0]),
                [Value::U64(u64::MAX)]
            );
        }
        // The first integer that an f64 cannot hold, then two steps on.
        assert_eq!(
            at(
                ScalarType::U64,
                "counter = { start = 9007199254740993, period_ms = 1 }",
                &[0, 2_999]
            ),
            [
                Value::U64(9_007_199_254_740_993),
                Value::U64(9_007_199_254_740_995)
            ]
        );
        assert_eq!(
            at(
                ScalarType::U64,
                "ramp = { from = 0, to = 18446744073709551615, period_ms = 1000 }",
                &[0, 999_999]
            ),
            [Value::U64(0), Value::U64(18_446_725_626_965_477_905)]
        );
    }

    #[test]
    fn counters_wrap_at_their_width() {
        let values = |ty, source| at(ty, source, &[0, 1_000, 2_000]);
        assert_eq!(
            values(ScalarType::U8, "counter = { start = 254, period_ms = 1 }"),
            [Value::U8(254), Value::U8(255), Value::U8(0)]
        );
        assert_eq!(
            values(
                ScalarType::I8,
                "counter = { start = -127, step = -1, period_ms = 1 }"
            ),
            [Value::I8(-127), Value::I8(-128), Value::I8(127)]
        );
        assert_eq!(
            values(
                ScalarType::Bool,
                "counter = { start = true, period_ms = 1 }"
            ),
            [Value::Bool(true), Value::Bool(false), Value::Bool(true)]
        );
    }

    #[test]
    fn waves_follow_target_time() {
        let extreme = "sine = { frequency = 1e308, amplitude = 1 }";
        for v in at(ScalarType::F32, extreme, &[2_000_000, u64::MAX]) {
            assert!(matches!(v, Value::F32(v) if v.is_finite()));
        }
        let sine = "sine = { frequency = 1, amplitude = 100, offset = 10 }";
        let quarters = [0, 250_000, 500_000, 750_000, 3_600_250_000];
        for (value, want) in at(ScalarType::F32, sine, &quarters)
            .into_iter()
            .zip([10., 110., 10., -90., 110.])
        {
            let Value::F32(value) = value else { panic!() };
            assert!((value - want).abs() < 1e-3, "{value} is not {want}");
        }
        assert_eq!(
            at(ScalarType::I16, sine, &quarters[..4]),
            [10, 110, 10, -90].map(Value::I16)
        );
        assert_eq!(
            at(
                ScalarType::I32,
                "ramp = { from = 4, to = -4, period_ms = 8 }",
                &[0, 1_000, 7_999, 8_000]
            ),
            [4, 3, -3, 4].map(Value::I32)
        );
    }

    #[test]
    fn noise_is_seeded_bounded_and_held() {
        let source =
            |seed| format!("noise = {{ seed = {seed}, min = -3, max = 3, period_ms = 2 }}");
        let times: Vec<_> = (0..2_000).map(|i| i * 1_000).collect();
        let a = at(ScalarType::I32, &source(7), &times);
        assert_eq!(a, at(ScalarType::I32, &source(7), &times));
        assert_ne!(a, at(ScalarType::I32, &source(8), &times));
        assert!(a.chunks(2).all(|pair| pair[0] == pair[1]));
        for v in -3..=3 {
            assert!(a.contains(&Value::I32(v)), "never drew {v}");
        }
        assert!(a.iter().all(|v| matches!(v, Value::I32(-3..=3))));
        let g = generator(ScalarType::I32, &source(7)).unwrap();
        assert!(times.iter().any(|&us| g.sample(us, 1) != g.sample(us, 2)));

        let full = "noise = { seed = 1, min = 0, max = 18446744073709551615 }";
        let wide = at(ScalarType::U64, full, &times);
        assert!(
            wide.iter()
                .any(|v| matches!(v, Value::U64(v) if *v > u64::MAX / 2))
        );
        // Pinned, so a change of algorithm cannot pass unnoticed.
        assert_eq!(wide[0], Value::U64(hash(hash(hash(1)))));
        for v in at(
            ScalarType::F32,
            "noise = { seed = 1, min = 0.5, max = 1.5 }",
            &times,
        ) {
            assert!(matches!(v, Value::F32(v) if (0.5..=1.5).contains(&v)));
        }
    }

    #[test]
    fn a_source_must_suit_its_type() {
        for (ty, source, message) in [
            (ScalarType::U8, "constant = 256", "256 does not fit u8"),
            (ScalarType::U8, "constant = -1", "-1 does not fit u8"),
            (
                ScalarType::U8,
                "constant = 1.0",
                "expected a value of type u8",
            ),
            (
                ScalarType::Bool,
                "constant = 1",
                "expected a value of type bool",
            ),
            (
                ScalarType::F32,
                "constant = true",
                "expected a value of type f32",
            ),
            (ScalarType::F32, "constant = 1e300", "does not fit f32"),
            (ScalarType::F32, "constant = nan", "does not fit f32"),
            (
                ScalarType::F32,
                "constant = 16777217",
                "is not exact in f32",
            ),
            (ScalarType::F32, "counter = { period_ms = 1 }", "Use ramp"),
            (
                ScalarType::U8,
                "counter = { period_ms = 0 }",
                "period_ms must be",
            ),
            (
                ScalarType::U8,
                "counter = { period = 1 }",
                "unexpected keys in table: period",
            ),
            (
                ScalarType::U8,
                "sine = { frequency = 1, amplitude = 1 }",
                "leaves the range of u8",
            ),
            (
                ScalarType::I8,
                "sine = { frequency = 0, amplitude = 1 }",
                "positive frequency",
            ),
            (
                ScalarType::Bool,
                "sine = { frequency = 1, amplitude = 0 }",
                "leaves the range of bool",
            ),
            (
                ScalarType::Bool,
                "ramp = { from = false, to = true, period_ms = 1 }",
                "Use counter",
            ),
            (
                ScalarType::I8,
                "noise = { seed = 1, min = 2, max = 1 }",
                "min is above max",
            ),
            (
                ScalarType::I8,
                "square = { period_ms = 1 }",
                "unknown variant",
            ),
        ] {
            let error = generator(ty, source).unwrap_err();
            assert!(error.contains(message), "{source}: {error}");
        }
    }
}
