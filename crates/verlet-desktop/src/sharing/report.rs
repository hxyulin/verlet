use crate::{
    analysis::analyze,
    history::{Event, Events, Sample},
    measure::{Metric, Stats},
};
use verlet_inspect::{AnalysisQuery, Frequency, Interval, Peak, Report, Spectrum, Statistics};

pub(super) fn report(q: AnalysisQuery, interval: Interval) -> Report {
    let observations = interval.events();
    let events = Events::Captured(observations);
    let stats = Stats::captured(events, [interval.start.0, interval.end.0]);
    // Return the original typed sample, including its width and sequence number.
    let sample = |point: Sample| {
        observations
            .iter()
            .find(|o| Event::from(*o).sample() == Some(point))
            .cloned()
    };
    let metric = |kind| (stats.valid > 0).then(|| stats.read(kind));
    let analysis = analyze(events, interval.start.0, &Default::default());
    let timing = analysis.timing.and_then(|t| {
        let p = t
            .periods
            .ok_or("Four rising crossings are required in one continuous segment.")?;
        if !p.stable() {
            return Err("Unstable timing.");
        }
        Ok(Frequency {
            hz: 1e6 / p.median,
            period_us: p.median,
            crossings: t.crossings.len(),
            partial: t.partial,
        })
    });
    let spectrum = analysis.spectrum.map(|s| Spectrum {
        sample_rate_hz: s.rate,
        resolution_hz: s.spacing,
        fundamental_hz: s.fundamental.map(|i| i as f64 * s.spacing),
        peaks: s
            .peaks
            .iter()
            .map(|p| Peak {
                hz: p.bin as f64 * s.spacing,
                prominence_db: p.prominence_db,
            })
            .collect(),
    });
    Report {
        share_id: q.share_id,
        capture_id: q.capture_id,
        chart_id: q.chart_id,
        key: q.key,
        clock: interval.clock,
        start_us: interval.start,
        end_us: interval.end,
        truncated: interval.truncated,
        pending: interval.pending,
        stats: Statistics {
            valid: stats.valid,
            missing: stats.missing,
            invalid: stats.invalid,
            warming_up: stats.warming,
            partial: stats.partial || interval.truncated || interval.pending,
            min: stats.min.and_then(sample),
            max: stats.max.and_then(sample),
            mean: metric(Metric::Mean),
            rms: metric(Metric::Rms),
            std_dev: metric(Metric::StdDev),
            peak_to_peak: metric(Metric::PeakToPeak),
        },
        frequency_unavailable: timing.as_ref().err().map(|s| s.to_string()),
        frequency: timing.ok(),
        spectrum_unavailable: spectrum.as_ref().err().map(|s| s.to_string()),
        spectrum: spectrum.ok(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use verlet_inspect::snapshot::{Event as Captured, Observation, Scalar};

    #[test]
    fn calculated_breaks_block_spectra_without_losing_wide_statistics() {
        let observations: Vec<_> = (0..32)
            .map(|i| Observation {
                break_before: i == 16,
                time_us: i * 1000,
                event: Captured::Sample {
                    sequence: i,
                    value: Scalar::I128(i128::MAX - i128::from(i % 2)),
                },
            })
            .collect();
        let events = Events::Captured(&observations);
        let stats = Stats::captured(events, [0, 31_000]);
        assert!(stats.partial);
        assert_eq!(stats.read(Metric::Mean), format!("{}.5", i128::MAX - 1));
        assert_eq!(stats.read(Metric::PeakToPeak), "1");
        assert_eq!(
            analyze(events, 0, &Default::default()).spectrum.err(),
            Some("A formula input was interrupted.")
        );
        assert!(
            analyze(events.slice(16..32), 16_000, &Default::default())
                .spectrum
                .is_ok()
        );
    }
}
