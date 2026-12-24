//! Drive the exact plant from the DM-MC02 demo without the executor or board.

#[path = "../examples/h723-usart/src/motor.rs"]
mod motor;

use motor::{Motor, TRIAL_MS};

const INITIAL: [f32; 3] = [0.5, 10.0, 10.0];

#[test]
fn the_default_step_matches_onboarding_and_restarts_from_rest() {
    let mut motor = Motor::default();
    let mut peak = 0.0_f32;
    for _ in 0..TRIAL_MS {
        motor.step(INITIAL);
        peak = peak.max(motor.speed);
        assert!(!motor.changed);
    }
    assert!((peak - 11.53).abs() < 0.01);
    assert!((motor.speed - 10.0).abs() < 0.1);
    motor.step(INITIAL);
    assert_eq!(motor.trial, 2);
    assert_eq!(motor.speed, 0.0);
}

#[test]
fn an_edit_marks_the_remaining_trial_even_after_a_restore() {
    let mut motor = Motor::default();
    let edited = [5.0, 40.0, 5.0];
    motor.step(INITIAL);
    motor.step(edited);
    assert_eq!(motor.drive, 20.0);
    for _ in 2..TRIAL_MS {
        motor.step(INITIAL);
        assert!(motor.changed);
        assert_eq!(motor.initial, INITIAL);
    }
    motor.step(edited);
    assert_eq!(motor.initial, edited);
    assert!(!motor.changed);
}

#[test]
fn all_limit_combinations_stay_finite_and_bounded() {
    for kp in [0.0, 5.0] {
        for ki in [0.0, 40.0] {
            for target in [5.0, 10.0] {
                let mut motor = Motor::default();
                for _ in 0..TRIAL_MS {
                    motor.step([kp, ki, target]);
                    assert!(motor.drive.abs() <= 20.0);
                    assert!(motor.speed.abs() <= 20.0);
                }
            }
        }
    }
}
