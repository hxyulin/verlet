//! Read-only scalar views, shared with the browser.
pub use verlet_ui::history::*;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::derived::{AlignedSeries, Break, Number, Observation};
    use crate::{
        analysis::analyze,
        charts::Side,
        measure::{Metric, Stats},
        plot::{Plot, Series, Window},
    };
    use std::sync::Arc;
    use verlet_core::GapReason;

    fn derived(values: impl IntoIterator<Item = Result<Number, Break>>) -> History {
        let observations: Arc<[_]> = values
            .into_iter()
            .enumerate()
            .map(|(i, value)| Observation {
                sequence: i as u64,
                time_us: i as u64 * 1000,
                value,
            })
            .collect();
        History::Derived(Arc::new(Calculated {
            series: AlignedSeries {
                break_before: vec![false; observations.len()].into(),
                observations,
                ..Default::default()
            },
            ..Default::default()
        }))
    }

    #[test]
    fn calculated_integers_keep_exact_extrema_and_fractional_means() {
        let x = i128::MAX;
        let high = derived([Ok(Number::Integer(x - 1)), Ok(Number::Integer(x))]);
        let stats = Stats::calculate(&high, [0, 1000]);
        assert_eq!(stats.read(Metric::Mean), format!("{}.5", x - 1));
        assert_eq!(stats.delta(), "1");
        let plot = Plot::new(
            vec![Series {
                data: high,
                ink: rxui::Color::rgb(255, 255, 255),
                side: Side::Left,
                step: false,
            }],
            Window {
                start: 0,
                span: 1000,
            },
            rxui::Color::NONE,
            rxui::Color::NONE,
            None,
        );
        assert_eq!(plot.left.base, x - 1);
        assert!(plot.left.high > 1.);
        let full = derived([
            Ok(Number::Integer(i128::MIN)),
            Ok(Number::Integer(i128::MAX)),
        ]);
        let stats = Stats::calculate(&full, [0, 1000]);
        assert_eq!(stats.read(Metric::PeakToPeak), u128::MAX.to_string());
        assert_eq!(stats.read(Metric::Midrange), "-0.5");
        assert_eq!(stats.read(Metric::Mean), "-0.5");
    }

    #[test]
    fn derived_spectrum_preserves_f64_and_rejects_warm_up_and_loss() {
        let signal = derived(
            [
                Err(Break::Gap {
                    count: 2,
                    reason: Arc::new(GapReason::LatePoll),
                }),
                Err(Break::WarmingUp),
            ]
            .into_iter()
            .chain((0..100).map(|i| {
                Ok(Number::Float(
                    1e9 + (std::f64::consts::TAU * i as f64 / 10.).sin(),
                ))
            })),
        );
        let stats = Stats::calculate(&signal, [0, 101_000]);
        assert_eq!((stats.missing, stats.invalid, stats.warming), (2, 0, 1));
        assert!(
            analyze(signal.events(), 0, &Default::default())
                .spectrum
                .is_err()
        );
        let clean = analyze(signal.events().slice(2..102), 2000, &Default::default());
        let spectrum = clean.spectrum.unwrap();
        assert_eq!(spectrum.spacing * spectrum.peaks[0].bin as f64, 100.);
        assert!(clean.timing.unwrap().periods.unwrap().stable());
    }
}
