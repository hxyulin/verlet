//! One pass over validated events. The decoder keeps its usual file limits.
use crate::{Error, Recording, Stream};
use std::{
    collections::BTreeMap,
    io::{Read, Seek, SeekFrom},
};
use verlet_core::{Descriptor, Length, ScalarType, Type, Value, WatchEvent};

/// Reject a live or interrupted MCAP before decoding a partially written chunk.
/// # Errors
/// Returns an I/O error or a diagnostic if the trailing magic is missing.
pub fn check_finalized(file: &mut (impl Read + Seek)) -> Result<(), Error> {
    let size = file.seek(SeekFrom::End(0))?;
    let mut magic = [0; 8];
    if size >= 16 {
        file.seek(SeekFrom::End(-8))?;
        file.read_exact(&mut magic)?;
    }
    file.rewind()?;
    if magic != mcap::MAGIC {
        return Err(Error::Invalid(
            "MCAP is not finalized. Wait for completion or run verlet recordings --session ID --stop JOB. Only after an interrupted writer exits, try verlet recover FILE -o recovered.mcap",
        ));
    }
    Ok(())
}

/// Summarize watch streams without retaining their events. Accepts an in-memory
/// cursor in a browser or a buffered file on a host.
/// # Errors
/// Rejects incomplete or invalid recordings and excessive field counts.
pub fn from_reader(mut file: impl Read + Seek) -> Result<Vec<(Stream, Stats)>, Error> {
    check_finalized(&mut file)?;
    let mut stats = Vec::new();
    let streams = Recording::summarize(file, &mut stats)?;
    Ok(streams.into_iter().zip(stats).collect())
}

/// Counts and source-clock sample bounds for one watch.
#[derive(Default, Debug)]
pub struct Stats {
    pub first_us: Option<u64>,
    pub last_us: Option<u64>,
    pub samples: u64,
    pub missing: u64,
    /// Stable gap code to event count and missing sample count.
    pub gaps: BTreeMap<&'static str, Gap>,
    pub fields: BTreeMap<String, Field>,
}

#[derive(Default, Debug)]
pub struct Gap {
    pub events: u64,
    pub missing: u64,
}

impl Stats {
    pub(crate) fn new(d: &Descriptor, budget: &mut usize) -> Result<Self, Error> {
        let mut stats = Self::default();
        stats.visit(d, None, "", budget)?;
        Ok(stats)
    }

    /// Observed sample intervals per second, including time lost to gaps.
    pub fn rate_hz(&self) -> Option<f64> {
        let span = self.last_us? - self.first_us?;
        (span > 0).then(|| (self.samples - 1) as f64 * 1e6 / span as f64)
    }

    pub(crate) fn observe(
        &mut self,
        d: &Descriptor,
        event: &WatchEvent,
        budget: &mut usize,
    ) -> Result<(), Error> {
        match event {
            WatchEvent::Gap { count, reason, .. } => {
                self.missing += count;
                let gap = self.gaps.entry(reason.code()).or_default();
                gap.events += 1;
                gap.missing += count;
            }
            WatchEvent::Sample(sample) => {
                self.first_us.get_or_insert(sample.time_us);
                self.last_us = Some(sample.time_us);
                self.samples += 1;
                self.visit(d, Some(&sample.value), "", budget)?;
            }
        }
        Ok(())
    }

    fn visit(
        &mut self,
        d: &Descriptor,
        v: Option<&Value>,
        path: &str,
        budget: &mut usize,
    ) -> Result<(), Error> {
        // Even an empty capture may declare nested arrays with huge dimensions.
        if v.is_none() {
            *budget = budget.checked_sub(128 + path.len()).ok_or(Error::Limit)?;
        }
        match &d.ty {
            Type::InvocationId | Type::Scalar(ScalarType::Bool) => {}
            Type::Record { fields, .. } => {
                for f in fields {
                    let key = if path.is_empty() {
                        f.name.clone()
                    } else {
                        format!("{path}.{}", f.name)
                    };
                    let child = match v {
                        Some(Value::Record(values)) => values.get(&f.name),
                        _ => None,
                    };
                    self.visit(&f.value, child, &key, budget)?;
                }
            }
            Type::Array { element, length } => {
                let values = match v {
                    Some(Value::Array(values)) => values.as_slice(),
                    _ => &[],
                };
                let n = match (v, length) {
                    (None, Length::Fixed(n)) => *n,
                    _ => values.len(),
                };
                for i in 0..n {
                    self.visit(element, values.get(i), &format!("{path}[{i}]"), budget)?;
                }
            }
            Type::Scalar(_) => {
                let key = if path.is_empty() { "value" } else { path };
                if !self.fields.contains_key(key) {
                    *budget = budget.checked_sub(256 + key.len()).ok_or(Error::Limit)?;
                    self.fields.insert(
                        key.to_owned(),
                        Field {
                            unit: d.unit.as_ref().map(ToString::to_string),
                            ..Field::default()
                        },
                    );
                }
                if let Some(value) = v {
                    self.fields.get_mut(key).unwrap().add(value);
                }
            }
        }
        Ok(())
    }
}

/// Welford moments over finite values. NaN and infinities only increment non_finite.
#[derive(Default, Debug)]
pub struct Field {
    pub unit: Option<String>,
    pub finite: u64,
    pub non_finite: u64,
    pub min: Option<Value>,
    pub max: Option<Value>,
    origin: Option<u64>,
    mean: f64,
    m2: f64,
}

impl Field {
    fn scalar(value: &Value) -> f64 {
        match value {
            Value::F32(n) => f64::from(*n),
            Value::U8(n) => f64::from(*n),
            Value::U16(n) => f64::from(*n),
            Value::U32(n) => f64::from(*n),
            Value::I8(n) => f64::from(*n),
            Value::I16(n) => f64::from(*n),
            Value::I32(n) => f64::from(*n),
            Value::U64(n) => *n as f64,
            _ => unreachable!("validated numeric field"),
        }
    }

    fn add(&mut self, value: &Value) {
        // Center large counters before rounding so adjacent u64s stay distinct.
        let x = match value {
            Value::U64(n) => (i128::from(*n) - i128::from(*self.origin.get_or_insert(*n))) as f64,
            _ => Self::scalar(value),
        };
        if !x.is_finite() {
            self.non_finite += 1;
            return;
        }
        let less = |a: &Value, b: &Value| match (a, b) {
            (Value::U64(a), Value::U64(b)) => a < b,
            _ => Self::scalar(a) < Self::scalar(b),
        };
        if self.min.as_ref().is_none_or(|min| less(value, min)) {
            self.min = Some(value.clone());
        }
        if self.max.as_ref().is_none_or(|max| less(max, value)) {
            self.max = Some(value.clone());
        }
        self.finite += 1;
        let delta = x - self.mean;
        self.mean += delta / self.finite as f64;
        self.m2 += delta * (x - self.mean);
    }
    pub fn mean(&self) -> Option<f64> {
        (self.finite > 0).then_some(self.mean + self.origin.unwrap_or_default() as f64)
    }
    /// Population standard deviation.
    pub fn stddev(&self) -> Option<f64> {
        (self.finite > 0).then(|| (self.m2 / self.finite as f64).sqrt())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjacent_large_counters_keep_their_spread() {
        let mut f = Field::default();
        f.add(&Value::U64(u64::MAX));
        f.add(&Value::U64(u64::MAX - 1));
        assert_eq!(f.min, Some(Value::U64(u64::MAX - 1)));
        assert_eq!(f.stddev(), Some(0.5));
    }

    #[test]
    fn nonfinite_values_are_counted_separately() {
        let mut f = Field::default();
        for x in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            f.add(&Value::F32(x));
        }
        assert_eq!((f.non_finite, f.mean(), f.stddev()), (3, None, None));
        for x in [2., 4.] {
            f.add(&Value::F32(x));
        }
        assert_eq!((f.finite, f.mean(), f.stddev()), (2, Some(3.), Some(1.)));
    }
}
