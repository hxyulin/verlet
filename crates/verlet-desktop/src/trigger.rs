//! Adapt chart history to the shared detector.
use crate::history::Event;
pub use verlet_recording::trigger::{Bound, Hit, Slope};
pub type Edge = verlet_recording::Edge<'static>;
use verlet_recording::trigger::{Detector as Shared, GapRule};
#[cfg(test)]
use {
    crate::history::{Sample, Scalar},
    std::cmp::Ordering,
    verlet_recording::trigger::whole_cmp,
};

pub struct Detector(Shared<'static>);

impl Detector {
    pub fn new(edge: Edge) -> Self {
        Self(Shared::new(edge, GapRule::Reset))
    }
    pub fn reset(&mut self) {
        self.0.reset();
    }
    pub fn feed(&mut self, event: Event<'_>) -> Option<Hit> {
        match event.sample() {
            Some(sample) => self.0.feed(sample),
            None => {
                self.reset();
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::Gap;
    use verlet_core::GapReason;

    fn edge(slope: Slope, level: &str, hysteresis: &str) -> Edge {
        Edge::new(
            slope,
            Bound::parse(level).unwrap(),
            Bound::parse(hysteresis).unwrap(),
        )
        .unwrap()
    }

    fn sample(sequence: u64, value: Scalar) -> Event<'static> {
        Event::Sample(Sample {
            time_us: sequence * 1000,
            sequence,
            value,
        })
    }

    const LOST: Event<'static> = Event::Gap {
        time_us: 0,
        count: 1,
        reason: Gap::Live(&GapReason::LatePoll),
    };

    /// Sequence numbers of every crossing, rearming after each one.
    fn hits(edge: Edge, events: impl IntoIterator<Item = Event<'static>>) -> Vec<u64> {
        let mut detector = Detector::new(edge);
        events
            .into_iter()
            .filter_map(|e| detector.feed(e))
            .map(|hit| {
                assert_eq!(hit.previous.sequence + 1, hit.sample.sequence);
                hit.sample.sequence
            })
            .collect()
    }

    fn floats(values: &[f64]) -> Vec<Event<'static>> {
        values
            .iter()
            .enumerate()
            .map(|(i, &v)| sample(i as u64, Scalar::Float(v)))
            .collect()
    }

    #[test]
    fn rising_edge_needs_a_sample_below_the_hysteresis_limit() {
        let rising = edge(Slope::Rising, "5", "2");
        // Starts above, dips into the band, then clears the lower limit.
        assert_eq!(
            hits(rising, floats(&[6., 4., 6., 3., 4., 4.9, 5., 9., 4., 7.])),
            [6]
        );
        // Chatter around the level fires once per excursion below the limit.
        assert_eq!(hits(rising, floats(&[3., 5.1, 4.9, 5.1, 2.9, 5.1])), [1, 5]);
        assert!(hits(rising, floats(&[5., 5., 5., 9.])).is_empty());
    }

    #[test]
    fn falling_edge_mirrors_both_limits() {
        let falling = edge(Slope::Falling, "5", "2");
        assert_eq!(
            hits(falling, floats(&[4., 6., 4., 7., 6., 5.1, 5., 1.])),
            [6]
        );
        assert!(hits(falling, floats(&[6.9, 5., 6.9, 4.])).is_empty());
    }

    #[test]
    fn zero_hysteresis_is_a_plain_crossing_and_ignores_a_resting_level() {
        let rising = edge(Slope::Rising, "5", "0");
        assert_eq!(
            hits(rising, floats(&[5., 5., 4.999, 5., 5., 4., 6.])),
            [3, 6]
        );
        let falling = edge(Slope::Falling, "5", "0");
        assert_eq!(hits(falling, floats(&[5., 5.001, 5., 6., 2.])), [2, 4]);
    }

    #[test]
    fn lost_invalid_and_skipped_samples_break_the_approach() {
        let rising = edge(Slope::Rising, "5", "1");
        let low = |i| sample(i, Scalar::Float(0.));
        let high = |i| sample(i, Scalar::Float(9.));
        assert!(hits(rising, [low(0), LOST, high(2)]).is_empty());
        assert!(hits(rising, [low(0), high(2)]).is_empty());
        assert!(
            hits(
                rising,
                [low(0), sample(1, Scalar::Float(f64::NAN)), high(2)]
            )
            .is_empty()
        );
        assert!(
            hits(
                rising,
                [
                    low(0),
                    Event::Invalid {
                        time_us: 1000,
                        reason: "Expected a scalar"
                    },
                    high(2)
                ]
            )
            .is_empty()
        );
        assert!(
            hits(
                rising,
                [low(0), Event::WarmingUp { time_us: 1000 }, high(2)]
            )
            .is_empty()
        );
        // The approach starts again after the loss.
        assert_eq!(hits(rising, [low(0), LOST, high(2), low(3), high(4)]), [4]);
        assert_eq!(
            hits(
                rising,
                [
                    low(0),
                    sample(1, Scalar::Single(f32::INFINITY)),
                    low(2),
                    high(3)
                ]
            ),
            [3]
        );
    }

    #[test]
    fn equal_timestamps_keep_their_sequence_order() {
        let tie = |sequence, value| {
            Event::Sample(Sample {
                time_us: 7,
                sequence,
                value: Scalar::Float(value),
            })
        };
        let mut detector = Detector::new(edge(Slope::Rising, "5", "1"));
        assert!(detector.feed(tie(0, 0.)).is_none());
        let hit = detector.feed(tie(1, 6.)).unwrap();
        assert_eq!((hit.previous.time_us, hit.sample.time_us), (7, 7));
    }

    #[test]
    fn integers_compare_exactly_above_two_to_the_53() {
        // As f64, the level and the sample below it are the same number.
        let level = 9_007_199_254_740_993_i128;
        let rising = edge(Slope::Rising, &level.to_string(), "1");
        let at = |i, n: i128| sample(i, Scalar::Integer(n));
        assert_eq!(
            hits(
                rising,
                [
                    at(0, level - 1),
                    at(1, level - 1),
                    at(2, level),
                    at(3, level - 2),
                    at(4, level - 1),
                    at(5, level)
                ]
            ),
            [2, 5]
        );
        // One count of hysteresis is not rounded away either.
        assert!(hits(rising, [at(0, level - 1), at(1, level)]).len() == 1);
        let strict = edge(Slope::Rising, &level.to_string(), "2");
        assert!(hits(strict, [at(0, level - 1), at(1, level)]).is_empty());
        let top = edge(Slope::Rising, &u64::MAX.to_string(), "0");
        assert_eq!(
            hits(
                top,
                [at(0, i128::from(u64::MAX) - 1), at(1, i128::from(u64::MAX))]
            ),
            [1]
        );
    }

    #[test]
    fn mixed_integer_and_float_thresholds_do_not_round_the_sample() {
        let rising = edge(Slope::Rising, "2.5", "0.5");
        let at = |i, n: i128| sample(i, Scalar::Integer(n));
        assert_eq!(hits(rising, [at(0, 2), at(1, 2), at(2, 3)]), [2]);
        assert!(hits(rising, [at(0, 3), at(1, 2), at(2, 2)]).is_empty());
        let big = 1_i128 << 60;
        assert_eq!(whole_cmp(big + 1, big as f64), Ordering::Greater);
        assert_eq!(whole_cmp(big, big as f64 + 0.), Ordering::Equal);
        assert_eq!(whole_cmp(-3, -2.5), Ordering::Less);
        assert_eq!(whole_cmp(i128::MAX, f64::MAX), Ordering::Less);
        assert_eq!(whole_cmp(i128::MIN, f64::MIN), Ordering::Greater);
        // A float sample against an integer level.
        let whole = edge(Slope::Rising, "3", "1");
        assert_eq!(
            hits(
                whole,
                [
                    sample(0, Scalar::Single(2.)),
                    sample(1, Scalar::Single(2.999)),
                    sample(2, Scalar::Single(3.))
                ]
            ),
            [2]
        );
    }

    #[test]
    fn bool_edges_use_a_fixed_level() {
        let flag = |i, on| sample(i, Scalar::Bool(on));
        let pattern = [flag(0, true), flag(1, false), flag(2, true), flag(3, false)];
        assert_eq!(hits(Edge::digital(Slope::Rising), pattern), [2]);
        assert_eq!(hits(Edge::digital(Slope::Falling), pattern), [1, 3]);
    }

    #[test]
    fn rejects_negative_and_out_of_range_thresholds() {
        let new = |level: &str, hysteresis: &str| {
            Edge::new(
                Slope::Rising,
                Bound::parse(level).unwrap(),
                Bound::parse(hysteresis).unwrap(),
            )
        };
        assert!(new("1", "-1").is_err());
        assert!(new("1", "-0.5").is_err());
        assert!(new(&i128::MIN.to_string(), "1").is_err());
        assert!(Edge::new(Slope::Falling, Bound::Integer(i128::MAX), Bound::Integer(1)).is_err());
        assert!(new("-1e308", "1e308").is_err());
        for text in ["", "nan", "inf", "1e999", "five"] {
            assert_eq!(Bound::parse(text), None, "{text}");
        }
        assert_eq!(Bound::parse(" 5 "), Some(Bound::Integer(5)));
        assert_eq!(Bound::parse("5.0"), Some(Bound::Float(5.)));
    }
}
