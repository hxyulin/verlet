//! Analysis of one bounded interval on its source clock.
use crate::{
    history::{Event, Events, Scalar},
    measure::decimal,
};
use rustfft::{FftPlanner, num_complex::Complex};
use std::{f64::consts::TAU, sync::Arc};

pub struct Analysis {
    pub timing: Result<Timing, &'static str>,
    pub spectrum: Result<Spectrum, &'static str>,
    pub count: usize,
}

pub struct Timing {
    pub level: f64,
    pub level_label: String,
    pub hysteresis: f64,
    pub digital: bool,
    // Microseconds relative to the window start, including sub-sample offsets.
    pub crossings: Arc<[f64]>,
    pub partial: bool,
    pub periods: Option<Periods>,
}

pub struct Periods {
    pub median: f64,
    pub shortest: f64,
    pub longest: f64,
}

impl Periods {
    pub fn stable(&self) -> bool {
        self.median > 0.
            && self.shortest >= self.median * 0.85
            && self.longest <= self.median * 1.15
    }
}

pub struct Spectrum {
    pub rate: f64,
    pub spacing: f64,
    pub density: Arc<[f64]>,
    pub peaks: Vec<Peak>,
    pub fundamental: Option<usize>,
}

pub struct Peak {
    pub bin: usize,
    pub prominence_db: f64,
}

struct Point {
    us: u64,
    y: f64,
}

pub fn analyze(events: Events<'_>, start: u64, fields: &[String; 3]) -> Analysis {
    let mut runs = vec![Vec::new()];
    let mut previous = None;
    let mut problem = None;
    let mut base = None;
    let mut digital = false;
    let (mut low, mut high) = (f64::INFINITY, f64::NEG_INFINITY);
    for (index, event) in events.iter().enumerate() {
        if index > 0 && events.break_before(index) {
            problem = Some("A formula input was interrupted.");
            previous = None;
        }
        let Event::Sample(sample) = event else {
            problem = Some(match event {
                Event::WarmingUp { .. } => "The interval includes warm-up samples.",
                Event::Invalid { reason, .. } => reason,
                _ => "The interval contains missing samples.",
            });
            previous = None;
            continue;
        };
        let origin = sample.value.origin();
        let Some(y) = sample.value.number(base.unwrap_or(origin)) else {
            problem = Some("The interval contains invalid values.");
            previous = None;
            continue;
        };
        base.get_or_insert(origin);
        digital = matches!(sample.value, Scalar::Bool(_));
        low = low.min(y);
        high = high.max(y);
        let us = sample.time_us - start;
        let continuous = previous.is_some_and(|(seq, time): (u64, u64)| {
            if seq.checked_add(1) != Some(sample.sequence) {
                problem = Some("Sample sequence numbers skip or repeat.");
                false
            } else if time >= us {
                problem = Some("Sample times must increase.");
                false
            } else {
                true
            }
        });
        if !continuous && !runs.last().unwrap().is_empty() {
            runs.push(Vec::new());
        }
        runs.last_mut().unwrap().push(Point { us, y });
        previous = Some((sample.sequence, us));
    }
    let count = runs.iter().map(Vec::len).sum();
    let timing = base
        .ok_or("No finite samples in this interval.")
        .and_then(|base| timing(&runs, fields, base, low, high, digital, problem.is_some()));
    let spectrum = match problem {
        Some(issue) => Err(issue),
        None => spectrum(&runs[0]),
    };
    Analysis {
        timing,
        spectrum,
        count,
    }
}

fn setting(input: &str, default: f64) -> Result<f64, &'static str> {
    if input.trim().is_empty() {
        return Ok(default);
    }
    input
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .ok_or("Enter finite numbers or leave a field blank for automatic settings.")
}

fn timing(
    runs: &[Vec<Point>],
    fields: &[String; 3],
    base: i128,
    low: f64,
    high: f64,
    digital: bool,
    partial: bool,
) -> Result<Timing, &'static str> {
    let [level, band, separation] = fields;
    // Preserve unit differences for large counters, including manual levels.
    let level = if level.trim().is_empty() {
        (low + high) * 0.5
    } else if let Ok(n) = level.trim().parse::<i128>() {
        Scalar::Integer(n).number(base).expect("integer")
    } else {
        setting(level, 0.)? - base as f64
    };
    let level_label = if base != 0 {
        let whole = base.saturating_add(level.floor() as i128);
        if level.fract() == 0. {
            whole.to_string()
        } else {
            format!("{whole} + {}", decimal(level - level.floor()))
        }
    } else {
        decimal(level)
    };
    let hysteresis = setting(band, (high - low) * 0.05)?;
    let separation = setting(separation, 0.)?;
    if hysteresis < 0. || separation < 0. {
        return Err("Hysteresis and minimum separation must be nonnegative.");
    }
    let mut crossings = Vec::new();
    for run in runs {
        let mut accepted = Vec::new();
        let mut armed = false;
        let mut candidate = None;
        for (a, b) in run.iter().zip(run.iter().skip(1)) {
            if a.y <= level - hysteresis {
                armed = true;
            }
            if !armed {
                continue;
            }
            if b.y < level {
                candidate = None;
            } else if a.y < level {
                candidate = Some(if digital {
                    b.us as f64
                } else {
                    a.us as f64 + (b.us - a.us) as f64 * (level - a.y) / (b.y - a.y)
                });
            }
            if b.y >= level + hysteresis
                && let Some(at) = candidate.take()
            {
                if accepted.last().is_none_or(|&last| at - last >= separation) {
                    accepted.push(at);
                }
                armed = false;
            }
        }
        if accepted.len() > crossings.len() {
            crossings = accepted;
        }
    }
    let periods = (crossings.len() >= 4).then(|| {
        let mut times: Vec<_> = crossings.windows(2).map(|w| w[1] - w[0]).collect();
        times.sort_unstable_by(f64::total_cmp);
        let n = times.len();
        Periods {
            median: (times[(n - 1) / 2] + times[n / 2]) * 0.5,
            shortest: times[0],
            longest: times[n - 1],
        }
    });
    Ok(Timing {
        level,
        level_label,
        hysteresis,
        digital,
        crossings: crossings.into(),
        partial,
        periods,
    })
}

fn spectrum(samples: &[Point]) -> Result<Spectrum, &'static str> {
    let n = samples.len();
    if n < 16 {
        return Err("Select at least 16 consecutive samples.");
    }
    let interval = (samples[n - 1].us - samples[0].us) as f64 / (n - 1) as f64;
    // Allow for quantization of timestamps to integer microseconds. Check both
    // individual steps and drift from the grid used by the transform.
    let tolerance = (interval * 0.02).max(1.);
    if samples.windows(2).enumerate().any(|(i, w)| {
        ((w[1].us - w[0].us) as f64 - interval).abs() > tolerance
            || ((w[0].us - samples[0].us) as f64 - i as f64 * interval).abs() > tolerance
    }) {
        return Err("Sample times vary too much for a uniform spectrum.");
    }
    if samples.iter().all(|p| p.y == samples[0].y) {
        return Err("The signal is constant.");
    }
    let rate = 1e6 / interval;
    let spacing = rate / n as f64;
    let mean = samples.iter().map(|p| p.y).sum::<f64>() / n as f64;
    let mut energy = 0.;
    let mut data: Vec<_> = samples
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let w = 0.5 - 0.5 * (TAU * i as f64 / n as f64).cos();
            energy += w * w;
            Complex::new((p.y - mean) * w, 0.)
        })
        .collect();
    FftPlanner::new().plan_fft_forward(n).process(&mut data);
    let density: Arc<[f64]> = data[..=n / 2]
        .iter()
        .enumerate()
        .map(|(i, z)| {
            let sides = if i == 0 || 2 * i == n { 1. } else { 2. };
            sides * z.norm_sqr() / (rate * energy)
        })
        .collect();
    let peaks = peaks(&density);
    let Some(first) = peaks.first() else {
        return Err("No measurable power above DC.");
    };
    // Only suggest a fundamental with support from a separate harmonic.
    // A lone line or a group of noise peaks is insufficient evidence.
    let mut floor = density[1..].to_vec();
    let mid = floor.len() / 2;
    let noise = *floor.select_nth_unstable_by(mid, f64::total_cmp).1;
    let threshold = (noise * 32.).max(density[first.bin] * 0.001);
    let supported = |p: &Peak| p.prominence_db >= 3. && density[p.bin] >= threshold;
    let fundamental = peaks
        .iter()
        .filter(|p| supported(p))
        .filter(|p| {
            peaks.iter().any(|q| {
                supported(q)
                    && q.bin >= p.bin + 3
                    && (p.bin == first.bin || q.bin == first.bin)
                    && (2..=6).any(|order| (order * p.bin).abs_diff(q.bin) <= 1)
            })
        })
        .map(|p| p.bin)
        .min();
    Ok(Spectrum {
        rate,
        spacing,
        density,
        peaks,
        fundamental,
    })
}

fn peaks(power: &[f64]) -> Vec<Peak> {
    let mut bins: Vec<_> = (1..power.len())
        .filter(|&i| {
            power[i] > 0.
                && (i == 1 || power[i] > power[i - 1])
                && (i + 1 == power.len() || power[i] >= power[i + 1])
        })
        .collect();
    bins.sort_unstable_by(|&a, &b| power[b].total_cmp(&power[a]));
    bins.truncate(5);
    let Some(&first) = bins.first() else {
        return Vec::new();
    };
    bins.into_iter()
        .filter(|&i| power[i] >= power[first] * 1e-8)
        .map(|bin| {
            // Descend on either side until a higher peak or a boundary.
            let top = power[bin];
            let left = power[..bin]
                .iter()
                .rev()
                .copied()
                .take_while(|&v| v <= top)
                .fold(top, f64::min);
            let right = power[bin + 1..]
                .iter()
                .copied()
                .take_while(|&v| v <= top)
                .fold(top, f64::min);
            let valley = if bin + 1 == power.len() {
                left
            } else {
                left.max(right)
            };
            Peak {
                bin,
                prominence_db: 10. * (top / valley.max(top * 1e-12)).log10(),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use verlet_core::{GapReason, Sample, Value, WatchEvent};

    const START: u64 = u64::MAX - 20_000_000;

    fn signal(n: usize, mut value: impl FnMut(usize) -> Value) -> Vec<WatchEvent> {
        (0..n)
            .map(|i| {
                WatchEvent::Sample(Sample {
                    sequence: i as u64,
                    time_us: START + i as u64 * 1000,
                    value: value(i),
                })
            })
            .collect()
    }

    fn automatic(events: &[WatchEvent]) -> Analysis {
        analyze(Events::Raw(events), START, &Default::default())
    }

    fn tone(i: usize) -> Value {
        Value::F32((10. + 2. * (TAU * i as f64 / 20.).sin()) as f32)
    }

    #[test]
    fn sine_uses_elapsed_time_and_one_sided_hann_density() {
        let a = automatic(&signal(1000, tone));
        let t = a.timing.unwrap();
        let p = t.periods.unwrap();
        assert!(p.stable());
        assert!((1e6 / p.median - 50.).abs() < 1e-6);
        let s = a.spectrum.unwrap();
        assert_eq!((s.rate, s.spacing), (1000., 1.));
        assert_eq!(s.peaks[0].bin, 50);
        assert_eq!(s.fundamental, None);
        assert!((s.density.iter().sum::<f64>() * s.spacing - 2.).abs() < 1e-5);
        assert!((s.density[50] - 4. / 3.).abs() < 1e-5);
        assert!(s.peaks[0].prominence_db > 60.);
    }

    #[test]
    fn triangle_on_a_ten_second_window_matches_the_demo() {
        let mut events = signal(1000, |i| {
            let phase = i % 200;
            Value::F32(8. + 4. * phase.min(200 - phase) as f32 / 100.)
        });
        for event in &mut events {
            if let WatchEvent::Sample(p) = event {
                p.time_us = START + p.sequence * 10_000;
            }
        }
        let a = automatic(&events);
        let t = a.timing.unwrap();
        assert_eq!(t.crossings.len(), 5);
        assert_eq!(t.periods.unwrap().median, 2_000_000.);
        let spectrum = a.spectrum.unwrap();
        assert_eq!(spectrum.spacing * spectrum.peaks[0].bin as f64, 0.5);
        assert_eq!(spectrum.fundamental, Some(5));
    }

    #[test]
    fn stronger_second_harmonic_and_odd_length() {
        let a = automatic(&signal(999, |i| {
            let phase = TAU * 31. * i as f64 / 999.;
            Value::F32((phase.sin() + 3. * (phase * 2.).sin()) as f32)
        }));
        let s = a.spectrum.unwrap();
        assert_eq!(s.peaks[0].bin, 62);
        assert_eq!(s.fundamental, Some(31));
        assert_eq!(s.density.len(), 500);
        assert!((s.density.iter().sum::<f64>() * s.spacing - 5.).abs() < 1e-5);
    }

    #[test]
    fn nyquist_is_not_doubled_and_large_integer_steps_survive() {
        let events = signal(100, |i| Value::U64(u64::MAX - 2 + 2 * (i % 2) as u64));
        let a = analyze(
            Events::Raw(&events),
            START,
            &[(u64::MAX - 1).to_string(), String::new(), String::new()],
        );
        let t = a.timing.unwrap();
        assert_eq!(t.crossings[0], 500.);
        assert_eq!(t.periods.unwrap().median, 2000.);
        let s = a.spectrum.unwrap();
        assert_eq!(s.peaks[0].bin, 50);
        assert!((s.density.iter().sum::<f64>() * s.spacing - 1.).abs() < 1e-8);
    }

    #[test]
    fn gap_invalid_repeated_time_or_skipped_sequence_break_cycles() {
        for i in 0..4 {
            let mut events = signal(100, tone);
            let WatchEvent::Sample(sample) = &mut events[50] else {
                unreachable!()
            };
            match i {
                0 => {
                    events[50] = WatchEvent::Gap {
                        time_us: sample.time_us,
                        sequence: 50,
                        count: 1,
                        reason: GapReason::Source("lost".into()),
                    }
                }
                1 => sample.value = Value::F32(f32::NAN),
                2 => sample.time_us -= 1000,
                _ => {
                    events.remove(50);
                }
            }
            let a = automatic(&events);
            let t = a.timing.unwrap();
            assert!(t.partial && t.periods.is_none());
            assert!(a.spectrum.is_err());
        }
    }

    #[test]
    fn jitter_blocks_spectrum_without_destroying_crossings() {
        let mut events = signal(200, tone);
        let WatchEvent::Sample(sample) = &mut events[50] else {
            unreachable!()
        };
        sample.time_us += 100;
        let a = automatic(&events);
        assert!(a.timing.unwrap().periods.unwrap().stable());
        assert!(a.spectrum.is_err());
        assert!(automatic(&events[51..]).spectrum.is_ok());
        assert!(automatic(&events[..15]).spectrum.is_err());
    }

    #[test]
    fn rounded_timestamps_are_accepted_but_cumulative_drift_is_not() {
        let mut events = signal(300, tone);
        for (i, event) in events.iter_mut().enumerate() {
            if let WatchEvent::Sample(p) = event {
                p.time_us = START + i as u64 * 1_000_000 / 300;
            }
        }
        let s = automatic(&events).spectrum.unwrap();
        assert!((s.rate - 300.).abs() < 0.001);
        for (i, event) in events.iter_mut().enumerate() {
            if let WatchEvent::Sample(p) = event {
                p.time_us += i.min(299 - i) as u64 * 5;
            }
        }
        assert!(automatic(&events).spectrum.is_err());
    }

    #[test]
    fn noisy_timing_is_unstable_and_transients_have_no_estimate() {
        let mut seed = 13u32;
        let noise = signal(1000, |_| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            Value::F32(seed as f32 / u32::MAX as f32)
        });
        let a = automatic(&noise);
        assert!(!a.timing.unwrap().periods.unwrap().stable());
        assert!(a.spectrum.unwrap().fundamental.is_none());
        for events in [
            signal(50, |_| Value::Bool(true)),
            signal(50, |i| Value::Bool(i == 5)),
            signal(50, |i| Value::Bool(i > 5)),
        ] {
            assert!(automatic(&events).timing.unwrap().periods.is_none());
        }
        assert!(automatic(&[]).timing.is_err());
        assert!(
            automatic(&signal(20, |_| Value::U32(123)))
                .spectrum
                .is_err()
        );
    }

    #[test]
    fn hysteresis_rejects_chatter_and_separation_filters_short_intervals() {
        let events = signal(60, |i| Value::I32([-10, 1, -1, 1, 10, 10][i % 6]));
        let detect = |band: &str, min: &str| {
            analyze(
                Events::Raw(&events),
                START,
                &["0".into(), band.into(), min.into()],
            )
            .timing
        };
        assert_eq!(detect("0", "0").unwrap().crossings.len(), 20);
        assert_eq!(detect("2", "0").unwrap().crossings.len(), 10);
        assert_eq!(detect("2", "8000").unwrap().crossings.len(), 5);
        assert!(detect("-1", "0").is_err());
        assert!(detect("0", "inf").is_err());
        let step = automatic(&signal(8, |i| Value::Bool(i % 2 == 1)))
            .timing
            .unwrap();
        assert_eq!(&*step.crossings, &[1000., 3000., 5000., 7000.]);
        assert!(step.periods.unwrap().stable());
    }
}
